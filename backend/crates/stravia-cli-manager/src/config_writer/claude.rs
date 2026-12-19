//! Claude Code (`~/.claude/settings.json`) 深度合并配置读写器。
//! 仅更新 `env` 中的托管键，完整保留用户原有的 `permissions`、`hooks`、`theme`、`mcpServers` 等配置。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::backup::atomic_write_string;
use crate::config_writer::{AppStatusSummary, CliAppId, FileDiffPreview};

pub const MANAGED_ENV_KEYS: &[&str] = &[
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_SMALL_FAST_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
    "DISABLE_TELEMETRY",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClaudeCodeOptions {
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub small_fast_model: String,
    #[serde(default)]
    pub haiku_model: String,
    #[serde(default)]
    pub sonnet_model: String,
    #[serde(default)]
    pub opus_model: String,
    #[serde(default)]
    pub disable_nonessential_traffic: bool,
    #[serde(default)]
    pub disable_telemetry: bool,
    #[serde(default)]
    pub extra_env: BTreeMap<String, String>,
}

pub fn settings_path(home: &Path) -> PathBuf {
    home.join(".claude").join("settings.json")
}

fn read_json_object(path: &Path) -> anyhow::Result<(bool, String, Map<String, Value>)> {
    if !path.exists() {
        return Ok((false, String::new(), Map::new()));
    }
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok((true, raw, Map::new()));
    }
    let value: Value = serde_json::from_str(&raw)
        .with_context(|| format!("{} is not valid JSON", path.display()))?;
    let obj = value
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("{} root must be a JSON object", path.display()))?;
    Ok((true, raw, obj))
}

pub fn inspect(home: &Path, stravia_base_url: &str) -> anyhow::Result<AppStatusSummary> {
    let path = settings_path(home);
    let claude_dir_exists = home.join(".claude").exists();
    let (existed, _, obj) = read_json_object(&path).unwrap_or((false, String::new(), Map::new()));
    let env = obj.get("env").and_then(Value::as_object);

    let get_env = |key: &str| -> String {
        env.and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };

    let current_base_url = {
        let v = get_env("ANTHROPIC_BASE_URL");
        (!v.is_empty()).then_some(v)
    };
    let current_model = {
        let v = get_env("ANTHROPIC_MODEL");
        (!v.is_empty()).then_some(v)
    };

    let mut extra_env = BTreeMap::new();
    if let Some(m) = env {
        for (k, v) in m {
            if !MANAGED_ENV_KEYS.contains(&k.as_str())
                && let Some(s) = v.as_str()
            {
                extra_env.insert(k.clone(), s.to_owned());
            }
        }
    }

    let api_key = {
        let tok = get_env("ANTHROPIC_AUTH_TOKEN");
        if !tok.is_empty() {
            tok
        } else {
            get_env("ANTHROPIC_API_KEY")
        }
    };

    let options = ClaudeCodeOptions {
        base_url: current_base_url
            .clone()
            .unwrap_or_else(|| stravia_base_url.trim_end_matches('/').to_owned()),
        api_key,
        model: current_model.clone().unwrap_or_default(),
        small_fast_model: get_env("ANTHROPIC_SMALL_FAST_MODEL"),
        haiku_model: get_env("ANTHROPIC_DEFAULT_HAIKU_MODEL"),
        sonnet_model: get_env("ANTHROPIC_DEFAULT_SONNET_MODEL"),
        opus_model: get_env("ANTHROPIC_DEFAULT_OPUS_MODEL"),
        disable_nonessential_traffic: get_env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC") == "1",
        disable_telemetry: get_env("DISABLE_TELEMETRY") == "1",
        extra_env,
    };

    let norm_stravia = stravia_base_url.trim_end_matches('/');
    let pointing_to_stravia = current_base_url
        .as_deref()
        .is_some_and(|u| u.trim_end_matches('/').starts_with(norm_stravia));

    Ok(AppStatusSummary {
        app: CliAppId::ClaudeCode,
        display_name: "Claude Code".into(),
        config_paths: vec![path.to_string_lossy().into_owned()],
        detected: existed || claude_dir_exists,
        pointing_to_stravia,
        current_base_url,
        current_model,
        current_web_search: None,
        claude_options: Some(options),
        codex_options: None,
    })
}

fn set_or_remove_env(env: &mut Map<String, Value>, key: &str, val: &str) {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        env.remove(key);
    } else {
        env.insert(key.to_owned(), Value::String(trimmed.to_owned()));
    }
}

pub fn render_apply(home: &Path, opts: &ClaudeCodeOptions) -> anyhow::Result<Vec<FileDiffPreview>> {
    let path = settings_path(home);
    let (existed, before, mut root) = read_json_object(&path)?;

    let env_val = root
        .entry("env".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !env_val.is_object() {
        *env_val = Value::Object(Map::new());
    }
    let env = env_val.as_object_mut().expect("env object");

    set_or_remove_env(env, "ANTHROPIC_BASE_URL", opts.base_url.trim_end_matches('/'));
    // Claude Code 推荐使用 ANTHROPIC_AUTH_TOKEN，避免与旧 ANTHROPIC_API_KEY 冲突
    set_or_remove_env(env, "ANTHROPIC_AUTH_TOKEN", &opts.api_key);
    env.remove("ANTHROPIC_API_KEY");
    set_or_remove_env(env, "ANTHROPIC_MODEL", &opts.model);
    set_or_remove_env(env, "ANTHROPIC_SMALL_FAST_MODEL", &opts.small_fast_model);
    set_or_remove_env(env, "ANTHROPIC_DEFAULT_HAIKU_MODEL", &opts.haiku_model);
    set_or_remove_env(env, "ANTHROPIC_DEFAULT_SONNET_MODEL", &opts.sonnet_model);
    set_or_remove_env(env, "ANTHROPIC_DEFAULT_OPUS_MODEL", &opts.opus_model);

    if opts.disable_nonessential_traffic {
        env.insert(
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
            json!("1"),
        );
    } else {
        env.remove("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
    }
    if opts.disable_telemetry {
        env.insert("DISABLE_TELEMETRY".into(), json!("1"));
    } else {
        env.remove("DISABLE_TELEMETRY");
    }

    for (k, v) in &opts.extra_env {
        let key = k.trim();
        if key.is_empty() || MANAGED_ENV_KEYS.contains(&key) {
            continue;
        }
        set_or_remove_env(env, key, v);
    }

    let after = format!("{}\n", serde_json::to_string_pretty(&Value::Object(root))?);
    Ok(vec![FileDiffPreview {
        path: path.to_string_lossy().into_owned(),
        existed,
        before,
        after,
    }])
}

pub fn apply(home: &Path, opts: &ClaudeCodeOptions) -> anyhow::Result<Vec<FileDiffPreview>> {
    let previews = render_apply(home, opts)?;
    for p in &previews {
        atomic_write_string(Path::new(&p.path), &p.after)?;
    }
    Ok(previews)
}

/// 清除 Stravia 注入的端点与密钥（恢复 Claude Code 官方登录），保留其他全部用户配置。
pub fn render_reset(home: &Path) -> anyhow::Result<Vec<FileDiffPreview>> {
    let path = settings_path(home);
    let (existed, before, mut root) = read_json_object(&path)?;
    if let Some(env) = root.get_mut("env").and_then(Value::as_object_mut) {
        for key in MANAGED_ENV_KEYS {
            env.remove(*key);
        }
        if env.is_empty() {
            root.remove("env");
        }
    }
    let after = format!("{}\n", serde_json::to_string_pretty(&Value::Object(root))?);
    Ok(vec![FileDiffPreview {
        path: path.to_string_lossy().into_owned(),
        existed,
        before,
        after,
    }])
}

pub fn reset(home: &Path) -> anyhow::Result<Vec<FileDiffPreview>> {
    let previews = render_reset(home)?;
    for p in &previews {
        if p.existed {
            atomic_write_string(Path::new(&p.path), &p.after)?;
        }
    }
    Ok(previews)
}
