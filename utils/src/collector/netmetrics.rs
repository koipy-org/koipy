//! 网络质量测量，对应 Python `utils/collector.py::measure_network_metrics`。
//!
//! 采样循环需要真实 TCP 连接（不写联网测试）；统计汇总与状态分级被抽成
//! 纯函数 `finalize_metrics` / `classify_status` 便于单测。

use std::time::Duration;

use chrono::Local;
use tokio::net::TcpStream;

use crate::types::ipcheck::{NetworkMetrics, NetworkStatus};

/// 连续这么多次采样失败就停止重试。
pub const MAX_CONSECUTIVE_FAILURES: usize = 2;

/// 对应状态分级：`0 < avg <= 300 → ALIVE`，依此到 SLOW，其余 INVAILD。
/// 注意 `avg == 0` 也会落到 INVAILD（原版条件就是这样写的）。
pub fn classify_status(avg_rtt: f64) -> &'static str {
    if 0.0 < avg_rtt && avg_rtt <= 300.0 {
        NetworkStatus::ALIVE
    } else if 300.0 < avg_rtt && avg_rtt <= 600.0 {
        NetworkStatus::ALIVE2
    } else if 600.0 < avg_rtt && avg_rtt <= 1000.0 {
        NetworkStatus::ALIVE3
    } else if 1000.0 < avg_rtt && avg_rtt <= 5000.0 {
        NetworkStatus::SLOW
    } else {
        NetworkStatus::INVAILD
    }
}

/// 对应采样结束后的统计汇总（原版 `if not rtts:` 之后的部分）。
///
/// `rtts` 是成功的 RTT 样本（毫秒，已做 `>1 截断`处理）；
/// `timestamp` 由调用方格式化（便于测试与固定时钟）。
#[allow(clippy::cast_precision_loss)]
pub fn finalize_metrics(
    rtts: &[f64],
    failed_attempts: usize,
    num_samples: usize,
    sid: Option<&str>,
    name: &str,
    timestamp: &str,
) -> NetworkMetrics {
    let avg_rtt = mean(rtts);
    let status = classify_status(avg_rtt);
    let jitter_values: Vec<f64> = rtts.windows(2).map(|pair| (pair[1] - pair[0]).abs()).collect();
    NetworkMetrics {
        id: sid.unwrap_or("").to_string(),
        name: name.to_string(),
        status: status.to_string(),
        timestamp: timestamp.to_string(),
        version: "N/A".to_string(),
        min_rtt: rtts.iter().cloned().fold(f64::INFINITY, f64::min),
        avg_rtt,
        max_rtt: rtts.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
        url_test: -1.0,
        packet_loss: crate::types::subinfo::py_round1((failed_attempts as f64 / num_samples as f64) * 100.0),
        jitter: if jitter_values.is_empty() {
            0.0
        } else {
            mean(&jitter_values)
        },
        successful_samples: rtts.len() as i64,
        failed_samples: failed_attempts as i64,
        std_dev_rtt: if rtts.len() > 1 {
            sample_std_dev(rtts, avg_rtt)
        } else {
            0.0
        },
        percentile_95_rtt: percentile_95(rtts),
        unsupported: None,
    }
}

/// 对应 `measure_network_metrics`：TCP 连接采样 → 网络指标。
pub async fn measure_network_metrics(
    host: &str,
    port: u16,
    num_samples: usize,
    timeout: f64,
    sid: Option<&str>,
    name: Option<&str>,
) -> NetworkMetrics {
    let name = name.map_or_else(|| format!("{host}:{port}"), str::to_string);
    let mut rtts: Vec<f64> = Vec::new();
    let mut failed_attempts = 0usize;
    let mut consecutive_failures = 0usize;

    for _ in 0..num_samples {
        let start = std::time::Instant::now();
        match tokio::time::timeout(Duration::from_secs_f64(timeout), TcpStream::connect((host, port))).await {
            Ok(Ok(writer)) => {
                drop(writer);
                let mut current_rtt = start.elapsed().as_secs_f64() * 1000.0;
                // 原版：>1ms 时截断成整数
                if current_rtt > 1.0 {
                    current_rtt = current_rtt.trunc();
                }
                rtts.push(current_rtt);
                tokio::time::sleep(Duration::from_millis(100)).await;
                consecutive_failures = 0;
            }
            _ => {
                failed_attempts += 1;
                consecutive_failures += 1;
                if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                    break;
                }
                continue;
            }
        }
    }

    let timestamp = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    if rtts.is_empty() {
        let mut metrics = NetworkMetrics::na();
        metrics.id = sid.unwrap_or("").to_string();
        metrics.timestamp = timestamp;
        metrics.name = name;
        metrics.failed_samples = if failed_attempts == 0 {
            num_samples as i64
        } else {
            failed_attempts as i64
        };
        metrics.packet_loss = 100.0;
        return metrics;
    }
    finalize_metrics(&rtts, failed_attempts, num_samples, sid, &name, &timestamp)
}

#[allow(clippy::cast_precision_loss)]
fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// Python `statistics.stdev`：样本标准差（n-1）。
#[allow(clippy::cast_precision_loss)]
fn sample_std_dev(values: &[f64], avg: f64) -> f64 {
    let sum_sq: f64 = values.iter().map(|v| (v - avg) * (v - avg)).sum();
    (sum_sq / (values.len() - 1) as f64).sqrt()
}

/// Python `sorted(rtts)[int(len * 0.95)]`。
#[allow(clippy::cast_precision_loss)]
fn percentile_95(rtts: &[f64]) -> f64 {
    let mut sorted = rtts.to_vec();
    sorted.sort_by(f64::total_cmp);
    let index = (sorted.len() as f64 * 0.95) as usize;
    sorted[index]
}

#[allow(clippy::panic, clippy::unwrap_used, clippy::float_cmp)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_thresholds() {
        assert_eq!(classify_status(0.0), NetworkStatus::INVAILD);
        assert_eq!(classify_status(-5.0), NetworkStatus::INVAILD);
        assert_eq!(classify_status(0.1), NetworkStatus::ALIVE);
        assert_eq!(classify_status(300.0), NetworkStatus::ALIVE);
        assert_eq!(classify_status(300.1), NetworkStatus::ALIVE2);
        assert_eq!(classify_status(600.0), NetworkStatus::ALIVE2);
        assert_eq!(classify_status(600.1), NetworkStatus::ALIVE3);
        assert_eq!(classify_status(1000.0), NetworkStatus::ALIVE3);
        assert_eq!(classify_status(1000.1), NetworkStatus::SLOW);
        assert_eq!(classify_status(5000.0), NetworkStatus::SLOW);
        assert_eq!(classify_status(5000.1), NetworkStatus::INVAILD);
    }

    #[test]
    fn finalize_matches_python_statistics() {
        // 10 个样本 1..=10ms
        let rtts: Vec<f64> = (1..=10).map(f64::from).collect();
        let m = finalize_metrics(&rtts, 0, 10, Some("id1"), "node", "2026-10-08T00:00:00");
        assert_eq!(m.avg_rtt, 5.5);
        assert_eq!(m.min_rtt, 1.0);
        assert_eq!(m.max_rtt, 10.0);
        assert_eq!(m.status, NetworkStatus::ALIVE);
        assert_eq!(m.packet_loss, 0.0);
        // jitter = mean(|diff|) = 1.0
        assert_eq!(m.jitter, 1.0);
        // statistics.stdev(1..10) = 3.0276503540974917
        assert!((m.std_dev_rtt - 3.0276503540974917).abs() < 1e-9);
        // sorted[9] = 10
        assert_eq!(m.percentile_95_rtt, 10.0);
        assert_eq!(m.version, "N/A");
        assert_eq!(m.url_test, -1.0);
        assert!(m.is_present());
    }

    #[test]
    fn packet_loss_rounding() {
        let rtts: Vec<f64> = (0..7).map(f64::from).collect();
        let m = finalize_metrics(&rtts, 3, 10, None, "n", "t");
        assert_eq!(m.packet_loss, 30.0);
        assert_eq!(m.successful_samples, 7);
        assert_eq!(m.failed_samples, 3);
    }

    #[test]
    fn single_sample_has_zero_stdev() {
        let m = finalize_metrics(&[5.0], 1, 10, None, "n", "t");
        assert_eq!(m.std_dev_rtt, 0.0);
        assert_eq!(m.jitter, 0.0);
        assert_eq!(m.packet_loss, 10.0);
    }
}
