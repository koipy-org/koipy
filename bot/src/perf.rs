//! Render performance metrics.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MEMORY_SAMPLE_INTERVAL: Duration = Duration::from_millis(10);

/// Origin of a rendered image or video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderSource {
    Task,
    Guest,
    Realtime,
    Checkslaves,
    Demo,
    Video,
}

impl RenderSource {
    fn label(self) -> &'static str {
        match self {
            Self::Video => "video render",
            _ => "image render",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Guest => "guest",
            Self::Realtime => "realtime",
            Self::Checkslaves => "checkslaves",
            Self::Demo => "demo",
            Self::Video => "video",
        }
    }
}

/// Measures one render and emits an INFO performance line on completion.
#[derive(Debug)]
pub struct RenderTimer {
    source: RenderSource,
    started: Instant,
    cpu_started: Option<cpu_time::ThreadTime>,
    memory: Option<MemorySampler>,
}

impl RenderTimer {
    #[must_use]
    pub fn start(source: RenderSource, memory_monitor: bool) -> Self {
        Self {
            source,
            started: Instant::now(),
            cpu_started: cpu_time::ThreadTime::try_now().ok(),
            memory: memory_monitor.then(MemorySampler::start),
        }
    }

    /// Finish measurement and log the render summary.
    pub fn finish(self, size: (u32, u32), nodes: usize, bytes: usize) {
        let elapsed = self.started.elapsed();
        let cpu = self.cpu_started.and_then(|started| started.try_elapsed().ok());
        let memory = self.memory.map(MemorySampler::finish);
        let rss = memory.and_then(|memory| memory.current);
        let rss_delta = memory.and_then(|memory| memory.baseline.zip(memory.current).map(delta));
        let rss_peak = memory.and_then(|memory| memory.peak);
        let rss_peak_delta = memory.and_then(|memory| memory.baseline.zip(memory.peak).map(delta));
        let cpu_pct = cpu.and_then(|cpu| cpu_percent(cpu, elapsed));

        let message = format_report(
            self.source,
            size,
            nodes,
            bytes,
            elapsed,
            cpu,
            cpu_pct,
            rss,
            rss_delta,
            rss_peak,
            rss_peak_delta,
        );
        tracing::info!("{message}");
    }
}

#[derive(Debug, Clone, Copy)]
struct MemoryMetrics {
    current: Option<u64>,
    baseline: Option<u64>,
    peak: Option<u64>,
}

#[derive(Debug)]
struct MemorySampler {
    baseline: Option<u64>,
    peak: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    wake: Option<thread::Thread>,
    handle: Option<JoinHandle<()>>,
}

impl MemorySampler {
    fn start() -> Self {
        let baseline = current_rss();
        let peak = Arc::new(AtomicUsize::new(baseline.unwrap_or(0) as usize));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = baseline.and_then(|_| {
            let peak = Arc::clone(&peak);
            let stop = Arc::clone(&stop);
            thread::Builder::new()
                .name("koipy-render-mem".to_string())
                .spawn(move || sample_memory(&stop, &peak))
                .ok()
        });
        let wake = handle.as_ref().map(|handle| handle.thread().clone());
        Self {
            baseline,
            peak,
            stop,
            wake,
            handle,
        }
    }

    fn finish(mut self) -> MemoryMetrics {
        self.stop_and_join();
        MemoryMetrics {
            current: current_rss(),
            baseline: self.baseline,
            peak: self.baseline.map(|_| self.peak.load(Ordering::Relaxed) as u64),
        }
    }

    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.wake.take() {
            thread.unpark();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MemorySampler {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn sample_memory(stop: &AtomicBool, peak: &AtomicUsize) {
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Some(rss) = current_rss() {
            peak.fetch_max(rss as usize, Ordering::Relaxed);
        }
        thread::park_timeout(MEMORY_SAMPLE_INTERVAL);
    }
    if let Some(rss) = current_rss() {
        peak.fetch_max(rss as usize, Ordering::Relaxed);
    }
}

fn current_rss() -> Option<u64> {
    memory_stats::memory_stats().map(|stats| stats.physical_mem as u64)
}

fn delta((before, after): (u64, u64)) -> i128 {
    if after >= before {
        i128::from(after - before)
    } else {
        -i128::from(before - after)
    }
}

#[allow(clippy::too_many_arguments)]
fn format_report(
    source: RenderSource,
    size: (u32, u32),
    nodes: usize,
    bytes: usize,
    elapsed: Duration,
    cpu: Option<Duration>,
    cpu_pct: Option<f64>,
    rss: Option<u64>,
    rss_delta: Option<i128>,
    rss_peak: Option<u64>,
    rss_peak_delta: Option<i128>,
) -> String {
    let memory = format_memory(rss, rss_delta, rss_peak, rss_peak_delta);
    format!(
        "{} source={}|size={}x{}|nodes={}|bytes={}|elapsed={}|cpu={}|cpu_pct={}{memory}",
        source.label(),
        source.name(),
        size.0,
        size.1,
        nodes,
        format_bytes(bytes as u64),
        format_duration(elapsed),
        format_optional_duration(cpu),
        format_optional_percent(cpu_pct),
    )
}

fn format_memory(
    rss: Option<u64>,
    rss_delta: Option<i128>,
    rss_peak: Option<u64>,
    rss_peak_delta: Option<i128>,
) -> String {
    if rss.is_none() && rss_peak.is_none() {
        return String::new();
    }
    format!(
        "|rss={}|rss_delta={}|rss_peak={}|rss_peak_delta={}",
        format_optional_bytes(rss),
        format_optional_byte_delta(rss_delta),
        format_optional_bytes(rss_peak),
        format_optional_byte_delta(rss_peak_delta),
    )
}

fn cpu_percent(cpu: Duration, elapsed: Duration) -> Option<f64> {
    let elapsed = elapsed.as_secs_f64();
    (elapsed > 0.0).then(|| cpu.as_secs_f64() / elapsed * 100.0)
}

fn format_optional_duration(value: Option<Duration>) -> String {
    value.map_or_else(|| "n/a".to_string(), format_duration)
}

fn format_optional_percent(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_string(), |value| format!("{value:.1}%"))
}

fn format_optional_bytes(value: Option<u64>) -> String {
    value.map_or_else(|| "n/a".to_string(), format_bytes)
}

fn format_optional_byte_delta(value: Option<i128>) -> String {
    value.map_or_else(
        || "n/a".to_string(),
        |value| {
            let sign = if value < 0 { "-" } else { "" };
            format!("{sign}{}", format_bytes(value.unsigned_abs() as u64))
        },
    )
}

fn format_duration(duration: Duration) -> String {
    let millis = duration.as_secs_f64() * 1_000.0;
    if millis < 1_000.0 {
        return format!("{millis:.0}ms");
    }

    let seconds = duration.as_secs_f64();
    if seconds < 60.0 {
        return format!("{seconds:.2}s");
    }
    if seconds < 3_600.0 {
        let whole_minutes = (seconds / 60.0).floor();
        return format!("{whole_minutes:.0}m {:.2}s", seconds - whole_minutes * 60.0);
    }

    let whole_hours = (seconds / 3_600.0).floor();
    let whole_minutes = ((seconds - whole_hours * 3_600.0) / 60.0).floor();
    format!("{whole_hours:.0}h {whole_minutes:.0}m")
}

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1_024;
    const MIB: u64 = KIB * 1_024;
    const GIB: u64 = MIB * 1_024;

    if bytes < KIB {
        format!("{bytes}B")
    } else if bytes < MIB {
        format!("{:.1}KiB", bytes as f64 / KIB as f64)
    } else if bytes < GIB {
        format!("{:.1}MiB", bytes as f64 / MIB as f64)
    } else {
        format!("{:.2}GiB", bytes as f64 / GIB as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_uses_compact_units() {
        assert_eq!(format_duration(Duration::from_millis(842)), "842ms");
        assert_eq!(format_duration(Duration::from_millis(1_234)), "1.23s");
        assert_eq!(format_duration(Duration::from_millis(72_340)), "1m 12.34s");
        assert_eq!(format_duration(Duration::from_secs(3_720)), "1h 2m");
    }

    #[test]
    fn bytes_use_binary_units() {
        assert_eq!(format_bytes(512), "512B");
        assert_eq!(format_bytes(1_536), "1.5KiB");
        assert_eq!(format_bytes(1_887_437), "1.8MiB");
        assert_eq!(format_bytes(2 * 1_024 * 1_024 * 1_024), "2.00GiB");
    }

    #[test]
    fn optional_values_are_stable() {
        assert_eq!(format_optional_duration(None), "n/a");
        assert_eq!(format_optional_percent(Some(98.74)), "98.7%");
        assert_eq!(format_optional_bytes(None), "n/a");
        assert_eq!(format_optional_byte_delta(Some(12)), "12B");
        assert_eq!(format_optional_byte_delta(Some(-12)), "-12B");
    }

    #[test]
    fn report_omits_memory_when_disabled() {
        let report = format_report(
            RenderSource::Task,
            (2_400, 1_280),
            43,
            1_887_437,
            Duration::from_millis(842),
            Some(Duration::from_millis(831)),
            Some(98.7),
            None,
            None,
            None,
            None,
        );
        assert_eq!(
            report,
            "image render source=task|size=2400x1280|nodes=43|bytes=1.8MiB|elapsed=842ms|cpu=831ms|cpu_pct=98.7%"
        );
    }

    #[test]
    fn report_includes_memory_peak_when_enabled() {
        let report = format_report(
            RenderSource::Task,
            (2_400, 1_280),
            43,
            1_887_437,
            Duration::from_millis(842),
            Some(Duration::from_millis(831)),
            Some(98.7),
            Some(191_260_262),
            Some(13_212_058),
            Some(240_543_334),
            Some(49_283_072),
        );
        assert_eq!(
            report,
            "image render source=task|size=2400x1280|nodes=43|bytes=1.8MiB|elapsed=842ms|cpu=831ms|cpu_pct=98.7%|rss=182.4MiB|rss_delta=12.6MiB|rss_peak=229.4MiB|rss_peak_delta=47.0MiB"
        );
    }

    #[test]
    fn disabled_memory_monitor_does_not_start_sampler() {
        let timer = RenderTimer::start(RenderSource::Task, false);
        assert!(timer.memory.is_none());
    }
}
