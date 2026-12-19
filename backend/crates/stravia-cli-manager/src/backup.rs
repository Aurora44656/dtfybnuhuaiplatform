//! 原子文件写入与自动轮转备份/回滚引擎。

use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::{BackupRecord, CliManagerDb};

const MAX_BACKUPS_PER_APP: usize = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackedUpFile {
    pub original_path: String,
    pub backup_filename: String,
    pub existed: bool,
}

/// 原子写入文本文件：先写同目录 `.tmp`，再 rename 覆盖目标文件。
pub fn atomic_write_string(path: &Path, content: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("config");
    let tmp_name = format!(".{file_name}.{}.tmp", Uuid::new_v4().simple());
    let tmp_path = path.with_file_name(tmp_name);

    std::fs::write(&tmp_path, content.as_bytes())
        .with_context(|| format!("failed to write temp file {}", tmp_path.display()))?;

    // Windows 上 rename 覆盖已存在文件可能报错，先尝试 rename，失败时兜底 remove + rename。
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        if path.exists() {
            let _ = std::fs::remove_file(path);
            if let Err(err2) = std::fs::rename(&tmp_path, path) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(err2).with_context(|| {
                    format!("failed to replace target file {}", path.display())
                });
            }
        } else {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!("failed to rename temp file to {}", path.display())
            });
        }
    }
    Ok(())
}

/// 兼容便携版整包迁移：若数据库中记录的旧绝对路径已不存在，自动按当前 `backup_root/<app>/<snapshot>` 解析。
fn resolve_backup_dir(backup_root: &Path, record: &BackupRecord) -> PathBuf {
    let recorded = PathBuf::from(&record.backup_dir);
    if recorded.is_dir() {
        return recorded;
    }
    if let Some(folder) = recorded
        .file_name()
        .or_else(|| {
            record
                .backup_dir
                .rsplit(['/', '\\'])
                .find(|s| !s.is_empty())
                .map(std::ffi::OsStr::new)
        })
    {
        let relocated = backup_root.join(&record.app).join(folder);
        if relocated.is_dir() {
            return relocated;
        }
    }
    recorded
}

/// 写入前对目标文件组创建快照并记录到 `cli_manager.db`，超限时自动清理旧备份。
pub async fn create_backup(
    db: &CliManagerDb,
    backup_root: &Path,
    app: &str,
    reason: &str,
    target_paths: &[PathBuf],
) -> anyhow::Result<BackupRecord> {
    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let ts = now.format("%Y%m%dT%H%M%SZ").to_string();
    let short_id = &id[..8];
    let snapshot_dir = backup_root.join(app).join(format!("{ts}_{short_id}"));
    tokio::fs::create_dir_all(&snapshot_dir).await?;

    let mut entries = Vec::with_capacity(target_paths.len());
    for (idx, path) in target_paths.iter().enumerate() {
        let base_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file");
        let backup_filename = format!("{idx}_{base_name}");
        let existed = path.exists();
        if existed {
            let content = std::fs::read(path)
                .with_context(|| format!("failed to read {} for backup", path.display()))?;
            std::fs::write(snapshot_dir.join(&backup_filename), content)?;
        }
        entries.push(BackedUpFile {
            original_path: path.to_string_lossy().into_owned(),
            backup_filename,
            existed,
        });
    }

    let record = BackupRecord {
        id,
        app: app.to_owned(),
        reason: reason.to_owned(),
        files_json: serde_json::to_string(&entries)?,
        backup_dir: snapshot_dir.to_string_lossy().into_owned(),
        created_at: now.to_rfc3339(),
    };
    db.insert_backup(&record).await?;

    // 按应用轮转，仅保留最近 MAX_BACKUPS_PER_APP 份
    let existing = db.list_backups(Some(app), 100).await?;
    if existing.len() > MAX_BACKUPS_PER_APP {
        for old in &existing[MAX_BACKUPS_PER_APP..] {
            let old_dir = resolve_backup_dir(backup_root, old);
            let _ = std::fs::remove_dir_all(&old_dir);
            let _ = db.delete_backup(&old.id).await;
        }
    }

    Ok(record)
}

/// 一键恢复指定备份快照（恢复前会先为当前状态留一份 `pre_restore` 快照，防止误操作）。
pub async fn restore_backup(
    db: &CliManagerDb,
    backup_root: &Path,
    backup_id: &str,
) -> anyhow::Result<Vec<String>> {
    let record = db
        .get_backup(backup_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("backup `{backup_id}` not found"))?;
    let files: Vec<BackedUpFile> = serde_json::from_str(&record.files_json)?;
    let target_paths: Vec<PathBuf> = files.iter().map(|f| PathBuf::from(&f.original_path)).collect();

    // 先把待恢复快照内容全部读入内存，避免 pre_restore 轮转清理最旧快照时误删当前正在恢复的目录
    let dir = resolve_backup_dir(backup_root, &record);
    let mut staged: Vec<(BackedUpFile, Option<String>)> = Vec::with_capacity(files.len());
    for entry in files {
        let content = if entry.existed {
            let src = dir.join(&entry.backup_filename);
            Some(
                std::fs::read_to_string(&src)
                    .with_context(|| format!("missing backup file {}", src.display()))?,
            )
        } else {
            None
        };
        staged.push((entry, content));
    }

    // 恢复前留一份安全快照
    let _ = create_backup(db, backup_root, &record.app, "pre_restore", &target_paths).await;

    let mut restored = Vec::new();
    for (entry, content) in staged {
        let target = PathBuf::from(&entry.original_path);
        if let Some(body) = content {
            atomic_write_string(&target, &body)?;
            restored.push(format!("restored {}", entry.original_path));
        } else if target.exists() {
            let _ = std::fs::remove_file(&target);
            restored.push(format!("removed {} (did not exist before backup)", entry.original_path));
        }
    }
    Ok(restored)
}
