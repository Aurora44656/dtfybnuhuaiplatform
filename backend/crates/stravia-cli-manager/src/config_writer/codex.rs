//! Codex CLI (`~/.codex/config.toml` + `~/.codex/auth.json`) 配置读写器。
//! 保留用户原有的 `[mcp_servers.*]`、`[projects.*]`、`[features]` 等配置，
//! 并自动联动 Stravia 项目的联网搜索状态设置 `web_search`。

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};

use crate::backup::atomic_write_string;
use crate::config_writer::{AppStatusSummary, CliAppId, FileDiffPreview};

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
    #[serde(default = "default_true")]
    pub disable_response_storage: bool,
    #[serde(default)]
    pub approval_policy: String,
    #[serde(default)]
    pub sandbox_mode: String,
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
fn default_true() -> bool {
    true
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

    let default_codex_url = format!("{}/v1", stravia_base_url.trim_end_matches('/'));
    let linked_web_search = if default_web_search_enabled {
        "live"
    } else {
        "disabled"
    };

    let options = CodexOptions {
        base_url: current_base_url.clone().unwrap_or(default_codex_url),
        api_key: auth_obj
            .get("OPENAI_API_KEY")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_owned(),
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
            .unwrap_or(true),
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
    };

    let norm_stravia = stravia_base_url.trim_end_matches('/');
    let pointing_to_stravia = current_base_url
        .as_deref()
        .is_some_and(|u| u.trim_end_matches('/').starts_with(norm_stravia));

    Ok(AppStatusSummary {
        app: CliAppId::Codex,
        display_name: "Codex CLI".into(),
        config_paths: vec![
            toml_path.to_string_lossy().into_owned(),
            auth_path.to_string_lossy().into_owned(),
        ],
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

pub fn render_apply(home: &Path, opts: &CodexOptions) -> anyhow::Result<Vec<FileDiffPreview>> {
    let toml_path = config_toml_path(home);
    let auth_path = auth_json_path(home);

    let (toml_existed, toml_before, mut table) = read_toml_table(&toml_path)?;
    let (auth_existed, auth_before, mut auth_obj) = read_auth_object(&auth_path)?;

    let provider_name = if opts.provider_name.trim().is_empty() {
        "stravia"
    } else {
        opts.provider_name.trim()
    };

    table.insert(
        "model_provider".into(),
        toml::Value::String(provider_name.to_owned()),
    );
    set_or_remove_toml_str(&mut table, "model", &opts.model);
    set_or_remove_toml_str(&mut table, "model_reasoning_effort", &opts.reasoning_effort);

    let ws = match opts.web_search.trim() {
        "live" => "live",
        "cached" => "cached",
        _ => "disabled",
    };
    table.insert("web_search".into(), toml::Value::String(ws.to_owned()));
    table.insert(
        "disable_response_storage".into(),
        toml::Value::Boolean(opts.disable_response_storage),
    );
    set_or_remove_toml_str(&mut table, "approval_policy", &opts.approval_policy);
    set_or_remove_toml_str(&mut table, "sandbox_mode", &opts.sandbox_mode);

    let providers_val = table
        .entry("model_providers".to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !providers_val.is_table() {
        *providers_val = toml::Value::Table(toml::Table::new());
    }
    let providers = providers_val.as_table_mut().expect("providers table");

    let provider_entry = providers
        .entry(provider_name.to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if !provider_entry.is_table() {
        *provider_entry = toml::Value::Table(toml::Table::new());
    }
    let ptable = provider_entry.as_table_mut().expect("provider table");
    ptable.insert("name".into(), toml::Value::String(provider_name.to_owned()));
    ptable.insert(
        "base_url".into(),
        toml::Value::String(opts.base_url.trim().trim_end_matches('/').to_owned()),
    );
    let wire = if opts.wire_api.trim().is_empty() {
        "responses"
    } else {
        opts.wire_api.trim()
    };
    ptable.insert("wire_api".into(), toml::Value::String(wire.to_owned()));
    ptable.insert("requires_openai_auth".into(), toml::Value::Boolean(true));

    if !opts.api_key.trim().is_empty() {
        auth_obj.insert(
            "OPENAI_API_KEY".into(),
            JsonValue::String(opts.api_key.trim().to_owned()),
        );
    }

    let toml_after = toml::to_string_pretty(&table)?;
    let auth_after = format!("{}\n", serde_json::to_string_pretty(&JsonValue::Object(auth_obj))?);

    Ok(vec![
        FileDiffPreview {
            path: toml_path.to_string_lossy().into_owned(),
            existed: toml_existed,
            before: toml_before,
            after: toml_after,
        },
        FileDiffPreview {
            path: auth_path.to_string_lossy().into_owned(),
            existed: auth_existed,
            before: auth_before,
            after: auth_after,
        },
    ])
}

pub fn apply(home: &Path, opts: &CodexOptions) -> anyhow::Result<Vec<FileDiffPreview>> {
    let previews = render_apply(home, opts)?;
    for p in &previews {
        atomic_write_string(Path::new(&p.path), &p.after)?;
    }
    Ok(previews)
}

/// 清除 Stravia provider 绑定并移除 auth.json 中的 OPENAI_API_KEY，保留其他配置（如 mcp_servers）。
pub fn render_reset(home: &Path) -> anyhow::Result<Vec<FileDiffPreview>> {
    let toml_path = config_toml_path(home);
    let auth_path = auth_json_path(home);

    let (toml_existed, toml_before, mut table) = read_toml_table(&toml_path)?;
    let (auth_existed, auth_before, mut auth_obj) = read_auth_object(&auth_path)?;

    let active_provider = table
        .remove("model_provider")
        .and_then(|v| v.as_str().map(str::to_owned));
    if let Some(providers) = table
        .get_mut("model_providers")
        .and_then(toml::Value::as_table_mut)
    {
        providers.remove("stravia");
        if let Some(ref custom) = active_provider {
            providers.remove(custom);
        }
        if providers.is_empty() {
            table.remove("model_providers");
        }
    }
    auth_obj.remove("OPENAI_API_KEY");

    let toml_after = toml::to_string_pretty(&table)?;
    let auth_after = format!("{}\n", serde_json::to_string_pretty(&JsonValue::Object(auth_obj))?);

    Ok(vec![
        FileDiffPreview {
            path: toml_path.to_string_lossy().into_owned(),
            existed: toml_existed,
            before: toml_before,
            after: toml_after,
        },
        FileDiffPreview {
            path: auth_path.to_string_lossy().into_owned(),
            existed: auth_existed,
            before: auth_before,
            after: auth_after,
        },
    ])
}

pub fn reset(home: &Path) -> anyhow::Result<Vec<FileDiffPreview>> {
    let previews = render_reset(home)?;
    for p in &previews {
        atomic_write_string(Path::new(&p.path), &p.after)?;
    }
    Ok(previews)
}
