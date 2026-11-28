# StraviaPlatform v0.7.8 — DeepSeek-V4.1-Flash-1017 本地分词器实时核验修改说明

本源码包基于 `Stravia-AI/StraviaPlatform` 官方正式版 **v0.7.8**（提交 `69e91c2cce89413543c892770466a1e3bc1d7695`）定制开发，集成了 DeepSeek 官方 Rust 编解码库 `deepseek-recipe` 与官方 V4.1 分词器词表，实现对 **DeepSeek-V4.1-Flash-1017**（含 `deepseek-flash`、`deepseek-v4.1-flash-1017`、`deepseek-v4.1-flash`）请求的**本地实时分词核验与供应商篡改检测**，并已打通 **Windows 11 x86_64 (amd64) 桌面端与 WebUI 统计页面展示**。

---

## 一、新增与修改文件清单

| 文件路径 | 变更类型 | 说明 |
| :--- | :--- | :--- |
| `vendor/deepseek-recipe/` | 新增目录 | 内置官方 [deepseek-ai/deepseek-recipe](https://github.com/deepseek-ai/deepseek-recipe) 的两个核心纯 Rust crate（`deepseek-recipe-core`、`deepseek-recipe-encoding`），离线自包含，无需额外拉取外部仓库。 |
| `backend/crates/stravia-core/assets/deepseek-v41-tokenizer.json` | 新增资源 | DeepSeek 官方 V4.1 分词器词表文件（6.1 MB），编译时通过 `include_bytes!` 直接内嵌至可执行文件，运行时零联网。 |
| `backend/crates/stravia-core/src/token_audit.rs` | 新增模块 | 核心本地分词核验与缓存前缀（LCP）比对模块，包含模型匹配、V4.1 模板渲染与分词、输出正文/思维链/工具调用分词、64-token 块对齐缓存上界计算、篡改与吞缓存判定、内存环形缓冲存储与结构化日志输出。 |
| `Cargo.toml` | 修改 | 在 `[workspace.dependencies]` 中引入 `deepseek-recipe-core`、`deepseek-recipe-encoding`（指向 `vendor/deepseek-recipe/...`）以及 `tokenizers = "0.23.2"`（纯 Rust `fancy-regex` 特性）。 |
| `backend/crates/stravia-core/Cargo.toml` | 修改 | 在 `stravia-core` 依赖中启用上述三个 workspace 依赖。 |
| `backend/crates/stravia-core/src/lib.rs` | 修改 | 导出新模块 `pub mod token_audit;`。 |
| `backend/crates/stravia-core/src/proxy/dispatcher/inference_run/engine/completion.rs` | 修改 | 在 `complete_canonical_response` 推理完成节点调用 `global_token_audit().audit_completed_turn(...)`，自动捕获完整 canonical 请求体、聚合响应体与上游返回的 `Usage`。 |
| `backend/apps/stravia-server/src/admin_routes/mod.rs` | 修改 | 新增管理端只读接口 `GET /api/v1/token-audit`，返回最近 50 条实时核验记录（桌面端 `stravia-desktop` 复用同一套路由，自动生效）。 |
| `frontend/stravia-webui/src/lib/admin-client.ts` | 修改 | 新增 `TokenAuditRecord` TypeScript 类型定义及 `listTokenAudits()` 请求方法（自动适配桌面端 `http://127.0.0.1:<port>/api/v1/token-audit` 与服务端 `/api/v1/token-audit`）。 |
| `frontend/stravia-webui/src/routes/stats/+page.svelte` | 修改 | 在**统计（Stats）**页面底部新增「本地分词实时校验（DeepSeek-V4.1-Flash-1017）」表格面板，每 10 秒自动刷新并支持手动刷新，直观展示本地与上游的输入/输出/缓存 Token 对比、差值及「校验正常 / 疑似篡改 / 缓存异常」状态标识。 |

---

## 二、核心核验逻辑说明

1. **模型匹配规则**（`token_audit.rs::match_profile`）
   - 自动匹配 `deepseek-flash`、`deepseek-v4.1-flash-1017`、`deepseek-v4.1-flash`（忽略大小写及前缀如 `deepseek/`、`deepseek-ai/`）。
   - 其他模型暂跳过核验，不影响正常转发性能。
2. **输入 Token 精确计算**
   - 将 Stravia 内部 canonical `AiRequest`（包含 `instructions`、多轮 `items`、历史工具调用 `ToolUse`/`ToolResult`、`tools` 定义、`tool_choice`、`reasoning` 思考等级、`response_format`）转换为 `deepseek_recipe_core::conversation::Conversation`。
   - 调用官方 `DeepseekV41Encoding::encode` 渲染 V4.1 协议提示词并编码为精确 `Vec<u32>` Token ID 序列，长度即 `local_prompt_tokens`。
3. **输出 Token 精确计算**
   - 提取上游聚合响应中的所有可见正文（`local_visible_tokens`）、思维链（`local_reasoning_tokens`）与工具调用（`local_tool_call_tokens`），使用同一 V4.1 `PromptTokenizer` 计算总和 `local_completion_tokens`。
4. **缓存命中上界（LCP）与异常判定**
   - 内存中按模型保留最近 32 条历史请求的 `input_token_ids`，计算当前请求与历史请求的**最长公共前缀（LCP）**，按 DeepSeek KV-Cache 粒度（**64 tokens/块**）向下对齐得到 `local_cache_lcp_tokens`。
   - 判定规则：
     - **疑似篡改（`tamper_suspected`）**：输入偏差 `|upstream - local| > max(10, 5%)`，或输出偏差 `|upstream - local| > max(8, 5%)`，或上游报告 `cache_read > prompt_tokens`。
     - **缓存异常（`cache_anomaly`）**：上游报告的 `cache_read_tokens` 超出本地历史 LCP 上界 64 tokens 以上（虚报缓存），或本地共享前缀 `>= 64` tokens 但上游返回 `cache_read_tokens == 0`（疑似中转商吞缓存）。
     - **校验正常（`verified_ok`）**：所有维度均在合理范围内。

---

## 三、Windows 11 x86_64 (amd64) 客户端编译与运行指南

### 1. 环境准备（Windows 11 amd64）
- 安装 **Visual Studio Build Tools 2022**（勾选「使用 C++ 的桌面开发」与 Windows 10/11 SDK）。
- 安装 **Rustup**（会自动按仓库 `rust-toolchain.toml` 拉取 Rust `1.99.1` 与 `wasm32-wasip2` 目标）。
- 安装 **Bun**（用于构建 `frontend/stravia-webui`）与 **Task**（或直接手动执行下方命令）。
- 安装 `patch-crate`（版本 `0.1.13`）与 `tauri-cli`（版本 `2.12.6`）：
  ```powershell
  cargo install --locked --version 0.1.13 patch-crate
  cargo install --locked --version 2.12.6 tauri-cli
  ```

### 2. 编译步骤（在解压后的仓库根目录执行）
```powershell
# 第一步：准备 4 个依赖补丁（rustls / rama-http-core / rama-http-types / TinyUFO）
cargo patch-crate --force

# 第二步：编译内嵌基础 Wasm 供应商插件（含 DeepSeek 与 Custom OpenAI-Compatible）
cargo run -p stravia-vendor-base --bin stravia-build-vendors

# 第三步：安装前端依赖并构建 WebUI 静态产物
bun install
bun run build:web

# 第四步：构建 Windows 11 amd64 桌面端安装包（NSIS）或可执行程序
cd backend/apps/stravia-desktop
cargo tauri build
```
构建完成后，Windows 11 amd64 客户端可执行文件与 NSIS 安装包位于：
- `target/release/stravia-desktop.exe`
- `target/release/bundle/nsis/Stravia_0.7.8_x64-setup.exe`

### 3. 在客户端中查看本地计算 Token
1. 启动编译好的 Windows 11 客户端，在供应商与路由中配置 `deepseek-flash`（或 `deepseek-v4.1-flash-1017`）。
2. 发起任意对话或工具调用请求。
3. 打开左侧导航栏 **统计（Stats）** 页面，向下滚动至 **「本地分词实时校验（DeepSeek-V4.1-Flash-1017）」** 面板，即可实时查看每条请求的：
   - **输入（本地 / 上游 / 差值）**
   - **输出（本地 / 上游 / 差值）**
   - **缓存（LCP / 上游 / 差值）**
   - **状态标签与异常原因**（正常绿色、缓存异常琥珀色、疑似篡改红色）
4. 同时也可在客户端日志目录查看 `stravia_token_audit` 结构的详细日志，或直接访问本地管理接口 `GET /api/v1/token-audit`。

---

## 四、后续扩展 OpenAI 等其他模型的接入点

在 `backend/crates/stravia-core/src/token_audit.rs` 中已预留清晰扩展位：
1. 在 `TokenizerProfile` 枚举中新增 `OpenAiO200k` / `OpenAiCl100k`。
2. 在 `match_profile()` 中补充 `gpt-4o` / `gpt-4.1` / `o1` / `o3` / `gpt-5` 等模型名匹配。
3. 直接复用根目录 `Cargo.toml` 已内置的 `tiktoken-rs = "=0.12.1"`，新增对应分支的输入/输出/128-token 块（1024 起步）LCP 核验函数即可，前端与接口无需任何改动。


### 4. 打包 Windows 11 amd64 免安装便携压缩包（解压即用）
Windows 11 系统原生内置 Microsoft Edge WebView2 Runtime，因此**完全支持免安装解压即用**：
- **桌面端便携版**：执行 `cargo tauri build --no-bundle`（或在完整构建后直接提取 `target/release/stravia-desktop.exe`），单独打包为 `.zip` 即可；解压后双击 `stravia-desktop.exe` 直接启动，无需运行 NSIS 安装器。
- **服务端便携版（浏览器访问内置 WebUI）**：执行 `cargo build --release -p stravia-server`，提取单文件 `target/release/stravia-server.exe`（已通过 `rust-embed` 内嵌完整 WebUI、`base` Wasm 插件与官方 DeepSeek V4.1 分词器），打包为 `.zip` 即可；解压后运行 `stravia-server.exe --data-dir ./data`，数据完全留在当前目录，绿色免安装。


### 5. GitHub Actions 云端一键编译（推荐，本机零环境配置）
本源码包已在 `.github/workflows/build-win11-portable.yml` 中内置零密钥的 GitHub Actions 工作流（原上游依赖签名密钥的 CI 文件已移至 `.github/workflows-upstream-disabled/` 避免报错）：
1. 在 GitHub 新建一个仓库（公开或私有均可），将解压后的全部代码推送到 `main` 分支。
2. 推送后 GitHub Actions 会自动在 `windows-latest` 上触发 **Build Win11 amd64 Portable (DeepSeek V4.1 Token Audit)**（也可在仓库 `Actions` 页面手动点击 `Run workflow`）。
3. 编译完成后（首次约 15–25 分钟），在本次运行页面底部的 **Artifacts** 区域下载 `Stravia-v0.7.8-win11-amd64-portable.zip`。
4. 解压后直接双击 `start-desktop-portable.bat`（绿色桌面端）或 `start-server-portable.bat`（绿色服务端），所有数据库、日志与 WebView2 数据将自动限定在当前目录 `data/` 文件夹内。
