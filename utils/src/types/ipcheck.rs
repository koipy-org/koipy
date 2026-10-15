//! 网络测量类型，对应 Python `utils/types/ipcheck.py`。
//!
//! 范围说明：本模块只移植 SUB-01 需要的 `NetworkStatus` 与 `NetworkMetrics`。
//! `IPCheckReport` / `RiskLevel` / `BasicInfo` 等属于 IP 检测报告功能，
//! 在矩阵中尚无对应条目，留待后续切片。

use serde::{Deserialize, Serialize};

/// 对应 `NetworkStatus`（原版是类常量，不是 enum）。
#[derive(Debug)]
pub struct NetworkStatus;

impl NetworkStatus {
    pub const ALIVE: &'static str = "🟩";
    pub const ALIVE2: &'static str = "🟨";
    pub const ALIVE3: &'static str = "🟧";
    pub const SLOW: &'static str = "🧊";
    pub const DEAD: &'static str = "❌";
    /// 原版拼写就是 `INVAILD`。
    pub const INVAILD: &'static str = "🔴";
}

/// 对应 `NetworkMetrics`。
///
/// 原版字段是动态类型：`mark_unsupported` 会把文案塞进数值字段。
/// Rust 侧用独立的 `unsupported` 字段记录该文案（偏离点，报告已说明），
/// 展示层渲染时优先取它。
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
    /// 对应 `NetworkMetrics.na()`。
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
            packet_loss: -1.0,
            jitter: -1.0,
            successful_samples: 0,
            failed_samples: 0,
            std_dev_rtt: -1.0,
            percentile_95_rtt: -1.0,
            unsupported: None,
        }
    }

    /// 对应 `mark_unsupported`：记录「不支持」文案（原版直接改写字段值）。
    pub fn mark_unsupported(&mut self, text: &str) -> &mut Self {
        self.unsupported = Some(text.to_string());
        self
    }

    /// 对应 `__bool__`：`bool(timestamp) and bool(name)`。
    pub fn is_present(&self) -> bool {
        !self.timestamp.is_empty() && !self.name.is_empty()
    }
}

/// 对应 `NetworkMetricResult`：一次后端体检的结果集合。
///
/// 原版是 `DictCFG`，`slaves` 存的是 `Slave` 对象；Rust 侧保存解析后的 JSON 形态，
/// 渲染层需要名称时从 `metrics[].name` 取（等价信息）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkMetricResult {
    pub metrics: Vec<NetworkMetrics>,
    pub slaves: Vec<serde_json::Value>,
}

impl NetworkMetricResult {
    /// 对应 `__bool__`：metrics 与 slaves 都非空。
    #[must_use]
    pub fn is_truthy(&self) -> bool {
        !self.metrics.is_empty() && !self.slaves.is_empty()
    }

    /// 对应 `DictCFG.to_json()`：紧凑 JSON + `ensure_ascii`（非 ASCII 转 \uXXXX）。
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
