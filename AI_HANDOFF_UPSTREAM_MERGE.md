# AI 交接文档：上游版本合并与定制能力迁移指南（AI Handoff Runbook）

> **用途**：供后续接手的 AI 工程师或维护者在合并上游 [Stravia-AI/StraviaPlatform](https://github.com/Stravia-AI/StraviaPlatform) 新版本（如 `v0.8.5`、`v0.9.0`+）时，快速理清全部定制提交、关键挂载点、不可破坏的不变量、冲突解决优先级以及完整回归验证流程。  
> **当前基线**：上游 `v0.8.4`（commit `9e0345a1`）  
> **当前定制分支**：`custom-v0.8.4`

---

## 1. 定制提交谱系（相对于上游 `9e0345a1`）

按时间倒序，以下 6 个核心提交承载了当前全部定制能力（便于 `git merge` 对照或在极端冲突时按特性 `cherry-pick`）：

| Commit | 主题 | 涉及核心能力 |
| --- | --- | --- |
| `fa3322b4` | `feat: add provider silent quick-copy, tier quota spillover routing, and configurable 100M+ daily token quota` | 供应商静默一键复制 + 层级额度溢出路由（`tier_quota_spillover`） + 每日 1 亿+ Token 额度配置与调度联动 |
| `2f9c1ae9` | `feat(models): add available-only model list return mode toggle` | 模型列表仅返回可用模型开关（`models_list_available_only`）与前端右上角两段式切换按钮 |
| `f01cba01` | `fix(custom-ua): auto-synthesize missing item_id, content_part, and closing SSE events` | `custom-ua` 插件 Open Responses SSE 缺失事件自动补全 |
| `3828eac3` | `fix(custom-ua): harden Open Responses SSE normalizer and streaming Accept header` | `custom-ua` 插件流式 `Accept` 头与 SSE 清洗加固 |
| `11cbfa50` | `fix: align custom-ua/probe URL # suffix & JSON extraHeaders and clean preview timer` | `#` 末尾禁用路径补全与 JSON 格式附加请求头在插件和探测端对齐 |
| `1b25e9f7` | `chore: merge upstream v0.8.4 (9e0345a1) and sync Antigravity 1.6.1 / Kiro 3.13.0 UA & updater patch` | v0.8.1 全部基础定制（`stravia-cli-manager`、`stravia-vendor-custom-ua`、`token_audit`、更新外联开关、密钥查看/草稿测试、Win11 便携版工作流）合入 `v0.8.4` |

---

## 2. 架构设计原则与必须守住的不变量（Invariants）

合并上游代码时，**以下 8 条不变量绝对不可破坏**：

1. **零主库 Schema 侵入**：禁止向 Stravia 主 SQLite 添加自定义表或修改上游 migration。
   - 新增开关/配置统一存放于原生 `settings` KV 表：
     - `models_list_available_only`（`"true"` / `"false"`，默认 `"false"`）
     - `provider_daily_token_quotas`（JSON `BTreeMap<provider_id, ProviderDailyTokenQuotaConfig>`）
     - `route_spillover_thresholds`（JSON `BTreeMap<route_id, u8>`，校验范围 `1..=100`）
     - `product_update_auto_check_enabled`、`bg_provider_auto_sync_enabled` 等外联开关（均默认关闭）
   - CLI 托管中心数据完全隔离在 `<data_dir>/cli_manager.db`。
2. **供应商每日 Token 额度默认值与精度**：
   - 必须使用 `i64`（严禁降级为 `i32` 或 `u32`，需无损支持 1 亿、十亿级上限）。
   - 开启默认值固定为：`daily_token_limit = 99_600_000`（99.6M）、`count_mode = Total`（含缓存读取：`net_input + cache_read + output`）、`reset_tz_offset_minutes = 480`（北京时间 UTC+8）、`reset_hour = 0`（00:00 重置）。
   - 窗口边界必须保持 15 分钟（`StatsWindow::BASE_BUCKET_MS`）对齐，确保命中底层聚合表。
3. **层级额度溢出（`tier_quota_spillover`）语义**：
   - 默认阈值 `50%`，触发条件严格为 **`>= 阈值%`**（例如 4 耗尽 2 = 50% 触发；5 耗尽 3 = 60% 触发；5 耗尽 2 = 40% 不触发）。
   - 触发溢出后：新请求/并发流量进入下一激活层做负载均衡；原层的 `conversation_affinity` 与 `cache_affinity` 若指向仍健康的目标，必须继续留在原层。
   - 多层级联：上层与次层均 `>= 阈值%` 时合并为粘性池，激活更下一层；所有层均 `>= 阈值%` 时合并全量健康目标全局负载均衡。
4. **供应商静默一键复制语义**：
   - 列表行右侧与详情页顶部按钮调用复制时传 `{ append_targets: true, preserve_enabled: true }`，且复制成功后直接跳转到 `/admin/providers/{newId}`，不弹窗二次确认。
   - 后端 `copy_provider()` 无参旧接口仍保持 `preserve_enabled = false`（向后兼容上游既有逻辑），并同步复制 `provider_daily_token_quotas` 中原供应商配置。
5. **模型列表仅返回可用模式**：
   - 当 `models_list_available_only == "true"` 时，OpenAI / Anthropic / Gemini 的模型列表接口仅返回当前存在可用目标的路由；默认 `"false"` 保持与上游完全一致。
6. **默认静默无后台外联**：
   - 若上游在 `gateway/runtime.rs`、`provider_model_sync.rs`、`stravia-admin/src/runtime.rs` 或 `updates.rs` 中新增了后台自动轮询或遥测/检查更新任务，必须评估并接入「更新」设置页开关，确保默认关闭。
7. **插件双端 UA 一致性**：
   - `stravia-vendor-custom-ua/src/lib.rs` 与 `stravia-cli-manager/src/probe.rs` 顶部的官方 CLI UA 常量与伴随请求头必须与上游官方插件源码保持同步。
8. **CI 工作流与轻量化插件打包**：
   - 上游 `.github/workflows/ci*.yml`、`release.yml` 保持删除/移至 `.github/workflows-upstream-disabled/`，仅保留 `.github/workflows/build-win11-portable.yml`。
   - `backend/vendor-plugins.toml` 仅保留 `base` 与 `custom-ua` 为 `bundled = true`。

---

## 3. 合并上游新版本标准执行步骤（给 AI 的操作手册）

### Step 1：获取上游新版本并建立合并分支
```bash
git fetch upstream --tags
git checkout -b custom-vX.Y.Z custom-v0.8.4
git merge vX.Y.Z
```

### Step 2：按文件风险分层处理冲突

#### A. 纯独立新增文件（理论上零冲突，直接保留）
- `backend/crates/stravia-cli-manager/**`
- `backend/crates/stravia-vendor-custom-ua/**`
- `backend/crates/stravia-core/src/token_audit.rs`
- `backend/crates/stravia-core/src/daily_token_quota.rs`
- `backend/crates/stravia-core/tests/daily_quota_and_spillover.rs`
- `backend/crates/stravia-core/assets/deepseek-v41-tokenizer.json`
- `vendor/deepseek-recipe/**`
- `frontend/stravia-webui/src/routes/cli-manager/**`
- `frontend/stravia-webui/src/routes/token-audit/**`
- `frontend/stravia-webui/src/lib/components/cli-manager-*.svelte`
- `frontend/stravia-webui/src/lib/components/custom-ua-capability-probe.svelte`
- `frontend/stravia-webui/src/lib/components/model-combobox.svelte`
- `frontend/stravia-webui/src/lib/components/provider-endpoint-preview.svelte`
- `frontend/stravia-webui/src/lib/components/provider-daily-token-quota-card.svelte`
- `frontend/stravia-webui/src/lib/components/settings/token-audit-settings.svelte`
- `frontend/stravia-webui/src/lib/components/settings/updates-privacy-settings.svelte`

#### B. 高频合并挂载点（优先采纳上游全部新逻辑，再重新接入定制代码）
1. **路由调度层**：
   - `backend/crates/stravia-core/src/db/models.rs`：保留 `RouteSelectionStrategy::TierQuotaSpillover`。
   - `backend/crates/stravia-core/src/migrations.rs`：保留 `sync_sqlite_custom_route_contract_triggers`（使用 `pool.begin_write()` 写租约事务）与 `sync_postgres_custom_route_contract_constraint`；若上游新迁移为 `models_contract_insert/update` 触发器增加了新列校验，须同步补齐这两段 SQL，切勿直接编辑既有 sqlx 迁移文件或占用上游迁移序号。
   - `backend/crates/stravia-core/src/router/selection.rs`：在 `scheduling_snapshot()` 中保留每日 Token 额度评估（写 `allowance_suspended_providers`）和 `load_route_spillover_threshold()` 调用。
   - `backend/crates/stravia-core/src/router/selector.rs`：保留 `spillover_threshold_percent` 字段、`SpilloverRole`、`all_tiers_spilled` 及 `TierQuotaSpillover` 分支；注意若上游改动了 `RouteAttemptPolicy` 内部字段，需同步适配 `test_pick_tier_quota_spillover` 辅助函数。
2. **模型列表接口层**：
   - `backend/crates/stravia-core/src/gateway/mod.rs` & `proxy/handler.rs`：保留 `MODELS_LIST_AVAILABLE_ONLY_SETTING_KEY` 与可用路由过滤逻辑。
3. **管理面与 HTTP 路由层**：
   - `backend/apps/stravia-server/src/admin_routes/mod.rs` & `providers.rs`：确保所有定制端点均位于 `require_admin` 中间件保护下。
   - `backend/crates/stravia-admin/src/provider_connection.rs`、`settings.rs`、`lib.rs`、`runtime.rs`、`updates.rs`。
4. **前端页面与组件层**：
   - `frontend/stravia-webui/src/lib/admin-client.ts`、`admin-workspace.ts`、`settings-groups.ts`、`workspace-navigation.svelte.ts`、`types/route.ts`。
   - `frontend/stravia-webui/src/routes/models/+page.svelte`（右上角两段式切换按钮）。
   - `frontend/stravia-webui/src/routes/providers/+page.svelte` & `[id]/+page.svelte`（静默复制按钮 + 每日 Token 额度卡片）。
   - `frontend/stravia-webui/src/lib/components/model-editor.svelte`（层级溢出策略选项 + 阈值输入框）。
   - `frontend/stravia-webui/src/lib/components/provider-connection-view.svelte` & `provider-editor.svelte`。
   - `frontend/stravia-webui/messages/zh-CN.json` & `en-US.json`（合并后**必须**运行 `bun ./scripts/compile-i18n.ts`）。

### Step 3：核对上游工具链、Cargo 补丁与插件 SDK
1. 核对 `rust-toolchain.toml` 与 `patches/*.patch`，同步更新 `.github/workflows/build-win11-portable.yml` 中的工具链版本、补丁列表与产物版本号。
2. 核对 `backend/vendor-plugins.toml`：新增官方插件设为 `bundled = false`，并按需加入工作流的 `--only=...` 独立构建清单。
3. 若 `stravia-vendor-sdk` 的 `VendorDescriptor` / `ProviderDescriptor` / `ChannelDescriptor` 有新增字段，同步补齐 `backend/crates/stravia-vendor-custom-ua/src/lib.rs`。
4. 同步上游官方插件的最新 UA 常量至 `stravia-vendor-custom-ua/src/lib.rs` 与 `stravia-cli-manager/src/probe.rs`：
   - `stravia-vendor-claudecode/src/request.rs`
   - `stravia-vendor-codex/src/lib.rs` & `codex.rs`
   - `stravia-vendor-opencode-free/src/lib.rs` & `native_identity.rs`
   - `stravia-vendor-antigravity/src/client.rs`
   - `stravia-vendor-kiro/src/transport.rs`
   - `stravia-vendor-command-code/src/lib.rs`

---

## 4. 自动化回归验证清单（含低内存环境防 OOM 提示）

> **低内存环境注意**：在 <= 8GB RAM 且无 swap 的容器/VM 中，**不要**运行 `cargo test -p stravia-core --lib`（将全部上千个内部单元测试链接为单个二进制容易触发 OOM）。请按下方命令分模块验证，且可附加 `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`。

```bash
# 1. 后端编译全量检查
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 cargo check -p stravia-server --lib

# 2. 每日 Token 额度 + 层级额度溢出端到端集成测试（须全部 PASS）
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 cargo test -p stravia-core --test daily_quota_and_spillover

# 3. 管理面快速复制、每日额度 CRUD 与溢出阈值校验测试（须 PASS）
STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 cargo test -p stravia-admin --lib \
  -- settings::tests::quick_copy_preserves_enabled_and_daily_token_quota_and_validates_thresholds

# 4. 独立定制 crate 测试（须全部 PASS）
CARGO_INCREMENTAL=0 cargo test -p stravia-cli-manager -p stravia-vendor-custom-ua

# 5. Wasm 插件编译验证（若环境已装 wasm32-wasip2 工具链）
cargo run --locked -p stravia-devtools --no-default-features --bin stravia-build-vendors

# 6. 前端国际化编译、类型检查、单测与生产构建（须 0 errors / 0 warnings）
cd frontend/stravia-webui
bun ./scripts/compile-i18n.ts
bun --bun run svelte-check --tsconfig ./tsconfig.json
bun test test/
bun --bun run vite build
```

---

## 5. 交付前最终自检（Sign-Off Checklist）

- [ ] `MODIFICATION_GUIDE.md` 与 `AI_HANDOFF_UPSTREAM_MERGE.md` 中的基线版本号、Commit 记录与文件清单已同步更新。
- [ ] `backend/crates/stravia-core/tests/daily_quota_and_spillover.rs` 全部通过。
- [ ] `stravia-admin` 的 `quick_copy_preserves_enabled_and_daily_token_quota_and_validates_thresholds` 通过。
- [ ] `stravia-cli-manager` 与 `stravia-vendor-custom-ua` 测试通过。
- [ ] `svelte-check` 0 errors 0 warnings，且 `vite build` 生产构建成功。
- [ ] `.github/workflows/build-win11-portable.yml` 版本号与补丁列表已同步，上游禁用的 workflow 未被意外恢复。
- [ ] 打包源码 ZIP 时保留 `target/patch/`，排除 `.git/`、`node_modules/`、`.svelte-kit/`、`dist/` 及编译产物 `target/debug/`、`target/release/`。

### 5.1 补充回归测试与新增文件（合并上游时需一并保留）

- 新增前端工具与契约测试：
  - `frontend/stravia-webui/src/lib/daily-quota-utils.ts`（Svelte 5 安全数值解析、`route.id` 阈值合并与重置时间格式化）
  - `frontend/stravia-webui/src/lib/daily-quota-utils.test.mjs`（5 项单测 + Rust/TS 字段与 Svelte 模板静态契约断言）
- 合并上游后需额外执行：
  - `node --test frontend/stravia-webui/src/lib/daily-quota-utils.test.mjs`（预期 5/5 通过）
  - `STRAVIA_NO_BUNDLED_VENDORS=1 CARGO_INCREMENTAL=0 cargo check -p stravia-admin --tests -p stravia-server`（验证服务端与 `stravia-admin` 集成测试全量编译通过）
  - `backend/crates/stravia-core/tests/daily_quota_and_spillover.rs`（预期 14/14 通过，含 `route.id` 映射、`/v1/models` 额度过滤、SQLite `INSERT/UPDATE` 触发器回归测试）
