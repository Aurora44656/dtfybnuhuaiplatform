//! 磁盘写入与低落盘（Low-IO）策略配置。
//!
//! 统一协调进程日志缓冲、资源监控环形文件、飞行记录器、SQLite 同步模式
//! 与观测写队列批处理，支持运行时热切换与退出前统一落盘。

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
pub use stravia_observation::flight_recorder::FlightRecorderStorageMode;

pub const DISK_IO_CONFIG_KEY: &str = "disk_io_config";
pub const DEFAULT_LOG_BUFFER_MAX_MB: u32 = 16;
pub const MIN_LOG_BUFFER_MAX_MB: u32 = 1;
pub const MAX_LOG_BUFFER_MAX_MB: u32 = 512;

/// 磁盘落盘预设档位。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiskIoPreset {
    /// 默认：实时日志、每分钟资源检查点、完整飞行记录器、SQLite FULL 同步。
    #[default]
    Standard,
    /// 低落盘（方案 A 推荐）：日志内存缓冲达上限或退出落盘、资源监控退出落盘、
    /// 飞行记录器仅错误落盘、SQLite NORMAL 同步并增强观测写队列合并。
    LowIo,
    /// 极限少落盘：日志纯内存、资源监控纯内存、关闭飞行记录器、
    /// SQLite NORMAL 同步并增强观测写队列合并。
    MinimalDisk,
    /// 自定义各项组合。
    Custom,
}

/// 进程日志文件写入模式。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LogStorageMode {
    /// 实时按天滚动写盘（默认）。
    #[default]
    Realtime,
    /// 内存缓冲：达到 `log_buffer_max_mb` 时一次性落盘，进程退出前自动落盘。
    Buffered,
    /// 纯内存丢弃：不写入磁盘日志文件（stdout 仍保留）。
    MemoryOnly,
}

/// 常驻资源监控环形文件写入模式。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceHistoryMode {
    /// 每跨 1 分钟边界写入一次环形文件（默认）。
    #[default]
    Realtime,
    /// 运行期仅在内存中维护环形数据，退出前一次性落盘。
    FlushOnExit,
    /// 纯内存，不写入磁盘环形文件。
    MemoryOnly,
}

/// SQLite 主库 `PRAGMA synchronous` 模式。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SqliteSyncMode {
    /// 每次事务提交执行 fsync（默认，最高持久化）。
    #[default]
    Full,
    /// WAL 模式下使用 NORMAL，由 OS 页缓存合并刷盘，显著降低写盘次数。
    Normal,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DiskIoConfig {
    pub preset: DiskIoPreset,
    pub log_mode: LogStorageMode,
    pub log_buffer_max_mb: u32,
    pub resource_history_mode: ResourceHistoryMode,
    pub flight_recorder_mode: FlightRecorderStorageMode,
    pub sqlite_sync_mode: SqliteSyncMode,
    pub observation_batch_boost: bool,
}

impl Default for DiskIoConfig {
    fn default() -> Self {
        Self::from_preset(DiskIoPreset::Standard)
    }
}

impl DiskIoConfig {
    pub fn from_preset(preset: DiskIoPreset) -> Self {
        match preset {
            DiskIoPreset::Standard | DiskIoPreset::Custom => Self {
                preset,
                log_mode: LogStorageMode::Realtime,
                log_buffer_max_mb: DEFAULT_LOG_BUFFER_MAX_MB,
                resource_history_mode: ResourceHistoryMode::Realtime,
                flight_recorder_mode: FlightRecorderStorageMode::Full,
                sqlite_sync_mode: SqliteSyncMode::Full,
                observation_batch_boost: false,
            },
            DiskIoPreset::LowIo => Self {
                preset: DiskIoPreset::LowIo,
                log_mode: LogStorageMode::Buffered,
                log_buffer_max_mb: DEFAULT_LOG_BUFFER_MAX_MB,
                resource_history_mode: ResourceHistoryMode::FlushOnExit,
                flight_recorder_mode: FlightRecorderStorageMode::ErrorsOnly,
                sqlite_sync_mode: SqliteSyncMode::Normal,
                observation_batch_boost: true,
            },
            DiskIoPreset::MinimalDisk => Self {
                preset: DiskIoPreset::MinimalDisk,
                log_mode: LogStorageMode::MemoryOnly,
                log_buffer_max_mb: DEFAULT_LOG_BUFFER_MAX_MB,
                resource_history_mode: ResourceHistoryMode::MemoryOnly,
                flight_recorder_mode: FlightRecorderStorageMode::Off,
                sqlite_sync_mode: SqliteSyncMode::Normal,
                observation_batch_boost: true,
            },
        }
    }

    pub fn from_setting(raw: Option<&str>) -> Self {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::default();
        };
        serde_json::from_str::<Self>(raw)
            .map(Self::normalized)
            .unwrap_or_default()
    }

    pub fn normalized(mut self) -> Self {
        self.log_buffer_max_mb = self
            .log_buffer_max_mb
            .clamp(MIN_LOG_BUFFER_MAX_MB, MAX_LOG_BUFFER_MAX_MB);
        self.preset = self.detect_preset();
        self
    }

    fn detect_preset(&self) -> DiskIoPreset {
        let matches = |target: DiskIoPreset| {
            let p = Self::from_preset(target);
            self.log_mode == p.log_mode
                && self.resource_history_mode == p.resource_history_mode
                && self.flight_recorder_mode == p.flight_recorder_mode
                && self.sqlite_sync_mode == p.sqlite_sync_mode
                && self.observation_batch_boost == p.observation_batch_boost
        };
        if matches(DiskIoPreset::Standard) {
            DiskIoPreset::Standard
        } else if matches(DiskIoPreset::LowIo) {
            DiskIoPreset::LowIo
        } else if matches(DiskIoPreset::MinimalDisk) {
            DiskIoPreset::MinimalDisk
        } else {
            DiskIoPreset::Custom
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiskIoStats {
    pub log_file_enabled: bool,
    pub log_buffered_bytes: usize,
    pub log_buffer_limit_bytes: usize,
    pub log_flush_count: u64,
    pub log_last_flushed_at: Option<String>,
    pub log_dropped_bytes: u64,
}

static RESOURCE_HISTORY_MODE: AtomicU8 = AtomicU8::new(0);

pub fn set_resource_history_mode(mode: ResourceHistoryMode) {
    let raw = match mode {
        ResourceHistoryMode::Realtime => 0,
        ResourceHistoryMode::FlushOnExit => 1,
        ResourceHistoryMode::MemoryOnly => 2,
    };
    RESOURCE_HISTORY_MODE.store(raw, Ordering::Relaxed);
}

pub fn resource_history_mode() -> ResourceHistoryMode {
    match RESOURCE_HISTORY_MODE.load(Ordering::Relaxed) {
        1 => ResourceHistoryMode::FlushOnExit,
        2 => ResourceHistoryMode::MemoryOnly,
        _ => ResourceHistoryMode::Realtime,
    }
}

pub struct DiskIoStore {
    config: Mutex<DiskIoConfig>,
}

static GLOBAL_DISK_IO: OnceLock<DiskIoStore> = OnceLock::new();

pub fn global_disk_io() -> &'static DiskIoStore {
    GLOBAL_DISK_IO.get_or_init(|| DiskIoStore {
        config: Mutex::new(DiskIoConfig::default()),
    })
}

impl DiskIoStore {
    pub fn config(&self) -> DiskIoConfig {
        self.config.lock().clone()
    }

    pub fn apply_config(&self, config: DiskIoConfig) -> DiskIoConfig {
        let normalized = config.normalized();
        *self.config.lock() = normalized.clone();

        crate::logging::configure_file_logging(
            normalized.log_mode,
            normalized.log_buffer_max_mb,
        );
        set_resource_history_mode(normalized.resource_history_mode);
        stravia_observation::flight_recorder::set_flight_recorder_mode(
            normalized.flight_recorder_mode,
        );
        stravia_observation::interaction_observation::set_observation_batch_boost(
            normalized.observation_batch_boost,
        );
        crate::db::set_sqlite_synchronous_normal(
            normalized.sqlite_sync_mode == SqliteSyncMode::Normal,
        );

        normalized
    }

    pub fn stats(&self) -> DiskIoStats {
        crate::logging::file_logging_stats()
    }

    pub fn flush_logs_now(&self) -> DiskIoStats {
        crate::logging::flush_runtime_logs();
        crate::logging::file_logging_stats()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_detection_and_clamping_work() {
        let low = DiskIoConfig::from_preset(DiskIoPreset::LowIo).normalized();
        assert_eq!(low.preset, DiskIoPreset::LowIo);
        assert_eq!(low.log_mode, LogStorageMode::Buffered);
        assert_eq!(low.sqlite_sync_mode, SqliteSyncMode::Normal);
        assert_eq!(low.flight_recorder_mode, FlightRecorderStorageMode::ErrorsOnly);

        let mut custom = low.clone();
        custom.log_buffer_max_mb = 9999;
        custom.observation_batch_boost = false;
        let normalized = custom.normalized();
        assert_eq!(normalized.log_buffer_max_mb, MAX_LOG_BUFFER_MAX_MB);
        assert_eq!(normalized.preset, DiskIoPreset::Custom);
    }

    #[test]
    fn from_setting_falls_back_to_standard_on_empty_or_invalid() {
        assert_eq!(DiskIoConfig::from_setting(None), DiskIoConfig::default());
        assert_eq!(DiskIoConfig::from_setting(Some("invalid")), DiskIoConfig::default());
    }
}
