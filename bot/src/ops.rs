//! OPS-01：运行期基础设施（文件日志、系统信息、优雅退出），对应原版
//! `bot/init/init.py` 的 `init_dir` / 日志与退出相关部分。

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// 初始化日志：**同时输出到控制台与 `<data_dir>/logs/koipy.log.<date>`**。
///
/// 原版 loguru 默认打到 stderr，同时按天写文件；这里用两个 layer 复刻同一行为。
/// 返回的 [`WorkerGuard`] 必须活到进程结束（drop 时会 flush 后台写入线程）。
/// 无法创建日志目录时退化为仅控制台。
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

    // 原版：`logger.add(Path(HOME_DIR) / 'logs/koipy_{time}.log', ..., rotation='7 days')`
    // → 文件名是 `koipy_2026-10-12_00-44-32.log`（**以 .log 结尾**，每次启动一个新文件）。
    // 这里复刻同名格式；loguru 的 7 天轮换暂未实现（差异见 known-issues）。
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

/// 启动横幅：在日志系统就绪后立刻打印，让人一眼看出「进程起来了、在等什么」。
///
/// 原版启动只有零散日志，用户经常分不清「卡住」和「已就绪」；这里显式补上。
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

/// 系统信息行（原版 `/panel` 依赖 `platform` + `psutil`；这里用 std + /proc）。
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
