//! 跨 CLI Skills 技能库与分发引擎（阶段 3）。
//!
//! 架构（借鉴 CC Switch SSOT 模式）：
//! - 统一中央仓库：`<stravia_data_dir>/cli_skills/<skill_id>/`（含 `SKILL.md` 与附属脚本/资料）
//! - Claude Code 分发目录：`~/.claude/skills/<skill_id>`
//! - Codex 分发目录：`~/.codex/skills/<skill_id>`
//! - 跨平台同步策略：优先创建目录符号链接（Unix `symlink` / Windows `symlink_dir`），
//!   若 Windows 无开发者模式权限创建软链失败，自动静默回退为完整目录复制（`copy`），确保开箱可用。

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use base64::Engine as _;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::config_writer::CliAppId;
use crate::db::{CliManagerDb, SkillRow};

/// 单次 ZIP 导入允许的最大字节数（20 MiB）。
const MAX_ZIP_BYTES: usize = 20 * 1024 * 1024;
/// 单个 ZIP 内允许的最大解压文件数，防 Zip Bomb。
const MAX_ZIP_ENTRIES: usize = 1024;
/// 单个 ZIP 允许的最大总解压字节数（50 MiB）。
const MAX_ZIP_UNCOMPRESSED: u64 = 50 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMethod {
    Symlink,
    Copy,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillLiveAppStatus {
    pub target_path: String,
    pub installed: bool,
    pub method: SyncMethod,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillView {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub source_type: String,
    pub source_uri: Option<String>,
    pub local_dir: String,
    pub enabled_claude: bool,
    pub enabled_codex: bool,
    pub file_count: usize,
    pub has_skill_md: bool,
    pub claude_status: SkillLiveAppStatus,
    pub codex_status: SkillLiveAppStatus,
    pub installed_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillDetailView {
    #[serde(flatten)]
    pub summary: SkillView,
    pub skill_md_content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillScanResult {
    pub imported: usize,
    pub updated: usize,
    pub skipped: usize,
    pub skills: Vec<SkillView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSyncSummary {
    pub claude_synced: usize,
    pub codex_synced: usize,
    pub removed: usize,
    pub skills: Vec<SkillView>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InlineSkillInput {
    pub id: String,
    pub name: Option<String>,
    pub skill_md_content: String,
    #[serde(default)]
    pub enabled_claude: bool,
    #[serde(default)]
    pub enabled_codex: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ZipInstallInput {
    /// 可选自定义 Skill ID；留空时自动从目录名 / SKILL.md 推导。
    pub id: Option<String>,
    pub filename: Option<String>,
    pub zip_base64: String,
    #[serde(default = "default_true")]
    pub enabled_claude: bool,
    #[serde(default = "default_true")]
    pub enabled_codex: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GithubInstallInput {
    /// 支持 `owner/repo` 或 `https://github.com/owner/repo[/tree/branch/subdir]`。
    pub repo_url: String,
    pub branch: Option<String>,
    pub subdir: Option<String>,
    pub id: Option<String>,
    #[serde(default = "default_true")]
    pub enabled_claude: bool,
    #[serde(default = "default_true")]
    pub enabled_codex: bool,
}

fn default_true() -> bool {
    true
}

pub fn app_skills_dir(home: &Path, app: CliAppId) -> PathBuf {
    match app {
        CliAppId::ClaudeCode => home.join(".claude").join("skills"),
        CliAppId::Codex => home.join(".codex").join("skills"),
    }
}

/// 规范化并校验 Skill ID（只允许字母、数字、`-`、`_`，防路径穿越）。
pub fn normalize_skill_id(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Skill ID 不能为空");
    }
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if ch == ' ' || ch == '.' || ch == '/' || ch == '\\' {
            if !out.ends_with('-') {
                out.push('-');
            }
        }
    }
    let out = out.trim_matches('-').to_owned();
    if out.is_empty() || out.len() > 64 {
        bail!("Skill ID 仅支持 1-64 位字母、数字、连字符或下划线");
    }
    Ok(out)
}

#[derive(Debug, Default)]
struct SkillFrontmatter {
    name: Option<String>,
    description: Option<String>,
}

fn parse_skill_frontmatter(content: &str) -> SkillFrontmatter {
    let mut fm = SkillFrontmatter::default();
    let trimmed = content.trim_start_matches('\u{feff}');
    let mut lines = trimmed.lines();
    if lines.next().map(str::trim) != Some("---") {
        return fm;
    }
    for line in lines {
        let t = line.trim();
        if t == "---" {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'').trim();
            if val.is_empty() {
                continue;
            }
            if key.eq_ignore_ascii_case("name") && fm.name.is_none() {
                fm.name = Some(val.to_owned());
            } else if key.eq_ignore_ascii_case("description") && fm.description.is_none() {
                fm.description = Some(val.to_owned());
            }
        }
    }
    fm
}

fn read_skill_metadata(dir: &Path) -> (Option<String>, Option<String>, bool, usize) {
    let skill_md = dir.join("SKILL.md");
    let (name, desc, has_md) = match std::fs::read_to_string(&skill_md) {
        Ok(content) => {
            let fm = parse_skill_frontmatter(&content);
            (fm.name, fm.description, true)
        }
        Err(_) => (None, None, false),
    };
    let count = count_files_recursive(dir);
    (name, desc, has_md, count)
}

fn count_files_recursive(dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for entry in rd.flatten() {
        let path = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.is_dir() {
                count += count_files_recursive(&path);
            } else {
                count += 1;
            }
        }
    }
    count
}

fn remove_path_any(path: &Path) -> anyhow::Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("failed to stat {}", path.display())),
    };
    if meta.file_type().is_symlink() {
        // Windows 目录软链需用 remove_dir，Unix 软链用 remove_file
        if std::fs::remove_file(path).is_err() {
            std::fs::remove_dir(path)
                .with_context(|| format!("failed to remove symlink {}", path.display()))?;
        }
    } else if meta.is_dir() {
        std::fs::remove_dir_all(path)
            .with_context(|| format!("failed to remove directory {}", path.display()))?;
    } else {
        std::fs::remove_file(path)
            .with_context(|| format!("failed to remove file {}", path.display()))?;
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dst)
        .with_context(|| format!("failed to create dir {}", dst.display()))?;
    for entry in std::fs::read_dir(src)
        .with_context(|| format!("failed to read dir {}", src.display()))?
    {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" || name == ".DS_Store" || name == "__MACOSX" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = std::fs::symlink_metadata(&src_path)
            .with_context(|| format!("failed to stat {}", src_path.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        } else if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if meta.is_file() {
            std::fs::copy(&src_path, &dst_path).with_context(|| {
                format!(
                    "failed to copy {} -> {}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
        }
    }
    Ok(())
}

/// 将 SSOT 目录同步到目标 CLI skills 目录：优先软链，Windows 无权限时自动回退复制。
pub fn sync_skill_dir(src_dir: &Path, dst_dir: &Path) -> anyhow::Result<SyncMethod> {
    if !src_dir.is_dir() {
        bail!("Skill 源目录不存在：{}", src_dir.display());
    }
    if let Some(parent) = dst_dir.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    remove_path_any(dst_dir)?;

    #[cfg(unix)]
    let symlink_res = std::os::unix::fs::symlink(src_dir, dst_dir);
    #[cfg(windows)]
    let symlink_res = std::os::windows::fs::symlink_dir(src_dir, dst_dir);

    match symlink_res {
        Ok(()) => Ok(SyncMethod::Symlink),
        Err(err) => {
            tracing::debug!(
                src = %src_dir.display(),
                dst = %dst_dir.display(),
                error = %err,
                "symlink failed, falling back to recursive copy"
            );
            copy_dir_recursive(src_dir, dst_dir)?;
            Ok(SyncMethod::Copy)
        }
    }
}

pub fn inspect_target_status(home: &Path, app: CliAppId, skill_id: &str) -> SkillLiveAppStatus {
    let target = app_skills_dir(home, app).join(skill_id);
    let (installed, method) = match std::fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_symlink() => (target.exists(), SyncMethod::Symlink),
        Ok(meta) if meta.is_dir() => (true, SyncMethod::Copy),
        _ => (false, SyncMethod::Missing),
    };
    SkillLiveAppStatus {
        target_path: target.display().to_string(),
        installed,
        method,
    }
}

/// 兼容便携版整包迁移：若旧绝对路径 `row.local_dir` 不存在，自动回退到当前 `skills_root/<id>`。
fn resolve_local_dir(skills_root: &Path, row: &SkillRow) -> PathBuf {
    let recorded = PathBuf::from(&row.local_dir);
    if recorded.is_dir() {
        return recorded;
    }
    let relocated = skills_root.join(&row.id);
    if relocated.is_dir() {
        return relocated;
    }
    recorded
}

fn build_skill_view(skills_root: &Path, home: &Path, row: &SkillRow) -> SkillView {
    let local_dir = resolve_local_dir(skills_root, row);
    let (_fm_name, description, has_skill_md, file_count) = read_skill_metadata(&local_dir);
    SkillView {
        id: row.id.clone(),
        name: row.name.clone(),
        description,
        source_type: row.source_type.clone(),
        source_uri: row.source_uri.clone(),
        local_dir: local_dir.display().to_string(),
        enabled_claude: row.enabled_claude,
        enabled_codex: row.enabled_codex,
        file_count,
        has_skill_md,
        claude_status: inspect_target_status(home, CliAppId::ClaudeCode, &row.id),
        codex_status: inspect_target_status(home, CliAppId::Codex, &row.id),
        installed_at: row.installed_at.clone(),
        updated_at: row.updated_at.clone(),
    }
}

pub async fn list_skills_view(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
) -> anyhow::Result<Vec<SkillView>> {
    let rows = db.list_skills().await?;
    Ok(rows
        .iter()
        .map(|r| build_skill_view(skills_root, home, r))
        .collect())
}

pub async fn get_skill_detail(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
    id: &str,
) -> anyhow::Result<Option<SkillDetailView>> {
    let Some(row) = db.get_skill(id).await? else {
        return Ok(None);
    };
    let local_dir = resolve_local_dir(skills_root, &row);
    let summary = build_skill_view(skills_root, home, &row);
    let md_path = local_dir.join("SKILL.md");
    let skill_md_content = std::fs::read_to_string(&md_path).unwrap_or_default();
    Ok(Some(SkillDetailView {
        summary,
        skill_md_content,
    }))
}

fn apply_row_to_targets(skills_root: &Path, home: &Path, row: &SkillRow) -> anyhow::Result<()> {
    let src = resolve_local_dir(skills_root, row);
    for (app, enabled) in [
        (CliAppId::ClaudeCode, row.enabled_claude),
        (CliAppId::Codex, row.enabled_codex),
    ] {
        let dst = app_skills_dir(home, app).join(&row.id);
        if enabled {
            sync_skill_dir(&src, &dst)?;
        } else {
            remove_path_any(&dst)?;
        }
    }
    Ok(())
}

/// 在线新建或更新 Skill（直接编辑 `SKILL.md`）并即时同步。
pub async fn upsert_inline_skill(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
    input: InlineSkillInput,
) -> anyhow::Result<SkillDetailView> {
    let id = normalize_skill_id(&input.id)?;
    let content = input.skill_md_content;
    if content.trim().is_empty() {
        bail!("SKILL.md 内容不能为空");
    }

    let local_dir = skills_root.join(&id);
    std::fs::create_dir_all(&local_dir)
        .with_context(|| format!("failed to create {}", local_dir.display()))?;
    std::fs::write(local_dir.join("SKILL.md"), &content)
        .with_context(|| format!("failed to write {}/SKILL.md", local_dir.display()))?;

    let fm = parse_skill_frontmatter(&content);
    let existing = db.get_skill(&id).await?;
    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(fm.name)
        .or_else(|| existing.as_ref().map(|r| r.name.clone()))
        .unwrap_or_else(|| id.clone());

    let now = Utc::now().to_rfc3339();
    let row = SkillRow {
        id: id.clone(),
        name,
        source_type: existing
            .as_ref()
            .map(|r| r.source_type.clone())
            .unwrap_or_else(|| "inline".to_owned()),
        source_uri: existing.as_ref().and_then(|r| r.source_uri.clone()),
        local_dir: local_dir.display().to_string(),
        enabled_claude: input.enabled_claude,
        enabled_codex: input.enabled_codex,
        installed_at: existing
            .as_ref()
            .map(|r| r.installed_at.clone())
            .unwrap_or_else(|| now.clone()),
        updated_at: now,
    };

    db.upsert_skill(&row).await?;
    apply_row_to_targets(skills_root, home, &row)?;

    Ok(SkillDetailView {
        summary: build_skill_view(skills_root, home, &row),
        skill_md_content: content,
    })
}

/// 扫描 `~/.claude/skills/*` 与 `~/.codex/skills/*` 并导入中央 SSOT 库。
pub async fn scan_and_import(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
) -> anyhow::Result<SkillScanResult> {
    std::fs::create_dir_all(skills_root)?;
    let mut discovered: BTreeMap<String, (PathBuf, bool, bool)> = BTreeMap::new();

    for app in [CliAppId::ClaudeCode, CliAppId::Codex] {
        let dir = app_skills_dir(home, app);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name().to_string_lossy().to_string();
            if file_name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Ok(id) = normalize_skill_id(&file_name) else {
                continue;
            };
            let entry_slot = discovered
                .entry(id)
                .or_insert_with(|| (path.clone(), false, false));
            match app {
                CliAppId::ClaudeCode => entry_slot.1 = true,
                CliAppId::Codex => entry_slot.2 = true,
            }
        }
    }

    let mut imported = 0;
    let mut updated = 0;
    let mut skipped = 0;
    let now = Utc::now().to_rfc3339();

    for (id, (src_path, found_claude, found_codex)) in discovered {
        let ssot_dir = skills_root.join(&id);
        let existing = db.get_skill(&id).await?;

        if let Some(mut row) = existing {
            let mut changed = false;
            if found_claude && !row.enabled_claude {
                row.enabled_claude = true;
                changed = true;
            }
            if found_codex && !row.enabled_codex {
                row.enabled_codex = true;
                changed = true;
            }
            if !ssot_dir.is_dir() {
                copy_dir_recursive(&src_path, &ssot_dir)?;
                row.local_dir = ssot_dir.display().to_string();
                changed = true;
            }
            if changed {
                row.updated_at = now.clone();
                db.upsert_skill(&row).await?;
                updated += 1;
            } else {
                skipped += 1;
            }
            continue;
        }

        // 避免将已指向 SSOT 的目录覆盖回自身
        let canonical_src = std::fs::canonicalize(&src_path).unwrap_or_else(|_| src_path.clone());
        let canonical_ssot = std::fs::canonicalize(&ssot_dir).ok();
        if canonical_ssot.as_ref() != Some(&canonical_src) {
            remove_path_any(&ssot_dir)?;
            copy_dir_recursive(&src_path, &ssot_dir)?;
        }

        let (fm_name, _, _, _) = read_skill_metadata(&ssot_dir);
        let row = SkillRow {
            id: id.clone(),
            name: fm_name.unwrap_or_else(|| id.clone()),
            source_type: "local".to_owned(),
            source_uri: Some(src_path.display().to_string()),
            local_dir: ssot_dir.display().to_string(),
            enabled_claude: found_claude,
            enabled_codex: found_codex,
            installed_at: now.clone(),
            updated_at: now.clone(),
        };
        db.upsert_skill(&row).await?;
        imported += 1;
    }

    let skills = list_skills_view(db, skills_root, home).await?;
    Ok(SkillScanResult {
        imported,
        updated,
        skipped,
        skills,
    })
}

/// 安全解压 ZIP 到临时目录（防止 Zip Slip 与 Zip Bomb），并返回包含 `SKILL.md` 的根目录。
fn extract_zip_to_staging(
    zip_bytes: &[u8],
    staging_dir: &Path,
    subdir_hint: Option<&str>,
) -> anyhow::Result<PathBuf> {
    if zip_bytes.len() > MAX_ZIP_BYTES {
        bail!("ZIP 压缩包超过 20 MB 大小限制");
    }
    let mut archive = ZipArchive::new(Cursor::new(zip_bytes))
        .context("无法解析 ZIP 压缩包，请确认文件格式有效")?;
    if archive.len() > MAX_ZIP_ENTRIES {
        bail!("ZIP 文件条目过多（上限 {} 个）", MAX_ZIP_ENTRIES);
    }

    let mut total_written: u64 = 0;
    for i in 0..archive.len() {
        let file = archive.by_index(i)?;
        let Some(rel_path) = file.enclosed_name() else {
            continue;
        };
        if rel_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            continue;
        }
        let first_seg = rel_path
            .components()
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .unwrap_or("");
        if first_seg == "__MACOSX" {
            continue;
        }

        let out_path = staging_dir.join(&rel_path);
        if file.is_dir() {
            std::fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let remaining = MAX_ZIP_UNCOMPRESSED.saturating_sub(total_written);
            let mut buf = Vec::new();
            file.take(remaining.saturating_add(1)).read_to_end(&mut buf)?;
            total_written = total_written.saturating_add(buf.len() as u64);
            if total_written > MAX_ZIP_UNCOMPRESSED {
                bail!("ZIP 解压总大小超过 50 MB 限制");
            }
            std::fs::write(&out_path, &buf)?;
        }
    }

    // 若只有唯一顶层目录（如 GitHub archive `<repo>-<branch>/`），进入该目录
    let mut search_root = staging_dir.to_path_buf();
    let top_entries: Vec<PathBuf> = std::fs::read_dir(&search_root)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|s| !s.starts_with('.'))
                .unwrap_or(false)
        })
        .collect();
    if top_entries.len() == 1 && top_entries[0].is_dir() && !search_root.join("SKILL.md").is_file() {
        search_root = top_entries[0].clone();
    }

    if let Some(sub) = subdir_hint.map(str::trim).filter(|s| !s.is_empty()) {
        let normalized_sub = sub.replace('\\', "/");
        let clean_sub = normalized_sub.trim_matches('/');
        if Path::new(clean_sub).components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            bail!("非法的子目录路径：{clean_sub}");
        }
        let candidate = search_root.join(clean_sub);
        if candidate.is_dir() {
            return Ok(candidate);
        }
        bail!("指定的子目录不存在：{clean_sub}");
    }

    if search_root.join("SKILL.md").is_file() {
        return Ok(search_root);
    }

    // 向下递归一层/多层查找第一个包含 SKILL.md 的目录
    if let Some(found) = find_skill_md_dir(&search_root, 4) {
        return Ok(found);
    }

    Ok(search_root)
}

fn find_skill_md_dir(dir: &Path, max_depth: usize) -> Option<PathBuf> {
    if dir.join("SKILL.md").is_file() {
        return Some(dir.to_path_buf());
    }
    if max_depth == 0 {
        return None;
    }
    let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();
    for sub in subdirs {
        if let Some(found) = find_skill_md_dir(&sub, max_depth - 1) {
            return Some(found);
        }
    }
    None
}

async fn install_from_zip_bytes(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
    zip_bytes: &[u8],
    explicit_id: Option<&str>,
    fallback_name: &str,
    subdir_hint: Option<&str>,
    source_type: &str,
    source_uri: Option<String>,
    enabled_claude: bool,
    enabled_codex: bool,
) -> anyhow::Result<SkillView> {
    std::fs::create_dir_all(skills_root)?;
    let staging_parent = skills_root.join(format!(".staging-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&staging_parent)?;

    let extract_res = extract_zip_to_staging(zip_bytes, &staging_parent, subdir_hint);
    let skill_src_dir = match extract_res {
        Ok(dir) => dir,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging_parent);
            return Err(e);
        }
    };

    let (fm_name, _, _, _) = read_skill_metadata(&skill_src_dir);
    let id = if let Some(explicit) = explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
        match normalize_skill_id(explicit) {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_parent);
                return Err(e);
            }
        }
    } else {
        // 依次尝试 frontmatter name、解压目录名、ZIP/仓库名，避免中文 name 导致安装失败
        let dir_name = skill_src_dir
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.starts_with(".staging-"));
        let candidates = [fm_name.as_deref(), dir_name, Some(fallback_name), Some("imported-skill")];
        candidates
            .into_iter()
            .flatten()
            .find_map(|cand| normalize_skill_id(cand).ok())
            .unwrap_or_else(|| "imported-skill".to_owned())
    };

    let ssot_dir = skills_root.join(&id);
    remove_path_any(&ssot_dir)?;
    let copy_res = copy_dir_recursive(&skill_src_dir, &ssot_dir);
    let _ = std::fs::remove_dir_all(&staging_parent);
    copy_res?;

    let existing = db.get_skill(&id).await?;
    let now = Utc::now().to_rfc3339();
    let row = SkillRow {
        id: id.clone(),
        name: fm_name.unwrap_or_else(|| id.clone()),
        source_type: source_type.to_owned(),
        source_uri,
        local_dir: ssot_dir.display().to_string(),
        enabled_claude,
        enabled_codex,
        installed_at: existing
            .as_ref()
            .map(|r| r.installed_at.clone())
            .unwrap_or_else(|| now.clone()),
        updated_at: now,
    };

    db.upsert_skill(&row).await?;
    apply_row_to_targets(skills_root, home, &row)?;
    Ok(build_skill_view(skills_root, home, &row))
}

/// 从前端上传的 Base64 ZIP 安装 Skill。
pub async fn install_from_zip(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
    input: ZipInstallInput,
) -> anyhow::Result<SkillView> {
    let cleaned = input.zip_base64.trim();
    let payload = cleaned
        .split_once("base64,")
        .map(|(_, b)| b)
        .unwrap_or(cleaned);
    let zip_bytes = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .context("ZIP Base64 编码解析失败")?;

    let fallback = input
        .filename
        .as_deref()
        .map(|f| f.trim_end_matches(".zip").trim_end_matches(".ZIP"))
        .filter(|s| !s.is_empty())
        .unwrap_or("imported-skill")
        .to_owned();

    install_from_zip_bytes(
        db,
        skills_root,
        home,
        &zip_bytes,
        input.id.as_deref(),
        &fallback,
        None,
        "zip",
        input.filename,
        input.enabled_claude,
        input.enabled_codex,
    )
    .await
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedGithubSpec {
    owner: String,
    repo: String,
    branch: Option<String>,
    subdir: Option<String>,
}

fn parse_github_spec(
    raw: &str,
    explicit_branch: Option<&str>,
    explicit_subdir: Option<&str>,
) -> anyhow::Result<ParsedGithubSpec> {
    let without_suffix = raw
        .trim()
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('/');
    let trimmed = without_suffix;
    if trimmed.is_empty() {
        bail!("请输入 GitHub 仓库地址（如 owner/repo 或完整 URL）");
    }
    let path_part = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"))
        .unwrap_or(trimmed);

    let segments: Vec<&str> = path_part.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() < 2 {
        bail!("GitHub 仓库格式不正确，应为 owner/repo 或 https://github.com/owner/repo");
    }
    let owner = segments[0].to_owned();
    let repo = segments[1].trim_end_matches(".git").to_owned();

    let mut branch = explicit_branch
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut subdir = explicit_subdir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if segments.len() >= 4 && (segments[2] == "tree" || segments[2] == "blob") {
        if branch.is_none() {
            branch = Some(segments[3].to_owned());
        }
        if subdir.is_none() && segments.len() > 4 {
            let sub = segments[4..].join("/");
            let sub = sub.trim_end_matches("/SKILL.md").trim_end_matches("SKILL.md");
            if !sub.is_empty() {
                subdir = Some(sub.trim_matches('/').to_owned());
            }
        }
    }

    Ok(ParsedGithubSpec {
        owner,
        repo,
        branch,
        subdir,
    })
}

/// 从 GitHub 仓库/子目录下载 ZIP 并安装 Skill。
pub async fn install_from_github(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
    input: GithubInstallInput,
) -> anyhow::Result<SkillView> {
    let spec = parse_github_spec(
        &input.repo_url,
        input.branch.as_deref(),
        input.subdir.as_deref(),
    )?;

    let branches_to_try: Vec<String> = match spec.branch.clone() {
        Some(b) => vec![b],
        None => vec!["main".to_owned(), "master".to_owned()],
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .user_agent("Stravia-CLI-Manager/1.0")
        .build()
        .context("创建 HTTP 客户端失败")?;

    let mut downloaded: Option<(Vec<u8>, String, String)> = None;
    let mut last_err = None;
    for branch in &branches_to_try {
        let url = format!(
            "https://github.com/{}/{}/archive/refs/heads/{}.zip",
            spec.owner, spec.repo, branch
        );
        match client.get(&url).send().await {
            Ok(mut resp) if resp.status().is_success() => {
                if let Some(len) = resp.content_length()
                    && len > MAX_ZIP_BYTES as u64
                {
                    bail!("GitHub 仓库压缩包超过 20 MB 大小限制");
                }
                let mut buf = Vec::new();
                while let Some(chunk) = resp.chunk().await.context("读取 GitHub ZIP 响应失败")? {
                    if buf.len().saturating_add(chunk.len()) > MAX_ZIP_BYTES {
                        bail!("GitHub 仓库压缩包超过 20 MB 大小限制");
                    }
                    buf.extend_from_slice(&chunk);
                }
                downloaded = Some((buf, url, branch.clone()));
                break;
            }
            Ok(resp) => {
                last_err = Some(anyhow!("HTTP {} ({url})", resp.status()));
            }
            Err(e) => {
                last_err = Some(anyhow!("请求失败 ({url}): {e}"));
            }
        }
    }

    let (zip_bytes, final_url, matched_branch) = downloaded.ok_or_else(|| {
        last_err.unwrap_or_else(|| anyhow!("无法从 GitHub 下载仓库压缩包，请检查网络或分支名"))
    })?;

    let fallback_name = spec
        .subdir
        .as_deref()
        .and_then(|s| s.rsplit('/').next())
        .filter(|s| !s.is_empty())
        .unwrap_or(&spec.repo);

    let source_uri = format!(
        "https://github.com/{}/{}{}",
        spec.owner,
        spec.repo,
        spec.subdir
            .as_deref()
            .map(|s| format!("/tree/{matched_branch}/{s}"))
            .unwrap_or_default()
    );
    tracing::info!(url = %final_url, "installing skill from GitHub archive");

    install_from_zip_bytes(
        db,
        skills_root,
        home,
        &zip_bytes,
        input.id.as_deref(),
        fallback_name,
        spec.subdir.as_deref(),
        "github",
        Some(source_uri),
        input.enabled_claude,
        input.enabled_codex,
    )
    .await
}

/// 切换单个 Skill 在 Claude Code / Codex 中的启用状态并即时同步。
pub async fn toggle_skill_apps(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
    id: &str,
    enabled_claude: bool,
    enabled_codex: bool,
) -> anyhow::Result<Option<SkillView>> {
    let Some(mut row) = db.get_skill(id).await? else {
        return Ok(None);
    };
    row.enabled_claude = enabled_claude;
    row.enabled_codex = enabled_codex;
    row.updated_at = Utc::now().to_rfc3339();
    db.upsert_skill(&row).await?;
    apply_row_to_targets(skills_root, home, &row)?;
    Ok(Some(build_skill_view(skills_root, home, &row)))
}

/// 全量重新同步所有已托管 Skill 到目标 CLI 目录。
pub async fn sync_all_skills(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
) -> anyhow::Result<SkillSyncSummary> {
    let rows = db.list_skills().await?;
    let mut claude_synced = 0;
    let mut codex_synced = 0;
    let mut removed = 0;

    for row in &rows {
        let src = resolve_local_dir(skills_root, row);
        let claude_dst = app_skills_dir(home, CliAppId::ClaudeCode).join(&row.id);
        if row.enabled_claude {
            sync_skill_dir(&src, &claude_dst)?;
            claude_synced += 1;
        } else if std::fs::symlink_metadata(&claude_dst).is_ok() {
            remove_path_any(&claude_dst)?;
            removed += 1;
        }

        let codex_dst = app_skills_dir(home, CliAppId::Codex).join(&row.id);
        if row.enabled_codex {
            sync_skill_dir(&src, &codex_dst)?;
            codex_synced += 1;
        } else if std::fs::symlink_metadata(&codex_dst).is_ok() {
            remove_path_any(&codex_dst)?;
            removed += 1;
        }
    }

    let skills = list_skills_view(db, skills_root, home).await?;
    Ok(SkillSyncSummary {
        claude_synced,
        codex_synced,
        removed,
        skills,
    })
}

/// 删除 Skill：移除 Claude Code / Codex 分发目标、清理 SSOT 目录并删除数据库记录。
pub async fn delete_skill(
    db: &CliManagerDb,
    skills_root: &Path,
    home: &Path,
    id: &str,
) -> anyhow::Result<bool> {
    let Some(row) = db.get_skill(id).await? else {
        return Ok(false);
    };
    for app in [CliAppId::ClaudeCode, CliAppId::Codex] {
        let dst = app_skills_dir(home, app).join(&row.id);
        let _ = remove_path_any(&dst);
    }
    let local_dir = resolve_local_dir(skills_root, &row);
    let _ = remove_path_any(&local_dir);
    db.delete_skill(id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_specs_flexibly() {
        let a = parse_github_spec("owner/my-skill", None, None).unwrap();
        assert_eq!(a.owner, "owner");
        assert_eq!(a.repo, "my-skill");
        assert_eq!(a.branch, None);
        assert_eq!(a.subdir, None);

        let b = parse_github_spec(
            "https://github.com/acme/skills-pack/tree/main/skills/code-review",
            None,
            None,
        )
        .unwrap();
        assert_eq!(b.owner, "acme");
        assert_eq!(b.repo, "skills-pack");
        assert_eq!(b.branch.as_deref(), Some("main"));
        assert_eq!(b.subdir.as_deref(), Some("skills/code-review"));

        let c = parse_github_spec(
            "https://github.com/acme/skills-pack?tab=readme-ov-file#install",
            None,
            None,
        )
        .unwrap();
        assert_eq!(c.owner, "acme");
        assert_eq!(c.repo, "skills-pack");
    }
}
