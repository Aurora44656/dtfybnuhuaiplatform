//! 独立 SQLite 状态库（`<stravia_data_dir>/cli_manager.db`）。
//! 与 Stravia 主库完全隔离，避免受 Stravia Pre-1.0 数据库重写升级影响。

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRecord {
    pub id: String,
    pub app: String,
    pub reason: String,
    pub files_json: String,
    pub backup_dir: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerRow {
    pub id: String,
    pub name: String,
    pub spec_json: String,
    pub enabled_claude: bool,
    pub enabled_codex: bool,
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptRow {
    pub id: String,
    pub app: String,
    pub name: String,
    pub content: String,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillRow {
    pub id: String,
    pub name: String,
    pub source_type: String,
    pub source_uri: Option<String>,
    pub local_dir: String,
    pub enabled_claude: bool,
    pub enabled_codex: bool,
    pub installed_at: String,
    pub updated_at: String,
}

#[derive(Clone)]
pub struct CliManagerDb {
    pool: SqlitePool,
    db_path: PathBuf,
}

impl CliManagerDb {
    pub async fn open(data_dir: &Path) -> anyhow::Result<Self> {
        tokio::fs::create_dir_all(data_dir)
            .await
            .with_context(|| format!("failed to create cli manager dir: {}", data_dir.display()))?;
        let db_path = data_dir.join("cli_manager.db");
        let options = SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal);
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .with_context(|| format!("failed to open {}", db_path.display()))?;

        let db = Self { pool, db_path };
        db.init_schema().await?;
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.db_path
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    async fn init_schema(&self) -> anyhow::Result<()> {
        let ddl = [
            r#"
            CREATE TABLE IF NOT EXISTS cli_backups (
                id TEXT PRIMARY KEY,
                app TEXT NOT NULL,
                reason TEXT NOT NULL,
                files_json TEXT NOT NULL,
                backup_dir TEXT NOT NULL,
                created_at TEXT NOT NULL
            )
            "#,
            r#"
            CREATE INDEX IF NOT EXISTS idx_cli_backups_app_created
            ON cli_backups (app, created_at DESC)
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS cli_mcp_servers (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                spec_json TEXT NOT NULL,
                enabled_claude INTEGER NOT NULL DEFAULT 0,
                enabled_codex INTEGER NOT NULL DEFAULT 0,
                description TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS cli_prompts (
                id TEXT PRIMARY KEY,
                app TEXT NOT NULL,
                name TEXT NOT NULL,
                content TEXT NOT NULL,
                is_active INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )
            "#,
            r#"
            CREATE INDEX IF NOT EXISTS idx_cli_prompts_app_updated
            ON cli_prompts (app, updated_at DESC)
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS cli_skills (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                source_type TEXT NOT NULL,
                source_uri TEXT,
                local_dir TEXT NOT NULL,
                enabled_claude INTEGER NOT NULL DEFAULT 0,
                enabled_codex INTEGER NOT NULL DEFAULT 0,
                installed_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            )
            "#,
        ];

        for stmt in ddl {
            sqlx::query(stmt).execute(&self.pool).await?;
        }
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Backups
    // -------------------------------------------------------------------------

    pub async fn insert_backup(&self, record: &BackupRecord) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO cli_backups (id, app, reason, files_json, backup_dir, created_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&record.id)
        .bind(&record.app)
        .bind(&record.reason)
        .bind(&record.files_json)
        .bind(&record.backup_dir)
        .bind(&record.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_backups(
        &self,
        app: Option<&str>,
        limit: i64,
    ) -> anyhow::Result<Vec<BackupRecord>> {
        let rows: Vec<(String, String, String, String, String, String)> = match app {
            Some(app) => {
                sqlx::query_as(
                    "SELECT id, app, reason, files_json, backup_dir, created_at FROM cli_backups WHERE app = ? ORDER BY created_at DESC LIMIT ?",
                )
                .bind(app)
                .bind(limit)
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query_as(
                    "SELECT id, app, reason, files_json, backup_dir, created_at FROM cli_backups ORDER BY created_at DESC LIMIT ?",
                )
                .bind(limit)
                .fetch_all(&self.pool)
                .await?
            }
        };
        Ok(rows
            .into_iter()
            .map(
                |(id, app, reason, files_json, backup_dir, created_at)| BackupRecord {
                    id,
                    app,
                    reason,
                    files_json,
                    backup_dir,
                    created_at,
                },
            )
            .collect())
    }

    pub async fn get_backup(&self, id: &str) -> anyhow::Result<Option<BackupRecord>> {
        let row: Option<(String, String, String, String, String, String)> = sqlx::query_as(
            "SELECT id, app, reason, files_json, backup_dir, created_at FROM cli_backups WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(
            |(id, app, reason, files_json, backup_dir, created_at)| BackupRecord {
                id,
                app,
                reason,
                files_json,
                backup_dir,
                created_at,
            },
        ))
    }

    pub async fn delete_backup(&self, id: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM cli_backups WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // MCP Servers
    // -------------------------------------------------------------------------

    pub async fn list_mcp_servers(&self) -> anyhow::Result<Vec<McpServerRow>> {
        let rows: Vec<(String, String, String, i64, i64, Option<String>, String, String)> =
            sqlx::query_as(
                "SELECT id, name, spec_json, enabled_claude, enabled_codex, description, created_at, updated_at \
                 FROM cli_mcp_servers ORDER BY id ASC",
            )
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    id,
                    name,
                    spec_json,
                    enabled_claude,
                    enabled_codex,
                    description,
                    created_at,
                    updated_at,
                )| McpServerRow {
                    id,
                    name,
                    spec_json,
                    enabled_claude: enabled_claude != 0,
                    enabled_codex: enabled_codex != 0,
                    description,
                    created_at,
                    updated_at,
                },
            )
            .collect())
    }

    pub async fn get_mcp_server(&self, id: &str) -> anyhow::Result<Option<McpServerRow>> {
        let row: Option<(String, String, String, i64, i64, Option<String>, String, String)> =
            sqlx::query_as(
                "SELECT id, name, spec_json, enabled_claude, enabled_codex, description, created_at, updated_at \
                 FROM cli_mcp_servers WHERE id = ?",
            )
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(
            |(
                id,
                name,
                spec_json,
                enabled_claude,
                enabled_codex,
                description,
                created_at,
                updated_at,
            )| McpServerRow {
                id,
                name,
                spec_json,
                enabled_claude: enabled_claude != 0,
                enabled_codex: enabled_codex != 0,
                description,
                created_at,
                updated_at,
            },
        ))
    }

    pub async fn upsert_mcp_server(&self, row: &McpServerRow) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO cli_mcp_servers
                (id, name, spec_json, enabled_claude, enabled_codex, description, created_at, updated_at)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                spec_json = excluded.spec_json,
                enabled_claude = excluded.enabled_claude,
                enabled_codex = excluded.enabled_codex,
                description = excluded.description,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&row.id)
        .bind(&row.name)
        .bind(&row.spec_json)
        .bind(if row.enabled_claude { 1_i64 } else { 0_i64 })
        .bind(if row.enabled_codex { 1_i64 } else { 0_i64 })
        .bind(&row.description)
        .bind(&row.created_at)
        .bind(&row.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_mcp_server(&self, id: &str) -> anyhow::Result<bool> {
        let res = sqlx::query("DELETE FROM cli_mcp_servers WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // Prompts
    // -------------------------------------------------------------------------

    pub async fn list_prompts(&self, app: Option<&str>) -> anyhow::Result<Vec<PromptRow>> {
        let rows: Vec<(String, String, String, String, i64, String, String)> = match app {
            Some(app) => {
                sqlx::query_as(
                    "SELECT id, app, name, content, is_active, created_at, updated_at \
                     FROM cli_prompts WHERE app = ? ORDER BY is_active DESC, updated_at DESC",
                )
                .bind(app)
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query_as(
                    "SELECT id, app, name, content, is_active, created_at, updated_at \
                     FROM cli_prompts ORDER BY app ASC, is_active DESC, updated_at DESC",
                )
                .fetch_all(&self.pool)
                .await?
            }
        };
        Ok(rows
            .into_iter()
            .map(
                |(id, app, name, content, is_active, created_at, updated_at)| PromptRow {
                    id,
                    app,
                    name,
                    content,
                    is_active: is_active != 0,
                    created_at,
                    updated_at,
                },
            )
            .collect())
    }

    pub async fn get_prompt(&self, id: &str) -> anyhow::Result<Option<PromptRow>> {
        let row: Option<(String, String, String, String, i64, String, String)> = sqlx::query_as(
            "SELECT id, app, name, content, is_active, created_at, updated_at \
             FROM cli_prompts WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(
            |(id, app, name, content, is_active, created_at, updated_at)| PromptRow {
                id,
                app,
                name,
                content,
                is_active: is_active != 0,
                created_at,
                updated_at,
            },
        ))
    }

    pub async fn upsert_prompt(&self, row: &PromptRow) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO cli_prompts (id, app, name, content, is_active, created_at, updated_at)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                app = excluded.app,
                name = excluded.name,
                content = excluded.content,
                is_active = excluded.is_active,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&row.id)
        .bind(&row.app)
        .bind(&row.name)
        .bind(&row.content)
        .bind(if row.is_active { 1_i64 } else { 0_i64 })
        .bind(&row.created_at)
        .bind(&row.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_active_prompt(
        &self,
        app: &str,
        active_id: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE cli_prompts SET is_active = 0 WHERE app = ?")
            .bind(app)
            .execute(&mut *tx)
            .await?;
        if let Some(id) = active_id {
            sqlx::query("UPDATE cli_prompts SET is_active = 1 WHERE id = ? AND app = ?")
                .bind(id)
                .bind(app)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_prompt(&self, id: &str) -> anyhow::Result<bool> {
        let res = sqlx::query("DELETE FROM cli_prompts WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    // -------------------------------------------------------------------------
    // Skills
    // -------------------------------------------------------------------------

    pub async fn list_skills(&self) -> anyhow::Result<Vec<SkillRow>> {
        let rows = sqlx::query_as::<
            _,
            (
                String,
                String,
                String,
                Option<String>,
                String,
                i64,
                i64,
                String,
                String,
            ),
        >(
            "SELECT id, name, source_type, source_uri, local_dir, enabled_claude, enabled_codex, installed_at, updated_at              FROM cli_skills ORDER BY updated_at DESC, id ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(
                |(
                    id,
                    name,
                    source_type,
                    source_uri,
                    local_dir,
                    enabled_claude,
                    enabled_codex,
                    installed_at,
                    updated_at,
                )| SkillRow {
                    id,
                    name,
                    source_type,
                    source_uri,
                    local_dir,
                    enabled_claude: enabled_claude != 0,
                    enabled_codex: enabled_codex != 0,
                    installed_at,
                    updated_at,
                },
            )
            .collect())
    }

    pub async fn get_skill(&self, id: &str) -> anyhow::Result<Option<SkillRow>> {
        let row = sqlx::query_as::<
            _,
            (
                String,
                String,
                String,
                Option<String>,
                String,
                i64,
                i64,
                String,
                String,
            ),
        >(
            "SELECT id, name, source_type, source_uri, local_dir, enabled_claude, enabled_codex, installed_at, updated_at              FROM cli_skills WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(
            |(
                id,
                name,
                source_type,
                source_uri,
                local_dir,
                enabled_claude,
                enabled_codex,
                installed_at,
                updated_at,
            )| SkillRow {
                id,
                name,
                source_type,
                source_uri,
                local_dir,
                enabled_claude: enabled_claude != 0,
                enabled_codex: enabled_codex != 0,
                installed_at,
                updated_at,
            },
        ))
    }

    pub async fn upsert_skill(&self, row: &SkillRow) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO cli_skills (
                id, name, source_type, source_uri, local_dir,
                enabled_claude, enabled_codex, installed_at, updated_at
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                source_type = excluded.source_type,
                source_uri = excluded.source_uri,
                local_dir = excluded.local_dir,
                enabled_claude = excluded.enabled_claude,
                enabled_codex = excluded.enabled_codex,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(&row.id)
        .bind(&row.name)
        .bind(&row.source_type)
        .bind(&row.source_uri)
        .bind(&row.local_dir)
        .bind(if row.enabled_claude { 1_i64 } else { 0_i64 })
        .bind(if row.enabled_codex { 1_i64 } else { 0_i64 })
        .bind(&row.installed_at)
        .bind(&row.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_skill(&self, id: &str) -> anyhow::Result<bool> {
        let res = sqlx::query("DELETE FROM cli_skills WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }
}
