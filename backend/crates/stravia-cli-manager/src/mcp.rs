//! 第三方 MCP 统一管理与跨 CLI 同步引擎（Claude Code `~/.claude.json` + Codex `~/.codex/config.toml`）。
//! 无损深度合并，保留两个配置文件中的所有非 MCP 字段，写入前自动备份。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as JsonValue};

use crate::backup::{atomic_write_string, create_backup};
use crate::config_writer::{CliAppId, FileDiffPreview, codex};
use crate::db::{BackupRecord, CliManagerDb, McpServerRow};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpServerSpec {
    /// `"stdio"` | `"http"` | `"sse"`
    #[serde(rename = "type", default = "default_stdio")]
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_sec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_timeout_sec: Option<u64>,
}

fn default_stdio() -> String {
    "stdio".to_owned()
}

impl Default for McpServerSpec {
    fn default() -> Self {
        Self {
            transport: default_stdio(),
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            url: None,
            headers: BTreeMap::new(),
            bearer_token_env_var: None,
            startup_timeout_sec: None,
            tool_timeout_sec: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerItem {
    pub id: String,
    pub name: String,
    pub spec: McpServerSpec,
    pub enabled_claude: bool,
    pub enabled_codex: bool,
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertMcpInput {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub spec: McpServerSpec,
    #[serde(default)]
    pub enabled_claude: bool,
    #[serde(default)]
    pub enabled_codex: bool,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpImportSummary {
    pub imported: usize,
    pub updated: usize,
    pub from_claude: usize,
    pub from_codex: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpSyncResult {
    pub backups: Vec<BackupRecord>,
    pub files: Vec<FileDiffPreview>,
}

pub fn claude_mcp_path(home: &Path) -> PathBuf {
    home.join(".claude.json")
}

pub fn validate_mcp_input(input: &UpsertMcpInput) -> anyhow::Result<(String, String, McpServerSpec)> {
    let id = input.id.trim().to_owned();
    if id.is_empty() {
        anyhow::bail!("MCP Server ID 不能为空");
    }
    if id.contains("..")
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@' | '/' | ':'))
    {
        anyhow::bail!("MCP Server ID 仅支持字母、数字及 - _ . @ / : 字符");
    }

    let name = if input.name.trim().is_empty() {
        id.clone()
    } else {
        input.name.trim().to_owned()
    };

    let mut spec = input.spec.clone();
    spec.transport = spec.transport.trim().to_ascii_lowercase();
    if spec.transport.is_empty() {
        spec.transport = if spec.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
            "http".to_owned()
        } else {
            "stdio".to_owned()
        };
    }

    match spec.transport.as_str() {
        "stdio" => {
            let cmd = spec.command.as_deref().unwrap_or("").trim().to_owned();
            if cmd.is_empty() {
                anyhow::bail!("stdio 类型的 MCP 必须填写 command（启动命令）");
            }
            spec.command = Some(cmd);
            spec.args.retain(|a| !a.is_empty());
            spec.cwd = spec
                .cwd
                .take()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            spec.url = None;
            spec.headers.clear();
            spec.bearer_token_env_var = None;
        }
        "http" | "sse" => {
            let url = spec.url.as_deref().unwrap_or("").trim().to_owned();
            if url.is_empty() {
                anyhow::bail!("{} 类型的 MCP 必须填写 url", spec.transport);
            }
            spec.url = Some(url);
            spec.bearer_token_env_var = spec
                .bearer_token_env_var
                .take()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            spec.command = None;
            spec.args.clear();
            spec.env.clear();
            spec.cwd = None;
        }
        other => anyhow::bail!("不支持的 MCP 传输类型 `{other}`，仅支持 stdio / http / sse"),
    }

    Ok((id, name, spec))
}

pub fn row_to_item(row: McpServerRow) -> anyhow::Result<McpServerItem> {
    let spec: McpServerSpec = serde_json::from_str(&row.spec_json)
        .with_context(|| format!("invalid spec_json for mcp server `{}`", row.id))?;
    Ok(McpServerItem {
        id: row.id,
        name: row.name,
        spec,
        enabled_claude: row.enabled_claude,
        enabled_codex: row.enabled_codex,
        description: row.description,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

pub async fn list_items(db: &CliManagerDb) -> anyhow::Result<Vec<McpServerItem>> {
    let rows = db.list_mcp_servers().await?;
    rows.into_iter().map(row_to_item).collect()
}

pub async fn upsert_item(db: &CliManagerDb, input: UpsertMcpInput) -> anyhow::Result<McpServerItem> {
    let (id, name, spec) = validate_mcp_input(&input)?;
    let now = Utc::now().to_rfc3339();
    let existing = db.get_mcp_server(&id).await?;
    let created_at = existing
        .as_ref()
        .map(|r| r.created_at.clone())
        .unwrap_or_else(|| now.clone());

    let row = McpServerRow {
        id: id.clone(),
        name,
        spec_json: serde_json::to_string(&spec)?,
        enabled_claude: input.enabled_claude,
        enabled_codex: input.enabled_codex,
        description: input
            .description
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty()),
        created_at,
        updated_at: now,
    };
    db.upsert_mcp_server(&row).await?;
    row_to_item(row)
}

// -----------------------------------------------------------------------------
// Claude Code (`~/.claude.json`) 读写与转换
// -----------------------------------------------------------------------------

fn spec_to_claude_json(spec: &McpServerSpec) -> JsonValue {
    let mut obj = Map::new();
    match spec.transport.as_str() {
        "http" | "sse" => {
            obj.insert("type".to_owned(), JsonValue::String(spec.transport.clone()));
            if let Some(url) = &spec.url {
                obj.insert("url".to_owned(), JsonValue::String(url.clone()));
            }
            if !spec.headers.is_empty() {
                let mut h = Map::new();
                for (k, v) in &spec.headers {
                    h.insert(k.clone(), JsonValue::String(v.clone()));
                }
                obj.insert("headers".to_owned(), JsonValue::Object(h));
            }
        }
        _ => {
            obj.insert("type".to_owned(), JsonValue::String("stdio".to_owned()));
            if let Some(cmd) = &spec.command {
                obj.insert("command".to_owned(), JsonValue::String(cmd.clone()));
            }
            if !spec.args.is_empty() {
                obj.insert(
                    "args".to_owned(),
                    JsonValue::Array(
                        spec.args
                            .iter()
                            .map(|a| JsonValue::String(a.clone()))
                            .collect(),
                    ),
                );
            }
            if !spec.env.is_empty() {
                let mut env = Map::new();
                for (k, v) in &spec.env {
                    env.insert(k.clone(), JsonValue::String(v.clone()));
                }
                obj.insert("env".to_owned(), JsonValue::Object(env));
            }
            if let Some(cwd) = &spec.cwd {
                obj.insert("cwd".to_owned(), JsonValue::String(cwd.clone()));
            }
        }
    }
    JsonValue::Object(obj)
}

fn claude_json_to_spec(val: &JsonValue) -> Option<McpServerSpec> {
    let obj = val.as_object()?;
    let url = obj
        .get("url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let command = obj
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let raw_type = obj
        .get("type")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase());

    let transport = match raw_type.as_deref() {
        Some("http") => "http".to_owned(),
        Some("sse") => "sse".to_owned(),
        Some("stdio") => "stdio".to_owned(),
        _ if url.is_some() => "http".to_owned(),
        _ => "stdio".to_owned(),
    };

    if transport == "stdio" && command.is_none() {
        return None;
    }
    if (transport == "http" || transport == "sse") && url.is_none() {
        return None;
    }

    let args = obj
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut env = BTreeMap::new();
    if let Some(map) = obj.get("env").and_then(|v| v.as_object()) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                env.insert(k.clone(), s.to_owned());
            }
        }
    }

    let mut headers = BTreeMap::new();
    if let Some(map) = obj.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                headers.insert(k.clone(), s.to_owned());
            }
        }
    }

    let cwd = obj
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    Some(McpServerSpec {
        transport,
        command,
        args,
        env,
        cwd,
        url,
        headers,
        bearer_token_env_var: None,
        startup_timeout_sec: None,
        tool_timeout_sec: None,
    })
}

fn read_claude_json(path: &Path) -> anyhow::Result<(bool, String, Map<String, JsonValue>)> {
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

// -----------------------------------------------------------------------------
// Codex (`~/.codex/config.toml`) 读写与转换
// -----------------------------------------------------------------------------

fn spec_to_codex_toml(spec: &McpServerSpec) -> toml::Table {
    let mut t = toml::Table::new();
    match spec.transport.as_str() {
        "http" | "sse" => {
            if let Some(url) = &spec.url {
                t.insert("url".to_owned(), toml::Value::String(url.clone()));
            }
            if !spec.headers.is_empty() {
                let mut h = toml::Table::new();
                for (k, v) in &spec.headers {
                    h.insert(k.clone(), toml::Value::String(v.clone()));
                }
                t.insert("http_headers".to_owned(), toml::Value::Table(h));
            }
            if let Some(bearer) = &spec.bearer_token_env_var {
                t.insert(
                    "bearer_token_env_var".to_owned(),
                    toml::Value::String(bearer.clone()),
                );
            }
        }
        _ => {
            if let Some(cmd) = &spec.command {
                t.insert("command".to_owned(), toml::Value::String(cmd.clone()));
            }
            if !spec.args.is_empty() {
                t.insert(
                    "args".to_owned(),
                    toml::Value::Array(
                        spec.args
                            .iter()
                            .map(|a| toml::Value::String(a.clone()))
                            .collect(),
                    ),
                );
            }
            if !spec.env.is_empty() {
                let mut env = toml::Table::new();
                for (k, v) in &spec.env {
                    env.insert(k.clone(), toml::Value::String(v.clone()));
                }
                t.insert("env".to_owned(), toml::Value::Table(env));
            }
            if let Some(cwd) = &spec.cwd {
                t.insert("cwd".to_owned(), toml::Value::String(cwd.clone()));
            }
        }
    }
    if let Some(sec) = spec.startup_timeout_sec {
        t.insert(
            "startup_timeout_sec".to_owned(),
            toml::Value::Integer(sec as i64),
        );
    }
    if let Some(sec) = spec.tool_timeout_sec {
        t.insert(
            "tool_timeout_sec".to_owned(),
            toml::Value::Integer(sec as i64),
        );
    }
    t
}

fn codex_toml_to_spec(val: &toml::Value) -> Option<McpServerSpec> {
    let t = val.as_table()?;
    let url = t
        .get("url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let command = t
        .get("command")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let transport = if url.is_some() {
        t.get("type")
            .and_then(|v| v.as_str())
            .filter(|s| matches!(*s, "http" | "sse"))
            .unwrap_or("http")
            .to_owned()
    } else if command.is_some() {
        "stdio".to_owned()
    } else {
        return None;
    };

    let args = t
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut env = BTreeMap::new();
    if let Some(map) = t.get("env").and_then(|v| v.as_table()) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                env.insert(k.clone(), s.to_owned());
            }
        }
    }

    let mut headers = BTreeMap::new();
    for key in ["http_headers", "headers"] {
        if let Some(map) = t.get(key).and_then(|v| v.as_table()) {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    headers.insert(k.clone(), s.to_owned());
                }
            }
        }
    }

    let cwd = t
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let bearer_token_env_var = t
        .get("bearer_token_env_var")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let startup_timeout_sec = t
        .get("startup_timeout_sec")
        .and_then(|v| v.as_integer())
        .and_then(|n| u64::try_from(n).ok());
    let tool_timeout_sec = t
        .get("tool_timeout_sec")
        .and_then(|v| v.as_integer())
        .and_then(|n| u64::try_from(n).ok());

    Some(McpServerSpec {
        transport,
        command,
        args,
        env,
        cwd,
        url,
        headers,
        bearer_token_env_var,
        startup_timeout_sec,
        tool_timeout_sec,
    })
}

fn read_codex_toml(path: &Path) -> anyhow::Result<(bool, String, toml::Table)> {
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

// -----------------------------------------------------------------------------
// 导入、预览与同步
// -----------------------------------------------------------------------------

pub async fn import_from_disk(db: &CliManagerDb, home: &Path) -> anyhow::Result<McpImportSummary> {
    let mut from_claude = 0_usize;
    let mut from_codex = 0_usize;

    // 合并表：id -> (spec, enabled_claude, enabled_codex)
    let mut discovered: BTreeMap<String, (McpServerSpec, bool, bool)> = BTreeMap::new();

    let claude_path = claude_mcp_path(home);
    if claude_path.exists() {
        let (_, _, root) = read_claude_json(&claude_path)?;
        if let Some(servers) = root.get("mcpServers").and_then(|v| v.as_object()) {
            for (id, val) in servers {
                if let Some(spec) = claude_json_to_spec(val) {
                    from_claude += 1;
                    discovered.insert(id.clone(), (spec, true, false));
                }
            }
        }
    }

    let codex_path = codex::config_toml_path(home);
    if codex_path.exists() {
        let (_, _, table) = read_codex_toml(&codex_path)?;
        if let Some(servers) = table.get("mcp_servers").and_then(|v| v.as_table()) {
            for (id, val) in servers {
                if let Some(spec) = codex_toml_to_spec(val) {
                    from_codex += 1;
                    discovered
                        .entry(id.clone())
                        .and_modify(|entry| {
                            entry.2 = true;
                            if entry.0.startup_timeout_sec.is_none() {
                                entry.0.startup_timeout_sec = spec.startup_timeout_sec;
                            }
                            if entry.0.tool_timeout_sec.is_none() {
                                entry.0.tool_timeout_sec = spec.tool_timeout_sec;
                            }
                            if entry.0.bearer_token_env_var.is_none() {
                                entry.0.bearer_token_env_var = spec.bearer_token_env_var.clone();
                            }
                        })
                        .or_insert((spec, false, true));
                }
            }
        }
    }

    let now = Utc::now().to_rfc3339();
    let mut imported = 0_usize;
    let mut updated = 0_usize;

    for (id, (spec, en_claude, en_codex)) in discovered {
        if let Some(mut existing) = db.get_mcp_server(&id).await? {
            let new_claude = existing.enabled_claude || en_claude;
            let new_codex = existing.enabled_codex || en_codex;
            if new_claude != existing.enabled_claude || new_codex != existing.enabled_codex {
                existing.enabled_claude = new_claude;
                existing.enabled_codex = new_codex;
                existing.updated_at = now.clone();
                db.upsert_mcp_server(&existing).await?;
                updated += 1;
            }
        } else {
            let row = McpServerRow {
                id: id.clone(),
                name: id,
                spec_json: serde_json::to_string(&spec)?,
                enabled_claude: en_claude,
                enabled_codex: en_codex,
                description: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            };
            db.upsert_mcp_server(&row).await?;
            imported += 1;
        }
    }

    Ok(McpImportSummary {
        imported,
        updated,
        from_claude,
        from_codex,
    })
}

pub fn render_sync(home: &Path, items: &[McpServerItem]) -> anyhow::Result<Vec<FileDiffPreview>> {
    // 1. Claude Code (~/.claude.json)
    let claude_path = claude_mcp_path(home);
    let (claude_existed, claude_before, mut claude_root) = read_claude_json(&claude_path)?;
    let mut claude_servers = Map::new();
    for item in items.iter().filter(|i| i.enabled_claude) {
        claude_servers.insert(item.id.clone(), spec_to_claude_json(&item.spec));
    }
    let claude_after = if claude_servers.is_empty() && !claude_root.contains_key("mcpServers") {
        claude_before.clone()
    } else {
        claude_root.insert("mcpServers".to_owned(), JsonValue::Object(claude_servers));
        format!("{}\n", serde_json::to_string_pretty(&claude_root)?)
    };

    // 2. Codex (~/.codex/config.toml)
    let codex_path = codex::config_toml_path(home);
    let (codex_existed, codex_before, mut codex_root) = read_codex_toml(&codex_path)?;
    let mut codex_servers = toml::Table::new();
    for item in items.iter().filter(|i| i.enabled_codex) {
        codex_servers.insert(
            item.id.clone(),
            toml::Value::Table(spec_to_codex_toml(&item.spec)),
        );
    }
    if codex_servers.is_empty() {
        codex_root.remove("mcp_servers");
    } else {
        codex_root.insert("mcp_servers".to_owned(), toml::Value::Table(codex_servers));
    }
    let codex_after = toml::to_string_pretty(&codex_root)?;

    Ok(vec![
        FileDiffPreview {
            path: claude_path.to_string_lossy().into_owned(),
            existed: claude_existed,
            before: claude_before,
            after: claude_after,
        },
        FileDiffPreview {
            path: codex_path.to_string_lossy().into_owned(),
            existed: codex_existed,
            before: codex_before,
            after: codex_after,
        },
    ])
}

pub async fn sync_to_disk(
    db: &CliManagerDb,
    backup_root: &Path,
    home: &Path,
) -> anyhow::Result<McpSyncResult> {
    let items = list_items(db).await?;
    let diffs = render_sync(home, &items)?;

    let claude_path = claude_mcp_path(home);
    let codex_path = codex::config_toml_path(home);

    let mut backups = Vec::new();
    if diffs[0].before != diffs[0].after {
        let b = create_backup(
            db,
            backup_root,
            CliAppId::ClaudeCode.as_str(),
            "mcp_sync",
            std::slice::from_ref(&claude_path),
        )
        .await?;
        backups.push(b);
        atomic_write_string(&claude_path, &diffs[0].after)?;
    }

    if diffs[1].before != diffs[1].after {
        let b = create_backup(
            db,
            backup_root,
            CliAppId::Codex.as_str(),
            "mcp_sync",
            std::slice::from_ref(&codex_path),
        )
        .await?;
        backups.push(b);
        atomic_write_string(&codex_path, &diffs[1].after)?;
    }

    Ok(McpSyncResult {
        backups,
        files: diffs,
    })
}
