//! Codex CLI (`~/.codex/config.toml`，可选兼容 `~/.codex/auth.json`) 配置读写器。
//!
//! 默认对齐 Stravia 原生接入规范：
//! - 使用 `[model_providers.<name>].experimental_bearer_token` 内联鉴权，不创建也不覆写 `~/.codex/auth.json`
//!   （完整保留用户可能存在的官方 ChatGPT / OpenAI 登录态）；
//! - 自动配置 `model_catalog_url`、`supports_websockets = true`、`[features].api_key_model_discovery = true`
//!   及默认 `X-Stravia-Skip-Injection = "web_search.query"`；
//! - 无损保留用户原有的 `[mcp_servers.*]`、`[projects.*]`、`[features]` 等手调项；
//! - 自动联动 Stravia 项目的联网搜索状态设置 `web_search`；
//! - 仅当用户显式勾选 `write_auth_json = true`（旧版客户端兼容模式）时才写入 `auth.json` + `requires_openai_auth = true`。

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};

use crate::backup::atomic_write_string;
use crate::config_writer::{AppStatusSummary, CliAppId, FileDiffPreview};

const SKIP_INJECTION_HEADER: &str = "X-Stravia-Skip-Injection";
const DEFAULT_SKIP_INJECTION: &str = "web_search.query";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodexOptions {
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_provider_name")]
    pub provider_name: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    /// `"live"` | `"cached"` | `"disabled"`
    #[serde(default = "default_web_search")]
    pub web_search: String,
    #[serde(default = "default_wire_api")]
    pub wire_api: String,
    #[serde(default)]
    pub disable_response_storage: bool,
    #[serde(default)]
    pub approval_policy: String,
    #[serde(default)]
    pub sandbox_mode: String,
    /// 默认 `false`（使用 `experimental_bearer_token`，不触碰 `~/.codex/auth.json`）；
    /// 仅在旧版客户端需要 `auth.json` 兼容时才显式开启。
    #[serde(default)]
    pub write_auth_json: bool,
}

fn default_provider_name() -> String {
    "stravia".to_owned()
}
fn default_web_search() -> String {
    "disabled".to_owned()
}
fn default_wire_api() -> String {
    "responses".to_owned()
}

pub fn config_toml_path(home: &Path) -> PathBuf {
    home.join(".codex").join("config.toml")
}

pub fn auth_json_path(home: &Path) -> PathBuf {
    home.join(".codex").join("auth.json")
}

fn read_toml_table(path: &Path) -> anyhow::Result<(bool, String, toml::Table)> {
    if !path.exists() {
        return Ok((false, String::new(), toml::Table::new()));
    }
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok((true, raw, toml::Table::new()));
    }
    let table: toml::Table = toml::from_str(&raw)
        .with_context(|| format!("{} is not valid TOML", path.display()))?;
    Ok((true, raw, table))
}

fn read_auth_object(path: &Path) -> anyhow::Result<(bool, String, Map<String, JsonValue>)> {
    if !path.exists() {
        return Ok((false, String::new(), Map::new()));
    }
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok((true, raw, Map::new()));
    }
    let val: JsonValue = serde_json::from_str(&raw)
        .with_context(|| format!("{} is not valid JSON", path.display()))?;
    let obj = val
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("{} root must be a JSON object", path.display()))?;
    Ok((true, raw, obj))
}

fn derive_catalog_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let host = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
    format!("{host}/codex/models")
}

pub fn inspect(
    home: &Path,
    stravia_base_url: &str,
    default_web_search_enabled: bool,
) -> anyhow::Result<AppStatusSummary> {
    let toml_path = config_toml_path(home);
    let auth_path = auth_json_path(home);
    let codex_dir_exists = home.join(".codex").exists();

    let (toml_existed, _, table) =
        read_toml_table(&toml_path).unwrap_or((false, String::new(), toml::Table::new()));
    let (auth_existed, _, auth_obj) =
        read_auth_object(&auth_path).unwrap_or((false, String::new(), Map::new()));

    let provider_name = table
        .get("model_provider")
        .and_then(toml::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("stravia")
        .to_owned();

    let provider_section = table
        .get("model_providers")
        .and_then(toml::Value::as_table)
        .and_then(|providers| providers.get(&provider_name))
        .and_then(toml::Value::as_table);

    let current_base_url = provider_section
        .and_then(|p| p.get("base_url"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned);

    let current_model = table
        .get("model")
        .and_then(toml::Value::as_str)
        .map(str::to_owned);

    let current_web_search = table
        .get("web_search")
        .and_then(toml::Value::as_str)
        .map(str::to_owned);

    let inline_token = provider_section
        .and_then(|p| p.get("experimental_bearer_token"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let auth_key = auth_obj
        .get("OPENAI_API_KEY")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    // 只有显式声明了 requires_openai_auth = true 且未配置内联 token 时，才默认勾选 auth.json 模式
    let write_auth_json = provider_section
        .and_then(|p| p.get("requires_openai_auth"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
        && inline_token.is_none();

    let default_codex_url = format!("{}/v1", stravia_base_url.trim_end_matches('/'));
    let linked_web_search = if default_web_search_enabled {
        "live"
    } else {
        "disabled"
    };

    let options = CodexOptions {
        base_url: current_base_url.clone().unwrap_or(default_codex_url),
        api_key: inline_token.or(auth_key).unwrap_or_default(),
        provider_name,
        model: current_model.clone().unwrap_or_default(),
        reasoning_effort: table
            .get("model_reasoning_effort")
            .and_then(toml::Value::as_str)
            .unwrap_or("")
            .to_owned(),
        web_search: current_web_search
            .clone()
            .unwrap_or_else(|| linked_web_search.to_owned()),
        wire_api: provider_section
            .and_then(|p| p.get("wire_api"))
            .and_then(toml::Value::as_str)
            .unwrap_or("responses")
            .to_owned(),
        disable_response_storage: table
            .get("disable_response_storage")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        approval_policy: table
            .get("approval_policy")
            .and_then(toml::Value::as_str)
            .unwrap_or("")
            .to_owned(),
        sandbox_mode: table
            .get("sandbox_mode")
            .and_then(toml::Value::as_str)
            .unwrap_or("")
            .to_owned(),
        write_auth_json,
    };

    let norm_stravia = stravia_base_url.trim_end_matches('/');
    let pointing_to_stravia = current_base_url
        .as_deref()
        .is_some_and(|u| u.trim_end_matches('/').starts_with(norm_stravia));

    let mut config_paths = vec![toml_path.to_string_lossy().into_owned()];
    if auth_existed {
        config_paths.push(auth_path.to_string_lossy().into_owned());
    }

    Ok(AppStatusSummary {
        app: CliAppId::Codex,
        display_name: "Codex CLI".into(),
        config_paths,
        detected: toml_existed || auth_existed || codex_dir_exists,
        pointing_to_stravia,
        current_base_url,
        current_model,
        current_web_search,
        claude_options: None,
        codex_options: Some(options),
    })
}

fn set_or_remove_toml_str(table: &mut toml::Table, key: &str, val: &str) {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        table.remove(key);
    } else {
        table.insert(key.to_owned(), toml::Value::String(trimmed.to_owned()));
    }
}

fn ensure_table<'a>(parent: &'a mut toml::Table, key: &str) -> &'a mut toml::Table {
    let entry = parent
        .entry(key.to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !entry.is_table() {
        *entry = toml::Value::Table(toml::Table::new());
    }
    entry.as_table_mut().expect("toml table")
}

pub fn render_apply(home: &Path, opts: &CodexOptions) -> anyhow::Result<Vec<FileDiffPreview>> {
    let toml_path = config_toml_path(home);
    let (toml_existed, toml_before, mut table) = read_toml_table(&toml_path)?;

    let provider_name = if opts.provider_name.trim().is_empty() {
        "stravia"
    } else {
        opts.provider_name.trim()
    };

    table.insert(
        "model_provider".into(),
        toml::Value::String(provider_name.to_owned()),
    );
    // 静态目录优先于 model_catalog_url，移除历史残留指针以恢复实时目录发现
    table.remove("model_catalog_json");
    set_or_remove_toml_str(&mut table, "model", &opts.model);
    set_or_remove_toml_str(&mut table, "model_reasoning_effort", &opts.reasoning_effort);

    let ws = match opts.web_search.trim() {
        "live" => "live",
        "cached" => "cached",
        _ => "disabled",
    };
    table.insert("web_search".into(), toml::Value::String(ws.to_owned()));
    // 新版 Codex CLI 已废弃顶层 disable_response_storage，写入会触发 unrecognized configuration setting 警告；
    // 应用配置时主动清理历史残留键。
    table.remove("disable_response_storage");
    set_or_remove_toml_str(&mut table, "approval_policy", &opts.approval_policy);
    set_or_remove_toml_str(&mut table, "sandbox_mode", &opts.sandbox_mode);

    // 对齐 Stravia 原生：防止 ChatGPT 桌面端通过运行时 RPC 关闭模型目录发现
    let features = ensure_table(&mut table, "features");
    features.insert(
        "api_key_model_discovery".into(),
        toml::Value::Boolean(true),
    );

    let providers = ensure_table(&mut table, "model_providers");
    let ptable = ensure_table(providers, provider_name);

    let display_provider_name = if provider_name == "stravia" {
        "Stravia Gateway"
    } else {
        provider_name
    };
    let clean_base_url = opts.base_url.trim().trim_end_matches('/');
    let wire = if opts.wire_api.trim().is_empty() {
        "responses"
    } else {
        opts.wire_api.trim()
    };

    ptable.insert(
        "name".into(),
        toml::Value::String(display_provider_name.to_owned()),
    );
    ptable.insert(
        "base_url".into(),
        toml::Value::String(clean_base_url.to_owned()),
    );
    ptable.insert("wire_api".into(), toml::Value::String(wire.to_owned()));
    ptable.insert(
        "model_catalog_url".into(),
        toml::Value::String(derive_catalog_url(clean_base_url)),
    );
    ptable.insert("supports_websockets".into(), toml::Value::Boolean(true));

    // 默认补入 X-Stravia-Skip-Injection（若用户尚未在 http_headers / env_http_headers 中自定义）
    let env_has_skip = ptable
        .get("env_http_headers")
        .and_then(toml::Value::as_table)
        .is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case(SKIP_INJECTION_HEADER)));
    let http_has_skip = ptable
        .get("http_headers")
        .and_then(toml::Value::as_table)
        .is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case(SKIP_INJECTION_HEADER)));
    if !env_has_skip && !http_has_skip {
        let http_headers = ensure_table(ptable, "http_headers");
        http_headers.insert(
            SKIP_INJECTION_HEADER.into(),
            toml::Value::String(DEFAULT_SKIP_INJECTION.into()),
        );
    }

    let mut previews = Vec::new();
    let trimmed_key = opts.api_key.trim();

    if opts.write_auth_json {
        // 兼容模式：使用 auth.json + requires_openai_auth = true，并清除内联 token 防止新旧 Key 串台
        ptable.remove("experimental_bearer_token");
        ptable.insert("requires_openai_auth".into(), toml::Value::Boolean(true));

        let auth_path = auth_json_path(home);
        let (auth_existed, auth_before, mut auth_obj) = read_auth_object(&auth_path)?;
        if !trimmed_key.is_empty() {
            auth_obj.insert(
                "OPENAI_API_KEY".into(),
                JsonValue::String(trimmed_key.to_owned()),
            );
        }
        let toml_after = toml::to_string_pretty(&table)?;
        let auth_after = format!(
            "{}\n",
            serde_json::to_string_pretty(&JsonValue::Object(auth_obj))?
        );
        previews.push(FileDiffPreview {
            path: toml_path.to_string_lossy().into_owned(),
            existed: toml_existed,
            before: toml_before,
            after: toml_after,
        });
        previews.push(FileDiffPreview {
            path: auth_path.to_string_lossy().into_owned(),
            existed: auth_existed,
            before: auth_before,
            after: auth_after,
        });
    } else {
        // 默认推荐模式（对齐 Stravia 原生）：内联 experimental_bearer_token，不触碰 auth.json
        ptable.remove("requires_openai_auth");
        if !trimmed_key.is_empty() {
            ptable.insert(
                "experimental_bearer_token".into(),
                toml::Value::String(trimmed_key.to_owned()),
            );
        }
        let toml_after = toml::to_string_pretty(&table)?;
        previews.push(FileDiffPreview {
            path: toml_path.to_string_lossy().into_owned(),
            existed: toml_existed,
            before: toml_before,
            after: toml_after,
        });
    }

    Ok(previews)
}

pub fn apply(home: &Path, opts: &CodexOptions) -> anyhow::Result<Vec<FileDiffPreview>> {
    let previews = render_apply(home, opts)?;
    for p in &previews {
        atomic_write_string(Path::new(&p.path), &p.after)?;
    }
    Ok(previews)
}

/// 清除 Stravia / 自定义 provider 绑定，保留其他配置（如 mcp_servers）；
/// 仅当 `~/.codex/auth.json` 实际存在且包含 `OPENAI_API_KEY` 时才移除该键，不凭空创建文件。
pub fn render_reset(home: &Path) -> anyhow::Result<Vec<FileDiffPreview>> {
    let toml_path = config_toml_path(home);
    let auth_path = auth_json_path(home);

    let (toml_existed, toml_before, mut table) = read_toml_table(&toml_path)?;
    let (auth_existed, auth_before, mut auth_obj) = read_auth_object(&auth_path)?;

    let active_provider = table
        .get("model_provider")
        .and_then(toml::Value::as_str)
        .map(str::to_owned);
    let mut removed_active = false;
    let mut removed_required_openai_auth = false;
    let mut removed_tokens: Vec<String> = Vec::new();
    let mut record_removed = |val: &toml::Value| {
        if let Some(tbl) = val.as_table() {
            if tbl.get("requires_openai_auth").and_then(toml::Value::as_bool) == Some(true) {
                removed_required_openai_auth = true;
            }
            if let Some(tok) = tbl
                .get("experimental_bearer_token")
                .and_then(toml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                removed_tokens.push(tok.to_owned());
            }
        }
    };

    if let Some(providers) = table
        .get_mut("model_providers")
        .and_then(toml::Value::as_table_mut)
    {
        if let Some(removed) = providers.remove("stravia") {
            record_removed(&removed);
            if active_provider.as_deref() == Some("stravia") {
                removed_active = true;
            }
        }
        if let Some(ref custom) = active_provider
            && custom != "stravia"
        {
            // 仅当自定义 provider 明确由 Stravia 托管时才移除，避免误删用户自配的第三方中转（如 88vip）
            let is_stravia_managed = providers
                .get(custom)
                .and_then(toml::Value::as_table)
                .is_some_and(|p| {
                    p.get("model_catalog_url")
                        .and_then(toml::Value::as_str)
                        .is_some_and(|u| u.trim_end_matches('/').ends_with("/codex/models"))
                        || p.get("http_headers")
                            .and_then(toml::Value::as_table)
                            .is_some_and(|h| {
                                h.keys()
                                    .any(|k| k.eq_ignore_ascii_case(SKIP_INJECTION_HEADER))
                            })
                });
            if is_stravia_managed
                && let Some(removed) = providers.remove(custom)
            {
                record_removed(&removed);
                removed_active = true;
            }
        }
        if providers.is_empty() {
            table.remove("model_providers");
        }
    }
    if removed_active || active_provider.as_deref() == Some("stravia") {
        table.remove("model_provider");
    }

    let mut previews = vec![FileDiffPreview {
        path: toml_path.to_string_lossy().into_owned(),
        existed: toml_existed,
        before: toml_before,
        after: toml::to_string_pretty(&table)?,
    }];

    // 仅当被移除的 Stravia 托管 provider 曾开启 requires_openai_auth，
    // 或 auth.json 中的 OPENAI_API_KEY 与被移除的 Stravia token 一致时，才清理 auth.json；
    // 避免误删用户原本保存的官方/第三方 OPENAI_API_KEY。
    let should_strip_auth_key = auth_existed
        && (removed_required_openai_auth
            || auth_obj
                .get("OPENAI_API_KEY")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .is_some_and(|k| removed_tokens.iter().any(|t| t == k)));

    if should_strip_auth_key && auth_obj.remove("OPENAI_API_KEY").is_some() {
        let auth_after = format!(
            "{}\n",
            serde_json::to_string_pretty(&JsonValue::Object(auth_obj))?
        );
        previews.push(FileDiffPreview {
            path: auth_path.to_string_lossy().into_owned(),
            existed: auth_existed,
            before: auth_before,
            after: auth_after,
        });
    }

    Ok(previews)
}

pub fn reset(home: &Path) -> anyhow::Result<Vec<FileDiffPreview>> {
    let previews = render_reset(home)?;
    for p in &previews {
        if p.existed || !p.after.trim().is_empty() {
            atomic_write_string(Path::new(&p.path), &p.after)?;
        }
    }
    Ok(previews)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_apply_strips_deprecated_disable_response_storage_and_writes_max_effort() {
        let dir = tempfile::tempdir().expect("tempdir");
        let toml_path = config_toml_path(dir.path());
        std::fs::create_dir_all(toml_path.parent().unwrap()).unwrap();
        std::fs::write(
            &toml_path,
            "model = \"gpt-5\"\ndisable_response_storage = true\n",
        )
        .unwrap();

        let opts = CodexOptions {
            base_url: "http://127.0.0.1:23471/v1".into(),
            api_key: "sk-test".into(),
            provider_name: "stravia".into(),
            model: "DeepSeek-V4.1-Flash".into(),
            reasoning_effort: "max".into(),
            web_search: "disabled".into(),
            wire_api: "responses".into(),
            disable_response_storage: true,
            ..Default::default()
        };

        let previews = render_apply(dir.path(), &opts).expect("render_apply");
        assert_eq!(previews.len(), 1);
        let after = &previews[0].after;
        assert!(
            !after.contains("disable_response_storage"),
            "deprecated disable_response_storage should be removed: {after}"
        );
        assert!(
            after.contains("model_reasoning_effort = \"max\""),
            "max reasoning_effort should be persisted: {after}"
        );
    }
}
