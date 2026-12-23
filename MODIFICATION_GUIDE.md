# StraviaPlatform v0.8.4 定制版架构、功能与上游合并指南

> **当前基线**：上游 [Stravia-AI/StraviaPlatform](https://github.com/Stravia-AI/StraviaPlatform) `v0.8.4`（commit `9e0345a1`，含 `v0.8.2`–`v0.8.4` 全部上游本体与插件更新）  
> **目标产物**：Windows 11 amd64 便携桌面版（`stravia-desktop.exe`，数据自包含于 `data\` 目录，不改动上游核心业务逻辑）  
> **维护原则**：低侵入、可剥离、易合并——新增能力优先以独立 crate / 独立组件 / 独立数据库实现，上游文件仅保留最小挂载点。

---

## 一、项目组成与代码边界

### 1.1 严格零改动的上游区域（合并时无需处理冲突）
- 原生设置页签：`通用`、`网络`、`数据`、`高级`（及 Server 模式 `账号`）
- 原生统计页：`frontend/stravia-webui/src/routes/stats/+page.svelte`
- 上游核心代理调度、协议编解码器 `stravia-protocol-codec` 及主数据库表结构（不向 Stravia 主 SQLite 添加自定义表）

### 1.2 完全独立新增的模块与文件

| 模块 / 路径 | 用途说明 |
| --- | --- |
| `backend/crates/stravia-cli-manager/` | 独立 CLI 托管中心 crate（`db.rs` / `backup.rs` / `claude.rs` / `codex.rs` / `mcp.rs` / `prompts.rs` / `skills.rs` / `probe.rs` / `routes.rs` / `tests/e2e_http.rs`），使用独立库 `<data_dir>/cli_manager.db`、备份目录 `<data_dir>/cli_backups/` 与技能仓库 `<data_dir>/cli_skills/` |
| `backend/crates/stravia-vendor-custom-ua/` | 独立 Wasm 供应商插件（`lib.rs` / `responses_normalizer.rs` / `web_search.rs` / `messages/*.json`），提供多协议中转、官方 CLI UA 预设、Open Responses 中转兼容清洗与联网搜索穿透 |
| `backend/crates/stravia-core/src/token_audit.rs` | 离线多模型分词实时校验与 128-bit 链式块哈希缓存引擎（含并发安全原子落盘） |
| `backend/crates/stravia-core/assets/deepseek-v41-tokenizer.json` | DeepSeek V4.1 官方离线词表 |
| `vendor/deepseek-recipe/` | DeepSeek 官方 Rust 渲染与分词编码依赖 |
| `frontend/stravia-webui/src/routes/cli-manager/` | CLI 托管中心独立页面（`/admin/cli-manager`） |
| `frontend/stravia-webui/src/lib/components/cli-manager-mcp-tab.svelte` | CLI 托管中心：MCP 统一同步页签 |
| `frontend/stravia-webui/src/lib/components/cli-manager-prompts-tab.svelte` | CLI 托管中心：全局 Prompts 管理与回填页签 |
| `frontend/stravia-webui/src/lib/components/cli-manager-skills-tab.svelte` | CLI 托管中心：Skills 技能库与分发页签 |
| `frontend/stravia-webui/src/lib/components/custom-ua-capability-probe.svelte` | Custom UA 渠道模型能力实测面板（基础连通 / 联网搜索穿透 / 图片识别 / 工具调用） |
| `frontend/stravia-webui/src/lib/components/model-combobox.svelte` | 支持下拉筛选与自由输入模型 ID 的组合框组件 |
| `frontend/stravia-webui/src/lib/components/provider-endpoint-preview.svelte` | 供应商 `Base URL` 最终请求地址实时拼接预览与一键复制组件 |
| `frontend/stravia-webui/src/routes/token-audit/` | 独立监控页「Token 校验」（`/admin/token-audit`） |
| `frontend/stravia-webui/src/lib/components/settings/token-audit-settings.svelte` | 独立设置页签「分词校验」（`?view=token-audit`） |
| `frontend/stravia-webui/src/lib/components/settings/updates-privacy-settings.svelte` | 独立设置页签「更新」（`?view=updates`） |
| `.github/workflows/build-win11-portable.yml` | Windows 11 amd64 便携桌面版单层 ZIP 构建工作流（原上游工作流移至 `.github/workflows-upstream-disabled/`） |

### 1.3 上游文件的最小侵入挂载点

| 文件 | 改动内容与作用 |
| --- | --- |
| `Cargo.toml` / `Cargo.lock` | 注册 `stravia-cli-manager`、`stravia-vendor-custom-ua`、`vendor/deepseek-recipe` 等 workspace 成员与依赖 |
| `backend/vendor-plugins.toml` | 声明 `custom-ua` 为 `bundled = true`；仅 `base` 与 `custom-ua` 内置进主程序，其余 8 个官方插件改为独立编译放 `plugins/` |
| `backend/apps/stravia-server/Cargo.toml` | 引入 `stravia-cli-manager` 依赖 |
| `backend/apps/stravia-server/src/admin_routes/mod.rs` | 单点挂载 `/token-audit*`、`/providers/test-draft`、`/providers/{id}/credentials` 与 `.nest("/cli-manager", ...)` |
| `backend/apps/stravia-server/src/admin_routes/providers.rs` | 新增草稿连接测试与本地密钥读取 handler |
| `backend/crates/stravia-admin/src/provider_connection.rs` | 新增 `provider_credential_values()` 供本地查看/复制/微调已保存密钥 |
| `backend/crates/stravia-admin/src/runtime.rs` & `updates.rs` | 接入 `product_update_auto_check_enabled`、`bg_provider_auto_sync_enabled` 等默认关闭的外联开关 |
| `backend/crates/stravia-core/Cargo.toml` & `src/lib.rs` | 注册 `token_audit` 模块及 `tiktoken-rs` / `deepseek-recipe` 依赖 |
| `backend/crates/stravia-core/src/gateway/runtime.rs` | 初始化/加载 `token_audit` 持久化快照与配置、退出落盘钩子、以及后台目录/市场外联开关 |
| `backend/crates/stravia-core/src/gateway/provider_model_sync.rs` | 后台定时模型同步受 `bg_provider_auto_sync_enabled` 开关控制 |
| `backend/crates/stravia-core/src/plugin/marketplace/client.rs` | 支持插件市场自定义请求超时与连接超时 |
| `backend/crates/stravia-core/src/proxy/dispatcher/inference_run/engine/completion.rs` | 在响应完成节点调用 `global_token_audit().audit_completed_turn(...)` |
| `backend/crates/stravia-core/src/model_turn/live.rs` | 透出插件准备阶段具体错误详情便于排障 |
| `frontend/stravia-webui/src/lib/admin-client.ts` | 补充 `tokenAuditApi`、`cliManagerApi`、`providers.testDraft` / `credentials` 与 `AbortSignal` |
| `frontend/stravia-webui/src/lib/admin-workspace.ts` | 路由重写白名单加入 `token-audit` 与 `cli-manager` |
| `frontend/stravia-webui/src/lib/settings-groups.ts` & `routes/settings/+page.svelte` | 注册独立设置页签 `分词校验` 与 `更新` |
| `frontend/stravia-webui/src/lib/workspace-navigation.svelte.ts` | 侧边栏加入「Token 校验」与「CLI 托管」入口 |
| `frontend/stravia-webui/src/lib/components/provider-connection-view.svelte` & `provider-editor.svelte` | 挂载密钥自动回填、草稿先测后建、`ProviderEndpointPreview` 与 `CustomUaCapabilityProbe` |
| `frontend/stravia-webui/src/lib/components/provider-config-fields.svelte` & `secret-input.svelte` | 密钥输入框支持一键复制（保留显隐切换） |
| `frontend/stravia-webui/src/routes/vendor-plugins/+page.svelte` | 插件页进入时按开关决定是否自动刷新，并在离开页面时自动 abort 请求 |
| `frontend/stravia-webui/src/routes/projects/[id]/connect/+page.svelte` | 右上角增加跳转「CLI 托管中心」的快捷入口按钮 |

---

## 二、核心定制能力总览

### 1. Token 实时分词校验（`/admin/token-audit` & `设置 -> 分词校验`）
- **多模型离线分词与自动择优**：内置 `DeepSeek V4.1`（官方词表 + 含思考链/DSML 标签的完整模板）、`o200k_base`、`cl100k_base`，以及 **`auto_best`（自动择优）** 模式，自动并行比对各候选分词表并选取与上游 Usage 总绝对偏差最小的方案。
- **64-token 128-bit 链式块哈希缓存校验**：按 `(provider_id, actual_model)` 隔离，支持 OpenAI 隐藏思考链扣除与 Prompt Caching 块对齐阈值检测，快速识别虚报用量与疑似吞缓存。
- **3 种存储模式**：`memory_only`（纯内存）、`flush_on_exit`（默认，运行期零磁盘 I/O，正常退出原子写盘）、`persistent`（实时原子落盘，采用唯一 UUID 临时文件 + Windows 覆盖回退防并发冲突）。
- **多维检索与导出**：支持时间范围、模型、供应商、状态、分词器、仅看异常、最小偏差筛选，支持展开单条明细与 RFC 4180 规范 CSV 导出（完整转义 `,`、`"`、`\r`、`\n`）。

### 2. 独立更新与后台外联控制（`设置 -> 更新`）
- 集中管理 5 项默认全部关闭的外联开关：软件自动更新检查、启动/后台刷新插件市场、启动/后台同步远程模型目录、后台定时采样供应商余额与模型、进入「供应商插件」页自动刷新。
- 支持自定义插件市场单次请求超时（默认 `60s`）与 TCP/TLS 连接超时。

### 3. 供应商配置体验增强
- **明文查看、复制与微调已保存密钥**：进入已有供应商连接设置时自动回填已保存密钥（默认掩码隐藏），支持一键复制与直接微调。
- **添加供应商支持先测后建或直接保存**：抽屉底部提供「测试连接」按钮，同时「连接」按钮不强制要求先测试通过。
- **接口地址实时预览**：按协议及末尾版本段（如 `/v1`、`/v4`、`/v1beta`）或 `#` 禁用补全规则实时展示最终请求地址。

### 4. 自定义客户端中转插件（`custom-ua`）与渠道模型能力探测
- **内置 Wasm 插件 `stravia-vendor-custom-ua`**：
  - 支持 `OpenAI Chat Completions`、`OpenAI Responses`、`Anthropic Messages` 三种协议自由切换；
  - 内置同步自 Stravia 官方插件的 UA 与伴随请求头预设（Claude Code / Codex / OpenCode / Antigravity / Kiro / Command Code / DeepSeek Harness / Pi），支持自定义 UA 与多行或 JSON 格式附加请求头；
  - 内置 `responses_normalizer.rs` 清洗层，在插件内补齐第三方中转缺失的 Open Responses 必填字段、补齐 SSE `event:` 行并过滤 `[DONE]` 与乱序 `sequence_number`；
  - 支持 `webSearchMode`（关闭 / `openai-responses` / `deepseek-responses` / `anthropic-messages`）联网搜索穿透。
- **渠道模型能力实测面板（`CustomUaCapabilityProbe`）**：
  - 位于 Custom UA 供应商配置表单内，直接使用当前表单的 Base URL、Key、协议、UA 与附加头发起并发轻量化实测；
  - 覆盖 **基础连通**、**联网搜索穿透**（精准区分真实触发搜索/引用 vs 静默忽略工具）、**图片识别**（8×8 纯红 PNG Base64 校验）与 **工具调用** 4 项能力；
  - 支持下拉选择已同步模型或自由输入模型 ID，切换供应商自动丢弃过期在途响应。

### 5. CLI 托管中心（`/admin/cli-manager`）
- **一键接入与无损备份**：
  - 支持 **Claude Code**（`~/.claude/settings.json`）与 **Codex**（`~/.codex/config.toml`，`~/.codex/auth.json` 默认不写入，仅当启用 `requires_openai_auth = true` 时按需生成）无损写入与重置；
  - 写入前提供 Dry-Run Diff 预览，确认后自动在 `<data_dir>/cli_backups/` 生成快照并执行原子替换（支持 Windows 覆盖与一键回滚）；
  - Codex 自动联动所选 Stravia 项目的联网搜索路由状态，重置时保护第三方 provider 与无关 `auth.json` 密钥。
- **MCP 统一同步**：无损合并写入 `~/.claude.json`（`mcpServers`）与 `~/.codex/config.toml`（`[mcp_servers.*]`），支持从本机自动导入去重、Diff 预览与一键同步。
- **全局 Prompts 管理**：统一管理 `~/.claude/CLAUDE.md` 与 `~/.codex/AGENTS.md`；激活或清空前自动将本机未入库的手写提示词回填存档，防止误覆盖丢失。
- **Skills 技能库与跨 CLI 分发**：以 `<data_dir>/cli_skills/` 为唯一事实源，支持本机扫描导入、在线新建/编辑 `SKILL.md`、上传本地 ZIP（含 Zip Slip 与 20 MB 解压上限防护，支持中文 `name:` 自动生成安全 ASCII 目录 ID）及 GitHub 仓库/子目录安装（含流式 20 MB 下载上限）；分发至 `~/.claude/skills/` 与 `~/.codex/skills/` 时优先软链接，Windows 无开发者模式权限时自动回退完整目录复制。
- **便携目录迁移自愈**：若整包移动便携文件夹导致 `cli_manager.db` 中旧绝对路径失效，备份恢复与 Skills 同步会自动回退解析当前 `<data_dir>` 下的相对目录。

### 6. 供应商插件轻量化按需打包策略
- `stravia-desktop.exe` 主程序仅内置 `base` 与 `custom-ua` 两个 Wasm 插件，控制主程序体积接近官方发行版。
- 其余 8 个官方 Wasm 插件（`antigravity`、`claude-code`、`command-code`、`devin`、`kiro`、`openai-codex`、`opencode-free`、`xai-grok`）以及最新的 `custom-ua` 均预编译放入便携压缩包 `plugins/` 目录，按需本地导入。

---

## 三、合并上游新版本标准操作流程（SOP）

每次上游 `Stravia-AI/StraviaPlatform` 发布新版本（例如 `v0.8.2` / `v0.9.0`）时，严格按以下步骤执行：

### 第 1 步：拉取上游新 Tag 并合并
```bash
git fetch upstream --tags
git checkout -b merge-upstream-vX.Y.Z
git merge vX.Y.Z
```
- **冲突处理原则**：
  - `.github/workflows/ci*.yml` / `release.yml` 保持删除态（只保留 `.github/workflows/build-win11-portable.yml`）。
  - 独立目录（`stravia-cli-manager/`、`stravia-vendor-custom-ua/`、`token_audit.rs`、`vendor/deepseek-recipe/`、`routes/cli-manager/`、`routes/token-audit/` 等）天然零冲突。
  - 若上游改动了 `1.3 节` 中的挂载点文件，优先保留上游全部新代码，再将定制挂载语句重新接入对应位置。

### 第 2 步：核对 Rust 工具链与 `patches/*.patch` 补丁
1. 查看上游 `rust-toolchain.toml` 与根目录 `patches/` 目录，确认 Rust 版本号及需要打补丁的 crate 版本（例如 `rustls`、`rama-http-core`、`rama-http-types`、`TinyUFO`、`tauri-plugin-updater`）。
2. 同步更新 `.github/workflows/build-win11-portable.yml` 中的：
   - `dtolnay/rust-toolchain@<新版本>`
   - `Prepare patched Cargo crates` 步骤里的 `for spec in ...` 列表
   - `shared-key` 与 `dist-portable/Stravia-vX.Y.Z-...` 产物名称及 `使用说明.txt` 版本号。

### 第 3 步：核对 `backend/vendor-plugins.toml` 与插件打包清单
1. 确认 `backend/vendor-plugins.toml` 中：
   - `base` 与 `custom-ua` 保持 `bundled = true`；
   - 其余官方插件保持 `bundled = false`；
   - 若上游新增了官方插件，决定是否加入 `.github/workflows/build-win11-portable.yml` 的 `--only=...` 独立构建列表中。
2. 若上游升级了 `stravia-vendor-sdk` 的 `VendorDescriptor` / `ProviderDescriptor` / `ChannelDescriptor` 字段，同步补齐 `backend/crates/stravia-vendor-custom-ua/src/lib.rs` 中 `descriptor()` 的新字段。

### 第 4 步：双端同步官方插件 UA 与伴随请求头（必做）
对比上游官方插件源码中的最新客户端版本与请求头：
1. `backend/crates/stravia-vendor-claudecode/src/request.rs`：`CLAUDE_CODE_SDK_VERSION`、`CLAUDE_CODE_UA`、`x-app`、`x-stainless-package-version`
2. `backend/crates/stravia-vendor-codex/src/lib.rs` & `codex.rs`：`CODEX_ORIGINATOR`、`CODEX_CLIENT_VERSION`、`CODEX_UA`
3. `backend/crates/stravia-vendor-opencode-free/src/lib.rs` & `native_identity.rs`：`OPENCODE_UA`、`x-opencode-client`
4. `backend/crates/stravia-vendor-antigravity/src/client.rs`：`ANTIGRAVITY_UA`
5. `backend/crates/stravia-vendor-kiro/src/transport.rs`：`KIRO_UA`、`KIRO_X_AMZ_UA`
6. `backend/crates/stravia-vendor-command-code/src/lib.rs`：`COMMAND_CODE_VERSION`

确认变更后，**必须同时更新以下两处**（以及 `stravia-vendor-custom-ua/messages/*.json` 里的预设文案）：
- `backend/crates/stravia-vendor-custom-ua/src/lib.rs` 顶部常量
- `backend/crates/stravia-cli-manager/src/probe.rs` 顶部常量

### 第 5 步：核对核心后端与前端挂载点
- 检查 `backend/apps/stravia-server/src/admin_routes/mod.rs`：确认所有 `/token-audit*`、`/providers/test-draft`、`/providers/{id}/credentials` 与 `/cli-manager` 路由仍位于 `require_admin` 中间件保护之内。
- 检查 `backend/crates/stravia-core/src/gateway/runtime.rs` 与 `stravia-admin/src/runtime.rs`：确认上游新增的后台外联轮询（如有）是否需要接入「更新」设置页开关。
- 检查 `frontend/stravia-webui/src/lib/admin-workspace.ts` 与 `workspace-navigation.svelte.ts`：确认 `/admin/token-audit`、`/admin/cli-manager` 路由重写与导航正常。

### 第 6 步：本地全量回归验证
```bash
# 1. 后端编译检查（覆盖 stravia-core / stravia-admin / stravia-cli-manager / stravia-server）
CARGO_INCREMENTAL=0 cargo check -p stravia-server --no-default-features

# 2. 独立模块单元测试与 HTTP 端到端测试
CARGO_INCREMENTAL=0 cargo test -p stravia-cli-manager -p stravia-vendor-custom-ua

# 3. 验证 Wasm 插件构建（确认 base + custom-ua 可正常编译）
cargo run --locked -p stravia-devtools --no-default-features --bin stravia-build-vendors

# 4. 前端编译国际化、类型检查与生产构建
cd frontend/stravia-webui
bun ./scripts/compile-i18n.ts
bun --bun run svelte-check --tsconfig ./tsconfig.json
bun --bun run vite build
```
全部通过（0 errors / 0 warnings）后，推送到主分支即可自动触发 GitHub Actions 构建 Windows 11 便携桌面版单层 ZIP。

---

## 四、便携版日常覆盖升级说明

1. 关闭正在运行的 `stravia-desktop.exe`。
2. 保留原目录下的 `data\` 文件夹（内含 Stravia 主库、`cli_manager.db`、`cli_backups\`、`cli_skills\`、已导入插件与分词校验快照）。
3. 将新版便携 ZIP 解压覆盖除 `data\` 外的其余文件，双击 `start-desktop-portable.bat` 启动即可。
