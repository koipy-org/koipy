//! Measures network latency and summarizes probe results.

use std::time::Duration;

use chrono::Local;
use tokio::net::TcpStream;

use crate::types::ipcheck::{NetworkMetrics, NetworkStatus};

/// 连续这么多次采样失败就停止重试。
pub const MAX_CONSECUTIVE_FAILURES: usize = 2;

/// Classifies average latency and treats zero as invalid.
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

/// Computes summary metrics from the collected samples.
#[allow(clippy::cast_precision_loss)]
pub fn finalize_metrics(
    rtts: &[f64],
    failed_attempts: usize,
    num_samples: usize,
    sid: Option<&str>,
    name: &str,
    timestamp: &str,
) -> NetworkMetrics {
    if rtts.is_empty() {
        let mut metrics = NetworkMetrics::na();
        metrics.id = sid.unwrap_or("").to_string();
        metrics.timestamp = timestamp.to_owned();
        metrics.name = name.to_owned();
        metrics.failed_samples = if failed_attempts == 0 {
            num_samples as i64
        } else {
            failed_attempts as i64
        };
        metrics.packet_loss = 100.0;
        return metrics;
    }
    let mut sorted = rtts.to_vec();
    sorted.sort_by(f64::total_cmp);
    let median_rtt = (sorted[(sorted.len() - 1) / 2] + sorted[sorted.len() / 2]) / 2.0;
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
        packet_loss: crate::types::subinfo::py_round1(
            (failed_attempts as f64 / (rtts.len() + failed_attempts) as f64) * 100.0,
        ),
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
        median_rtt,
        ..NetworkMetrics::na()
    }
}

/// Probes an endpoint and reports network measurements.
pub async fn measure_network_metrics(
    host: &str,
    port: u16,
    num_samples: usize,
    timeout: f64,
    sid: Option<&str>,
    name: Option<&str>,
) -> NetworkMetrics {
    sample_endpoint(
        host,
        port,
        num_samples,
        Duration::from_secs_f64(timeout),
        sid,
        name,
        Duration::from_millis(100),
        MAX_CONSECUTIVE_FAILURES,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn sample_endpoint(
    host: &str,
    port: u16,
    num_samples: usize,
    timeout: Duration,
    sid: Option<&str>,
    name: Option<&str>,
    interval: Duration,
    max_failures: usize,
) -> NetworkMetrics {
    let name = name.map_or_else(|| format!("{host}:{port}"), str::to_string);
    let mut rtts: Vec<f64> = Vec::new();
    let mut failed_attempts = 0usize;
    let mut consecutive_failures = 0usize;

    for index in 0..num_samples {
        if index > 0 && !interval.is_zero() {
            tokio::time::sleep(interval).await;
        }
        let start = std::time::Instant::now();
        match tokio::time::timeout(timeout, TcpStream::connect((host, port))).await {
            Ok(Ok(writer)) => {
                drop(writer);
                rtts.push(start.elapsed().as_secs_f64() * 1000.0);
                consecutive_failures = 0;
            }
            _ => {
                failed_attempts += 1;
                consecutive_failures += 1;
                if consecutive_failures >= max_failures {
                    break;
                }
                continue;
            }
        }
    }

    let timestamp = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    finalize_metrics(&rtts, failed_attempts, num_samples, sid, &name, &timestamp)
}

#[allow(clippy::cast_precision_loss)]
fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// Calculates the sample standard deviation.
#[allow(clippy::cast_precision_loss)]
fn sample_std_dev(values: &[f64], avg: f64) -> f64 {
    let sum_sq: f64 = values.iter().map(|v| (v - avg) * (v - avg)).sum();
    (sum_sq / (values.len() - 1) as f64).sqrt()
}

/// Calculates the 95th percentile of the samples.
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
        assert_eq!(m.median_rtt, 5.5);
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
        assert_eq!(m.median_rtt, 5.5);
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
        assert_eq!(m.packet_loss, 50.0);
    }
}
