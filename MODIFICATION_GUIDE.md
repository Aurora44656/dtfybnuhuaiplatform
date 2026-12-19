## v8 更新说明（基于上游 v0.8.1 · 2026-12-18）

1. **上游基线升级 (`v0.7.9` → `v0.8.1`，合并 423 个上游提交)**：
   - 完整继承上游 `v0.8.0` / `v0.8.1` 全部功能与修复：全新统一工作区与顶栏/侧栏导航、全局与项目概览及运行资源监控、多主题配色与自定义背景、观测存储切换为不可变事件与批量投影、供应商额度重置倒计时与耗尽暂停、项目预算/API Key 额度定时重置、`wasm-release` 体积优化、Agent 提示词接入客户端与剪贴板复制修复等。
   - Rust 工具链同步升级至 `1.100.1`，补丁同步更新为 `rustls 0.23.48` 与 `TinyUFO 0.9.1`。
   - 适配上游 `stravia-admin` 拆分（`updates.rs` 与后台额度采样轮询移至 `stravia-admin`）、`backend/vendor-plugins.toml` 插件声明清单、以及 `stravia-vendor-sdk` 新描述符字段。
2. **供应商插件按需轻量化打包策略**：
   - `backend/vendor-plugins.toml` 中仅将 `base` 与自定义插件 `custom-ua` (`stravia-vendor-custom-ua`) 标记为 `bundled = true`，打包进 `stravia-desktop.exe` 主程序（zstd-19 压缩，主程序体积接近官方发行版）。
   - 其余 8 个官方 Wasm 插件（`antigravity`、`claude-code`、`command-code`、`devin`、`kiro`、`openai-codex`、`opencode-free`、`xai-grok`）在 CI 中通过 `stravia-build-vendors --only=...` 单独编译并放入便携版压缩包的 `plugins/` 目录，按需本地导入。
3. **既有自定义能力完整保留**：
   - 原生设置页签（`通用`、`网络`、`数据`、`高级`）与统计页保持与上游 100% 一致。
   - 独立监控页 `Token 校验` (`/token-audit`)、独立设置页签 `分词校验` (`?view=token-audit`) 与 `更新` (`?view=updates`，含 5 项默认关闭的外联开关及插件市场请求/连接超时配置) 全部保留并适配 `v0.8.1`。

---

# StraviaPlatform v0.7.8 定制修改说明（v5：独立设置页 + 链式块哈希 + 全后台外联开关）

基于官方 [Stravia-AI/StraviaPlatform](https://github.com/Stravia-AI/StraviaPlatform) Release `v0.7.8`（commit `69e91c2cce89413543c892770466a1e3bc1d7695`）。

## 一、核心功能总览

1. **DeepSeek-V4.1-Flash-1017（`deepseek-flash`）本地分词实时校验**
   - 集成 DeepSeek 官方 Rust 编码库（`vendor/deepseek-recipe`）与官方 V4.1 `tokenizer.json`。
   - **精确输出分词**：按 DeepSeek V4.1 官方格式完整渲染助手回复（含思考内容、DSML 工具调用 XML 标签与结束符），消除短输出/工具调用轮次的固定漏算误报。
   - **64-token 128-bit 链式块哈希缓存引擎**：以 `SHA-256` 前 128 位对每 64 个输入 token 做链式哈希，`O(当前请求块数)` 极速查表，内存效率提升约 32 倍；按 `(provider_id, actual_model)` 隔离，缓存上界计入前缀偏移与合理比例容差。

2. **独立设置标签页：「设置 -> 分词校验与隐私」（`settings?view=token-audit`）**
   - **3 种存储与落盘模式**：
     - 纯内存模式（`memory_only`）：运行与退出均不写盘；
     - **主内存模式（`flush_on_exit`，默认）**：运行期零磁盘 I/O，仅在正常退出时一次性原子写入 `data/state/token-audit-snapshot.json`；
     - 普通落盘模式（`persistent`）：每次校验后实时原子落盘。
   - **精细容量与过期控制**：
     - 内存上限可配置（默认 `2048 MB`，支持开启「不限内存」），超限时按最久未使用淘汰；
     - 缓存块过期（TTL）开关与过期分钟数（默认开启、`360` 分钟）；
     - 校验记录条数上限开关与条数（默认 `2000` 条，支持「不限条数」）；
     - 实时显示当前内存占用估算、缓存块数、记录条数、上次落盘时间，支持「立即手动落盘」和「清空缓存与记录」。
   - **启动与后台主动外联控制（全部默认关闭）**：
     - 自动检查软件更新（`product_update_auto_check_enabled`）
     - 启动/后台自动刷新插件市场（`bg_marketplace_auto_refresh_enabled`）
     - 启动/后台自动同步远程模型目录（`bg_catalog_auto_refresh_enabled`）
     - 后台自动采样供应商余额与模型清单（`bg_provider_auto_sync_enabled`）

3. **预置全部 8 个官方供应商插件 + GitHub Actions 优化**
   - 内置 Antigravity、OpenAI Codex、Claude Code、Grok、Command Code、Devin、Kiro、OpenCode Free 与 Base 插件，解压即用免安装。
   - `.github/workflows/build-win11-portable.yml`：`timeout-minutes: 360`、先打补丁并固定 mtime 再运行 `Swatinem/rust-cache@v2`，并自动在便携压缩包内附带中文 `使用说明.txt`。

## v6 更新说明（独立监控页 + 多模型分词与自动择优 + 全参数自定义）

1. **独立监控页「分词校验」（`/token-audit`）**：
   - 将原本嵌入在「用量分析（`/stats`）」底部的分词校验表独立迁移至左侧导航栏 **「监控 -> 分词校验」**。
   - 顶部汇总指标卡：筛选命中校验数、校验正常、疑似篡改、缓存异常（含疑似吞缓存总 Token 估算）。
   - 多维筛选栏：时间范围选择器（快捷 `1h / 6h / 24h / 7d / 全部` + 自定义起止时间）、模型名称搜索与下拉提示、供应商分组筛选（解析真实供应商名称）、状态/类型筛选，以及可展开的高级筛选（分词器、仅看异常开关、最小绝对差值、一键重置、CSV 导出、跳转规则设置）。
   - 交互明细：点击任意一行可展开完整拆解（Turn ID、可见正文/本地思考链/工具调用/上游思考链、完整异常列表，以及「自动择优」模式下各候选分词表的对比表），并支持服务端分页。

2. **多模型离线分词与自动择优（支持 GPT-6.2 Sol / GPT-5 / 4o / DeepSeek V4.1）**：
   - 内置三套完全离线分词器：`DeepSeek V4.1`（官方词表 + 渲染模板）、`o200k_base`、`cl100k_base`（基于 `tiktoken-rs` 离线词表）。
   - 新增 **`auto_best`（自动择优）** 模式：当模型未指定固定分词表（例如 [OpenAI GPT-6.2 Sol](https://developers.openai.com/api/docs/models/gpt-6.2-sol) 尚未公布独立离线映射表，见 [openai/tiktoken#608](https://github.com/openai/tiktoken/issues/608)）时，自动并行运行全部内置离线分词器，默认选中与上游 Usage 总绝对偏差最小的分词表，并在详情抽屉展示各候选对比。
   - 针对 OpenAI 推理模型支持自动扣除未返回明文的隐藏 `reasoning_tokens`，并按 [OpenAI Prompt Caching](https://developers.openai.com/api/docs/guides/prompt-caching) 规则默认配置 1,024-token 缓存触发阈值与 128-token 块对齐。

3. **设置页全参数自定义（`设置 -> 分词校验与隐私`）**：
   - **全局默认配置**：未配置规则模型自动校验开关、默认分词器策略（含 `自动择优` / 手动指定 / 禁用）、输入/输出容差（最小 Token 与百分比）、缓存块大小/最低阈值/超界余量、OpenAI 隐藏思考链扣除开关。
   - **按模型自定义规则**：支持增删、编辑及一键恢复默认规则；每条规则可指定模型匹配关键词、分词表、精确/参考模式，并可单独覆盖输入/输出容差、缓存参数与隐藏思考链选项（留空继承全局）。

## v7 更新说明（升级上游 v0.7.9 + 设置页拆分 + 超时自定义 + 自定义 UA 供应商插件 + 仅编译桌面版）

1. **升级底包至上游 [StraviaPlatform v0.7.9](https://github.com/Stravia-AI/StraviaPlatform/releases/tag/v0.7.9)**：
   - 完整继承路由目标共享配置/批量管理、按用途筛选供应商、压缩历史软谱系与分支跟踪、Gemini 3+/4 兼容修复、统一 `aws-lc-rs` TLS 后端以及全部 8 个官方 Wasm 插件的最新 CLI 对齐版本。
   - 原版设置的「通用」「网络」「数据」「高级」（及 Server 模式「账号」）保持与上游 100% 零改动。

2. **设置页拆分与插件页检查更新修复**：
   - 将自定义设置拆分为独立 **「分词校验」**（`?view=token-audit`）与 **「更新」**（`?view=updates`）两个标签页。
   - **「更新」标签页**集中提供 5 个默认关闭的自动检查/后台外联开关（含新增的「打开『供应商插件』页时自动检查插件更新」），并支持自定义插件市场**单次请求超时**（默认 `60s`，与上游一致）和 **TCP/TLS 连接超时**（默认留空，与上游一致）。
   - 修复「供应商插件」页进入时自动触发长耗时 GitHub 刷新导致右上角「检查更新」长期变灰的问题，并补齐 `AbortController` 离开页面自动取消机制。

3. **新增独立自定义 `User-Agent` 供应商插件（`stravia-vendor-custom-ua`）**：
   - 新增独立 Wasm 供应商插件 `backend/crates/stravia-vendor-custom-ua`，已接入 `stravia-build-vendors --all` 并随 `--features bundled-vendors` 一起内置（同时在便携包 `plugins/` 目录附带独立 `.wasm` 文件）。
   - 支持 OpenAI Chat Completions、OpenAI Responses、Anthropic Messages 三种协议，内置 Claude Code / Codex / OpenCode / DeepSeek Harness / Pi 预设，并支持自由填写自定义 `User-Agent` 及多行附加 HTTP 请求头（推理、模型发现、连接检测全链路透传）。

4. **CI 仅构建 Windows 11 amd64 桌面便携版**：
   - `.github/workflows/build-win11-portable.yml` 移除 `stravia-server` 编译，仅构建 `stravia-desktop.exe` 并内置全部插件（保留 `rust-cache` 补丁目录防覆盖逻辑）。

### v8.1 深度检查修复（2026-12-18）
- 修复 `frontend/stravia-webui/src/lib/admin-workspace.ts` 路由重写正则遗漏 `token-audit`，导致点击侧边栏「Token 校验」进入 `/admin/token-audit` 出现 404 的问题。
- 修复 `frontend/stravia-webui/src/routes/token-audit/+page.svelte` 内「分词与容差规则」按钮跳转路径未对齐 `v0.8.1` 的 `/admin/settings?view=token-audit`（改用 `settingsGroupHref('token-audit')`）。
- 将 `routes/token-audit/+page.svelte` 顶层容器替换为 `v0.8.1` 标准的 `<RoutePage>` 组件，确保页面边距、滚动与容器查询样式与其余管理页一致。

### v8.2 供应商配置体验增强（Cherry Studio 风格，2026-12-18）
- **查看、复制与微调已保存 API Key**：新增本地管理端接口 `GET /providers/{id}/credentials`（`AdminService::provider_credential_values`），进入供应商「连接设置」时自动回填已保存密钥（默认密文隐藏），`SecretInput` 新增一键复制按钮并保留眼睛显隐切换，可直接查看、复制或微调原 Key 后保存。
- **添加供应商支持先测试 Key，也支持不测试直接添加**：新增 `POST /providers/test-draft` 接口复用临时草稿连接校验；在添加供应商抽屉（`provider-editor.svelte`）底部增加「测试连接」按钮并内联展示通过/失败结果，同时「连接」按钮始终可直接提交，不强制要求先测试通过。
- **完整接口地址实时预览**：新增 `ProviderEndpointPreview` 组件，在添加与编辑供应商的 `Base URL` 输入框下方按协议（OpenAI Chat / Responses / Anthropic / Gemini，以及 `#` 结尾禁用补全）实时拼接展示最终请求地址，并支持一键复制。

### v8.3–v8.4 `custom-ua` 升级与独立 CLI 管理引擎（2026-12-18）
- **`stravia-vendor-custom-ua` 增强**：
  - 新增 `responses_normalizer.rs`：在插件内对第三方中转的 Open Responses 流式/非流式响应补齐缺失的非核心字段（如 `completed_at`、`safety_identifier`、`service_tier` 等）、补全缺失的 SSE `event:` 行并过滤 `[DONE]` 与乱序 `sequence_number`，无需修改上游 `stravia-protocol-codec`。
  - 模型发现默认补齐 `modalities: { input: ["text"], output: ["text"] }`（若上游未声明），避免新模型因 `ROUTE_PURPOSE_UNREGISTERED` 无法加入路由。
  - 新增 `webSearchMode`（`disabled` / `openai-responses` / `deepseek-responses` / `anthropic-messages`）与 `Capability::Search`，支持官 Key 中转渠道的联网搜索穿透。
  - 同步全部官方插件最新 UA 与伴随请求头预设（Claude Code / Codex / OpenCode / Antigravity / Kiro / Command Code）。
- **上游合并同步检查清单（每次合并 Stravia 新版本时必须执行）**：
  1. 核对 `backend/crates/stravia-vendor-claudecode/src/request.rs` 的 `DEFAULT_CLIENT_VERSION`、`SDK_VERSION`、`cli_user_agent` 及 `x-app` / `X-Stainless-Package-Version`；
  2. 核对 `backend/crates/stravia-vendor-codex/src/lib.rs` 与 `codex.rs` 的 `CLIENT_VERSION`、`ORIGINATOR`、`USER_AGENT_PLATFORM` 及 `originator` / `version`；
  3. 核对 `backend/crates/stravia-vendor-opencode-free/src/lib.rs` 与 `native_identity.rs` 的 `CLIENT_USER_AGENT` 及 `x-opencode-client`；
  4. 核对 `backend/crates/stravia-vendor-antigravity/src/lib.rs` 的 `CLI_USER_AGENT`、`backend/crates/stravia-vendor-kiro/src/transport.rs` 的 `SDK_USER_AGENT` / `SDK_X_AMZ_USER_AGENT`、`backend/crates/stravia-vendor-command-code/src/lib.rs` 的 `PROTOCOL_VERSION`；
  5. 同步更新 `backend/crates/stravia-vendor-custom-ua/src/lib.rs` 顶部常量、`messages/*.json` 及单测。
- **独立 Crate `backend/crates/stravia-cli-manager`（移植重构自 MIT 协议 `farion1231/cc-switch`）**：
  - 独立 SQLite 数据库 `<stravia_data_dir>/cli_manager.db` 与自动备份目录 `<stravia_data_dir>/cli_backups/`，不污染 Stravia 主库。
  - 单点挂载于 `backend/apps/stravia-server/src/admin_routes/mod.rs`（`/admin/api/cli-manager/*`）。
  - **阶段 1（一键接入与备份）**：Claude Code 与 Codex 一键无损配置写入、全选项可调、自动联动 Stravia 项目联网搜索状态、Dry-Run Diff 预览、原子写入自动备份与一键回滚。
  - **阶段 2（MCP 统一同步 + 全局 Prompts 管理）**：无损合并写入 `~/.claude.json`（`mcpServers`）与 `~/.codex/config.toml`（`[mcp_servers.*]`）、本机自动导入去重与 Diff 预览；统一管理 `~/.claude/CLAUDE.md` 与 `~/.codex/AGENTS.md`，激活/清空前自动回填未入库的本机手写提示词防丢失并生成快照备份。
  - **阶段 3（Skills 技能库与跨 CLI 分发）**：中央 SSOT 仓库 `<stravia_data_dir>/cli_skills/`，支持本机扫描导入、在线新建/编辑 `SKILL.md`、上传本地 ZIP（含 Zip Slip/Bomb 防护）与 GitHub 仓库/子目录安装；分发至 `~/.claude/skills/` 与 `~/.codex/skills/` 时优先软链接，Windows 无开发者模式权限时自动回退完整目录复制。
- **GitHub Actions 产物打包修复（`.github/workflows/build-win11-portable.yml`）**：
  - 移除冗余的 `Compress-Archive` 步骤，直接将 `dist-portable/Stravia-v0.8.1-win11-amd64-desktop-portable` 文件夹交给 `actions/upload-artifact@v4`，解决下载构建产物时嵌套两层 `.zip` 压缩包的问题。
