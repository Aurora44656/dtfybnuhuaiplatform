//! 进程级 tracing 初始化：在 stdout 之外把同一过滤级别的输出落到按天滚动的日志文件。
//! 打包桌面进程没有可读的 stdout，服务端也常脱离终端运行，文件是唯一可回看的渠道。
//!
//! 支持通过 `disk_io` 模块在运行时热切换文件日志写入模式：
//! - `Realtime`：实时写入非阻塞后台文件写线程（默认）。
//! - `Buffered`：先写入内存缓冲，达到上限（MB）时一次性刷盘；进程正常退出前自动刷盘。
//! - `MemoryOnly`：不写入磁盘日志文件（stdout 仍保留）。

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use chrono::Utc;
use parking_lot::Mutex;
use tracing::subscriber::Interest;
use tracing_subscriber::filter::{FilterExt, dynamic_filter_fn, filter_fn};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, fmt};

use crate::disk_io::{DEFAULT_LOG_BUFFER_MAX_MB, DiskIoStats, LogStorageMode};
use crate::performance::{self, PerformanceLayer};

/// 日志目录保留的滚动文件数上限；按天滚动下单文件不封顶，
/// 以天数约束目录占用换取稳定可预期的命名。
const MAX_LOG_FILES: usize = 7;

struct BufferedLogState {
    mode: LogStorageMode,
    max_bytes: usize,
    buffer: Vec<u8>,
    flush_count: u64,
    last_flushed_at: Option<String>,
    dropped_bytes: u64,
    writer: Option<tracing_appender::non_blocking::NonBlocking>,
}

impl BufferedLogState {
    fn new() -> Self {
        Self {
            mode: LogStorageMode::Realtime,
            max_bytes: (DEFAULT_LOG_BUFFER_MAX_MB as usize) * 1024 * 1024,
            buffer: Vec::new(),
            flush_count: 0,
            last_flushed_at: None,
            dropped_bytes: 0,
            writer: None,
        }
    }

    fn flush_buffer_locked(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        if let Some(writer) = self.writer.as_mut() {
            let _ = writer.write_all(&self.buffer);
            let _ = writer.flush();
            self.flush_count = self.flush_count.saturating_add(1);
            self.last_flushed_at = Some(Utc::now().to_rfc3339());
        }
        self.buffer.clear();
        const RETAIN_CAPACITY_BYTES: usize = 1024 * 1024;
        if self.mode != LogStorageMode::Buffered {
            self.buffer.shrink_to_fit();
        } else if self.buffer.capacity() > RETAIN_CAPACITY_BYTES {
            self.buffer.shrink_to(RETAIN_CAPACITY_BYTES);
        }
    }

    fn write_bytes_locked(&mut self, buf: &[u8]) {
        if buf.is_empty() {
            return;
        }
        match self.mode {
            LogStorageMode::Realtime => {
                if let Some(writer) = self.writer.as_mut() {
                    let _ = writer.write_all(buf);
                }
            }
            LogStorageMode::Buffered => {
                self.buffer.extend_from_slice(buf);
                if self.buffer.len() >= self.max_bytes {
                    self.flush_buffer_locked();
                }
            }
            LogStorageMode::MemoryOnly => {
                self.dropped_bytes = self.dropped_bytes.saturating_add(buf.len() as u64);
            }
        }
    }
}

struct BufferedLogController {
    state: Mutex<BufferedLogState>,
}

static GLOBAL_LOG_CONTROLLER: OnceLock<Arc<BufferedLogController>> = OnceLock::new();

fn global_log_controller() -> &'static Arc<BufferedLogController> {
    GLOBAL_LOG_CONTROLLER.get_or_init(|| {
        Arc::new(BufferedLogController {
            state: Mutex::new(BufferedLogState::new()),
        })
    })
}

/// 运行时热更新文件日志写入模式与内存缓冲上限（MB）。
pub fn configure_file_logging(mode: LogStorageMode, max_mb: u32) {
    let max_bytes = (max_mb.max(1) as usize).saturating_mul(1024 * 1024);
    let mut state = global_log_controller().state.lock();
    let prev_mode = state.mode;
    state.mode = mode;
    state.max_bytes = max_bytes;

    match mode {
        LogStorageMode::Realtime => {
            if prev_mode == LogStorageMode::Buffered {
                state.flush_buffer_locked();
            }
        }
        LogStorageMode::Buffered => {
            if state.buffer.len() >= max_bytes {
                state.flush_buffer_locked();
            }
        }
        LogStorageMode::MemoryOnly => {
            state.buffer.clear();
            state.buffer.shrink_to_fit();
        }
    }
}

/// 将内存缓冲中的日志立即一次性落盘。
pub fn flush_runtime_logs() {
    let mut state = global_log_controller().state.lock();
    state.flush_buffer_locked();
}

/// 读取当前文件日志缓冲统计。
pub fn file_logging_stats() -> DiskIoStats {
    let state = global_log_controller().state.lock();
    DiskIoStats {
        log_file_enabled: state.writer.is_some(),
        log_buffered_bytes: state.buffer.len(),
        log_buffer_limit_bytes: state.max_bytes,
        log_flush_count: state.flush_count,
        log_last_flushed_at: state.last_flushed_at.clone(),
        log_dropped_bytes: state.dropped_bytes,
    }
}

#[derive(Clone)]
struct BufferedFileMakeWriter {
    controller: Arc<BufferedLogController>,
}

struct BufferedFileWriterGuard {
    controller: Arc<BufferedLogController>,
    local: Vec<u8>,
}

impl<'a> MakeWriter<'a> for BufferedFileMakeWriter {
    type Writer = BufferedFileWriterGuard;

    fn make_writer(&'a self) -> Self::Writer {
        BufferedFileWriterGuard {
            controller: Arc::clone(&self.controller),
            local: Vec::with_capacity(256),
        }
    }
}

impl Write for BufferedFileWriterGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.local.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.local.is_empty() {
            let mut state = self.controller.state.lock();
            state.write_bytes_locked(&self.local);
            self.local.clear();
        }
        Ok(())
    }
}

impl Drop for BufferedFileWriterGuard {
    fn drop(&mut self) {
        if !self.local.is_empty() {
            let mut state = self.controller.state.lock();
            state.write_bytes_locked(&self.local);
            self.local.clear();
        }
    }
}

/// 非阻塞写线程的存活凭证；退出时先将内存日志缓冲刷入后台写线程再安全关闭。
/// 进程持有它直到退出即可。
pub struct RuntimeLoggingGuard {
    _worker: Option<tracing_appender::non_blocking::WorkerGuard>,
}

impl Drop for RuntimeLoggingGuard {
    fn drop(&mut self) {
        flush_runtime_logs();
    }
}

/// 安装全局 tracing subscriber：stdout 与 `log_dir` 下按天滚动的文件同时输出。
///
/// `log_dir` 不可用或日志文件创建失败时退回 stdout-only，并向 stderr 说明原因；
/// 全局 subscriber 已安装（例如桌面第二实例仍执行到 setup）时保持原状。
/// 返回的 guard 必须由调用方持有到进程结束。
pub fn init_runtime_logging(
    filter: &str,
    log_dir: Option<PathBuf>,
    file_prefix: &str,
) -> RuntimeLoggingGuard {
    performance::init_metrics();
    let filter = EnvFilter::new(filter);
    // 原始 SQL query 与 perf span 不进入 fmt；其他 SQLx 诊断日志（包括
    // pool/connect/migrate）仍遵循原有日志级别，避免吞掉故障信息。
    let stdout_layer = fmt::layer().with_filter(
        filter
            .clone()
            .and(filter_fn(|meta| !is_telemetry_target(meta.target()))),
    );
    let mut guard = RuntimeLoggingGuard { _worker: None };
    let controller = Arc::clone(global_log_controller());
    let file_layer = log_dir.and_then(|dir| match build_file_writer(&dir, file_prefix) {
        Ok((writer, worker)) => {
            controller.state.lock().writer = Some(writer);
            guard._worker = Some(worker);
            let make_writer = BufferedFileMakeWriter {
                controller: Arc::clone(&controller),
            };
            Some(
                fmt::layer()
                    .with_ansi(false)
                    .with_writer(make_writer)
                    .with_filter(filter.and(filter_fn(|meta| !is_telemetry_target(meta.target())))),
            )
        }
        Err(error) => {
            eprintln!(
                "Stravia file logging unavailable under {}: {error}",
                dir.display()
            );
            None
        }
    });
    // callsite 虽固定，Debug 却可在运行时切换；不能把关闭缓存成 Interest::never。
    let perf_layer = PerformanceLayer.with_filter(
        dynamic_filter_fn(|meta, _ctx| {
            performance::is_performance_target(meta.target()) && performance::enabled()
        })
        .with_callsite_filter(|meta| {
            if performance::is_performance_target(meta.target()) {
                Interest::sometimes()
            } else {
                Interest::never()
            }
        })
        .with_max_level_hint(tracing::level_filters::LevelFilter::INFO),
    );
    let registry = tracing_subscriber::registry()
        .with(crate::flight_recorder::RingTracingLayer::filtered())
        .with(perf_layer)
        .with(stdout_layer);
    let installed = match file_layer {
        Some(layer) => registry.with(layer).try_init().is_ok(),
        None => registry.try_init().is_ok(),
    };
    if !installed {
        // 未接管全局 subscriber 时留着写线程只会白转；调用方拿不到有效输出。
        controller.state.lock().writer = None;
        guard._worker = None;
    }
    guard
}

fn is_telemetry_target(target: &str) -> bool {
    performance::is_performance_target(target) || target == "sqlx::query"
}

fn build_file_writer(
    dir: &std::path::Path,
    prefix: &str,
) -> anyhow::Result<(
    tracing_appender::non_blocking::NonBlocking,
    tracing_appender::non_blocking::WorkerGuard,
)> {
    std::fs::create_dir_all(dir)?;
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix(prefix)
        .filename_suffix("log")
        .max_log_files(MAX_LOG_FILES)
        .build(dir)?;
    Ok(tracing_appender::non_blocking(appender))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_log_state_flushes_at_threshold_and_discards_in_memory_only() {
        let mut state = BufferedLogState::new();
        state.mode = LogStorageMode::Buffered;
        state.max_bytes = 10;

        state.write_bytes_locked(b"12345");
        assert_eq!(state.buffer.len(), 5);

        // Reaching max_bytes triggers flush_buffer_locked and clears buffer
        state.write_bytes_locked(b"67890");
        assert_eq!(state.buffer.len(), 0);

        state.mode = LogStorageMode::MemoryOnly;
        state.write_bytes_locked(b"hello");
        assert_eq!(state.buffer.len(), 0);
        assert_eq!(state.dropped_bytes, 5);
    }
}
