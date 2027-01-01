# StraviaPlatform v0.8.4 定制版架构、功能与改动说明

> **当前基线**：上游 [Stravia-AI/StraviaPlatform](https://github.com/Stravia-AI/StraviaPlatform) `v0.8.4`（commit `9e0345a1`，含 `v0.8.2`–`v0.8.4` 全部上游本体与插件更新）  
> **当前进度**：已完成全部核心定制功能（截至 `custom-v0.8.4` 最新提交，含模型列表仅返回可用模式、供应商静默一键复制、层级额度溢出路由策略、供应商每日 1 亿+ Token 额度与 Open Responses SSE 规范化加固）  
> **目标产物**：Windows 11 amd64 便携桌面版（`stravia-desktop.exe`，数据自包含于 `data\` 目录）  
> **维护原则**：低侵入、可剥离、易合并——新增能力优先以独立 crate / 独立模块 / 独立前端组件 / `settings` 键值配置实现，不向 Stravia 主 SQLite 添加自定义表；如由其他 AI 协助合并上游新版本，请配套阅读根目录 [`AI_HANDOFF_UPSTREAM_MERGE.md`](./AI_HANDOFF_UPSTREAM_MERGE.md)。

---

## 一、项目组成与代码边界

### 1.1 严格零改动的上游区域（合并时无需处理冲突）
- 原生设置页签：`通用`、`网络`、`数据`、`高级`（及 Server 模式 `账号`）
- 原生统计页：`frontend/stravia-webui/src/routes/stats/+page.svelte`
- 上游协议编解码器 `stravia-protocol-codec` 及主数据库 Schema（不向 Stravia 主 SQLite 添加自定义表，所有新增配置均复用原生 `settings` KV 表或独立 `cli_manager.db`）

### 1.2 完全独立新增的模块与文件

| 模块 / 路径 | 用途说明 |
| --- | --- |
| `backend/crates/stravia-cli-manager/` | 独立 CLI 托管中心 crate（`db.rs` / `backup.rs` / `claude.rs` / `codex.rs` / `mcp.rs` / `prompts.rs` / `skills.rs` / `probe.rs` / `routes.rs` / `tests/e2e_http.rs`），使用独立库 `<data_dir>/cli_manager.db`、备份目录 `<data_dir>/cli_backups/` 与技能仓库 `<data_dir>/cli_skills/` |
| `backend/crates/stravia-vendor-custom-ua/` | 独立 Wasm 供应商插件（`lib.rs` / `responses_normalizer.rs` / `web_search.rs` / `messages/*.json`），提供多协议中转、官方 CLI UA 预设、Open Responses 中转 SSE 深度规范化清洗与联网搜索穿透 |
| `backend/crates/stravia-core/src/token_audit.rs` | 离线多模型分词实时校验与 128-bit 链式块哈希缓存引擎（含并发安全原子落盘） |
| `backend/crates/stravia-core/src/daily_token_quota.rs` | 供应商每日 Token 额度配置、15 分钟对齐重置窗口计算、4 种统计口径与用量评估模块（`i64` 支持 1 亿 / 十亿级额度） |
| `backend/crates/stravia-core/src/connect_timeout.rs` | 上游 TCP 建连超时（全局默认 + 单供应商覆写）、TCP 建连失败快重试策略解析与严格错误前缀分类 |
| `backend/crates/stravia-core/tests/connect_timeout.rs` | TCP 建连超时、快重试参数边界、建连错误分类与分词校验总开关集成测试（7 项用例） |
| `backend/crates/stravia-core/tests/daily_quota_and_spillover.rs` | 每日 Token 额度与层级额度溢出路由策略的端到端集成测试（16 项用例） |
| `backend/crates/stravia-core/assets/deepseek-v41-tokenizer.json` | DeepSeek V4.1 官方离线词表 |
| `vendor/deepseek-recipe/` | DeepSeek 官方 Rust 渲染与分词编码依赖 |
| `frontend/stravia-webui/src/routes/cli-manager/` | CLI 托管中心独立页面（`/admin/cli-manager`） |
| `frontend/stravia-webui/src/lib/components/cli-manager-mcp-tab.svelte` | CLI 托管中心：MCP 统一同步页签 |
| `frontend/stravia-webui/src/lib/components/cli-manager-prompts-tab.svelte` | CLI 托管中心：全局 Prompts 管理与回填页签 |
| `frontend/stravia-webui/src/lib/components/cli-manager-skills-tab.svelte` | CLI 托管中心：Skills 技能库与分发页签 |
| `frontend/stravia-webui/src/lib/components/custom-ua-capability-probe.svelte` | Custom UA 渠道模型能力实测面板（基础连通 / 联网搜索穿透 / 图片识别 / 工具调用） |
| `frontend/stravia-webui/src/lib/components/model-combobox.svelte` | 支持下拉筛选与自由输入模型 ID 的组合框组件 |
| `frontend/stravia-webui/src/lib/components/provider-endpoint-preview.svelte` | 供应商 `Base URL` 最终请求地址实时拼接预览与一键复制组件 |
| `frontend/stravia-webui/src/lib/components/provider-daily-token-quota-card.svelte` | 供应商详情页「每日 Token 额度」配置与实时进度卡片 |
| `frontend/stravia-webui/src/routes/token-audit/` | 独立监控页「Token 校验」（`/admin/token-audit`） |
| `frontend/stravia-webui/src/lib/components/settings/token-audit-settings.svelte` | 独立设置页签「分词校验」（`?view=token-audit`） |
| `frontend/stravia-webui/src/lib/components/settings/updates-privacy-settings.svelte` | 独立设置页签「更新」（`?view=updates`） |
| `.github/workflows/build-win11-portable.yml` | Windows 11 amd64 便携桌面版单层 ZIP 构建工作流（原上游工作流移至 `.github/workflows-upstream-disabled/`） |
| `MODIFICATION_GUIDE.md` / `AI_HANDOFF_UPSTREAM_MERGE.md` | 定制改动总览说明与跨 AI 上游合并交接文档 |

### 1.3 上游文件的最小侵入挂载点

| 文件 | 改动内容与作用 |
| --- | --- |
| `Cargo.toml` / `Cargo.lock` | 注册 `stravia-cli-manager`、`stravia-vendor-custom-ua`、`vendor/deepseek-recipe` 等 workspace 成员与依赖 |
| `backend/vendor-plugins.toml` | 声明 `custom-ua` 为 `bundled = true`；仅 `base` 与 `custom-ua` 内置进主程序，其余 8 个官方插件独立编译放 `plugins/` |
| `backend/apps/stravia-server/Cargo.toml` | 引入 `stravia-cli-manager` 依赖 |
| `backend/apps/stravia-server/src/admin_routes/mod.rs` | 挂载 `/token-audit*`、`/providers/test-draft`、`/providers/{id}/credentials`、`/providers/daily-token-quotas`、`/providers/{id}/daily-token-quota` 与 `.nest("/cli-manager", ...)` |
| `backend/apps/stravia-server/src/admin_routes/providers.rs` | 新增草稿连接测试、本地密钥读取以及每日 Token 额度 CRUD handler |
| `backend/crates/stravia-admin/src/lib.rs` | 导出 `CopyProviderOptions`（含 `preserve_enabled`） |
| `backend/crates/stravia-admin/src/provider_connection.rs` | 新增 `provider_credential_values()`；扩展 `copy_provider_record` 支持 `preserve_enabled`，复制/删除供应商时同步处理每日 Token 额度与单供应商 TCP 建连超时 |
| `backend/crates/stravia-admin/src/settings.rs` | 接入 `models_list_available_only`、`route_spillover_thresholds`、`upstream_connect_timeout_ms`、`provider_connect_timeouts_ms`、`upstream_connect_retry_delay_ms`、`upstream_connect_retry_max_attempts` 及每日 Token 额度 CRUD |
| `backend/crates/stravia-admin/src/connect_clients.rs` | 兼容可用模型过滤模式下的客户端模型目录展示 |
| `backend/crates/stravia-admin/src/runtime.rs` & `updates.rs` | 接入 `product_update_auto_check_enabled`、`bg_provider_auto_sync_enabled` 等默认关闭的外联开关 |
| `backend/crates/stravia-core/Cargo.toml` & `src/lib.rs` | 注册 `connect_timeout`、`token_audit`、`daily_token_quota` 模块及 `tiktoken-rs` / `deepseek-recipe` 依赖 |
| `backend/crates/stravia-core/src/db/models.rs` | `RouteSelectionStrategy` 新增 `TierQuotaSpillover`（`"tier_quota_spillover"`） |
| `backend/crates/stravia-core/src/migrations.rs` | 迁移完成后幂等同步 SQLite `models_contract_insert/update` 触发器与 Postgres `models_balance_contract` 约束以允许 `tier_quota_spillover`（不改动既有 sqlx 迁移校验和、不占用上游迁移序号） |
| `backend/crates/stravia-core/src/gateway/mod.rs` & `proxy/handler.rs` | 新增 `MODELS_LIST_AVAILABLE_ONLY_SETTING_KEY`（`models_list_available_only`）及 `/v1/models`（含 OpenAI / Anthropic / Gemini 列表接口）按当前可用性过滤逻辑 |
| `backend/crates/stravia-core/src/gateway/runtime.rs` | 初始化/加载 `token_audit` 持久化快照与配置、退出落盘钩子、以及后台目录/市场外联开关 |
| `backend/crates/stravia-core/src/gateway/provider_model_sync.rs` | 后台定时模型同步受 `bg_provider_auto_sync_enabled` 开关控制 |
| `backend/crates/stravia-core/src/router/selection.rs` | 在 `scheduling_snapshot()` 中实时评估各供应商每日 Token 额度（耗尽后加入 `allowance_suspended_providers`）并加载路由溢出阈值 |
| `backend/crates/stravia-core/src/router/selector.rs` | 实现 `TierQuotaSpillover` 完整层级溢出、连续会话/缓存粘性保留、多层级联与全层全局负载均衡算法及测试 |
| `backend/crates/stravia-core/src/plugin/marketplace/client.rs` | 支持插件市场自定义请求超时与连接超时 |
| `backend/crates/stravia-core/src/proxy/dispatcher/inference_run/engine/completion.rs` | 在响应完成节点调用 `global_token_audit().audit_completed_turn(...)` |
| `backend/crates/stravia-core/src/plugin/{execution.rs,network.rs,network/transport/{connector.rs,pool.rs,mod.rs}}` | 解析并透传 `connect_timeout` 至 DNS/TCP 拨号全链路（多 IP 共享总截止时间） |
| `backend/crates/stravia-core/src/model_turn/live.rs` | 透出插件准备阶段具体错误详情；新增仅 TCP 建连失败的原 Key 短退避快重试与独立兜底上限分支 |
| `frontend/stravia-webui/src/lib/types/route.ts` | `RouteSelectionStrategy` 增加 `'tier_quota_spillover'` |
| `frontend/stravia-webui/src/lib/admin-client.ts` | 补充 `tokenAuditApi`、`cliManagerApi`、`providers.testDraft` / `credentials` / `dailyTokenQuotas*`、`CopyProviderOptions` 与 `AbortSignal` |
| `frontend/stravia-webui/src/lib/admin-workspace.ts` | 路由重写白名单加入 `token-audit` 与 `cli-manager` |
| `frontend/stravia-webui/src/lib/settings-groups.ts` & `routes/settings/+page.svelte` | 注册独立设置页签 `分词校验` 与 `更新` |
| `frontend/stravia-webui/src/lib/workspace-navigation.svelte.ts` | 侧边栏加入「Token 校验」与「CLI 托管」入口 |
| `frontend/stravia-webui/src/routes/models/+page.svelte` | 右上角新增「模型列表返回模式」两段式切换按钮（默认全部 / 仅返回可用） |
| `frontend/stravia-webui/src/routes/providers/+page.svelte` & `[id]/+page.svelte` | 列表行右侧与详情页顶部新增「静默一键复制」按钮（自动跳转新供应商编辑页）；详情页连接视图挂载 `ProviderDailyTokenQuotaCard` |
| `frontend/stravia-webui/src/lib/components/model-editor.svelte` | 路由策略新增「层级额度溢出」与单模型溢出阈值百分比输入框（持久化到 `route_spillover_thresholds`） |
| `frontend/stravia-webui/src/lib/components/settings/proxy-settings.svelte` | 新增全局 TCP 建连超时及 TCP 建连失败原 Key 快重试（等待时间 + 独立兜底上限）配置卡片 |
| `frontend/stravia-webui/src/lib/components/provider-connection-view.svelte` & `provider-editor.svelte` | 挂载密钥自动回填、草稿先测后建、单供应商 TCP 建连超时覆写、`ProviderEndpointPreview` 与 `CustomUaCapabilityProbe` |
| `frontend/stravia-webui/src/lib/components/provider-config-fields.svelte` & `secret-input.svelte` | 密钥输入框支持一键复制（保留显隐切换） |
| `frontend/stravia-webui/src/routes/vendor-plugins/+page.svelte` | 插件页进入时按开关决定是否自动刷新，并在离开页面时自动 abort 请求 |
| `frontend/stravia-webui/src/routes/projects/[id]/connect/+page.svelte` | 右上角增加跳转「CLI 托管中心」的快捷入口按钮 |
| `frontend/stravia-webui/messages/zh-CN.json` & `en-US.json` | 补全全部定制功能的中英双语词条（修改后需运行 `bun ./scripts/compile-i18n.ts`） |

---

## 二、核心定制能力总览

### 1. 模型列表返回模式切换（`models_list_available_only`）
- 模型页右上角新增两段式切换按钮：
  - **默认模式（`false`）**：与上游一致，供应商禁用后模型不可调用，但 `/v1/models` 列表仍返回该模型。
  - **仅返回可用模式（`true`）**：仅返回当前存在至少一个有效且可用目标的模型，自动剔除所有目标已禁用、凭据失效、额度暂停或账号受限的模型。

### 2. 供应商静默一键复制
- 供应商列表每一行右侧与详情页右上角均提供显式「复制」按钮。
- 点击后直接调用 `POST /providers/{id}/copy`（携带 `append_targets: true, preserve_enabled: true`）：
  - 自动生成带复制后缀的名称；
  - 保留原供应商的启用状态、全部已绑定的模型路由目标以及每日 Token 额度配置；
  - 复制完成后静默跳转至新供应商编辑页（`/admin/providers/{newId}`），可立即改名/换 Key，也可不编辑直接使用。

### 3. 模型路由新策略：层级额度溢出（`tier_quota_spillover`）
- 适用于多层级同中转站多 Key 场景：当高优先级层出现批量额度耗尽时，避免剩余少量 Key 瞬间承压被打爆导致正在进行的上下文会话中断。
- **核心规则**：
  - 支持按模型配置溢出阈值（默认 `50%`，存储于 `route_spillover_thresholds`，判定条件 `>= 阈值%`，例如 5 个耗尽 3 个 = 60%、4 个耗尽 2 个 = 50% 均触发）。
  - 触发溢出后：新请求与并发流量自动切至下一层并在该层负载均衡；已在原层进行的连续会话（`conversation_affinity`）与可命中缓存的分支（`cache_affinity`）继续优先留在原层剩余健康目标上（若原目标已耗尽则平滑切至新激活层）。
  - **多层级联**：若下一层同样达到 `>= 阈值%`，已溢出的多层合并为会话粘性池，继续激活更下一层。
  - **全层兜底**：若所有层级均达到 `>= 阈值%`，合并所有层级剩余可用目标执行全局负载均衡（仍优先保持已有会话/缓存亲和）。

### 4. 供应商每日 Token 额度（1 亿 / 十亿级 `i64`）
- 位于供应商详情页「连接」视图，接口为 `GET /providers/daily-token-quotas`、`GET/PUT/DELETE /providers/{id}/daily-token-quota`，配置持久化于 `settings` 表的 `provider_daily_token_quotas` 键。
- **开启默认值**：上限 **99.6M Token（`99,600,000`）**、统计口径 **总 Token（含缓存读取：`input + output`）**、重置时间 **北京时间（UTC+8，偏移 `+480` 分钟）00:00**。
- **自定义选项**：快捷档位（50M / 99.6M / 100M / 200M / 500M）或任意正 `i64` 上限；4 种统计口径（`total` / `net` / `input_only` / `output_only`）；15 分钟粒度时区偏移（`-720..=840`）与 `0..=23` 点重置小时。
- **路由联动**：达到每日上限的供应商会在调度快照中被自动加入 `allowance_suspended_providers`，暂停分配直至下一重置周期，并自动计入 `tier_quota_spillover` 耗尽比例。

### 5. Token 实时分词校验（`/admin/token-audit` & `设置 -> 分词校验`）
- **多模型离线分词与自动择优**：内置 `DeepSeek V4.1`（官方词表 + 含思考链/DSML 标签的完整模板）、`o200k_base`、`cl100k_base` 以及 **`auto_best`（自动择优）** 模式。
- **64-token 128-bit 链式块哈希缓存校验**：按 `(provider_id, actual_model)` 隔离，支持 OpenAI 隐藏思考链扣除与 Prompt Caching 块对齐阈值检测。
- **3 种存储模式**：`memory_only`、`flush_on_exit`（默认，运行期零磁盘 I/O）、`persistent`（实时原子落盘）。
- **多维检索与 RFC 4180 CSV 导出**。
- **总开关（`TokenAuditConfig.enabled`）**：可在「设置 → 分词校验」顶部一键关闭，关闭后在 `audit_completed_turn` 入口直接短路返回，跳过全部分词编码与哈希计算。

### 6. 独立更新与后台外联控制（`设置 -> 更新`）
- 集中管理 5 项默认全部关闭的外联开关：软件自动更新检查、启动/后台刷新插件市场、启动/后台同步远程模型目录、后台定时采样供应商余额与模型、进入「供应商插件」页自动刷新。
- 支持自定义插件市场单次请求超时（默认 `60s`）与 TCP/TLS 连接超时。

### 7. 供应商配置体验增强
- **明文查看、复制与微调已保存密钥**：进入已有供应商连接设置时自动回填已保存密钥（默认掩码隐藏），支持一键复制与直接微调。
- **添加供应商支持先测后建或直接保存**。
- **接口地址实时预览**：按协议、末尾版本段（如 `/v1`、`/v4`、`/v1beta`）或 `#` 强制禁用补全规则实时展示最终请求地址。

### 8. 自定义客户端中转插件（`custom-ua`）与渠道模型能力探测
- 支持 `OpenAI Chat Completions`、`OpenAI Responses`、`Anthropic Messages` 三协议切换；内置官方 CLI UA 预设与多行/JSON 格式附加请求头（`#` 末尾禁用路径补全与 `probe.rs` 完全对齐）。
- `responses_normalizer.rs` 深度加固：支持流式 `Accept: text/event-stream`、补齐中转站缺失的 Open Responses 必填字段、`item_id`、`content_part` 与缺失的结束 SSE 事件、过滤 `[DONE]` 与乱序 `sequence_number`。
- 支持 `webSearchMode` 联网搜索穿透与表单内 4 项并发能力探测（基础连通 / 联网搜索穿透 / 图片识别 / 工具调用）。

### 9. CLI 托管中心（`/admin/cli-manager`）
- 一键无损写入与回滚 **Claude Code**（`~/.claude/settings.json`）与 **Codex**（`~/.codex/config.toml` / 按需 `auth.json`），支持 Dry-Run Diff 预览与自动快照备份。
- 统一管理与同步 **MCP**、**全局 Prompts**（覆盖前自动回填本机未入库手写提示词）与 **Skills 技能库**（支持本机导入、在线编辑、ZIP 上传与 GitHub 安装，含路径穿越与 20 MB 限制防护及便携目录迁移自愈）。

### 10. 供应商插件轻量化按需打包策略
- `stravia-desktop.exe` 主程序仅内置 `base` 与 `custom-ua` 两个 Wasm 插件，其余 8 个官方插件预编译放入便携包 `plugins/` 目录按需导入。

### 11. 上游 TCP 建连超时与仅 TCP 建连失败原 Key 快重试
- **全局与单供应商建连超时**：在「设置 → 代理」配置全局默认 `upstream_connect_timeout_ms`（默认 `10s`，`0` 为系统默认，范围 `0.5s..=60s`），可在单个供应商连接页单独覆写（`provider_connect_timeouts_ms`）。
- **仅 TCP 建连失败原 Key 快重试**：在「设置 → 代理」配置固定等待时间（`upstream_connect_retry_delay_ms`，默认 `300ms`，范围 `0..=10000ms`）和独立兜底上限（`upstream_connect_retry_max_attempts`，默认 `5` 次，范围 `0..=20`，`0` 为关闭）。仅匹配传输层 TCP 建连超时/建连失败；上限内原地复用当前 Key 且不消耗共享失败预算、不触发冷却，保留完整尝试日志；超出上限后记失败并切换下一个目标。

---

## 三、本地回归验证与构建命令

```bash
# 1. 后端编译检查（覆盖 stravia-core / stravia-admin / stravia-cli-manager / stravia-server）
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 cargo check -p stravia-server --lib

# 2. 核心新增功能集成测试（每日 Token 额度 + 层级额度溢出）
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 cargo test -p stravia-core --test daily_quota_and_spillover

# 3. 管理面配置、复制与阈值校验测试
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 cargo test -p stravia-admin --lib -- settings::tests::quick_copy_preserves_enabled_and_daily_token_quota_and_validates_thresholds

# 4. 独立定制 crate 单元测试与 HTTP 端到端测试
CARGO_INCREMENTAL=0 cargo test -p stravia-cli-manager -p stravia-vendor-custom-ua

# 5. 构建 Wasm 插件（验证 base + custom-ua 可正常编译）
cargo run --locked -p stravia-devtools --no-default-features --bin stravia-build-vendors

# 6. 前端国际化编译、类型检查、单测与生产构建
cd frontend/stravia-webui
bun ./scripts/compile-i18n.ts
bun --bun run svelte-check --tsconfig ./tsconfig.json
bun test test/
bun --bun run vite build
```

---

## 四、便携版日常覆盖升级说明

1. 关闭正在运行的 `stravia-desktop.exe`。
2. 保留原目录下的 `data\` 文件夹（内含 Stravia 主库、`cli_manager.db`、`cli_backups\`、`cli_skills\`、已导入插件与分词校验快照）。
3. 将新版便携 ZIP 解压覆盖除 `data\` 外的其余文件，双击 `start-desktop-portable.bat` 启动即可。

---

## 五、Bug 全面审计与回归修复记录（2026-12 补充）

本轮针对复制供应商、每日 Token 额度与分层额度溢出（`tier_quota_spillover`）完成了全链路复审，共修复 11 项功能/边界 Bug 及 1 项后端集成测试编译问题：

1. **溢出阈值 Key 对齐 (`route.id` 优先 + 兼容历史 `model_id`)**：`daily_token_quota.rs` 新增 `load_route_spillover_threshold_for_route`，`router/selection.rs` 与 `model-editor.svelte` 统一使用稳定 `route.id` 读写并清理旧 `model_id` 键。
2. **前后端配额状态字段对齐**：`admin-client.ts` 与 `provider-daily-token-quota-card.svelte` 将 `window_end_ms` 修正为与后端一致的 `reset_at_ms`，避免重置时间显示 `Invalid Date`。
3. **保存阈值防覆盖与切换模型重载**：`model-editor.svelte` 保存前先实时拉取最新 `route_spillover_thresholds` 再合并，并按 `initialModel?.id` 跟踪 hydration 状态。
4. **`/v1/models` 可用性过滤接入每日 Token 额度**：`gateway/mod.rs` 的 `filter_available_routes` 同步剔除当日 Token 已耗尽的供应商。
5. **切换供应商详情页防串值**：`provider-daily-token-quota-card.svelte` 校验 `data.provider_id === providerId` 并在就绪前禁用保存；`providers/[id]/+page.svelte` 使用 `{#key provider.id}` 强制重建卡片。
6. **删除资源自动清理孤儿配置**：删除供应商时在 `provider_connection.rs` 自动删除其每日额度配置；删除模型路由时在 `routes.rs` 清理对应 `route.id` / `model_id` 的溢出阈值键。
7. **合并池权重归一化**：`router/selector.rs` 在 `all_tiers_spilled` 及多层合并（`sticky_priorities.len() > 1`）时改用全合并池统一计算 `traffic_weights`，避免跨层优先级吞没权重。
8. **SQLite 触发器升级自检补全**：`migrations.rs` 的 `sync_sqlite_custom_route_contract_triggers` 同时校验 `models_contract_insert` 与 `models_contract_update` 均包含 `'tier_quota_spillover'`。
9. **Svelte 5 数值绑定防崩溃（Bug #9 & #10）**：新增 `frontend/stravia-webui/src/lib/daily-quota-utils.ts`（兼容 `string | number | null | undefined`），并将每日额度与溢出阈值 `<Input>` 改为 `type="text" inputmode="numeric"`，根治 `.replace()` / `.trim()` 报 `TypeError`。
10. **模型编辑页未保存检测补全（Bug #11）**：`model-editor.svelte` 的 `draftSnapshot()` 纳入 `spilloverThreshold`，仅修改阈值时也可正确触发保存按钮。
11. **集成测试编译修复（Bug #12）**：补齐 `backend/crates/stravia-admin/tests/integration/admin.rs` 中 `CopyProviderOptions` 新增字段 `preserve_enabled: false`。

新增前端与跨层契约测试文件：`frontend/stravia-webui/src/lib/daily-quota-utils.test.mjs`（可通过 `node --test frontend/stravia-webui/src/lib/daily-quota-utils.test.mjs` 运行）。


---

## 六、低落盘模式（方案 A）与 CPU/写盘/前端 Bug 修复（2027-01 补充）

### 1. 磁盘写入与低落盘模式（`settings -> 数据 -> 磁盘写入与低落盘模式`）
- **后端核心模块**：新增 `backend/crates/stravia-core/src/disk_io.rs`（设置键 `disk_io_config`，支持 `standard` / `low_io` / `minimal_disk` / `custom` 预设及热生效，无需重启）。
- **进程日志缓冲**：`backend/crates/stravia-core/src/logging.rs` 新增 `BufferedFileMakeWriter`，支持 `realtime`（实时写盘）、`buffered`（内存缓冲达到可配上限 `1~512 MB` 时一次性落盘，程序正常退出或手动触发时落盘）与 `memory_only`（纯内存丢弃文件日志，保留 stdout）。
- **资源监控环形文件**：`backend/crates/stravia-core/src/runtime_resources/mod.rs` 支持 `realtime`（每分钟落盘）、`flush_on_exit`（运行期纯内存，退出前落盘）与 `memory_only`。
- **飞行记录器分级**：`backend/crates/stravia-observation/src/flight_recorder/storage.rs` 与 `mod.rs` 新增 `FlightRecorderStorageMode`（`full` / `errors_only` 跳过正常请求 rolling 桶写盘仅保留错误固化 / `off` 关闭写盘）。
- **SQLite 主库与观测写队列（方案 A）**：
  - `backend/crates/stravia-core/src/db/mod.rs` 新增 `set_sqlite_synchronous_normal` 与 `apply_sqlite_sync_mode`，支持运行时将连接池切换为 `PRAGMA synchronous = NORMAL`（WAL 模式下由 OS 页缓存合并写盘，完整保留历史与统计）。
  - `backend/crates/stravia-observation/src/interaction_observation/writer.rs` 新增 `set_observation_batch_boost`，开启后将单批合并上限从 `6 条 / 8 KiB` 提升至 `32 条 / 64 KiB` 并主动合并，减少 SQLite 事务提交次数。
- **Admin API 与前端面板**：`backend/apps/stravia-server/src/admin_routes/mod.rs` 新增 `/disk-io/config`（GET/PUT）、`/disk-io/stats`（GET）、`/disk-io/flush`（POST）；前端新增 `frontend/stravia-webui/src/lib/components/settings/disk-io-settings.svelte` 并挂载至 `settings/+page.svelte` 数据分组。

### 2. CPU / 异常写盘 / 前端 Bug 修复
- **分词校验移出 Tokio 异步线程**：`backend/crates/stravia-core/src/proxy/dispatcher/inference_run/engine/completion.rs` 仅在 `token_audit.is_enabled()` 为真时克隆审计载荷并放入 `tokio::task::spawn_blocking`，避免 BPE 分词阻塞异步工作线程。
- **分词校验 `persistent` 模式防写放大**：`backend/crates/stravia-core/src/token_audit.rs` 新增无锁 `enabled_flag` 与 5 秒防抖间隔（`PERSISTENT_FLUSH_MIN_INTERVAL`），并将正常 `VerifiedOk` 日志从 `info` 降级为 `debug`。
- **前端数值输入 `.trim()` 崩溃修复**：`proxy-settings.svelte`（3 处）与 `provider-connection-view.svelte`（1 处）统一改为 `String(val ?? '').trim()`，避免 Svelte 5 `<Input type="number">` 绑定数值时抛出 `TypeError`。
- **供应商独立建连超时防陈旧缓存覆盖**：`provider-connection-view.svelte` 保存前先实时拉取最新 `providerConnectTimeoutsMs()` 再合并写入，避免缓存未加载或过期时覆盖其他供应商配置。

### 3. 内存峰值与闲置容量优化
- **日志缓冲刷盘后缩容**：`backend/crates/stravia-core/src/logging.rs` 在 `flush_buffer_locked()` 清空后，若 `capacity > 1 MiB` 则 `shrink_to(1 MiB)`（非缓冲模式直接 `shrink_to_fit()`），避免写满大缓冲后长期占用峰值堆内存。
- **分词审计零深拷贝复用 `Arc<AiRequest>`**：`backend/crates/stravia-core/src/proxy/dispatcher/inference_run/engine/completion.rs` 在存在 `generation_chain` 时直接 `Arc::clone(&chain.provider_request)` 传入 `spawn_blocking`，消除长上下文请求体的完整深拷贝。
- **分词审计关闭与清空释放堆容量**：`backend/crates/stravia-core/src/token_audit.rs` 在关闭总开关及 `clear_all()` 时对 `records` 与 `block_hashes` 调用 `shrink_to_fit()`。
