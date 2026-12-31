use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::db::models::{AllowanceSuspension, StatsFilter, StatsOverview, StatsWindow};
use crate::storage::DynStorage;

/// Settings key storing `BTreeMap<provider_id, ProviderDailyTokenQuotaConfig>`.
pub const SETTING_KEY_PROVIDER_DAILY_TOKEN_QUOTAS: &str = "provider_daily_token_quotas";

/// Settings key storing `BTreeMap<route_id, u8>` spillover threshold percentages (`1..=100`).
pub const SETTING_KEY_ROUTE_SPILLOVER_THRESHOLDS: &str = "route_spillover_thresholds";

/// Default daily token limit: 99.6M tokens.
pub const DEFAULT_DAILY_TOKEN_LIMIT: i64 = 99_600_000;

/// Default reset timezone offset: UTC+8 (Beijing / Asia/Shanghai = +480 minutes).
pub const DEFAULT_RESET_TZ_OFFSET_MINUTES: i32 = 480;

/// Default daily reset hour in the configured timezone: 00:00.
pub const DEFAULT_RESET_HOUR: u8 = 0;

/// Default spillover threshold percentage (`>= 50%`).
pub const DEFAULT_SPILLOVER_THRESHOLD_PERCENT: u8 = 50;

const MS_PER_MINUTE: i64 = 60_000;
const MS_PER_HOUR: i64 = 3_600_000;
const MS_PER_DAY: i64 = 86_400_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DailyTokenCountMode {
    /// Total tokens including cache read: `(net_input + cache_read) + output`.
    #[default]
    Total,
    /// Net tokens excluding cache read: `net_input + output`.
    Net,
    /// Input tokens only (including cache read): `net_input + cache_read`.
    InputOnly,
    /// Output tokens only: `output`.
    OutputOnly,
}

impl DailyTokenCountMode {
    /// Compute consumed tokens from a `StatsOverview` aggregate.
    ///
    /// Note: in `StatsOverview`, `total_input_tokens` is net input (`max(raw_input - cache_read, 0)`),
    /// so raw input (including cache read) is `total_input_tokens + total_cache_read_tokens`.
    pub fn count_from_overview(self, overview: &StatsOverview) -> i64 {
        let net_input = overview.total_input_tokens.unwrap_or(0).max(0);
        let cache_read = overview.total_cache_read_tokens.unwrap_or(0).max(0);
        let output = overview.total_output_tokens.unwrap_or(0).max(0);
        match self {
            Self::Total => net_input
                .saturating_add(cache_read)
                .saturating_add(output),
            Self::Net => net_input.saturating_add(output),
            Self::InputOnly => net_input.saturating_add(cache_read),
            Self::OutputOnly => output,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderDailyTokenQuotaConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_daily_token_limit")]
    pub daily_token_limit: i64,
    #[serde(default)]
    pub count_mode: DailyTokenCountMode,
    #[serde(default = "default_reset_tz_offset_minutes")]
    pub reset_tz_offset_minutes: i32,
    #[serde(default = "default_reset_hour")]
    pub reset_hour: u8,
}

fn default_daily_token_limit() -> i64 {
    DEFAULT_DAILY_TOKEN_LIMIT
}

fn default_reset_tz_offset_minutes() -> i32 {
    DEFAULT_RESET_TZ_OFFSET_MINUTES
}

fn default_reset_hour() -> u8 {
    DEFAULT_RESET_HOUR
}

impl Default for ProviderDailyTokenQuotaConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            daily_token_limit: DEFAULT_DAILY_TOKEN_LIMIT,
            count_mode: DailyTokenCountMode::Total,
            reset_tz_offset_minutes: DEFAULT_RESET_TZ_OFFSET_MINUTES,
            reset_hour: DEFAULT_RESET_HOUR,
        }
    }
}

impl ProviderDailyTokenQuotaConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.daily_token_limit <= 0 {
            anyhow::bail!("daily_token_limit must be greater than 0");
        }
        if !(-720..=840).contains(&self.reset_tz_offset_minutes)
            || self.reset_tz_offset_minutes % 15 != 0
        {
            anyhow::bail!(
                "reset_tz_offset_minutes must be between -720 and 840 in 15-minute increments"
            );
        }
        if self.reset_hour > 23 {
            anyhow::bail!("reset_hour must be between 0 and 23");
        }
        Ok(())
    }

    pub fn window_bounds_ms(&self, now_ms: i64) -> (i64, i64) {
        current_daily_window_bounds_ms(now_ms, self.reset_tz_offset_minutes, self.reset_hour)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderDailyTokenQuotaStatus {
    pub provider_id: String,
    pub config: ProviderDailyTokenQuotaConfig,
    pub used_tokens: i64,
    pub remaining_tokens: i64,
    pub exhausted: bool,
    pub window_start_ms: i64,
    pub reset_at_ms: i64,
}

/// Compute `(window_start_utc_ms, next_reset_utc_ms)` for a daily window that resets
/// at `reset_hour:00` in timezone `UTC + reset_tz_offset_minutes`.
///
/// Both bounds are aligned to `StatsWindow::BASE_BUCKET_MS` (15 minutes) whenever
/// `reset_tz_offset_minutes` is a multiple of 15.
pub fn current_daily_window_bounds_ms(
    now_ms: i64,
    reset_tz_offset_minutes: i32,
    reset_hour: u8,
) -> (i64, i64) {
    let tz_offset_ms = i64::from(reset_tz_offset_minutes) * MS_PER_MINUTE;
    let reset_offset_ms = i64::from(reset_hour.min(23)) * MS_PER_HOUR;
    // Shift timeline so each reset boundary falls cleanly on a multiple of MS_PER_DAY.
    let shifted = now_ms + tz_offset_ms - reset_offset_ms;
    let day_index = shifted.div_euclid(MS_PER_DAY);
    let window_start_ms = day_index * MS_PER_DAY + reset_offset_ms - tz_offset_ms;
    let next_reset_ms = window_start_ms + MS_PER_DAY;
    (window_start_ms, next_reset_ms)
}

pub fn parse_provider_daily_token_quotas(
    raw: Option<&str>,
) -> BTreeMap<String, ProviderDailyTokenQuotaConfig> {
    raw.and_then(|text| serde_json::from_str::<BTreeMap<String, ProviderDailyTokenQuotaConfig>>(text).ok())
        .unwrap_or_default()
}

pub fn parse_route_spillover_thresholds(raw: Option<&str>) -> BTreeMap<String, u8> {
    raw.and_then(|text| serde_json::from_str::<BTreeMap<String, u8>>(text).ok())
        .unwrap_or_default()
}

pub fn normalize_spillover_threshold(value: Option<u8>) -> u8 {
    value
        .map(|v| v.clamp(1, 100))
        .unwrap_or(DEFAULT_SPILLOVER_THRESHOLD_PERCENT)
}

pub async fn load_provider_daily_token_quotas(
    storage: &DynStorage,
) -> anyhow::Result<BTreeMap<String, ProviderDailyTokenQuotaConfig>> {
    let raw = storage
        .settings()
        .get(SETTING_KEY_PROVIDER_DAILY_TOKEN_QUOTAS)
        .await?;
    Ok(parse_provider_daily_token_quotas(raw.as_deref()))
}

pub async fn load_route_spillover_threshold(
    storage: &DynStorage,
    route_id: &str,
) -> anyhow::Result<u8> {
    load_route_spillover_threshold_for_route(storage, route_id, None).await
}

pub async fn load_route_spillover_threshold_for_route(
    storage: &DynStorage,
    route_id: &str,
    model_id: Option<&str>,
) -> anyhow::Result<u8> {
    let raw = storage
        .settings()
        .get(SETTING_KEY_ROUTE_SPILLOVER_THRESHOLDS)
        .await?;
    let map = parse_route_spillover_thresholds(raw.as_deref());
    let matched = map
        .get(route_id)
        .copied()
        .or_else(|| model_id.and_then(|mid| map.get(mid).copied()));
    Ok(normalize_spillover_threshold(matched))
}

pub async fn evaluate_provider_daily_token_quota(
    storage: &DynStorage,
    provider_id: &str,
    config: &ProviderDailyTokenQuotaConfig,
    now_ms: i64,
) -> anyhow::Result<ProviderDailyTokenQuotaStatus> {
    let (window_start_ms, reset_at_ms) = config.window_bounds_ms(now_ms);
    let overview = storage
        .usage_stats()
        .stats_overview(
            StatsWindow {
                start_at: Some(window_start_ms),
                end_at: Some(reset_at_ms),
            },
            StatsFilter::Providers(vec![provider_id.to_owned()]),
        )
        .await?;
    let used_tokens = config.count_mode.count_from_overview(&overview);
    let remaining_tokens = (config.daily_token_limit - used_tokens).max(0);
    let exhausted = config.enabled && used_tokens >= config.daily_token_limit;
    Ok(ProviderDailyTokenQuotaStatus {
        provider_id: provider_id.to_owned(),
        config: config.clone(),
        used_tokens,
        remaining_tokens,
        exhausted,
        window_start_ms,
        reset_at_ms,
    })
}

/// Evaluate all enabled provider daily token quotas and return only those currently exhausted.
pub async fn evaluate_exhausted_provider_daily_token_quotas(
    storage: &DynStorage,
    now_ms: i64,
) -> BTreeMap<String, ProviderDailyTokenQuotaStatus> {
    let quotas = load_provider_daily_token_quotas(storage)
        .await
        .unwrap_or_default();
    let mut exhausted = BTreeMap::new();
    for (provider_id, cfg) in &quotas {
        if !cfg.enabled {
            continue;
        }
        if let Ok(status) =
            evaluate_provider_daily_token_quota(storage, provider_id, cfg, now_ms).await
            && status.exhausted
        {
            exhausted.insert(provider_id.clone(), status);
        }
    }
    exhausted
}

/// Merge an exhausted daily token quota status into an optional upstream `AllowanceSuspension`
/// for display in Admin DTOs (without mutating the upstream OAuth allowance suspension table).
pub fn merge_daily_quota_into_allowance_suspension(
    existing: Option<AllowanceSuspension>,
    status: &ProviderDailyTokenQuotaStatus,
    now_ms: i64,
) -> Option<AllowanceSuspension> {
    if !status.exhausted {
        return existing;
    }
    match existing {
        Some(mut susp) => {
            if !susp.triggered_keys.iter().any(|k| k == "daily_token_quota") {
                susp.triggered_keys.push("daily_token_quota".to_owned());
            }
            susp.earliest_reset_at = Some(match susp.earliest_reset_at {
                Some(prev) => prev.min(status.reset_at_ms),
                None => status.reset_at_ms,
            });
            Some(susp)
        }
        None => {
            let suspended_at = chrono::DateTime::from_timestamp_millis(now_ms)
                .unwrap_or_else(chrono::Utc::now)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            Some(AllowanceSuspension {
                suspended_at,
                triggered_keys: vec!["daily_token_quota".to_owned()],
                earliest_reset_at: Some(status.reset_at_ms),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[test]
    fn beijing_midnight_window_bounds_are_aligned_and_roll_over_correctly() {
        // 2026-12-29 23:30:00 +08:00 == 2026-12-29 15:30:00 UTC
        let before_midnight = Utc
            .with_ymd_and_hms(2026, 12, 29, 15, 30, 0)
            .unwrap()
            .timestamp_millis();
        let (start, end) = current_daily_window_bounds_ms(before_midnight, 480, 0);
        // Should be [2026-12-28 16:00:00 UTC, 2026-12-29 16:00:00 UTC)
        assert_eq!(
            start,
            Utc.with_ymd_and_hms(2026, 12, 28, 16, 0, 0)
                .unwrap()
                .timestamp_millis()
        );
        assert_eq!(
            end,
            Utc.with_ymd_and_hms(2026, 12, 29, 16, 0, 0)
                .unwrap()
                .timestamp_millis()
        );
        assert_eq!(start % StatsWindow::BASE_BUCKET_MS, 0);
        assert_eq!(end % StatsWindow::BASE_BUCKET_MS, 0);

        // 2026-12-30 00:00:01 +08:00 == 2026-12-29 16:00:01 UTC
        let after_midnight = Utc
            .with_ymd_and_hms(2026, 12, 29, 16, 0, 1)
            .unwrap()
            .timestamp_millis();
        let (start2, end2) = current_daily_window_bounds_ms(after_midnight, 480, 0);
        assert_eq!(start2, end);
        assert_eq!(end2, end + MS_PER_DAY);
    }

    #[test]
    fn custom_reset_hour_and_negative_timezone_offset_work() {
        // 2026-12-29 03:30:00 UTC-5 == 2026-12-29 08:30:00 UTC; reset hour 4 AM UTC-5 (= 09:00 UTC)
        let now = Utc
            .with_ymd_and_hms(2026, 12, 29, 8, 30, 0)
            .unwrap()
            .timestamp_millis();
        let (start, end) = current_daily_window_bounds_ms(now, -300, 4);
        assert_eq!(
            start,
            Utc.with_ymd_and_hms(2026, 12, 28, 9, 0, 0)
                .unwrap()
                .timestamp_millis()
        );
        assert_eq!(
            end,
            Utc.with_ymd_and_hms(2026, 12, 29, 9, 0, 0)
                .unwrap()
                .timestamp_millis()
        );
    }

    #[test]
    fn count_modes_handle_hundred_million_and_billion_token_totals() {
        let overview = StatsOverview {
            total_requests: 100,
            total_input_tokens: Some(40_000_000),
            total_output_tokens: Some(9_600_000),
            total_cache_read_tokens: Some(50_000_000),
            total_cache_write_tokens: Some(1_000_000),
            total_reasoning_tokens: None,
            avg_duration_ms: None,
            avg_first_token_ms: None,
            avg_output_tps: None,
            terminal_request_count: 100,
            failed_request_count: 0,
            recovered_request_count: 0,
            recovery_known_request_count: 100,
            upstream_request_count: 100,
            upstream_error_count: 0,
            image_count: 0,
            input_characters: 0,
            audio_duration_ms: 0,
            audio_duration_known_count: 0,
            money: Default::default(),
            billing: Default::default(),
            actual_cost: Default::default(),
            subscription: None,
            currency: Default::default(),
        };

        // Total = net_input (40M) + cache_read (50M) + output (9.6M) = 99.6M
        assert_eq!(DailyTokenCountMode::Total.count_from_overview(&overview), 99_600_000);
        // Net = net_input (40M) + output (9.6M) = 49.6M
        assert_eq!(DailyTokenCountMode::Net.count_from_overview(&overview), 49_600_000);
        // InputOnly = net_input (40M) + cache_read (50M) = 90M
        assert_eq!(DailyTokenCountMode::InputOnly.count_from_overview(&overview), 90_000_000);
        // OutputOnly = 9.6M
        assert_eq!(DailyTokenCountMode::OutputOnly.count_from_overview(&overview), 9_600_000);
    }

    #[test]
    fn config_defaults_and_validation() {
        let cfg = ProviderDailyTokenQuotaConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.daily_token_limit, 99_600_000);
        assert_eq!(cfg.count_mode, DailyTokenCountMode::Total);
        assert_eq!(cfg.reset_tz_offset_minutes, 480);
        assert_eq!(cfg.reset_hour, 0);
        assert!(cfg.validate().is_ok());

        let mut large = cfg.clone();
        large.daily_token_limit = 5_000_000_000; // 5B > i32::MAX
        assert!(large.validate().is_ok());

        let mut invalid_limit = cfg.clone();
        invalid_limit.daily_token_limit = 0;
        assert!(invalid_limit.validate().is_err());

        let mut invalid_tz = cfg.clone();
        invalid_tz.reset_tz_offset_minutes = 10; // not multiple of 15
        assert!(invalid_tz.validate().is_err());

        let mut invalid_hour = cfg;
        invalid_hour.reset_hour = 24;
        assert!(invalid_hour.validate().is_err());
    }

    #[test]
    fn merge_daily_quota_synthesizes_and_merges_allowance_suspension() {
        let now_ms = 1_798_600_000_000;
        let reset_ms = now_ms + 3_600_000;
        let status = ProviderDailyTokenQuotaStatus {
            provider_id: "p1".into(),
            config: ProviderDailyTokenQuotaConfig {
                enabled: true,
                daily_token_limit: 100,
                ..Default::default()
            },
            used_tokens: 100,
            remaining_tokens: 0,
            exhausted: true,
            window_start_ms: now_ms - 10_000,
            reset_at_ms: reset_ms,
        };
        let synth = merge_daily_quota_into_allowance_suspension(None, &status, now_ms)
            .expect("should synthesize suspension");
        assert_eq!(synth.triggered_keys, vec!["daily_token_quota"]);
        assert_eq!(synth.earliest_reset_at, Some(reset_ms));

        let existing = AllowanceSuspension {
            suspended_at: "2026-12-30T00:00:00.000Z".into(),
            triggered_keys: vec!["upstream_5h".into()],
            earliest_reset_at: Some(reset_ms + 7_200_000),
        };
        let merged = merge_daily_quota_into_allowance_suspension(Some(existing), &status, now_ms)
            .expect("should merge suspension");
        assert_eq!(merged.triggered_keys, vec!["upstream_5h", "daily_token_quota"]);
        assert_eq!(merged.earliest_reset_at, Some(reset_ms));
    }
}
