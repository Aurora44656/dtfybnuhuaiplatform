//! 上游 TCP 建连超时（`connect_timeout`）配置与解析。
//!
//! 遵循「零主库 Schema 侵入」原则，配置存储于原生 `settings` KV 表：
//! - 全局默认：`upstream_connect_timeout_ms`（默认 `10000` = 10 秒；`0` 表示关闭，沿用系统默认；合法非零范围 `500..=60000` ms）
//! - 单供应商覆写：`provider_connect_timeouts_ms`（JSON `BTreeMap<provider_id, u64>`，缺省键表示继承全局）

use std::collections::BTreeMap;
use std::time::Duration;

use crate::storage::Storage;

pub const SETTING_KEY_UPSTREAM_CONNECT_TIMEOUT_MS: &str = "upstream_connect_timeout_ms";
pub const SETTING_KEY_PROVIDER_CONNECT_TIMEOUTS_MS: &str = "provider_connect_timeouts_ms";

pub const DEFAULT_UPSTREAM_CONNECT_TIMEOUT_MS: u64 = 10_000;
pub const MIN_UPSTREAM_CONNECT_TIMEOUT_MS: u64 = 500;
pub const MAX_UPSTREAM_CONNECT_TIMEOUT_MS: u64 = 60_000;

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

