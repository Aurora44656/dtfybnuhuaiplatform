# AI 交接文档：上游版本合并与定制能力迁移指南（AI Handoff Runbook）

> **用途**：供维护者或后续接手的 AI 工程师在合并上游 [Stravia-AI/StraviaPlatform](https://github.com/Stravia-AI/StraviaPlatform) 新版本（如 `v0.8.5`、`v0.9.0`+）时，按步骤完成分支拉取、分层解冲突、不变量核对、全量回归验证与便携版工作流同步。  
> **当前基线**：上游 `v0.8.4`（commit `9e0345a1`）  
> **当前定制分支**：`custom-v0.8.4`（已同步至 TCP 建连超时 / 快重试 / 分词校验总开关及审计修复基线）

---

## 1. 定制提交谱系（相对于上游 `9e0345a1`）

按时间倒序，以下提交谱系完整承载了当前全部定制能力与审计修复（便于 `git merge` 对照或在极端冲突时按特性 `cherry-pick`）：

| Commit | 主题 | 涉及核心能力 |
| --- | --- | --- |
| `e97a90e8` | `feat: add TCP connect fast same-key retry settings and token audit master toggle` | 仅 TCP 建连失败原 Key 短退避快重试（含退避时间与独立兜底上限设置）与本地分词校验总开关（`TokenAuditConfig.enabled`） |
| `0c4755a5` | `feat: add global & per-provider TCP connect_timeout and fix Codex CLI manager options` | 全局默认 10s + 单供应商可覆盖 TCP 建连超时（`connect_timeout.rs` + 传输层截止时间透传）与 CLI 托管中心 Codex 历史问题修复 |
| `b4a58097` | `fix: sync daily token quota suspension, provider detail state/layout, probe proxy, and case-insensitive UA headers` | 每日额度耗尽实时同步至供应商 DTO 与模型目标状态（`allowance_suspended`）、修复供应商详情页切换状态/布局异常、探测请求接入代理配置、`custom-ua` 与 `probe` 的 `User-Agent`/附加头大小写不敏感去重覆盖 |
| `1462f6be` | `fix: resolve 11 audited quota/spillover/UI bugs and admin test compilation` | 11 项额度/溢出/UI 边界修复、`daily-quota-utils.ts` 抽离与静态契约测试、`stravia-admin` 集成测试编译修复 |
| `b0262c7a` | `fix(migrations): allow tier_quota_spillover in SQLite/Postgres route contract triggers` | SQLite `INSERT/UPDATE` 路由契约触发器与 Postgres 约束同步允许 `tier_quota_spillover`（基于 `pool.begin_write()`，零上游迁移修改） |
| `53ee0ba9` | `docs: update MODIFICATION_GUIDE.md and add AI_HANDOFF_UPSTREAM_MERGE.md` | 定制修改指南与上游合并交接文档初版 |
| `fa3322b4` | `feat: add provider silent quick-copy, tier quota spillover routing, and configurable 100M+ daily token quota` | 供应商静默一键复制 + 层级额度溢出路由（`tier_quota_spillover`） + 每日 1 亿+ Token 额度配置与调度联动 |
| `2f9c1ae9` | `feat(models): add available-only model list return mode toggle` | 模型列表仅返回可用模型开关（`models_list_available_only`）与前端右上角两段式切换按钮 |
| `f01cba01` | `fix(custom-ua): auto-synthesize missing item_id, content_part, and closing SSE events` | `custom-ua` 插件 Open Responses SSE 缺失事件自动补全 |
| `3828eac3` | `fix(custom-ua): harden Open Responses SSE normalizer and streaming Accept header` | `custom-ua` 插件流式 `Accept` 头与 SSE 清洗加固 |
| `11cbfa50` | `fix: align custom-ua/probe URL # suffix & JSON extraHeaders and clean preview timer` | `#` 末尾禁用路径补全与 JSON 格式附加请求头在插件和探测端对齐 |
| `1b25e9f7` | `chore: merge upstream v0.8.4 (9e0345a1) and sync Antigravity 1.6.1 / Kiro 3.13.0 UA & updater patch` | v0.8.1 全部基础定制（`stravia-cli-manager`、`stravia-vendor-custom-ua`、`token_audit`、更新外联开关、密钥查看/草稿测试、Win11 便携版工作流）合入 `v0.8.4` |

---

## 2. 必须守住的核心不变量（Invariants）

合并上游代码时，**以下 10 条不变量绝对不可破坏**：

1. **零主库 Schema 侵入**：禁止向 Stravia 主 SQLite 添加自定义表、修改上游既有 `sqlx` migration 文件或占用上游迁移序号。
   - 新增开关/配置统一存放于原生 `settings` KV 表：
     - `models_list_available_only`（`"true"` / `"false"`，默认 `"false"`）
     - `provider_daily_token_quotas`（JSON `BTreeMap<provider_id, ProviderDailyTokenQuotaConfig>`）
     - `route_spillover_thresholds`（JSON `BTreeMap<route_id, u8>`，校验范围 `1..=100`）
     - `upstream_connect_timeout_ms`（全局 TCP 建连超时毫秒，默认 `10000`，`0` 为系统默认，非零合法范围 `500..=60000`）
     - `provider_connect_timeouts_ms`（单供应商 TCP 建连超时覆写 JSON `BTreeMap<provider_id, u64>`，缺省键继承全局）
     - `upstream_connect_retry_delay_ms`（TCP 建连失败原 Key 快重试退避毫秒，默认 `300`，合法范围 `0..=10000`）
     - `upstream_connect_retry_max_attempts`（TCP 建连失败原 Key 快重试独立兜底上限，默认 `5`，合法范围 `0..=20`，`0` 为关闭快重试回退原路由重试策略）
     - `token_audit_config` 新增 `enabled: bool`（默认 `true`，向后兼容旧版缺省字段；关闭后在 `audit_completed_turn` 与 `resolve_rule` 入口零开销短路，跳过全部本地分词与 SHA256 计算）
     - `product_update_auto_check_enabled`、`bg_provider_auto_sync_enabled` 等外联开关（均默认关闭）
   - `migrations.rs` 中的 `sync_sqlite_custom_route_contract_triggers`（使用 `pool.begin_write()`）与 `sync_postgres_custom_route_contract_constraint` 必须同时覆盖 `INSERT` 和 `UPDATE`，允许 `tier_quota_spillover`。若上游新迁移给 `models_contract_insert/update` 触发器增加了新列校验，须同步更新这两段 SQL。
   - CLI 托管中心数据完全隔离在 `<data_dir>/cli_manager.db`。
2. **供应商每日 Token 额度默认值、精度与全链路联动**：
   - 数值字段必须使用 `i64`（严禁降级为 `i32`/`u32`，需无损支持 1 亿、十亿级上限）。
   - 开启默认值固定为：`daily_token_limit = 99_600_000`（99.6M）、`count_mode = Total`（含缓存读取：`net_input + cache_read + output`）、`reset_tz_offset_minutes = 480`（北京时间 UTC+8）、`reset_hour = 0`（00:00 重置）。
   - 窗口边界必须与 15 分钟（`StatsWindow::BASE_BUCKET_MS`）对齐，确保命中底层聚合表。
   - **三处联动缺一不可**：
     1. 调度层（`router/selection.rs`）：耗尽供应商进入 `allowance_suspended_providers`，不再分配新流量；
     2. 模型列表层（`gateway/mod.rs`、`proxy/handler.rs`）：当 `models_list_available_only == "true"` 时，过滤掉所有目标均因额度耗尽而不可用的路由；
     3. 管理面状态层（`stravia-admin/src/routes.rs`、`routes/model_records.rs`、`admin_routes/providers.rs`）：模型页目标状态与供应商 DTO 必须实时反映每日额度耗尽暂停，不得继续误显“正常”。
3. **层级额度溢出（`tier_quota_spillover`）语义**：
   - 默认阈值 `50%`，触发条件严格为 **`>= 阈值%`**（例如 4 耗尽 2 = 50% 触发；5 耗尽 3 = 60% 触发；5 耗尽 2 = 40% 不触发）。
   - 触发溢出后：新请求/并发流量进入下一激活层做负载均衡；原层的 `conversation_affinity` 与 `cache_affinity` 若指向仍健康的目标，必须继续留在原层。
   - 多层级联：上层与次层均 `>= 阈值%` 时合并为粘性池，激活更下一层；所有层均 `>= 阈值%` 时合并全量健康目标全局负载均衡。
   - 前端路由阈值映射必须以 `route.id` 为键（统一走 `frontend/stravia-webui/src/lib/daily-quota-utils.ts`）。
4. **供应商静默一键复制语义**：
   - 列表行右侧与详情页顶部按钮调用复制时传 `{ append_targets: true, preserve_enabled: true }`，复制成功后直接跳转到 `/admin/providers/{newId}`，不弹窗二次确认。
   - 后端 `copy_provider()` 无参旧接口仍保持 `preserve_enabled = false`（向后兼容上游既有逻辑），并同步复制 `provider_daily_token_quotas` 与 `provider_connect_timeouts_ms` 中原供应商配置（删除供应商时同步清理两项键）。
5. **供应商详情页状态同步与布局稳定性**：
   - 切换供应商或标签页时，`provider-connection-view.svelte`、`provider-daily-token-quota-card.svelte`、`providers/[id]/+page.svelte` 必须正确重置/同步响应式状态，避免进入详情页时卡片空白、需要切标签页再切回才显示的回归。
6. **模型列表仅返回可用模式**：
   - 当 `models_list_available_only == "true"` 时，OpenAI / Anthropic / Gemini 的模型列表接口仅返回当前存在可用目标的路由；默认 `"false"` 保持与上游完全一致。
7. **默认静默无后台外联**：
   - 若上游在 `gateway/runtime.rs`、`provider_model_sync.rs`、`plugin/marketplace/client.rs`、`stravia-admin/src/runtime.rs` 或 `updates.rs` 中新增了后台自动轮询、市场拉取或遥测/检查更新任务，必须评估并接入「更新」设置页开关，确保默认关闭。
8. **`custom-ua` 与 `probe` 双端一致性（UA、大小写覆盖、代理、`#` 路径、SSE）**：
   - `stravia-vendor-custom-ua/src/lib.rs` 与 `stravia-cli-manager/src/probe.rs` 顶部的官方 CLI UA 常量与伴随请求头必须与上游官方插件源码保持同步。
   - 用户在 `extraHeaders` 中自定义的请求头（含 `User-Agent` / `user-agent`）必须按**大小写不敏感**覆盖默认预设头，禁止发出重复请求头。
   - `probe.rs` 必须正确读取并遵循供应商配置的代理模式（系统代理 / 指定代理 / 直连），且 URL 末尾 `#` 禁用路径补全逻辑与 `custom-ua` 完全一致。
9. **随附插件策略（保持上游 v0.8.4+ 默认）**：
   - `backend/vendor-plugins.toml` 仅保留 `base` 与 `custom-ua` 为 `bundled = true`；其余官方插件均不设 `bundled = true`，由工作流独立构建并复制到便携包 `plugins/` 目录。
   - 遵循上游 v0.8.4+ 约定：随附插件隐藏卸载按钮、支持本地 `.wasm` 覆盖及“恢复程序随附版本”。
10. **CI 工作流精简与补丁目录**：
    - 上游 `.github/workflows/ci*.yml`、`release.yml` 保持移至 `.github/workflows-upstream-disabled/`，仅保留 `.github/workflows/build-win11-portable.yml`。

---

## 3. 合并上游新版本标准执行流程（Step-by-Step）

### Step 0：合并前准备与基线快照（必须先做）

```bash
# 1. 确认工作区干净，记录当前 HEAD
git status -sb
git rev-parse --short HEAD

# 2. 检查远程仓库名称（本仓库默认 origin 即指向 Stravia-AI/StraviaPlatform）
git remote -v
# 若 origin 是你自己的 fork，请先添加上游：
# git remote add upstream https://github.com/Stravia-AI/StraviaPlatform.git
```

### Step 1：拉取上游最新代码并建立新版本合并分支

> 以下 `<UPSTREAM_REMOTE>` 按 `git remote -v` 实际结果填 `origin` 或 `upstream`；`<NEW_TAG>` 为目标版本（如 `v0.8.5` 或具体 commit）。

```bash
# 拉取上游分支与标签
git fetch <UPSTREAM_REMOTE> --tags

# 先查看上游从 9e0345a1 到新版本改了哪些关键目录（重点看 migrations、router、admin、webui、vendor-sdk、patches）
git log --oneline 9e0345a1..<NEW_TAG>
git diff --stat 9e0345a1..<NEW_TAG> -- \
  rust-toolchain.toml patches/ Cargo.toml backend/vendor-plugins.toml \
  backend/crates/stravia-core/src/migrations.rs \
  backend/crates/stravia-core/src/router/ \
  backend/crates/stravia-vendor-sdk/ \
  frontend/stravia-webui/src/routes/

# 基于当前定制分支创建新版本分支并执行合并
git checkout -b custom-<NEW_TAG> custom-v0.8.4
git merge <NEW_TAG>
```

### Step 2：按文件风险分层解决冲突

#### A. 纯独立新增文件（理论上零冲突，直接保留）
- 后端独立 crate 与模块：
  - `backend/crates/stravia-cli-manager/**`
  - `backend/crates/stravia-vendor-custom-ua/**`
  - `backend/crates/stravia-core/src/token_audit.rs`
  - `backend/crates/stravia-core/src/daily_token_quota.rs`
  - `backend/crates/stravia-core/src/connect_timeout.rs`
  - `backend/crates/stravia-core/tests/daily_quota_and_spillover.rs`
  - `backend/crates/stravia-core/tests/connect_timeout.rs`
  - `backend/crates/stravia-core/assets/deepseek-v41-tokenizer.json`
  - `vendor/deepseek-recipe/**`
- 前端独立页面、组件与工具：
  - `frontend/stravia-webui/src/routes/cli-manager/**`
  - `frontend/stravia-webui/src/routes/token-audit/**`
  - `frontend/stravia-webui/src/lib/components/cli-manager-mcp-tab.svelte`
  - `frontend/stravia-webui/src/lib/components/cli-manager-prompts-tab.svelte`
  - `frontend/stravia-webui/src/lib/components/cli-manager-skills-tab.svelte`
  - `frontend/stravia-webui/src/lib/components/custom-ua-capability-probe.svelte`
  - `frontend/stravia-webui/src/lib/components/model-combobox.svelte`
  - `frontend/stravia-webui/src/lib/components/provider-endpoint-preview.svelte`
  - `frontend/stravia-webui/src/lib/components/provider-daily-token-quota-card.svelte`
  - `frontend/stravia-webui/src/lib/components/settings/token-audit-settings.svelte`
  - `frontend/stravia-webui/src/lib/components/settings/updates-privacy-settings.svelte`
  - `frontend/stravia-webui/src/lib/daily-quota-utils.ts`
  - `frontend/stravia-webui/src/lib/daily-quota-utils.test.mjs`
- 工作流与文档：
  - `.github/workflows/build-win11-portable.yml`
  - `MODIFICATION_GUIDE.md`、`AI_HANDOFF_UPSTREAM_MERGE.md`

#### B. 高频上游挂载点（核心原则：**先完整采纳上游新逻辑，再把定制挂载点无损接回**）

1. **Workspace 与依赖清单**：
   - `Cargo.toml`、`Cargo.lock`、`backend/apps/stravia-server/Cargo.toml`、`backend/crates/stravia-core/Cargo.toml`：保留 `stravia-cli-manager`、`stravia-vendor-custom-ua` 成员及 `deepseek-recipe` 依赖，以 `cargo metadata` / `cargo check` 验证无依赖冲突。
   - `backend/vendor-plugins.toml`：采纳上游新增官方插件（不加 `bundled = true`），保留 `base` 与 `custom-ua` 的 `bundled = true`。

2. **数据库契约与路由调度层（`stravia-core`）**：
   - `backend/crates/stravia-core/src/lib.rs`：保留 `connect_timeout`、`daily_token_quota`、`token_audit` 导出。
   - `backend/crates/stravia-core/src/plugin/{execution.rs,network.rs,network/transport/{connector.rs,pool.rs,mod.rs}}`：保留 `connect_timeout` 透传与多 IP 截止时间切分。
   - `backend/crates/stravia-core/src/db/models.rs`：保留 `RouteSelectionStrategy::TierQuotaSpillover`。
   - `backend/crates/stravia-core/src/migrations.rs`：保留 `sync_sqlite_custom_route_contract_triggers`（`INSERT` + `UPDATE`，使用 `pool.begin_write()`）与 `sync_postgres_custom_route_contract_constraint`；**重点检查上游新版本有没有修改 `models_contract_insert/update` 触发器列定义**，如有必须同步对齐。
   - `backend/crates/stravia-core/src/router/selection.rs`：在 `scheduling_snapshot()` 中保留每日 Token 额度评估（写 `allowance_suspended_providers`）和 `load_route_spillover_threshold()` 调用。
   - `backend/crates/stravia-core/src/router/selector.rs`：保留 `spillover_threshold_percent`、`SpilloverRole`、`all_tiers_spilled` 及 `TierQuotaSpillover` 分支；若上游调整了 `RouteAttemptPolicy` 字段，同步更新测试辅助函数。

3. **推理网关、模型列表、Token 审计与外联开关（`stravia-core`）**：
   - `backend/crates/stravia-core/src/gateway/mod.rs` & `proxy/handler.rs`：保留 `MODELS_LIST_AVAILABLE_ONLY_SETTING_KEY` 与可用路由过滤（含每日额度耗尽过滤）。
   - `backend/crates/stravia-core/src/model_turn/live.rs` & `proxy/dispatcher/inference_run/engine/completion.rs`：保留 Token 审计钩子，以及 `live.rs` 中的仅 TCP 建连失败原 Key 短退避快重试分支（`is_tcp_connect_failure` 严格仅匹配 `TransportError::Timeout` / `TransportError::Connect`；上限内保留每次 `AttemptObservation` 且不消耗共享 `consecutive_failures`、不触发冷却/换 Key；达到 `upstream_connect_retry_max_attempts` 后记失败并 `skip_current()` 切换下一个目标）。
   - `backend/crates/stravia-core/src/gateway/runtime.rs`、`gateway/provider_model_sync.rs`、`plugin/marketplace/client.rs`：保留后台外联开关守卫，并排查上游是否新增了新的自动后台任务。

4. **管理面与 HTTP 路由层（`stravia-admin` + `stravia-server`）**：
   - `backend/apps/stravia-server/src/admin_routes/mod.rs` & `providers.rs` & `tests.rs`：确保全部定制路由仍在 `require_admin` 保护下，保留 `daily_token_quota_exhaustion_surfaces_in_provider_dtos_and_target_statuses` 集成测试。
   - `backend/crates/stravia-admin/src/routes.rs` & `routes/model_records.rs`：**高优先级核对**，确保模型目标状态列表正确合并每日额度暂停状态。
   - `backend/crates/stravia-admin/src/provider_connection.rs`、`settings.rs`、`lib.rs`、`runtime.rs`、`updates.rs`、`connect_clients.rs`、`tests/integration/admin.rs`。

5. **前端页面、组件与国际化（`frontend/stravia-webui`）**：
   - 核心客户端与导航：`src/lib/admin-client.ts`、`admin-workspace.ts`、`settings-groups.ts`、`workspace-navigation.svelte.ts`、`types/route.ts`。
   - 模型与供应商页面：`src/routes/models/+page.svelte`、`src/routes/providers/+page.svelte`、`src/routes/providers/[id]/+page.svelte`、`src/routes/settings/+page.svelte`、`src/routes/vendor-plugins/+page.svelte`、`src/routes/projects/[id]/connect/+page.svelte`。
   - 复用组件：`src/lib/components/model-editor.svelte`、`provider-config-fields.svelte`、`provider-connection-view.svelte`、`provider-editor.svelte`、`secret-input.svelte`。
   - 国际化词条：`messages/zh-CN.json` & `messages/en-US.json`；**合并后不要手改 `src/lib/paraglide/**`，直接运行 `bun ./scripts/compile-i18n.ts` 重新生成**。

### Step 3：同步上游工具链、Cargo 补丁、SDK 与官方 CLI UA

1. **工具链与补丁核对**：
   - 对比上游 `rust-toolchain.toml` 与 `patches/*.patch` 是否有增删或版本升级。
   - 同步更新 `.github/workflows/build-win11-portable.yml` 中的 `dtolnay/rust-toolchain@...` 版本、补丁解压列表、以及产物命名版本号。
   - 若上游在 `.github/workflows/` 下新增了官方 CI 文件，按惯例移入 `.github/workflows-upstream-disabled/`，避免在个人 fork 误触发失败。
2. **Wasm 插件 SDK 兼容核对**：
   - 若 `stravia-vendor-sdk` 的 `VendorDescriptor` / `ProviderDescriptor` / `ChannelDescriptor` 或 WIT 接口有破坏性变更，同步更新 `backend/crates/stravia-vendor-custom-ua/src/lib.rs`。
   - 若上游新增了官方独立插件，在 `backend/vendor-plugins.toml` 保持其非 bundled，并按需加入 `build-win11-portable.yml` 的独立 Wasm 复制清单。
3. **官方 CLI UA 与伴随请求头同步**：
   逐一核对上游以下源码中的 UA 版本号与默认请求头，同步到 `stravia-vendor-custom-ua/src/lib.rs` 与 `stravia-cli-manager/src/probe.rs`（两边必须完全一致）：
   - `backend/crates/stravia-vendor-claudecode/src/request.rs`
   - `backend/crates/stravia-vendor-codex/src/lib.rs` & `codex.rs`
   - `backend/crates/stravia-vendor-opencode-free/src/lib.rs` & `native_identity.rs`
   - `backend/crates/stravia-vendor-antigravity/src/client.rs`
   - `backend/crates/stravia-vendor-kiro/src/transport.rs`
   - `backend/crates/stravia-vendor-command-code/src/lib.rs`

---

## 4. 自动化回归验证清单（必须全部通过）

> **低内存环境防 OOM 提示**：在 <= 8GB RAM 且无 swap 的容器/VM 中，**不要**运行 `cargo test -p stravia-core --lib`（将全部上千个内部单元测试链接为单个二进制极易触发 OOM）。请按下方命令分模块验证，并附加 `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`。

```bash
# 1. 后端全量编译检查（含 stravia-admin 测试目标与 stravia-server）
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 \
  cargo check -p stravia-admin --tests -p stravia-server

# 1.5 TCP 建连超时 / 原 Key 快重试策略 / 分词校验总开关测试（基线预期 7/7 PASS）
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0   cargo test -p stravia-core --test connect_timeout

# 2. 每日 Token 额度 + 层级额度溢出端到端集成测试（基线预期 16/16 PASS）
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 \
  cargo test -p stravia-core --test daily_quota_and_spillover

# 3. 管理面快速复制、每日额度 CRUD 与溢出阈值校验测试（预期 PASS）
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 \
  cargo test -p stravia-admin --lib \
  -- settings::tests::quick_copy_preserves_enabled_and_daily_token_quota_and_validates_thresholds

# 4. 服务端 HTTP 路由额度耗尽状态同步测试（预期 PASS）
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 \
  cargo test -p stravia-server --lib \
  -- admin_routes::tests::daily_token_quota_exhaustion_surfaces_in_provider_dtos_and_target_statuses

# 5. 独立定制 crate 全量测试（基线预期 cli-manager 15/15、custom-ua 14/14 PASS）
CARGO_INCREMENTAL=0 cargo test -p stravia-cli-manager -p stravia-vendor-custom-ua

# 6. Wasm 插件编译验证（若环境已装 wasm32-wasip2 工具链）
cargo run --locked -p stravia-devtools --no-default-features --bin stravia-build-vendors

# 7. 前端国际化编译、静态契约单测、类型检查与生产构建（须 0 errors / 0 warnings）
cd frontend/stravia-webui
bun ./scripts/compile-i18n.ts
node --test src/lib/daily-quota-utils.test.mjs
bun --bun run svelte-check --tsconfig ./tsconfig.json
bun test test/
bun --bun run vite build
```

---

## 5. 交付、打包与最终自检（Sign-Off Checklist）

### 5.1 源码打包注意事项
- 打包完整源码 ZIP 时：
  - **保留**：`target/patch/`（若离线构建需要）、`patches/`、`vendor/deepseek-recipe/`。
  - **排除**：`.git/`、`node_modules/`、`frontend/stravia-webui/.svelte-kit/`、`frontend/stravia-webui/build/`、`dist/` 以及 `target/debug/`、`target/release/`、`target/wasm32-wasip2/`。
- **Windows 7-Zip 解压提示**：上游仓库中 `backend/crates/stravia-vendor-sdk/fixtures/net-1.0-compat/wit-state/deps/stravia-state` 是相对符号链接（`../../../../wit/released/stravia-state@1.0.0`），7-Zip 默认会报 1 条 `Dangerous link path was ignored` 警告；该文件仅用于 SDK 兼容测试夹具，不影响常规编译与运行。

### 5.2 交付前核对清单
- [ ] `MODIFICATION_GUIDE.md` 与 `AI_HANDOFF_UPSTREAM_MERGE.md` 中的基线版本号、Commit 谱系与文件清单已同步更新。
- [ ] `stravia-core --test connect_timeout`（7/7）与 `daily_quota_and_spillover`（16/16）全部通过。
- [ ] `stravia-admin`（`quick_copy_preserves_enabled_and_daily_token_quota_and_validates_thresholds`）通过。
- [ ] `stravia-server`（`daily_token_quota_exhaustion_surfaces_in_provider_dtos_and_target_statuses`）通过。
- [ ] `stravia-cli-manager` 与 `stravia-vendor-custom-ua` 全部通过。
- [ ] `node --test src/lib/daily-quota-utils.test.mjs`（5/5）、`svelte-check`（0 errors / 0 warnings）、`bun test test/`、`vite build` 全部通过。
- [ ] `.github/workflows/build-win11-portable.yml` 工具链版本、补丁列表与插件清单已同步，且未误恢复上游禁用的 workflow。
- [ ] 上游新引入的后台任务/外联逻辑已审查并确认默认静默。
