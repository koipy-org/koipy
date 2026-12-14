//! Configures logging and reports runtime information.

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Initializes the bot's logging destinations.
#[must_use]
pub fn init_logging(data_dir: &Path, level: &str) -> Option<WorkerGuard> {
    let logs_dir = data_dir.join("logs");
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(if level.trim().is_empty() { "info" } else { level }));

    let console = tracing_subscriber::fmt::layer().with_target(false);

    if std::fs::create_dir_all(&logs_dir).is_err() {
        tracing_subscriber::registry().with(filter).with(console).init();
        return None;
    }

    let started = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let appender = tracing_appender::rolling::never(&logs_dir, format!("koipy_{started}.log"));
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let file = tracing_subscriber::fmt::layer()
        .with_target(false)
        .with_ansi(false)
        .with_writer(writer);
    tracing_subscriber::registry()
        .with(filter)
        .with(console)
        .with(file)
        .init();
    Some(guard)
}

/// Prints the startup banner with build information.
pub fn print_startup_banner(data_dir: &Path, config_source: &str, telegram_ready: bool) {
    let line = "─".repeat(52);
    println!("{line}");
    println!("  koipy-rust {} 已启动", koipy_core::VERSION);
    println!("  数据目录 : {}", data_dir.display());
    println!("  配置来源 : {config_source}");
    println!("  日志文件 : {}", data_dir.join("logs").display());
    println!("  当前时间 : {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    if telegram_ready {
        println!("  状态     : 已连接 Telegram，正在等待指令（Ctrl+C 退出）");
    } else {
        println!("  状态     : 未连接 Telegram（见上方错误）");
    }
    println!("{line}");
}

/// Formats system information for status reports.
#[must_use]
pub fn system_info_lines() -> Vec<(String, String)> {
    let mut lines = vec![
        ("系统".to_string(), std::env::consts::OS.to_string()),
        ("架构".to_string(), std::env::consts::ARCH.to_string()),
        ("版本".to_string(), format!("koipy-rust {}", koipy_core::VERSION)),
    ];
    if let Some(mb) = memory_used_mb() {
        lines.push(("内存".to_string(), format!("{mb} MB")));
    }
    lines
}

/// Linux 下从 `/proc/meminfo` 读取已用内存（MB）；其它平台返回 `None`。
#[must_use]
pub fn memory_used_mb() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let mut total = None;
        let mut available = None;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total = parse_kb(rest);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                available = parse_kb(rest);
            }
        }
        let (total, available) = (total?, available?);
        return Some(total.saturating_sub(available) / 1024);
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn parse_kb(rest: &str) -> Option<u64> {
    rest.split_whitespace().next()?.parse::<u64>().ok()
}

static ACTIVE_CHAT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static ACTIVE_GUEST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static ACTIVE_BACKEND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static PEAK_RSS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) enum ActiveWork {
    Chat,
    Guest,
    Backend,
}

pub(crate) struct ActiveWorkGuard(&'static std::sync::atomic::AtomicUsize);

impl ActiveWork {
    pub(crate) fn track(self) -> ActiveWorkGuard {
        let counter = match self {
            Self::Chat => &ACTIVE_CHAT,
            Self::Guest => &ACTIVE_GUEST,
            Self::Backend => &ACTIVE_BACKEND,
        };
        counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ActiveWorkGuard(counter)
    }
}

impl Drop for ActiveWorkGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

pub(crate) struct ProcessUsage {
    pub chat: usize,
    pub guest: usize,
    pub backend: usize,
    pub rss: Option<u64>,
    pub peak_rss: Option<u64>,
    pub cpu_time: Option<std::time::Duration>,
}

impl ProcessUsage {
    pub(crate) fn sample() -> Self {
        use std::sync::atomic::Ordering::Relaxed;

        let rss = memory_stats::memory_stats().map(|stats| stats.physical_mem as u64);
        let peak = system_peak_rss().or(rss);
        if let Some(peak) = peak {
            PEAK_RSS.fetch_max(peak, Relaxed);
        }
        let peak_rss = PEAK_RSS.load(Relaxed);
        Self {
            chat: ACTIVE_CHAT.load(Relaxed),
            guest: ACTIVE_GUEST.load(Relaxed),
            backend: ACTIVE_BACKEND.load(Relaxed),
            rss,
            peak_rss: (peak_rss > 0).then_some(peak_rss),
            cpu_time: cpu_time::ProcessTime::try_now().ok().map(|time| time.as_duration()),
        }
    }
}

fn system_peak_rss() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:"))?;
        peak.split_whitespace().next()?.parse::<u64>().ok()?.checked_mul(1024)
    }
    #[cfg(not(target_os = "linux"))]
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn system_info_has_os_and_arch() {
        let lines = system_info_lines();
        assert!(lines.iter().any(|(k, _)| k == "系统"));
        assert!(lines.iter().any(|(k, v)| k == "版本" && v.starts_with("koipy-rust")));
    }

    #[test]
    fn memory_usage_is_platform_gated() {
        // 非 Linux 平台为 None；Linux 上应为 Some 且大于 0。
        if cfg!(target_os = "linux") {
            assert!(memory_used_mb().is_some_and(|mb| mb > 0));
        } else {
            assert!(memory_used_mb().is_none());
        }
    }
}
