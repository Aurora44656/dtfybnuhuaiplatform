//! 端到端真实 HTTP 调用与响应测试（覆盖阶段 1~3 全部业务流程及 6 项深度审计修复）。
//!
//! 每个测试启动一个独立的 `stravia_core::Gateway` + `CliManagerState`（隔离 `data_dir` 与 `home_dir`），
//! 绑定本地临时端口 `127.0.0.1:0`，通过 `reqwest::Client` 发起真实 HTTP 请求并校验状态码、JSON 响应体与磁盘落盘结果。

use std::io::Write;
use std::sync::Arc;

use base64::Engine;
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use stravia_cli_manager::CliManagerState;
use stravia_core::Gateway;
use stravia_core::config::GatewayConfig;
use tempfile::TempDir;
use tokio::net::TcpListener;

struct TestServer {
    _data_dir: TempDir,
    home_dir: TempDir,
    base_url: String,
    client: Client,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_test_server() -> TestServer {
    let data_dir = tempfile::tempdir().expect("create data_dir");
    let home_dir = tempfile::tempdir().expect("create home_dir");

    let gateway = Gateway::new(GatewayConfig {
        data_dir: data_dir.path().to_owned(),
        ..Default::default()
    })
    .await
    .expect("init Gateway");

    let state = Arc::new(
        CliManagerState::new(gateway).with_home_override(home_dir.path().to_owned()),
    );
    let router = stravia_cli_manager::routes::build_router(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve");
    });

    TestServer {
        _data_dir: data_dir,
        home_dir,
        base_url: format!("http://{addr}"),
        client: Client::new(),
        handle,
    }
}

/// 案例 1（阶段 1 全链路 + Bug 1/2/3 回归）：
/// - GET /context & GET /apps
/// - POST /apps/claude-code/apply 缺少参数 -> HTTP 400 且不产生幽灵备份（Bug 3）
/// - POST /apps/codex/apply 自定义 provider_name = "my-relay" & web_search = "live" -> 落盘校验
/// - POST /apps/codex/reset -> 正确移除自定义 my-relay 且保留用户 MCP（Bug 2）
/// - 连续产生 10 份备份后恢复第 10 份（最旧）备份 -> 不会因轮转自删导致失败（Bug 1）
#[tokio::test]
async fn e2e_stage1_cli_config_writer_reset_and_backup_rotation() {
    let srv = spawn_test_server().await;
    let home = srv.home_dir.path();

    // 预置用户已有 Codex config.toml（含手写 MCP）
    let codex_dir = home.join(".codex");
    std::fs::create_dir_all(&codex_dir).unwrap();
    let initial_toml = r#"model = "o3"

[mcp_servers.user_handwritten]
type = "stdio"
command = "npx"
args = ["-y", "custom-mcp"]
"#;
    std::fs::write(codex_dir.join("config.toml"), initial_toml).unwrap();

    // 1. GET /context
    let ctx_resp = srv
        .client
        .get(format!("{}/context", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(ctx_resp.status(), StatusCode::OK);
    let ctx_json: Value = ctx_resp.json().await.unwrap();
    assert!(ctx_json["projects"].is_array());
    assert!(ctx_json["default_base_url"].is_string());

    // 2. GET /apps
    let apps_resp = srv
        .client
        .get(format!("{}/apps", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(apps_resp.status(), StatusCode::OK);
    let apps_json: Value = apps_resp.json().await.unwrap();
    assert_eq!(apps_json["apps"].as_array().unwrap().len(), 2);

    // 3. Bug 3 回归：POST /apps/claude-code/apply 缺少 claude 配置 -> 400 且不能产生备份
    let bad_resp = srv
        .client
        .post(format!("{}/apps/claude-code/apply", srv.base_url))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    let bad_body: Value = bad_resp.json().await.unwrap();
    assert!(bad_body["error"].as_str().unwrap().contains("claude"));

    let backups_after_bad: Value = srv
        .client
        .get(format!("{}/backups?app=claude-code", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        backups_after_bad["backups"].as_array().unwrap().len(),
        0,
        "400 参数错误绝不应留下多余快照"
    );

    // 4. Bug 2 回归：Codex 写入自定义 provider_name = "my-relay" + web_search = "live"
    let apply_resp = srv
        .client
        .post(format!("{}/apps/codex/apply", srv.base_url))
        .json(&json!({
            "codex": {
                "base_url": "http://127.0.0.1:23471/v1",
                "api_key": "sk-stravia-test-key",
                "provider_name": "my-relay",
                "model": "gpt-5.4",
                "reasoning_effort": "high",
                "web_search": "live",
                "disable_response_storage": true,
                "wire_api": "responses"
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(apply_resp.status(), StatusCode::OK);
    let apply_json: Value = apply_resp.json().await.unwrap();
    assert_eq!(apply_json["app"], "codex");
    // 默认模式仅修改 config.toml，不创建多余的 auth.json
    assert_eq!(apply_json["files"].as_array().unwrap().len(), 1);

    let toml_after_apply = std::fs::read_to_string(codex_dir.join("config.toml")).unwrap();
    assert!(toml_after_apply.contains("model_provider = \"my-relay\""));
    assert!(toml_after_apply.contains("[model_providers.my-relay]"));
    assert!(toml_after_apply.contains("experimental_bearer_token = \"sk-stravia-test-key\""));
    assert!(toml_after_apply.contains("web_search = \"live\""));
    assert!(toml_after_apply.contains("[mcp_servers.user_handwritten]"));
    assert!(
        !codex_dir.join("auth.json").exists(),
        "默认免 auth.json 模式下不应凭空创建 auth.json"
    );

    // 5. POST /apps/codex/reset -> 自定义 provider "my-relay" 必须被清除，手写 MCP 必须保留
    let reset_resp = srv
        .client
        .post(format!("{}/apps/codex/reset", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(reset_resp.status(), StatusCode::OK);
    let toml_after_reset = std::fs::read_to_string(codex_dir.join("config.toml")).unwrap();
    assert!(
        !toml_after_reset.contains("model_provider = \"my-relay\""),
        "自定义 model_provider 应被清除"
    );
    assert!(
        !toml_after_reset.contains("[model_providers.my-relay]"),
        "自定义 model_providers 段应被清除"
    );
    assert!(
        toml_after_reset.contains("[mcp_servers.user_handwritten]"),
        "用户手写 MCP 必须无损保留"
    );

    // 6. Bug 1 回归：制造满 10 份 Codex 备份，然后恢复第 10 份（最旧的原始快照）
    // 目前已有 2 份（第 1 份 apply 前含 model="o3"，第 2 份 reset 前含 my-relay），再 apply 8 次凑满 10 份
    for i in 1..=8 {
        let resp = srv
            .client
            .post(format!("{}/apps/codex/apply", srv.base_url))
            .json(&json!({
                "codex": {
                    "base_url": "http://127.0.0.1:23471/v1",
                    "api_key": format!("sk-iter-{i}"),
                    "provider_name": "stravia",
                    "model": format!("gpt-5.{i}"),
                    "reasoning_effort": "medium",
                    "web_search": "disabled",
                    "disable_response_storage": true,
                    "wire_api": "responses"
                }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    let backups_resp: Value = srv
        .client
        .get(format!("{}/backups?app=codex", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let backups = backups_resp["backups"].as_array().unwrap();
    assert_eq!(backups.len(), 10, "备份轮转应精确保持 10 份");
    let oldest_id = backups.last().unwrap()["id"].as_str().unwrap();

    // 恢复最旧的第 10 份备份（如果先建 pre_restore 再读文件，最旧备份会被轮转删掉而报错）
    let restore_resp = srv
        .client
        .post(format!("{}/backups/{}/restore", srv.base_url, oldest_id))
        .send()
        .await
        .unwrap();
    assert_eq!(
        restore_resp.status(),
        StatusCode::OK,
        "恢复满额第 10 份备份必须成功"
    );
    let restore_json: Value = restore_resp.json().await.unwrap();
    assert_eq!(restore_json["restored"], true);

    let restored_toml = std::fs::read_to_string(codex_dir.join("config.toml")).unwrap();
    assert!(
        restored_toml.contains("model = \"o3\""),
        "磁盘文件应完整恢复到最旧快照的原始内容"
    );
    assert!(
        !codex_dir.join("auth.json").exists(),
        "最旧快照之前不存在 auth.json，恢复后应被移除"
    );
}

/// 案例 2（阶段 2 全链路 + Bug 4a/4b/5 回归）：
/// - 新增带 `/` 与 `@` 的 scoped MCP ID（@modelcontextprotocol/filesystem），仅启用 Codex + sync_now=true
///   -> 验证 HTTP 200（Bug 4b）、Codex config.toml 已写入、且不凭空创建 ~/.claude.json（Bug 4a）
/// - DELETE /mcp/%40modelcontextprotocol%2Ffilesystem?sync_now=true -> 验证 URL 编码路由删除成功
/// - Prompts 激活回填保护 + 编辑已激活 Prompt 时自动同步磁盘（Bug 5）+ 停用清空
#[tokio::test]
async fn e2e_stage2_mcp_scoped_id_and_active_prompt_sync() {
    let srv = spawn_test_server().await;
    let home = srv.home_dir.path();

    // 1. Bug 4a & 4b 回归：新增 scoped MCP（仅开启 Codex，sync_now=true）
    let mcp_id = "@modelcontextprotocol/filesystem";
    let upsert_resp = srv
        .client
        .post(format!("{}/mcp", srv.base_url))
        .json(&json!({
            "id": mcp_id,
            "name": "Filesystem MCP",
            "description": "Local FS tools",
            "spec": {
                "type": "stdio",
                "command": "npx",
                "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"],
                "env": { "NODE_ENV": "production" }
            },
            "enabled_claude": false,
            "enabled_codex": true,
            "sync_now": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        upsert_resp.status(),
        StatusCode::OK,
        "带 @ 和 / 的 scoped MCP ID 必须被允许"
    );
    let upsert_json: Value = upsert_resp.json().await.unwrap();
    assert_eq!(upsert_json["synced"], true);
    assert_eq!(upsert_json["server"]["id"], mcp_id);

    // 验证 Bug 4a：~/.claude.json 不应被凭空创建
    assert!(
        !home.join(".claude.json").exists(),
        "未启用 Claude MCP 且原文件不存在时，不得凭空创建 ~/.claude.json"
    );

    // 验证 Codex config.toml 正确写入了该 MCP
    let codex_toml = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(codex_toml.contains("@modelcontextprotocol/filesystem"));
    assert!(codex_toml.contains("server-filesystem"));

    // 2. 删除带斜杠的 URL 编码 MCP ID（模拟前端 encodeURIComponent）
    let encoded_id = "%40modelcontextprotocol%2Ffilesystem";
    let del_resp = srv
        .client
        .delete(format!("{}/mcp/{}?sync_now=true", srv.base_url, encoded_id))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    let del_json: Value = del_resp.json().await.unwrap();
    assert_eq!(del_json["deleted"], true);
    let codex_toml_after_del = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(!codex_toml_after_del.contains("server-filesystem"));

    // 3. Prompts：预置用户手写 CLAUDE.md，测试激活时的回填保护 + 编辑激活项自动同步（Bug 5）
    let claude_dir = home.join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    std::fs::write(claude_dir.join("CLAUDE.md"), "# My Original Rules\nKeep it clean.").unwrap();

    // 创建新 Prompt
    let create_p = srv
        .client
        .post(format!("{}/prompts", srv.base_url))
        .json(&json!({
            "app": "claude-code",
            "name": "Rust Expert",
            "description": "Strict Rust guidelines",
            "content": "# Rust Expert v1\nAlways run cargo clippy."
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create_p.status(), StatusCode::OK);
    let p_json: Value = create_p.json().await.unwrap();
    let prompt_id = p_json["prompt"]["id"].as_str().unwrap().to_string();

    // 激活该 Prompt -> 应自动把原手写 CLAUDE.md 回填保存为历史预设
    let act_resp = srv
        .client
        .post(format!("{}/prompts/{}/activate", srv.base_url, prompt_id))
        .send()
        .await
        .unwrap();
    assert_eq!(act_resp.status(), StatusCode::OK);
    let act_json: Value = act_resp.json().await.unwrap();
    assert!(
        act_json["backfilled_prompt"].is_object(),
        "未纳管的手写 CLAUDE.md 激活前必须自动回填保护"
    );
    assert_eq!(
        std::fs::read_to_string(claude_dir.join("CLAUDE.md")).unwrap(),
        "# Rust Expert v1\nAlways run cargo clippy."
    );

    // Bug 5 回归：编辑已经处于激活状态的 Prompt，磁盘 CLAUDE.md 必须自动同步且 in_sync == true
    let edit_resp = srv
        .client
        .post(format!("{}/prompts", srv.base_url))
        .json(&json!({
            "id": prompt_id,
            "app": "claude-code",
            "name": "Rust Expert",
            "description": "Updated",
            "content": "# Rust Expert v2\nZero warnings allowed."
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(edit_resp.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(claude_dir.join("CLAUDE.md")).unwrap(),
        "# Rust Expert v2\nZero warnings allowed.",
        "编辑已激活的 Prompt 必须自动将新内容同步到 CLAUDE.md"
    );

    let list_p: Value = srv
        .client
        .get(format!("{}/prompts?app=claude-code", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list_p["live"]["claude-code"]["in_sync"], true, "同步后 GET /prompts 应显示 in_sync=true");

    // 停用并清空文件
    let deact_resp = srv
        .client
        .post(format!("{}/prompts/deactivate", srv.base_url))
        .json(&json!({ "app": "claude-code", "clear_file": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(deact_resp.status(), StatusCode::OK);
    assert!(!claude_dir.join("CLAUDE.md").exists());
}

/// 案例 3（阶段 3 全链路）：
/// - 预置磁盘本地 Skill -> POST /skills/scan 扫描纳管
/// - POST /skills 在线创建 SKILL.md -> GET /skills/{id} -> POST /skills/{id}/toggle 同步到 Codex
/// - POST /skills/import-zip（含嵌套目录 + Zip Slip 恶意路径 `../evil.txt`）-> 拦截恶意路径并双端同步
/// - POST /skills/sync + DELETE /skills/{id} 彻底清理
#[tokio::test]
async fn e2e_stage3_skills_scan_inline_zip_slip_and_sync() {
    let srv = spawn_test_server().await;
    let home = srv.home_dir.path();

    // 1. 预置磁盘 Skill 到 ~/.claude/skills/disk-helper/SKILL.md
    let disk_skill_dir = home.join(".claude/skills/disk-helper");
    std::fs::create_dir_all(&disk_skill_dir).unwrap();
    std::fs::write(
        disk_skill_dir.join("SKILL.md"),
        "---\nname: Disk Helper\ndescription: Pre-existing local skill\n---\n# Disk Helper\n",
    )
    .unwrap();

    // POST /skills/scan
    let scan_resp = srv
        .client
        .post(format!("{}/skills/scan", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(scan_resp.status(), StatusCode::OK);
    let scan_json: Value = scan_resp.json().await.unwrap();
    assert_eq!(scan_json["imported"], 1);

    // 2. POST /skills 在线创建（初始仅启用 Claude Code）
    let create_resp = srv
        .client
        .post(format!("{}/skills", srv.base_url))
        .json(&json!({
            "id": "code-reviewer",
            "name": "Code Reviewer",
            "skill_md_content": "---\nname: Code Reviewer\ndescription: PR review checklist\n---\n# Checklist\n1. Check edge cases.",
            "enabled_claude": true,
            "enabled_codex": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    assert!(home.join(".claude/skills/code-reviewer/SKILL.md").exists());
    assert!(!home.join(".codex/skills/code-reviewer").exists());

    // GET /skills/code-reviewer
    let detail_resp: Value = srv
        .client
        .get(format!("{}/skills/code-reviewer", srv.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        detail_resp["skill"]["skill_md_content"]
            .as_str()
            .unwrap()
            .contains("Check edge cases.")
    );

    // POST /skills/code-reviewer/toggle -> 开启 Codex 同步
    let toggle_resp = srv
        .client
        .post(format!("{}/skills/code-reviewer/toggle", srv.base_url))
        .json(&json!({ "enabled_claude": true, "enabled_codex": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(toggle_resp.status(), StatusCode::OK);
    assert!(home.join(".codex/skills/code-reviewer/SKILL.md").exists());

    // 3. POST /skills/import-zip：构造含嵌套根目录 + Zip Slip 攻击项的真实 ZIP
    let mut buf = Vec::new();
    {
        let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("bundle/SKILL.md", opts).unwrap();
        zw.write_all(b"---\nname: Zip Skill\ndescription: Imported from zip\n---\n# Body\n")
            .unwrap();
        zw.start_file("bundle/scripts/run.sh", opts).unwrap();
        zw.write_all(b"#!/bin/sh\necho ok\n").unwrap();
        // 恶意 Zip Slip 条目
        zw.start_file("../evil.txt", opts).unwrap();
        zw.write_all(b"pwned").unwrap();
        zw.finish().unwrap();
    }
    let zip_b64 = base64::engine::general_purpose::STANDARD.encode(&buf);

    let zip_resp = srv
        .client
        .post(format!("{}/skills/import-zip", srv.base_url))
        .json(&json!({
            "filename": "zip-skill.zip",
            "zip_base64": zip_b64,
            "enabled_claude": true,
            "enabled_codex": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(zip_resp.status(), StatusCode::OK);
    let zip_json: Value = zip_resp.json().await.unwrap();
    assert_eq!(zip_json["skill"]["id"], "zip-skill");
    assert!(home.join(".claude/skills/zip-skill/SKILL.md").exists());
    assert!(home.join(".codex/skills/zip-skill/scripts/run.sh").exists());
    assert!(
        !home.join("evil.txt").exists() && !home.join(".claude/skills/evil.txt").exists(),
        "Zip Slip 路径遍历必须被安全忽略"
    );

    // 4. POST /skills/sync 全量重同步 + DELETE /skills/zip-skill 清理
    let sync_resp = srv
        .client
        .post(format!("{}/skills/sync", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(sync_resp.status(), StatusCode::OK);
    let sync_json: Value = sync_resp.json().await.unwrap();
    assert_eq!(sync_json["claude_synced"], 3);
    assert_eq!(sync_json["codex_synced"], 2);

    let del_resp = srv
        .client
        .delete(format!("{}/skills/zip-skill", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    assert!(!home.join(".claude/skills/zip-skill").exists());
    assert!(!home.join(".codex/skills/zip-skill").exists());
}


/// 案例 4（Custom UA 渠道模型能力探测 E2E）：
/// 启动本地模拟中转站，校验 POST /probe-custom-ua 能正确发送官方预设 UA/伴随头，
/// 并准确识别 basic / web_search（支持与静默忽略两种场景）/ vision / tool_calling 四项能力。
#[tokio::test]
async fn e2e_custom_ua_capability_probe() {
    use axum::http::HeaderMap;
    use axum::routing::post;
    use axum::{Json, Router};

    async fn mock_responses(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
        let ua = headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(ua.contains("codex-tui/"), "应携带 Codex 官方预设 UA，实际: {ua}");
        assert_eq!(
            headers.get("originator").and_then(|v| v.to_str().ok()),
            Some("codex-tui")
        );

        let has_web_search = body
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|t| t.get("type").and_then(Value::as_str) == Some("web_search")));
        let has_function_tool = body
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|t| t.get("type").and_then(Value::as_str) == Some("function")));
        let has_image = body.to_string().contains("input_image");

        if has_web_search {
            if body.get("model").and_then(Value::as_str) == Some("gpt-no-search") {
                // 模拟中转站静默忽略搜索工具，仅返回纯文本
                return Json(json!({
                    "id": "resp_nos",
                    "output": [{
                        "type": "message",
                        "content": [{ "type": "output_text", "text": "Rust 1.80 is stable." }]
                    }]
                }));
            }
            return Json(json!({
                "id": "resp_ws",
                "output": [
                    { "type": "web_search_call", "status": "completed" },
                    {
                        "type": "message",
                        "content": [{
                            "type": "output_text",
                            "text": "Latest Rust is 1.90.",
                            "annotations": [{ "type": "url_citation", "url": "https://www.rust-lang.org" }]
                        }]
                    }
                ]
            }));
        }

        if has_function_tool {
            return Json(json!({
                "id": "resp_tool",
                "output": [{
                    "type": "function_call",
                    "name": "get_weather",
                    "arguments": "{\"city\":\"Tokyo\"}"
                }]
            }));
        }

        if has_image {
            return Json(json!({
                "id": "resp_vis",
                "output": [{
                    "type": "message",
                    "content": [{ "type": "output_text", "text": "red" }]
                }]
            }));
        }

        Json(json!({
            "id": "resp_ok",
            "output": [{
                "type": "message",
                "content": [{ "type": "output_text", "text": "OK" }]
            }]
        }))
    }

    let mock_router = Router::new().route("/v1/responses", post(mock_responses));
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_handle = tokio::spawn(async move {
        axum::serve(mock_listener, mock_router).await.unwrap();
    });

    let srv = spawn_test_server().await;

    // 1. 全能力均支持的模型
    let resp = srv
        .client
        .post(format!("{}/probe-custom-ua", srv.base_url))
        .json(&json!({
            "base_url": format!("http://{mock_addr}/v1"),
            "api_key": "sk-relay-demo",
            "protocol_mode": "openai-responses",
            "user_agent_preset": "codex",
            "web_search_mode": "openai-responses",
            "model": "gpt-5.4",
            "tests": ["basic", "web_search", "vision", "tool_calling"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert!(body["resolved_user_agent"].as_str().unwrap().contains("codex-tui/"));
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    for item in results {
        assert_eq!(item["status"], "supported", "意外结果: {item}");
    }

    // 2. 模拟静默忽略搜索工具的中转模型 -> web_search 应判定为 degraded
    let resp2 = srv
        .client
        .post(format!("{}/probe-custom-ua", srv.base_url))
        .json(&json!({
            "base_url": format!("http://{mock_addr}/v1"),
            "api_key": "sk-relay-demo",
            "protocol_mode": "openai-responses",
            "user_agent_preset": "codex",
            "web_search_mode": "openai-responses",
            "model": "gpt-no-search",
            "tests": ["web_search"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2: Value = resp2.json().await.unwrap();
    assert_eq!(body2["results"][0]["status"], "degraded");

    mock_handle.abort();
}
