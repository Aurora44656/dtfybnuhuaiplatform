//! 全局 Prompts 提示词管理引擎（Claude Code `~/.claude/CLAUDE.md` + Codex `~/.codex/AGENTS.md`）。
//! 支持多套预设切换、自动防丢回填保护（切走前自动收录未保存的本机手写内容）与原子写入备份。

use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::backup::{atomic_write_string, create_backup};
use crate::config_writer::CliAppId;
use crate::db::{BackupRecord, CliManagerDb, PromptRow};

#[derive(Debug, Clone, Serialize)]
pub struct LivePromptStatus {
    pub app: CliAppId,
    pub path: String,
    pub exists: bool,
    pub content: String,
    pub active_prompt_id: Option<String>,
    pub in_sync: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertPromptInput {
    pub id: Option<String>,
    pub app: CliAppId,
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActivatePromptResult {
    pub prompt: PromptRow,
    pub backfilled_prompt: Option<PromptRow>,
    pub backup: BackupRecord,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeactivatePromptResult {
    pub app: CliAppId,
    pub backfilled_prompt: Option<PromptRow>,
    pub backup: BackupRecord,
    pub path: String,
}

pub fn prompt_file_path(home: &Path, app: CliAppId) -> PathBuf {
    match app {
        CliAppId::ClaudeCode => home.join(".claude").join("CLAUDE.md"),
        CliAppId::Codex => home.join(".codex").join("AGENTS.md"),
    }
}

fn read_live_file(path: &Path) -> anyhow::Result<(bool, String)> {
    if !path.exists() {
        return Ok((false, String::new()));
    }
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    Ok((true, content))
}

pub async fn inspect_live(
    db: &CliManagerDb,
    home: &Path,
    app: CliAppId,
) -> anyhow::Result<LivePromptStatus> {
    let path = prompt_file_path(home, app);
    let (exists, content) = read_live_file(&path)?;
    let prompts = db.list_prompts(Some(app.as_str())).await?;
    let active = prompts.iter().find(|p| p.is_active);
    let in_sync = match active {
        Some(p) => exists && p.content.trim() == content.trim(),
        None => !exists || content.trim().is_empty(),
    };
    Ok(LivePromptStatus {
        app,
        path: path.to_string_lossy().into_owned(),
        exists,
        content,
        active_prompt_id: active.map(|p| p.id.clone()),
        in_sync,
    })
}

pub async fn upsert_prompt(
    db: &CliManagerDb,
    input: UpsertPromptInput,
) -> anyhow::Result<PromptRow> {
    let name = input.name.trim().to_owned();
    if name.is_empty() {
        anyhow::bail!("提示词名称不能为空");
    }
    let now = Utc::now().to_rfc3339();
    let id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let existing = db.get_prompt(&id).await?;
    let (is_active, created_at) = match existing {
        Some(row) => (
            row.is_active && row.app == input.app.as_str(),
            row.created_at,
        ),
        None => (false, now.clone()),
    };

    let row = PromptRow {
        id,
        app: input.app.as_str().to_owned(),
        name,
        content: input.content,
        is_active,
        created_at,
        updated_at: now,
    };
    db.upsert_prompt(&row).await?;
    Ok(row)
}

/// 防丢回填保护：若本机已有非空提示词文件且内容未收录在已有预设中，自动保存为一条备份预设。
async fn backfill_if_needed(
    db: &CliManagerDb,
    home: &Path,
    app: CliAppId,
) -> anyhow::Result<Option<PromptRow>> {
    let path = prompt_file_path(home, app);
    let (exists, live_content) = read_live_file(&path)?;
    if !exists || live_content.trim().is_empty() {
        return Ok(None);
    }

    let existing = db.list_prompts(Some(app.as_str())).await?;
    if existing
        .iter()
        .any(|p| p.content.trim() == live_content.trim())
    {
        return Ok(None);
    }

    let now = Utc::now();
    let row = PromptRow {
        id: Uuid::new_v4().to_string(),
        app: app.as_str().to_owned(),
        name: format!("本机原有提示词（自动回填 {}）", now.format("%m-%d %H:%M")),
        content: live_content,
        is_active: false,
        created_at: now.to_rfc3339(),
        updated_at: now.to_rfc3339(),
    };
    db.upsert_prompt(&row).await?;
    Ok(Some(row))
}

pub async fn activate_prompt(
    db: &CliManagerDb,
    backup_root: &Path,
    home: &Path,
    id: &str,
) -> anyhow::Result<ActivatePromptResult> {
    let mut prompt = db
        .get_prompt(id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("未找到 ID 为 `{id}` 的提示词预设"))?;
    let app = CliAppId::parse(&prompt.app)
        .ok_or_else(|| anyhow::anyhow!("不支持的应用类型 `{}`", prompt.app))?;

    let backfilled_prompt = backfill_if_needed(db, home, app).await?;
    let path = prompt_file_path(home, app);
    let backup = create_backup(
        db,
        backup_root,
        app.as_str(),
        "prompt_activate",
        std::slice::from_ref(&path),
    )
    .await?;

    atomic_write_string(&path, &prompt.content)?;
    db.set_active_prompt(app.as_str(), Some(&prompt.id)).await?;
    prompt.is_active = true;

    Ok(ActivatePromptResult {
        prompt,
        backfilled_prompt,
        backup,
        path: path.to_string_lossy().into_owned(),
    })
}

pub async fn deactivate_prompt(
    db: &CliManagerDb,
    backup_root: &Path,
    home: &Path,
    app: CliAppId,
    clear_file: bool,
) -> anyhow::Result<DeactivatePromptResult> {
    let backfilled_prompt = backfill_if_needed(db, home, app).await?;
    let path = prompt_file_path(home, app);
    let backup = create_backup(
        db,
        backup_root,
        app.as_str(),
        "prompt_deactivate",
        std::slice::from_ref(&path),
    )
    .await?;

    if clear_file && path.exists() {
        std::fs::remove_file(&path)
            .with_context(|| format!("failed to remove {}", path.display()))?;
    }
    db.set_active_prompt(app.as_str(), None).await?;

    Ok(DeactivatePromptResult {
        app,
        backfilled_prompt,
        backup,
        path: path.to_string_lossy().into_owned(),
    })
}

pub async fn import_live_prompt(
    db: &CliManagerDb,
    home: &Path,
    app: CliAppId,
    custom_name: Option<String>,
) -> anyhow::Result<PromptRow> {
    let path = prompt_file_path(home, app);
    let (exists, content) = read_live_file(&path)?;
    if !exists || content.trim().is_empty() {
        anyhow::bail!("本机 {} 不存在或内容为空，无法导入", path.display());
    }

    let now = Utc::now();
    let name = custom_name
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("本机导入 ({})", now.format("%Y-%m-%d %H:%M")));

    let row = PromptRow {
        id: Uuid::new_v4().to_string(),
        app: app.as_str().to_owned(),
        name,
        content,
        is_active: true,
        created_at: now.to_rfc3339(),
        updated_at: now.to_rfc3339(),
    };
    db.upsert_prompt(&row).await?;
    db.set_active_prompt(app.as_str(), Some(&row.id)).await?;
    Ok(row)
}
