# StraviaPlatform v0.7.8 定制修改说明（v2 完整修复 + 插件预置 + 自动更新开关）

基于官方 [Stravia-AI/StraviaPlatform](https://github.com/Stravia-AI/StraviaPlatform) Release `v0.7.8`（commit `69e91c2cce89413543c892770466a1e3bc1d7695`）。

## 一、核心新增功能

1. **DeepSeek-V4.1-Flash-1017（`deepseek-flash`）本地分词实时校验**
   - 集成 DeepSeek 官方 Rust 编码库（`vendor/deepseek-recipe`）与官方 V4.1 `tokenizer.json`（`backend/crates/stravia-core/assets/deepseek-v41-tokenizer.json`）。
   - 核心逻辑：`backend/crates/stravia-core/src/token_audit.rs`，在 `completion.rs` 优先取发往上游的最终 `provider_request` 进行离线分词，计算本地输入 Token、输出 Token（正文 / 思考 / 工具调用）以及按 `(provider_id, actual_model)` 隔离的 64-token 块对齐缓存前缀上界（LCP）。
   - 管理接口：`GET /api/v1/token-audit`（`backend/apps/stravia-server/src/admin_routes/mod.rs`）。
   - 前端面板：`frontend/stravia-webui/src/routes/stats/+page.svelte` 底部实时展示校验结果与异常明细。

2. **预置全部 8 个官方供应商插件（免安装，开箱即用）**
   - 在 `backend/apps/stravia-desktop/Cargo.toml` 新增 `bundled-vendors` feature（转发至 `stravia-core/bundled-vendors` 与 `stravia-server/bundled-vendors`）。
   - GitHub Actions 构建时先编译全部官方 Wasm 插件（`cargo run -p stravia-vendor-base --bin stravia-build-vendors -- --all`），并以 `--features bundled-vendors` 内置打包进 `stravia-desktop.exe` 与 `stravia-server.exe`。
   - 启动即自带最新内置版：**Antigravity**、**OpenAI Codex**、**Claude Code**、**Grok**、**Command Code**、**Devin**、**Kiro**、**OpenCode Free** 与基础插件 **Base**。

3. **「自动检查更新」设置开关（默认关闭）**
   - 后端：`backend/crates/stravia-core/src/admin/updates.rs` 新增持久化配置键 `product_update_auto_check_enabled`（默认 `false`）。关闭状态下，启动和后台定时触发的 `UpdateCheckMode::Automatic` 不会发起任何联网更新检查；手动点击「立即检查更新」（`UpdateCheckMode::Manual`）仍可正常使用。
   - 前端：`frontend/stravia-webui/src/lib/components/product-update-settings.svelte` 在「设置 -> 更新」区域新增「自动检查更新」开关（默认关闭）。

## 二、v2 全面代码审查修复项

- **修复前端接口路径重复拼接与 `.data` 重复解包**：`frontend/stravia-webui/src/lib/admin-client.ts` 的 `listTokenAudits()` 改为 `request<TokenAuditRecord[]>('GET', '/token-audit')`，解决页面提示「加载本地分词校验记录失败」。
- **修复 Anthropic 协议（Claude Code）工具返回漏算**：`token_audit.rs` 在解析 `Role::User` 时正确拆分 `ContentBlock::ToolResult` / `ServerToolResult` 为 `InputMessage::Tool`。
- **修复上游未返回 Usage（全 0）误报篡改**：新增 `usage_missing` 状态（前端显示「上游未返回 Usage」）。
- **修复跨供应商缓存误报与工具调用潜在重复计数**：LCP 缓存历史按 `provider_id + actual_model` 隔离；输出与助手历史避免同时累加 `ToolUse` block 与 `item.tool_calls`。
- **统一前后端标红容差阈值 & 显示具体报错信息**：前端标红改为与后端一致的 `max(10, 5%)` / `max(8, 5%)`，失败时展示具体错误详情。
- **优化 GitHub Actions 构建配置**：`.github/workflows/build-win11-portable.yml` 超时改为 `360` 分钟，接入 `Swatinem/rust-cache@v2` 缓存编译产物，并自动在便携压缩包内生成 `使用说明.txt`。
