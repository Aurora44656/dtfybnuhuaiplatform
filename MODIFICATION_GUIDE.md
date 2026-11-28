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
