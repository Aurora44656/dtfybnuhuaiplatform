//! 上游 TCP 建连超时（`connect_timeout`）与建连失败快重试策略配置。
//!
//! 遵循「零主库 Schema 侵入」原则，配置存储于原生 `settings` KV 表：
//! - 全局建连超时：`upstream_connect_timeout_ms`（默认 `10000` = 10 秒；`0` 表示关闭，沿用系统默认；合法非零范围 `500..=60000` ms）
//! - 单供应商建连超时覆写：`provider_connect_timeouts_ms`（JSON `BTreeMap<provider_id, u64>`，缺省键表示继承全局）
//! - TCP 建连失败原 Key 快重试等待：`upstream_connect_retry_delay_ms`（默认 `300` ms，合法范围 `0..=10000` ms）
//! - TCP 建连失败原 Key 快重试上限：`upstream_connect_retry_max_attempts`（默认 `5` 次，合法范围 `0..=20` 次；`0` 表示关闭快重试）

use std::collections::BTreeMap;
use std::time::Duration;

use crate::storage::Storage;

pub const SETTING_KEY_UPSTREAM_CONNECT_TIMEOUT_MS: &str = "upstream_connect_timeout_ms";
pub const SETTING_KEY_PROVIDER_CONNECT_TIMEOUTS_MS: &str = "provider_connect_timeouts_ms";
pub const SETTING_KEY_UPSTREAM_CONNECT_RETRY_DELAY_MS: &str = "upstream_connect_retry_delay_ms";
pub const SETTING_KEY_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS: &str =
    "upstream_connect_retry_max_attempts";

pub const DEFAULT_UPSTREAM_CONNECT_TIMEOUT_MS: u64 = 10_000;
pub const MIN_UPSTREAM_CONNECT_TIMEOUT_MS: u64 = 500;
pub const MAX_UPSTREAM_CONNECT_TIMEOUT_MS: u64 = 60_000;

pub const DEFAULT_UPSTREAM_CONNECT_RETRY_DELAY_MS: u64 = 300;
pub const MAX_UPSTREAM_CONNECT_RETRY_DELAY_MS: u64 = 10_000;

pub const DEFAULT_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS: u32 = 5;
pub const MAX_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectRetryPolicy {
    pub delay_ms: u64,
    pub max_attempts: u32,
}

impl Default for ConnectRetryPolicy {
    fn default() -> Self {
        Self {
            delay_ms: DEFAULT_UPSTREAM_CONNECT_RETRY_DELAY_MS,
            max_attempts: DEFAULT_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS,
        }
    }
}

/// 校验毫秒值：允许 `0`（禁用，沿用操作系统默认超时）或 `500..=60000`（0.5s ~ 60s）。
pub fn validate_connect_timeout_ms(ms: u64) -> anyhow::Result<u64> {
    if ms == 0
        || (MIN_UPSTREAM_CONNECT_TIMEOUT_MS..=MAX_UPSTREAM_CONNECT_TIMEOUT_MS).contains(&ms)
    {
        Ok(ms)
    } else {
        anyhow::bail!(
            "connect timeout must be 0 (system default) or between {MIN_UPSTREAM_CONNECT_TIMEOUT_MS} and {MAX_UPSTREAM_CONNECT_TIMEOUT_MS} ms"
        );
    }
}

pub fn parse_connect_timeout_ms(raw: &str) -> anyhow::Result<u64> {
    let trimmed = raw.trim();
    let ms = trimmed.parse::<u64>().map_err(|_| {
        anyhow::anyhow!("upstream_connect_timeout_ms must be a non-negative integer (ms)")
    })?;
    validate_connect_timeout_ms(ms)
}

/// 校验 TCP 建连失败快重试等待时间：允许 `0..=10000` ms。
pub fn validate_connect_retry_delay_ms(ms: u64) -> anyhow::Result<u64> {
    if ms <= MAX_UPSTREAM_CONNECT_RETRY_DELAY_MS {
        Ok(ms)
    } else {
        anyhow::bail!(
            "upstream_connect_retry_delay_ms must be between 0 and {MAX_UPSTREAM_CONNECT_RETRY_DELAY_MS} ms"
        );
    }
}

pub fn parse_connect_retry_delay_ms(raw: &str) -> anyhow::Result<u64> {
    let trimmed = raw.trim();
    let ms = trimmed.parse::<u64>().map_err(|_| {
        anyhow::anyhow!("upstream_connect_retry_delay_ms must be a non-negative integer (ms)")
    })?;
    validate_connect_retry_delay_ms(ms)
}

/// 校验 TCP 建连失败原 Key 快重试独立兜底上限：允许 `0..=20` 次（`0` 表示关闭快重试）。
pub fn validate_connect_retry_max_attempts(attempts: u32) -> anyhow::Result<u32> {
    if attempts <= MAX_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS {
        Ok(attempts)
    } else {
        anyhow::bail!(
            "upstream_connect_retry_max_attempts must be between 0 and {MAX_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS}"
        );
    }
}

pub fn parse_connect_retry_max_attempts(raw: &str) -> anyhow::Result<u32> {
    let trimmed = raw.trim();
    let attempts = trimmed.parse::<u32>().map_err(|_| {
        anyhow::anyhow!(
            "upstream_connect_retry_max_attempts must be a non-negative integer (0..={MAX_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS})"
        )
    })?;
    validate_connect_retry_max_attempts(attempts)
}

pub fn parse_provider_connect_timeouts_strict(raw: &str) -> anyhow::Result<BTreeMap<String, u64>> {
    let map: BTreeMap<String, u64> = serde_json::from_str(raw).map_err(|_| {
        anyhow::anyhow!(
            "provider_connect_timeouts_ms must be a JSON object of provider_id -> ms (0 or 500..=60000)"
        )
    })?;
    for (provider_id, ms) in &map {
        anyhow::ensure!(
            !provider_id.trim().is_empty(),
            "provider_connect_timeouts_ms contains an empty provider_id"
        );
        validate_connect_timeout_ms(*ms).map_err(|err| {
            anyhow::anyhow!("invalid connect timeout for provider {provider_id}: {err}")
        })?;
    }
    Ok(map)
}

pub fn parse_provider_connect_timeouts(raw: Option<&str>) -> BTreeMap<String, u64> {
    let Some(raw) = raw else {
        return BTreeMap::new();
    };
    let Ok(map) = serde_json::from_str::<BTreeMap<String, u64>>(raw) else {
        return BTreeMap::new();
    };
    map.into_iter()
        .filter(|(k, ms)| !k.trim().is_empty() && validate_connect_timeout_ms(*ms).is_ok())
        .collect()
}

pub fn ms_to_duration(ms: u64) -> Option<Duration> {
    if ms == 0 {
        None
    } else {
        Some(Duration::from_millis(ms))
    }
}

pub async fn load_global_connect_timeout_ms(storage: &(impl Storage + ?Sized)) -> u64 {
    storage
        .settings()
        .get(SETTING_KEY_UPSTREAM_CONNECT_TIMEOUT_MS)
        .await
        .ok()
        .flatten()
        .and_then(|raw| parse_connect_timeout_ms(&raw).ok())
        .unwrap_or(DEFAULT_UPSTREAM_CONNECT_TIMEOUT_MS)
}

pub async fn load_provider_connect_timeouts(
    storage: &(impl Storage + ?Sized),
) -> BTreeMap<String, u64> {
    let raw = storage
        .settings()
        .get(SETTING_KEY_PROVIDER_CONNECT_TIMEOUTS_MS)
        .await
        .ok()
        .flatten();
    parse_provider_connect_timeouts(raw.as_deref())
}

pub async fn load_connect_retry_delay_ms(storage: &(impl Storage + ?Sized)) -> u64 {
    storage
        .settings()
        .get(SETTING_KEY_UPSTREAM_CONNECT_RETRY_DELAY_MS)
        .await
        .ok()
        .flatten()
        .and_then(|raw| parse_connect_retry_delay_ms(&raw).ok())
        .unwrap_or(DEFAULT_UPSTREAM_CONNECT_RETRY_DELAY_MS)
}

pub async fn load_connect_retry_max_attempts(storage: &(impl Storage + ?Sized)) -> u32 {
    storage
        .settings()
        .get(SETTING_KEY_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS)
        .await
        .ok()
        .flatten()
        .and_then(|raw| parse_connect_retry_max_attempts(&raw).ok())
        .unwrap_or(DEFAULT_UPSTREAM_CONNECT_RETRY_MAX_ATTEMPTS)
}

pub async fn load_connect_retry_policy(storage: &(impl Storage + ?Sized)) -> ConnectRetryPolicy {
    ConnectRetryPolicy {
        delay_ms: load_connect_retry_delay_ms(storage).await,
        max_attempts: load_connect_retry_max_attempts(storage).await,
    }
}

/// 判定上游传输层诊断信息是否严格属于 TCP 建连阶段失败（建连超时或建连失败）。
///
/// 仅匹配 `TransportError::Timeout` 与 `TransportError::Connect` 经由
/// `transport_failure` / `websocket_transport_failure` 生成的标准前缀，
/// 明确排除 TLS 握手错误、代理错误、HTTP/2 协议与流中断错误以及 `first_token_timeout`。
pub fn is_tcp_connect_diagnostic_message(message: &str) -> bool {
    let msg = message.trim();
    msg.starts_with("upstream transport failed: transport timed out")
        || msg.starts_with("upstream transport failed: connection failed:")
        || msg.starts_with("upstream WebSocket transport failed: transport timed out")
        || msg.starts_with("upstream WebSocket transport failed: connection failed:")
}

/// 解析对指定供应商生效的 TCP 建连超时：单供应商覆写优先，其次全局设置（默认 10 秒）。
/// 值为 `0` 时返回 `None`（沿用操作系统默认超时）。
pub async fn resolve_effective_connect_timeout(
    storage: &(impl Storage + ?Sized),
    provider_id: Option<&str>,
) -> Option<Duration> {
    if let Some(pid) = provider_id.map(str::trim).filter(|s| !s.is_empty()) {
        let overrides = load_provider_connect_timeouts(storage).await;
        if let Some(&ms) = overrides.get(pid) {
            return ms_to_duration(ms);
        }
    }
    let global_ms = load_global_connect_timeout_ms(storage).await;
    ms_to_duration(global_ms)
}
