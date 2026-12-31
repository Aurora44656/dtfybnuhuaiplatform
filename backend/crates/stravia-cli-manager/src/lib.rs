//! Stravia 独立多 CLI 管理引擎（移植重构自 MIT 协议 `farion1231/cc-switch`）。
//!
//! 架构特点：
//! - 独立 SQLite 状态库 `<stravia_data_dir>/cli_manager.db`，与 Stravia 主库完全隔离；
//! - 独立备份目录 `<stravia_data_dir>/cli_backups/`；
//! - 单点挂载于 `stravia-server` 的 `/admin/api/cli-manager/*`，最小化上游合并冲突。

pub mod backup;
pub mod config_writer;
pub mod db;
pub mod mcp;
pub mod probe;
pub mod prompts;
pub mod routes;
pub mod skills;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use stravia_core::Gateway;
use tokio::sync::OnceCell;

use crate::db::CliManagerDb;

pub struct CliManagerState {
    pub gateway: Gateway,
    pub data_dir: PathBuf,
    pub backup_root: PathBuf,
    pub skills_root: PathBuf,
    home_override: Option<PathBuf>,
    db_cell: OnceCell<CliManagerDb>,
}

impl CliManagerState {
    pub fn new(gateway: Gateway) -> Self {
        let data_dir = stravia_core::data_paths::resolve_data_dir(&gateway.config.data_dir)
            .unwrap_or_else(|_| gateway.config.data_dir.clone());
        let backup_root = data_dir.join("cli_backups");
        let skills_root = data_dir.join("cli_skills");
        Self {
            gateway,
            data_dir,
            backup_root,
            skills_root,
            home_override: None,
            db_cell: OnceCell::new(),
        }
    }

    pub fn with_home_override(mut self, home: PathBuf) -> Self {
        self.home_override = Some(home);
        self
    }

    pub fn resolve_home_dir(&self) -> anyhow::Result<PathBuf> {
        match &self.home_override {
            Some(p) => Ok(p.clone()),
            None => config_writer::user_home_dir(),
        }
    }

    pub async fn db(&self) -> anyhow::Result<CliManagerDb> {
        let db = self
            .db_cell
            .get_or_try_init(|| async { CliManagerDb::open(&self.data_dir).await })
            .await?;
        Ok(db.clone())
    }
}

/// 构造挂载到 Stravia admin router 的独立子路由。
pub fn router(gateway: Gateway) -> Router {
    let state = Arc::new(CliManagerState::new(gateway));
    routes::build_router(state)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::backup::{create_backup, restore_backup};
    use crate::config_writer::{claude, codex};
    use crate::db::CliManagerDb;

    #[test]
    fn claude_code_preserves_existing_user_settings_and_extra_env() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let path = claude::settings_path(home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{
  "theme": "dark",
  "permissions": { "allow": ["Bash(git:*)"] },
  "env": {
    "MY_CUSTOM_FLAG": "keep-me",
    "ANTHROPIC_API_KEY": "old-legacy-key"
  }
}"#,
        )
        .unwrap();

        let opts = claude::ClaudeCodeOptions {
            base_url: "http://127.0.0.1:23471".into(),
            api_key: "sk-stravia-123".into(),
            model: "claude-sonnet-4-6".into(),
            small_fast_model: "claude-haiku-4-5".into(),
            haiku_model: "claude-haiku-4-5".into(),
            sonnet_model: "claude-sonnet-4-6".into(),
            opus_model: "claude-opus-4-6".into(),
            disable_nonessential_traffic: true,
            disable_telemetry: true,
            extra_env: BTreeMap::from([("HTTP_PROXY".into(), "http://127.0.0.1:7890".into())]),
        };

        claude::apply(home, &opts).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["theme"], "dark");
        assert_eq!(saved["permissions"]["allow"][0], "Bash(git:*)");
        assert_eq!(saved["env"]["MY_CUSTOM_FLAG"], "keep-me");
        assert_eq!(saved["env"]["HTTP_PROXY"], "http://127.0.0.1:7890");
        assert_eq!(saved["env"]["ANTHROPIC_BASE_URL"], "http://127.0.0.1:23471");
        assert_eq!(saved["env"]["ANTHROPIC_AUTH_TOKEN"], "sk-stravia-123");
        assert!(saved["env"].get("ANTHROPIC_API_KEY").is_none());

        let status = claude::inspect(home, "http://127.0.0.1:23471").unwrap();
        assert!(status.pointing_to_stravia);
        assert_eq!(status.current_model.as_deref(), Some("claude-sonnet-4-6"));
    }

    #[test]
    fn codex_reset_preserves_unrelated_auth_json_key() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let codex_dir = home.join(".codex");
        std::fs::create_dir_all(&codex_dir).unwrap();
        // 用户原本在 auth.json 中保存了官方/第三方 OPENAI_API_KEY
        std::fs::write(
            codex_dir.join("auth.json"),
            r#"{"OPENAI_API_KEY": "sk-user-own-official-key"}"#,
        )
        .unwrap();

        // 默认模式（write_auth_json = false）写入 Stravia 配置
        let opts = codex::CodexOptions {
            base_url: "http://127.0.0.1:23471/v1".into(),
            api_key: "sk-stravia-gateway-token".into(),
            provider_name: "stravia".into(),
            model: "gpt-5".into(),
            reasoning_effort: String::new(),
            web_search: "disabled".into(),
            wire_api: "responses".into(),
            disable_response_storage: false,
            approval_policy: String::new(),
            sandbox_mode: String::new(),
            write_auth_json: false,
        };
        codex::apply(home, &opts).unwrap();

        // 重置 Stravia 后，用户自己的 auth.json OPENAI_API_KEY 必须完整保留
        let previews = codex::reset(home).unwrap();
        assert_eq!(previews.len(), 1, "should not modify unrelated auth.json");
        let auth_after = std::fs::read_to_string(codex_dir.join("auth.json")).unwrap();
        assert!(auth_after.contains("sk-user-own-official-key"));

        // 若曾启用 write_auth_json = true，重置时则应正常清理 OPENAI_API_KEY
        let opts_with_auth = codex::CodexOptions {
            write_auth_json: true,
            ..opts
        };
        codex::apply(home, &opts_with_auth).unwrap();
        let previews2 = codex::reset(home).unwrap();
        assert_eq!(previews2.len(), 2, "should strip Stravia-managed OPENAI_API_KEY");
        let auth_after2 = std::fs::read_to_string(codex_dir.join("auth.json")).unwrap();
        assert!(!auth_after2.contains("OPENAI_API_KEY"));
    }

    #[test]
    fn codex_preserves_mcp_servers_and_links_web_search_default() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let toml_path = codex::config_toml_path(home);
        std::fs::create_dir_all(toml_path.parent().unwrap()).unwrap();
        std::fs::write(
            &toml_path,
            r#"
[mcp_servers.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
"#,
        )
        .unwrap();

        // 当 Stravia 项目启用了联网搜索时，默认探测出的 codex web_search 为 "live"
        let status_ws_on = codex::inspect(home, "http://127.0.0.1:23471", true).unwrap();
        assert_eq!(status_ws_on.codex_options.as_ref().unwrap().web_search, "live");

        // 未启用时默认为 "disabled"
        let status_ws_off = codex::inspect(home, "http://127.0.0.1:23471", false).unwrap();
        assert_eq!(
            status_ws_off.codex_options.as_ref().unwrap().web_search,
            "disabled"
        );

        let opts = codex::CodexOptions {
            base_url: "http://127.0.0.1:23471/v1".into(),
            api_key: "sk-stravia-codex".into(),
            provider_name: "stravia".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: "high".into(),
            web_search: "live".into(),
            wire_api: "responses".into(),
            disable_response_storage: false,
            approval_policy: "on-request".into(),
            sandbox_mode: "workspace-write".into(),
            write_auth_json: false,
        };
        codex::apply(home, &opts).unwrap();

        let saved_toml: toml::Table =
            toml::from_str(&std::fs::read_to_string(&toml_path).unwrap()).unwrap();
        assert_eq!(saved_toml["model_provider"].as_str(), Some("stravia"));
        assert_eq!(saved_toml["web_search"].as_str(), Some("live"));
        assert_eq!(
            saved_toml["mcp_servers"]["filesystem"]["command"].as_str(),
            Some("npx")
        );
        assert_eq!(
            saved_toml["model_providers"]["stravia"]["experimental_bearer_token"].as_str(),
            Some("sk-stravia-codex")
        );
        assert_eq!(
            saved_toml["model_providers"]["stravia"]["model_catalog_url"].as_str(),
            Some("http://127.0.0.1:23471/codex/models")
        );
        assert_eq!(
            saved_toml["model_providers"]["stravia"]["supports_websockets"].as_bool(),
            Some(true)
        );
        assert!(
            saved_toml["model_providers"]["stravia"].get("requires_openai_auth").is_none(),
            "默认模式不应设置 requires_openai_auth"
        );
        assert!(
            !codex::auth_json_path(home).exists(),
            "默认模式不应创建 ~/.codex/auth.json"
        );
    }

    #[tokio::test]
    async fn backup_and_restore_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let backup_root = data_dir.join("cli_backups");
        let home = tmp.path().join("home");
        let db = CliManagerDb::open(&data_dir).await.unwrap();

        let path = claude::settings_path(&home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{\"theme\":\"light\"}\n").unwrap();

        let snap = create_backup(&db, &backup_root, "claude-code", "apply", &[path.clone()])
            .await
            .unwrap();
        std::fs::write(&path, "{\"theme\":\"dark\"}\n").unwrap();

        restore_backup(&db, &backup_root, &snap.id).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\"theme\":\"light\"}\n"
        );
    }

    #[tokio::test]
    async fn mcp_sync_import_and_lossless_merge() {
        use crate::mcp::{McpServerSpec, UpsertMcpInput, import_from_disk, list_items, sync_to_disk, upsert_item};

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let backup_root = data_dir.join("cli_backups");
        let home = tmp.path().join("home");
        let db = CliManagerDb::open(&data_dir).await.unwrap();

        // 预先写入带非 MCP 字段的 ~/.claude.json 和 ~/.codex/config.toml
        let claude_json = crate::mcp::claude_mcp_path(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            &claude_json,
            r#"{
  "numStartups": 42,
  "mcpServers": {
    "existing-fs": {
      "type": "stdio",
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
    }
  }
}"#,
        )
        .unwrap();

        let codex_toml = codex::config_toml_path(&home);
        std::fs::create_dir_all(codex_toml.parent().unwrap()).unwrap();
        std::fs::write(
            &codex_toml,
            r#"model_provider = "stravia"
web_search = "live"

[mcp_servers.existing-fs]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]

[mcp_servers.codex-only-http]
url = "https://mcp.example.com/sse"
"#,
        )
        .unwrap();

        // 1. 导入：existing-fs 应合并为双端启用，codex-only-http 仅 Codex 启用
        let summary = import_from_disk(&db, &home).await.unwrap();
        assert_eq!(summary.imported, 2);
        assert_eq!(summary.from_claude, 1);
        assert_eq!(summary.from_codex, 1 + 1);

        let items = list_items(&db).await.unwrap();
        let fs_item = items.iter().find(|i| i.id == "existing-fs").unwrap();
        assert!(fs_item.enabled_claude && fs_item.enabled_codex);
        let http_item = items.iter().find(|i| i.id == "codex-only-http").unwrap();
        assert!(!http_item.enabled_claude && http_item.enabled_codex);

        // 2. 新增一个 HTTP MCP 同步到双端
        upsert_item(
            &db,
            UpsertMcpInput {
                id: "context7".into(),
                name: "Context7 Docs".into(),
                spec: McpServerSpec {
                    transport: "http".into(),
                    url: Some("https://mcp.context7.com/mcp".into()),
                    headers: BTreeMap::from([("X-API-Key".into(), "demo-key".into())]),
                    ..Default::default()
                },
                enabled_claude: true,
                enabled_codex: true,
                description: Some("Docs MCP".into()),
            },
        )
        .await
        .unwrap();

        let sync_res = sync_to_disk(&db, &backup_root, &home).await.unwrap();
        assert_eq!(sync_res.backups.len(), 2);

        // 验证无损保留原字段
        let saved_claude: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&claude_json).unwrap()).unwrap();
        assert_eq!(saved_claude["numStartups"], 42);
        assert_eq!(
            saved_claude["mcpServers"]["context7"]["url"],
            "https://mcp.context7.com/mcp"
        );
        assert!(saved_claude["mcpServers"].get("codex-only-http").is_none());

        let saved_codex: toml::Table =
            toml::from_str(&std::fs::read_to_string(&codex_toml).unwrap()).unwrap();
        assert_eq!(saved_codex["model_provider"].as_str(), Some("stravia"));
        assert_eq!(saved_codex["web_search"].as_str(), Some("live"));
        assert_eq!(
            saved_codex["mcp_servers"]["context7"]["http_headers"]["X-API-Key"].as_str(),
            Some("demo-key")
        );
    }

    #[tokio::test]
    async fn prompts_backfill_protection_and_switch() {
        use crate::config_writer::CliAppId;
        use crate::prompts::{
            UpsertPromptInput, activate_prompt, deactivate_prompt, inspect_live, prompt_file_path,
            upsert_prompt,
        };

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let backup_root = data_dir.join("cli_backups");
        let home = tmp.path().join("home");
        let db = CliManagerDb::open(&data_dir).await.unwrap();

        // 预先写入用户手写的 CLAUDE.md
        let claude_md = prompt_file_path(&home, CliAppId::ClaudeCode);
        std::fs::create_dir_all(claude_md.parent().unwrap()).unwrap();
        std::fs::write(&claude_md, "# My handwritten rules\nAlways use Rust.").unwrap();

        // 创建一条新预设并激活 -> 必须触发防丢回填，把原有手写内容保存成预设！
        let p1 = upsert_prompt(
            &db,
            UpsertPromptInput {
                id: None,
                app: CliAppId::ClaudeCode,
                name: "精简工程模式".into(),
                content: "# Concise Engineering\nKeep diffs minimal.".into(),
            },
        )
        .await
        .unwrap();

        let res = activate_prompt(&db, &backup_root, &home, &p1.id).await.unwrap();
        assert!(res.backfilled_prompt.is_some());
        assert!(
            res.backfilled_prompt
                .as_ref()
                .unwrap()
                .content
                .contains("My handwritten rules")
        );
        assert_eq!(
            std::fs::read_to_string(&claude_md).unwrap(),
            "# Concise Engineering\nKeep diffs minimal."
        );

        let live = inspect_live(&db, &home, CliAppId::ClaudeCode).await.unwrap();
        assert!(live.in_sync);
        assert_eq!(live.active_prompt_id.as_deref(), Some(p1.id.as_str()));

        // 停用并清除文件
        deactivate_prompt(&db, &backup_root, &home, CliAppId::ClaudeCode, true)
            .await
            .unwrap();
        assert!(!claude_md.exists());
        let live_after = inspect_live(&db, &home, CliAppId::ClaudeCode).await.unwrap();
        assert!(live_after.active_prompt_id.is_none());
    }

    #[tokio::test]
    async fn skills_inline_zip_scan_toggle_and_delete() {
        use std::io::Write;
        use base64::Engine as _;

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let skills_root = data_dir.join("cli_skills");
        let home = tmp.path().join("home");
        let db = CliManagerDb::open(&data_dir).await.unwrap();

        // 1. Pre-populate a local skill in ~/.claude/skills/my-local-skill
        let local_claude_dir = home.join(".claude").join("skills").join("my-local-skill");
        std::fs::create_dir_all(&local_claude_dir).unwrap();
        std::fs::write(
            local_claude_dir.join("SKILL.md"),
            "---\nname: Local Helper\ndescription: Helps locally\n---\n# Local Skill\n",
        )
        .unwrap();

        let scan = crate::skills::scan_and_import(&db, &skills_root, &home)
            .await
            .unwrap();
        assert_eq!(scan.imported, 1);
        assert!(skills_root.join("my-local-skill").join("SKILL.md").is_file());

        // 2. Toggle local skill onto Codex as well
        let toggled = crate::skills::toggle_skill_apps(&db, &skills_root, &home, "my-local-skill", true, true)
            .await
            .unwrap()
            .unwrap();
        assert!(toggled.claude_status.installed);
        assert!(toggled.codex_status.installed);
        assert!(home.join(".codex").join("skills").join("my-local-skill").join("SKILL.md").is_file());

        // 3. Create an inline skill
        let inline = crate::skills::upsert_inline_skill(
            &db,
            &skills_root,
            &home,
            crate::skills::InlineSkillInput {
                id: "rust-reviewer".into(),
                name: Some("Rust Reviewer".into()),
                skill_md_content: "---\nname: Rust Reviewer\ndescription: Reviews Rust code\n---\nCheck unsafe blocks.\n".into(),
                enabled_claude: true,
                enabled_codex: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(inline.summary.id, "rust-reviewer");
        assert!(inline.summary.claude_status.installed);
        assert!(!inline.summary.codex_status.installed);

        // 4. Install a skill from ZIP (nested inside a top-level repo folder)
        let mut zip_buf = Vec::new();
        {
            let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_buf));
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("pack-main/sql-tuning/SKILL.md", opts).unwrap();
            zw.write_all(b"---\nname: SQL Tuning\ndescription: Optimizes SQL\n---\nUse EXPLAIN.\n")
                .unwrap();
            zw.start_file("pack-main/sql-tuning/notes.txt", opts).unwrap();
            zw.write_all(b"extra resource").unwrap();
            zw.finish().unwrap();
        }
        let zip_b64 = base64::engine::general_purpose::STANDARD.encode(&zip_buf);
        let from_zip = crate::skills::install_from_zip(
            &db,
            &skills_root,
            &home,
            crate::skills::ZipInstallInput {
                id: None,
                filename: Some("sql-tuning.zip".into()),
                zip_base64: zip_b64,
                enabled_claude: true,
                enabled_codex: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(from_zip.id, "sql-tuning");
        assert_eq!(from_zip.file_count, 2);
        assert!(from_zip.claude_status.installed);
        assert!(from_zip.codex_status.installed);

        // 5. Delete ZIP skill -> removed from both CLIs and SSOT
        let deleted = crate::skills::delete_skill(&db, &skills_root, &home, "sql-tuning")
            .await
            .unwrap();
        assert!(deleted);
        assert!(!home.join(".claude").join("skills").join("sql-tuning").exists());
        assert!(!home.join(".codex").join("skills").join("sql-tuning").exists());
        assert!(!skills_root.join("sql-tuning").exists());
    }

    #[tokio::test]
    async fn skills_zip_with_chinese_frontmatter_name_falls_back_to_ascii_id() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let skills_root = data_dir.join("cli_skills");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let db = CliManagerDb::open(&data_dir).await.unwrap();

        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("humanizer-zh/SKILL.md", opts).unwrap();
            std::io::Write::write_all(
                &mut zw,
                "---\nname: 中文润色助手\ndescription: 去除空话\n---\n# 正文\n".as_bytes(),
            )
            .unwrap();
            zw.finish().unwrap();
        }
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(buf.into_inner());
        let installed = crate::skills::install_from_zip(
            &db,
            &skills_root,
            &home,
            crate::skills::ZipInstallInput {
                id: None,
                filename: Some("humanizer-zh.zip".into()),
                zip_base64: b64,
                enabled_claude: true,
                enabled_codex: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(installed.id, "humanizer-zh");
        assert_eq!(installed.name, "中文润色助手");
        assert!(installed.claude_status.installed);
    }
}
