//! `stravia-cli-manager` Axum HTTP 路由（单点挂载于 `/admin/api/cli-manager/*`）。

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use stravia_core::db::models::RoutePurpose;

use crate::backup::{BackedUpFile, create_backup, restore_backup};
use crate::mcp;
use crate::probe;
use crate::prompts;
use crate::skills;
use crate::config_writer::{
    AppStatusSummary, CliAppId, FileDiffPreview, claude, codex,
};
use crate::db::BackupRecord;
use crate::CliManagerState;

#[derive(Debug, Serialize)]
struct ProjectContextItem {
    id: String,
    name: String,
    web_search_status: String,
    web_search_enabled: bool,
}

#[derive(Debug, Serialize)]
struct ApiKeyContextItem {
    id: String,
    name: String,
    project_id: String,
    is_enabled: bool,
    token_preview: String,
}

#[derive(Debug, Serialize)]
struct RouteModelContextItem {
    id: String,
    name: String,
}

#[derive(Debug, Serialize)]
struct ContextResponse {
    default_base_url: String,
    db_path: String,
    backup_root: String,
    global_web_search_enabled: bool,
    projects: Vec<ProjectContextItem>,
    api_keys: Vec<ApiKeyContextItem>,
    models: Vec<RouteModelContextItem>,
}

#[derive(Debug, Deserialize)]
struct AppsQuery {
    project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BackupsQuery {
    app: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApplyAppPayload {
    /// 可选：传入 Stravia API Key ID 时由后端直接安全填充真实 token，无需前端手动粘贴。
    api_key_id: Option<String>,
    claude: Option<claude::ClaudeCodeOptions>,
    codex: Option<codex::CodexOptions>,
}

#[derive(Debug, Serialize)]
struct BackupRecordView {
    id: String,
    app: String,
    reason: String,
    created_at: String,
    files: Vec<BackedUpFile>,
}

impl From<BackupRecord> for BackupRecordView {
    fn from(r: BackupRecord) -> Self {
        let files: Vec<BackedUpFile> = serde_json::from_str(&r.files_json).unwrap_or_default();
        Self {
            id: r.id,
            app: r.app,
            reason: r.reason,
            created_at: r.created_at,
            files,
        }
    }
}

#[derive(Debug, Serialize)]
struct ApplyAppResponse {
    app: CliAppId,
    backup: BackupRecordView,
    files: Vec<FileDiffPreview>,
}

fn err_response(status: StatusCode, message: impl Into<String>) -> axum::response::Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

fn mask_token(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    if chars.len() <= 10 {
        return "••••••••".to_owned();
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••{tail}")
}

fn infer_base_url(headers: &HeaderMap) -> String {
    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let host = host.trim();
        if !host.is_empty() {
            let scheme = headers
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split(',').next())
                .map(str::trim)
                .filter(|s| s.eq_ignore_ascii_case("https") || s.eq_ignore_ascii_case("http"))
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| "http".to_owned());
            return format!("{scheme}://{host}");
        }
    }
    "http://127.0.0.1:23471".to_owned()
}

async fn project_web_search_ready(state: &CliManagerState, project_id: &str) -> (String, bool) {
    match state
        .gateway
        .effective_project_config()
        .resolve_web_search(project_id)
        .await
    {
        Ok(cfg) if !cfg.enabled => ("disabled".to_owned(), false),
        Ok(cfg) => match stravia_core::web_search::has_valid_binding(&state.gateway, &cfg).await {
            Ok(true) => ("available".to_owned(), true),
            _ => ("unbound".to_owned(), false),
        },
        Err(_) => ("disabled".to_owned(), false),
    }
}

async fn get_context_handler(
    State(state): State<Arc<CliManagerState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let projects_raw = match state.gateway.storage.projects() {
        Some(store) => match store.list().await {
            Ok(list) => list,
            Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        },
        None => Vec::new(),
    };
    let mut projects = Vec::with_capacity(projects_raw.len());
    let mut any_ws_enabled = false;
    for p in projects_raw {
        let (ws_status, ws_enabled) = project_web_search_ready(&state, &p.id).await;
        any_ws_enabled |= ws_enabled;
        projects.push(ProjectContextItem {
            id: p.id,
            name: p.name,
            web_search_status: ws_status,
            web_search_enabled: ws_enabled,
        });
    }

    let keys_raw = match state.gateway.storage.api_keys() {
        Some(store) => match store.list().await {
            Ok(list) => list,
            Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        },
        None => Vec::new(),
    };
    let api_keys = keys_raw
        .into_iter()
        .map(|k| ApiKeyContextItem {
            id: k.id,
            name: k.name,
            project_id: k.project_id,
            is_enabled: k.is_enabled,
            token_preview: mask_token(&k.token),
        })
        .collect();

    let routes_raw = match state.gateway.storage.routes().list().await {
        Ok(list) => list,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let models = routes_raw
        .into_iter()
        .filter(|r| r.is_enabled && r.purpose == Some(RoutePurpose::Inference))
        .map(|r| RouteModelContextItem {
            id: r.model_id.to_string(),
            name: r.display_name.clone().unwrap_or_else(|| r.model_id.to_string()),
        })
        .collect();

    Json(ContextResponse {
        default_base_url: infer_base_url(&headers),
        db_path: db.path().to_string_lossy().into_owned(),
        backup_root: state.backup_root.to_string_lossy().into_owned(),
        global_web_search_enabled: any_ws_enabled,
        projects,
        api_keys,
        models,
    })
    .into_response()
}

async fn list_apps_handler(
    State(state): State<Arc<CliManagerState>>,
    headers: HeaderMap,
    Query(query): Query<AppsQuery>,
) -> impl IntoResponse {
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let base_url = infer_base_url(&headers);

    let ws_enabled = if let Some(pid) = query.project_id.as_deref().filter(|s| !s.trim().is_empty()) {
        project_web_search_ready(&state, pid).await.1
    } else {
        // 未指定项目时，若任意项目已启用有效联网搜索则默认联动开启
        match state.gateway.storage.projects() {
            Some(store) => match store.list().await {
                Ok(list) => {
                    let mut found = false;
                    for p in list {
                        if project_web_search_ready(&state, &p.id).await.1 {
                            found = true;
                            break;
                        }
                    }
                    found
                }
                Err(_) => false,
            },
            None => false,
        }
    };

    let mut apps: Vec<AppStatusSummary> = Vec::with_capacity(2);
    match claude::inspect(&home, &base_url) {
        Ok(s) => apps.push(s),
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
    match codex::inspect(&home, &base_url, ws_enabled) {
        Ok(s) => apps.push(s),
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }

    Json(json!({ "apps": apps })).into_response()
}

async fn resolve_key_token(
    state: &CliManagerState,
    api_key_id: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let Some(id) = api_key_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let Some(store) = state.gateway.storage.api_keys() else {
        return Ok(None);
    };
    let keys = store.list().await?;
    Ok(keys.into_iter().find(|k| k.id == id).map(|k| k.token))
}

async fn preview_app_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(app_raw): Path<String>,
    Json(mut payload): Json<ApplyAppPayload>,
) -> impl IntoResponse {
    let Some(app) = CliAppId::parse(&app_raw) else {
        return err_response(StatusCode::BAD_REQUEST, format!("unsupported CLI app `{app_raw}`"));
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let resolved_token = match resolve_key_token(&state, payload.api_key_id.as_deref()).await {
        Ok(t) => t,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let result = match app {
        CliAppId::ClaudeCode => {
            let Some(mut opts) = payload.claude.take() else {
                return err_response(StatusCode::BAD_REQUEST, "missing `claude` options");
            };
            if let Some(tok) = resolved_token
                && opts.api_key.trim().is_empty()
            {
                opts.api_key = tok;
            }
            claude::render_apply(&home, &opts)
        }
        CliAppId::Codex => {
            let Some(mut opts) = payload.codex.take() else {
                return err_response(StatusCode::BAD_REQUEST, "missing `codex` options");
            };
            if let Some(tok) = resolved_token
                && opts.api_key.trim().is_empty()
            {
                opts.api_key = tok;
            }
            codex::render_apply(&home, &opts)
        }
    };

    match result {
        Ok(files) => Json(json!({ "app": app, "files": files })).into_response(),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn apply_app_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(app_raw): Path<String>,
    Json(mut payload): Json<ApplyAppPayload>,
) -> impl IntoResponse {
    let Some(app) = CliAppId::parse(&app_raw) else {
        return err_response(StatusCode::BAD_REQUEST, format!("unsupported CLI app `{app_raw}`"));
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let resolved_token = match resolve_key_token(&state, payload.api_key_id.as_deref()).await {
        Ok(t) => t,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    // 先完成 token 注入与配置渲染校验，失败直接返回 400 且不产生无用备份快照
    let rendered_files = match app {
        CliAppId::ClaudeCode => {
            let Some(mut opts) = payload.claude.take() else {
                return err_response(StatusCode::BAD_REQUEST, "missing `claude` options");
            };
            if let Some(tok) = resolved_token
                && opts.api_key.trim().is_empty()
            {
                opts.api_key = tok;
            }
            match claude::render_apply(&home, &opts) {
                Ok(files) => files,
                Err(err) => return err_response(StatusCode::BAD_REQUEST, err.to_string()),
            }
        }
        CliAppId::Codex => {
            let Some(mut opts) = payload.codex.take() else {
                return err_response(StatusCode::BAD_REQUEST, "missing `codex` options");
            };
            if let Some(tok) = resolved_token
                && opts.api_key.trim().is_empty()
            {
                opts.api_key = tok;
            }
            match codex::render_apply(&home, &opts) {
                Ok(files) => files,
                Err(err) => return err_response(StatusCode::BAD_REQUEST, err.to_string()),
            }
        }
    };

    let target_paths: Vec<PathBuf> = rendered_files
        .iter()
        .map(|f| PathBuf::from(&f.path))
        .collect();
    let backup = match create_backup(&db, &state.backup_root, app.as_str(), "apply", &target_paths)
        .await
    {
        Ok(b) => b,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    for file in &rendered_files {
        if let Err(err) = crate::backup::atomic_write_string(std::path::Path::new(&file.path), &file.after) {
            return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
        }
    }

    Json(ApplyAppResponse {
        app,
        backup: backup.into(),
        files: rendered_files,
    })
    .into_response()
}

async fn reset_app_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(app_raw): Path<String>,
) -> impl IntoResponse {
    let Some(app) = CliAppId::parse(&app_raw) else {
        return err_response(StatusCode::BAD_REQUEST, format!("unsupported CLI app `{app_raw}`"));
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let target_paths: Vec<PathBuf> = match app {
        CliAppId::ClaudeCode => vec![claude::settings_path(&home)],
        CliAppId::Codex => {
            let mut v = vec![codex::config_toml_path(&home)];
            let auth = codex::auth_json_path(&home);
            if auth.exists() {
                v.push(auth);
            }
            v
        }
    };
    let backup = match create_backup(&db, &state.backup_root, app.as_str(), "reset", &target_paths)
        .await
    {
        Ok(b) => b,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };

    let files = match app {
        CliAppId::ClaudeCode => claude::reset(&home),
        CliAppId::Codex => codex::reset(&home),
    };
    match files {
        Ok(files) => Json(ApplyAppResponse { app, backup: backup.into(), files }).into_response(),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn list_backups_handler(
    State(state): State<Arc<CliManagerState>>,
    Query(query): Query<BackupsQuery>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match db.list_backups(query.app.as_deref(), 50).await {
        Ok(backups) => {
            let views: Vec<BackupRecordView> = backups.into_iter().map(Into::into).collect();
            Json(json!({ "backups": views })).into_response()
        }
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn restore_backup_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match restore_backup(&db, &state.backup_root, &id).await {
        Ok(actions) => Json(json!({ "restored": true, "actions": actions })).into_response(),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}


// -----------------------------------------------------------------------------
// Stage 2: 第三方 MCP 统一同步
// -----------------------------------------------------------------------------

async fn list_mcp_handler(State(state): State<Arc<CliManagerState>>) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match mcp::list_items(&db).await {
        Ok(servers) => Json(json!({
            "servers": servers,
            "claude_path": mcp::claude_mcp_path(&home).to_string_lossy(),
            "codex_path": codex::config_toml_path(&home).to_string_lossy(),
        }))
        .into_response(),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct UpsertMcpPayload {
    #[serde(flatten)]
    input: mcp::UpsertMcpInput,
    #[serde(default)]
    sync_now: bool,
}

async fn upsert_mcp_handler(
    State(state): State<Arc<CliManagerState>>,
    Json(payload): Json<UpsertMcpPayload>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let item = match mcp::upsert_item(&db, payload.input).await {
        Ok(item) => item,
        Err(err) => return err_response(StatusCode::BAD_REQUEST, err.to_string()),
    };
    if payload.sync_now {
        let home = match state.resolve_home_dir() {
            Ok(h) => h,
            Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        };
        match mcp::sync_to_disk(&db, &state.backup_root, &home).await {
            Ok(sync) => {
                let backups: Vec<BackupRecordView> =
                    sync.backups.into_iter().map(Into::into).collect();
                return Json(json!({
                    "server": item,
                    "synced": true,
                    "backups": backups,
                    "files": sync.files,
                }))
                .into_response();
            }
            Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        }
    }
    Json(json!({ "server": item, "synced": false })).into_response()
}

#[derive(Debug, Deserialize)]
struct DeleteMcpQuery {
    #[serde(default)]
    sync_now: bool,
}

async fn delete_mcp_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(id): Path<String>,
    Query(query): Query<DeleteMcpQuery>,
) -> impl IntoResponse {
    let id = id.trim_start_matches('/').to_owned();
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let deleted = match db.delete_mcp_server(&id).await {
        Ok(v) => v,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    if !deleted {
        return err_response(StatusCode::NOT_FOUND, format!("未找到 MCP `{id}`"));
    }
    if query.sync_now {
        let home = match state.resolve_home_dir() {
            Ok(h) => h,
            Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        };
        if let Err(err) = mcp::sync_to_disk(&db, &state.backup_root, &home).await {
            return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
        }
    }
    Json(json!({ "deleted": true, "id": id })).into_response()
}

async fn import_mcp_handler(State(state): State<Arc<CliManagerState>>) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match mcp::import_from_disk(&db, &home).await {
        Ok(summary) => Json(summary).into_response(),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn preview_mcp_handler(State(state): State<Arc<CliManagerState>>) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let items = match mcp::list_items(&db).await {
        Ok(items) => items,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match mcp::render_sync(&home, &items) {
        Ok(files) => Json(json!({ "files": files })).into_response(),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn sync_mcp_handler(State(state): State<Arc<CliManagerState>>) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match mcp::sync_to_disk(&db, &state.backup_root, &home).await {
        Ok(res) => {
            let backups: Vec<BackupRecordView> =
                res.backups.into_iter().map(Into::into).collect();
            Json(json!({ "backups": backups, "files": res.files })).into_response()
        }
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

// -----------------------------------------------------------------------------
// Stage 2: 全局 Prompts 提示词管理
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct PromptsQuery {
    app: Option<String>,
}

async fn list_prompts_handler(
    State(state): State<Arc<CliManagerState>>,
    Query(query): Query<PromptsQuery>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let app_filter = query.app.as_deref().and_then(CliAppId::parse);
    let prompts_list = match db.list_prompts(app_filter.map(CliAppId::as_str)).await {
        Ok(list) => list,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let claude_live = match prompts::inspect_live(&db, &home, CliAppId::ClaudeCode).await {
        Ok(s) => s,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let codex_live = match prompts::inspect_live(&db, &home, CliAppId::Codex).await {
        Ok(s) => s,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    Json(json!({
        "prompts": prompts_list,
        "live": {
            "claude-code": claude_live,
            "codex": codex_live,
        }
    }))
    .into_response()
}

async fn upsert_prompt_handler(
    State(state): State<Arc<CliManagerState>>,
    Json(input): Json<prompts::UpsertPromptInput>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let row = match prompts::upsert_prompt(&db, input).await {
        Ok(row) => row,
        Err(err) => return err_response(StatusCode::BAD_REQUEST, err.to_string()),
    };
    // 若修改的是当前已激活的提示词，自动同步写入磁盘并留存备份，避免 DB 与磁盘内容不一致
    if row.is_active
        && let Some(app) = CliAppId::parse(&row.app)
        && let Ok(home) = state.resolve_home_dir()
    {
        let path = prompts::prompt_file_path(&home, app);
        let _ = create_backup(
            &db,
            &state.backup_root,
            app.as_str(),
            "prompt_edit_sync",
            std::slice::from_ref(&path),
        )
        .await;
        if let Err(err) = crate::backup::atomic_write_string(&path, &row.content) {
            return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
        }
    }
    Json(json!({ "prompt": row })).into_response()
}

async fn delete_prompt_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match db.delete_prompt(&id).await {
        Ok(true) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Ok(false) => err_response(StatusCode::NOT_FOUND, format!("未找到提示词 `{id}`")),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn activate_prompt_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match prompts::activate_prompt(&db, &state.backup_root, &home, &id).await {
        Ok(res) => {
            let backup: BackupRecordView = res.backup.into();
            Json(json!({
                "prompt": res.prompt,
                "backfilled_prompt": res.backfilled_prompt,
                "backup": backup,
                "path": res.path,
            }))
            .into_response()
        }
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct DeactivatePromptPayload {
    app: CliAppId,
    #[serde(default)]
    clear_file: bool,
}

async fn deactivate_prompt_handler(
    State(state): State<Arc<CliManagerState>>,
    Json(payload): Json<DeactivatePromptPayload>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match prompts::deactivate_prompt(&db, &state.backup_root, &home, payload.app, payload.clear_file).await {
        Ok(res) => {
            let backup: BackupRecordView = res.backup.into();
            Json(json!({
                "app": res.app,
                "backfilled_prompt": res.backfilled_prompt,
                "backup": backup,
                "path": res.path,
            }))
            .into_response()
        }
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct ImportPromptPayload {
    app: CliAppId,
    name: Option<String>,
}

async fn import_prompt_handler(
    State(state): State<Arc<CliManagerState>>,
    Json(payload): Json<ImportPromptPayload>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match prompts::import_live_prompt(&db, &home, payload.app, payload.name).await {
        Ok(row) => Json(json!({ "prompt": row })).into_response(),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}


// =============================================================================
// 阶段 3：Skills 技能库与跨 CLI 分发
// =============================================================================

async fn list_skills_handler(State(state): State<Arc<CliManagerState>>) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match skills::list_skills_view(&db, &state.skills_root, &home).await {
        Ok(list) => Json(json!({
            "skills": list,
            "skills_root": state.skills_root.display().to_string(),
            "claude_skills_dir": skills::app_skills_dir(&home, CliAppId::ClaudeCode).display().to_string(),
            "codex_skills_dir": skills::app_skills_dir(&home, CliAppId::Codex).display().to_string(),
        }))
        .into_response(),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn get_skill_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match skills::get_skill_detail(&db, &state.skills_root, &home, &id).await {
        Ok(Some(detail)) => Json(json!({ "skill": detail })).into_response(),
        Ok(None) => err_response(StatusCode::NOT_FOUND, format!("Skill 不存在: {id}")),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn upsert_inline_skill_handler(
    State(state): State<Arc<CliManagerState>>,
    Json(payload): Json<skills::InlineSkillInput>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match skills::upsert_inline_skill(&db, &state.skills_root, &home, payload).await {
        Ok(detail) => Json(json!({ "skill": detail })).into_response(),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn scan_skills_handler(State(state): State<Arc<CliManagerState>>) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match skills::scan_and_import(&db, &state.skills_root, &home).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn import_zip_skill_handler(
    State(state): State<Arc<CliManagerState>>,
    Json(payload): Json<skills::ZipInstallInput>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match skills::install_from_zip(&db, &state.skills_root, &home, payload).await {
        Ok(skill) => Json(json!({ "skill": skill })).into_response(),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn install_github_skill_handler(
    State(state): State<Arc<CliManagerState>>,
    Json(payload): Json<skills::GithubInstallInput>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match skills::install_from_github(&db, &state.skills_root, &home, payload).await {
        Ok(skill) => Json(json!({ "skill": skill })).into_response(),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

#[derive(Debug, Deserialize)]
struct ToggleSkillPayload {
    enabled_claude: bool,
    enabled_codex: bool,
}

async fn toggle_skill_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(id): Path<String>,
    Json(payload): Json<ToggleSkillPayload>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match skills::toggle_skill_apps(
        &db,
        &state.skills_root,
        &home,
        &id,
        payload.enabled_claude,
        payload.enabled_codex,
    )
    .await
    {
        Ok(Some(skill)) => Json(json!({ "skill": skill })).into_response(),
        Ok(None) => err_response(StatusCode::NOT_FOUND, format!("Skill 不存在: {id}")),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

async fn sync_skills_handler(State(state): State<Arc<CliManagerState>>) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match skills::sync_all_skills(&db, &state.skills_root, &home).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn delete_skill_handler(
    State(state): State<Arc<CliManagerState>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let db = match state.db().await {
        Ok(db) => db,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let home = match state.resolve_home_dir() {
        Ok(h) => h,
        Err(err) => return err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    match skills::delete_skill(&db, &state.skills_root, &home, &id).await {
        Ok(true) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Ok(false) => err_response(StatusCode::NOT_FOUND, format!("Skill 不存在: {id}")),
        Err(err) => err_response(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

pub fn build_router(state: Arc<CliManagerState>) -> Router {
    Router::new()
        .route("/context", get(get_context_handler))
        .route("/apps", get(list_apps_handler))
        .route("/apps/{app}/preview", post(preview_app_handler))
        .route("/apps/{app}/apply", post(apply_app_handler))
        .route("/apps/{app}/reset", post(reset_app_handler))
        .route("/backups", get(list_backups_handler))
        .route("/backups/{id}/restore", post(restore_backup_handler))
        .route("/mcp", get(list_mcp_handler).post(upsert_mcp_handler))
        .route("/mcp/import", post(import_mcp_handler))
        .route("/mcp/preview", post(preview_mcp_handler))
        .route("/mcp/sync", post(sync_mcp_handler))
        .route("/mcp/{*id}", delete(delete_mcp_handler))
        .route("/prompts", get(list_prompts_handler).post(upsert_prompt_handler))
        .route("/prompts/deactivate", post(deactivate_prompt_handler))
        .route("/prompts/import", post(import_prompt_handler))
        .route("/prompts/{id}", delete(delete_prompt_handler))
        .route("/prompts/{id}/activate", post(activate_prompt_handler))
        .route("/skills", get(list_skills_handler).post(upsert_inline_skill_handler))
        .route("/skills/scan", post(scan_skills_handler))
        .route("/skills/import-zip", post(import_zip_skill_handler).layer(DefaultBodyLimit::max(30 * 1024 * 1024)))
        .route("/skills/install-github", post(install_github_skill_handler))
        .route("/skills/sync", post(sync_skills_handler))
        .route("/probe-custom-ua", post(probe_custom_ua_handler))
        .route("/skills/{id}", get(get_skill_handler).delete(delete_skill_handler))
        .route("/skills/{id}/toggle", post(toggle_skill_handler))
        .with_state(state)
}

async fn probe_custom_ua_handler(
    State(state): State<Arc<CliManagerState>>,
    Json(payload): Json<probe::CustomUaProbeRequest>,
) -> impl IntoResponse {
    match probe::run_custom_ua_probe(&state.gateway, payload).await {
        Ok(res) => Json(res).into_response(),
        Err(err) => err_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}
