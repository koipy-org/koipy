//! Defines backend health measurements and network status.

use serde::{Deserialize, Serialize};

/// Reachability classification for a network endpoint.
#[derive(Debug)]
pub struct NetworkStatus;

impl NetworkStatus {
    pub const ALIVE: &'static str = "🟩";
    pub const ALIVE2: &'static str = "🟨";
    pub const ALIVE3: &'static str = "🟧";
    pub const SLOW: &'static str = "🧊";
    pub const DEAD: &'static str = "❌";
    /// Indicates an invalid measurement.
    pub const INVAILD: &'static str = "🔴";
}

/// Measurements collected for one endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkMetrics {
    pub id: String,
    pub name: String,
    pub status: String,
    pub timestamp: String,
    pub version: String,
    pub min_rtt: f64,
    pub avg_rtt: f64,
    pub max_rtt: f64,
    pub url_test: f64,
    pub median_rtt: f64,
    pub error: String,
    pub first_error: String,
    pub retries: u32,
    pub consecutive_failures: u32,
    pub connect_ms: f64,
    pub total_ms: f64,
    pub packet_loss: f64,
    pub jitter: f64,
    pub successful_samples: i64,
    pub failed_samples: i64,
    pub std_dev_rtt: f64,
    pub percentile_95_rtt: f64,
    pub unsupported: Option<String>,
}

impl Default for NetworkMetrics {
    fn default() -> Self {
        Self::na()
    }
}

impl NetworkMetrics {
    pub fn available(&self) -> bool {
        self.error.is_empty() && self.url_test.is_finite() && self.url_test > 0.0
    }

    pub fn counts_as_failure(&self) -> bool {
        !self.available() && !matches!(self.error.as_str(), "configuration" | "internal" | "busy")
    }

    pub fn format_ms(ms: f64) -> String {
        if ms < 0.0 || !ms.is_finite() {
            return "N/A".into();
        }
        if ms > 0.0 && ms < 0.01 {
            return "<0.01ms".into();
        }
        let text = format!("{ms:.2}");
        format!("{}ms", text.trim_end_matches('0').trim_end_matches('.'))
    }

    /// Creates a placeholder for unavailable measurements.
    pub fn na() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            status: NetworkStatus::DEAD.to_string(),
            timestamp: String::new(),
            version: String::new(),
            min_rtt: -1.0,
            avg_rtt: -1.0,
            max_rtt: -1.0,
            url_test: -1.0,
            median_rtt: -1.0,
            error: String::new(),
            first_error: String::new(),
            retries: 0,
            consecutive_failures: 0,
            connect_ms: 0.0,
            total_ms: 0.0,
            packet_loss: -1.0,
            jitter: -1.0,
            successful_samples: 0,
            failed_samples: 0,
            std_dev_rtt: -1.0,
            percentile_95_rtt: -1.0,
            unsupported: None,
        }
    }

    /// Marks the measurement as unsupported.
    pub fn mark_unsupported(&mut self, text: &str) -> &mut Self {
        self.unsupported = Some(text.to_string());
        self
    }

    /// Checks that both timestamp and name are present.
    pub fn is_present(&self) -> bool {
        !self.timestamp.is_empty() && !self.name.is_empty()
    }
}

/// Collection of endpoint health measurements.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkMetricResult {
    pub metrics: Vec<NetworkMetrics>,
    pub slaves: Vec<serde_json::Value>,
}

impl NetworkMetricResult {
    /// Checks whether the report contains usable data.
    #[must_use]
    pub fn is_truthy(&self) -> bool {
        !self.metrics.is_empty() && !self.slaves.is_empty()
    }

    /// Serializes network metrics as JSON.
    #[must_use]
    pub fn to_json(&self) -> String {
        match serde_yaml::to_value(self) {
            Ok(value) => crate::config::rename::to_compact_json(&value).unwrap_or_else(|_| "{}".to_string()),
            Err(_) => "{}".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::*;

    #[test]
    fn na_defaults() {
        let m = NetworkMetrics::na();
        assert_eq!(m.status, NetworkStatus::DEAD);
        assert_eq!(m.min_rtt, -1.0);
        assert_eq!(m.url_test, -1.0);
        assert_eq!(m.successful_samples, 0);
        assert!(!m.is_present());
    }

    #[test]
    fn presence_requires_timestamp_and_name() {
        let mut m = NetworkMetrics::na();
        m.name = "x".to_string();
        assert!(!m.is_present());
        m.timestamp = "2026-10-08T00:00:00".to_string();
        assert!(m.is_present());
    }
}
