//! Renders backend health and latency measurements as a table.

use crate::export::config::{DrawConfig, ExportLang};
use crate::export::data::{CellValue, InfoTable};
use crate::export::font::KoiFont;
use crate::export::koi_draw::{KoiDraw, KoiVariant};
use crate::localization::pack::LanguagePack;
use crate::types::ipcheck::{NetworkMetricResult, NetworkMetrics};

/// Metric fields available for display.
const METRIC_FIELDS: &[&str] = &[
    "id",
    "name",
    "status",
    "timestamp",
    "version",
    "min_rtt",
    "avg_rtt",
    "median_rtt",
    "max_rtt",
    "url_test",
    "error",
    "retries",
    "packet_loss",
    "jitter",
    "successful_samples",
    "failed_samples",
    "std_dev_rtt",
    "percentile_95_rtt",
];

/// Fields omitted from the report.
const DROPPED_FIELDS: &[&str] = &["id", "percentile_95_rtt"];

/// Checks whether a measurement needs a millisecond suffix.
fn wants_ms_suffix(field: &str) -> bool {
    field.contains("rtt") || field == "jitter" || field == "url_test"
}

/// Resolves the display label for a metric.
fn field_label(pack: &LanguagePack, field: &str) -> String {
    let key = format!("NetworkMetrics_{field}");
    pack.get(&key).map_or_else(|| field.to_string(), str::to_string)
}

pub fn failure_label(pack: &LanguagePack, reason: &str) -> String {
    if reason.is_empty() {
        return "-".into();
    }
    pack.get(&format!("health_{reason}")).unwrap_or(reason).to_owned()
}

fn field_value(pack: &LanguagePack, metric: &NetworkMetrics, field: &str) -> Option<String> {
    let unsupported = || metric.unsupported.clone();
    let text = match field {
        "id" => metric.id.clone(),
        "name" => metric.name.clone(),
        "status" => metric.status.clone(),
        "timestamp" => metric.timestamp.clone(),
        "version" => metric.version.clone(),
        "min_rtt" | "median_rtt" | "avg_rtt" | "max_rtt" | "packet_loss" | "jitter" | "std_dev_rtt" => {
            if let Some(mark) = unsupported() {
                return Some(mark);
            }
            let value = match field {
                "min_rtt" => metric.min_rtt,
                "avg_rtt" => metric.avg_rtt,
                "median_rtt" => metric.median_rtt,
                "max_rtt" => metric.max_rtt,
                "packet_loss" => metric.packet_loss,
                "jitter" => metric.jitter,
                _ => metric.std_dev_rtt,
            };
            value.to_string()
        }
        "url_test" if !metric.available() => return Some("—".into()),
        "url_test" => metric.url_test.to_string(),
        "error" => failure_label(pack, &metric.error),
        "retries" => {
            if metric.retries == 0 {
                "-".into()
            } else {
                let outcome = if metric.available() { "✅" } else { "❌" };
                format!("{} {outcome}", metric.retries)
            }
        }
        "successful_samples" => metric.successful_samples.to_string(),
        "failed_samples" => metric.failed_samples.to_string(),
        "percentile_95_rtt" => metric.percentile_95_rtt.to_string(),
        _ => return None,
    };
    if wants_ms_suffix(field) {
        Some(NetworkMetrics::format_ms(text.parse().ok()?))
    } else {
        Some(text)
    }
}

/// Selects columns for the metrics report.
#[must_use]
pub fn metric_columns(pack: &LanguagePack) -> Vec<(String, String)> {
    METRIC_FIELDS
        .iter()
        .filter(|f| !DROPPED_FIELDS.contains(f))
        .map(|f| ((*f).to_string(), field_label(pack, f)))
        .collect()
}

/// 构造表格数据（主键列 + 其余列），供 `KoiDraw` 消费。
#[must_use]
pub fn metric_table(result: &NetworkMetricResult, pack: &LanguagePack) -> (String, InfoTable) {
    let columns = metric_columns(pack);
    let primary_key = columns
        .first()
        .map_or_else(|| "name".to_string(), |(_, label)| label.clone());
    let mut table = InfoTable::new();
    for (field, label) in &columns {
        let column: Vec<CellValue> = result
            .metrics
            .iter()
            .map(|m| CellValue::scalar(field_value(pack, m, field).unwrap_or_default()))
            .collect();
        table.insert(label.clone(), column);
    }
    (primary_key, table)
}

/// Renderer for backend health reports.
#[derive(Debug)]
pub struct NetworkMetricsDraw {
    koidraw: KoiDraw,
}

impl NetworkMetricsDraw {
    /// Initializes a renderer for network measurements.
    pub fn new(
        result: &NetworkMetricResult,
        mut cfg: DrawConfig,
        pack: &LanguagePack,
        font: KoiFont,
    ) -> crate::Result<Self> {
        if !result.is_truthy() {
            return Err(crate::Error::Draw("metrics_result is empty.".to_string()));
        }
        cfg.sort = "默认".to_string();
        let (primary_key, table) = metric_table(result, pack);
        let lang = ExportLang::from_pack(pack);
        let koidraw = KoiDraw::new(KoiVariant::Koi, &primary_key, table, cfg, lang, font)?;
        Ok(Self { koidraw })
    }

    /// Draws the network metrics table.
    pub fn draw(&mut self) -> crate::Result<Vec<u8>> {
        self.draw_with_size().map(|(png, _)| png)
    }

    /// 同 [`Self::draw`]，但同时给出画布尺寸 —— 调用方需要它按
    /// `image.pixelThreshold` 决定「发照片还是发文件」（`requires_document`）。
    pub fn draw_with_size(&mut self) -> crate::Result<(Vec<u8>, (u32, u32))> {
        let canvas = self.koidraw.render()?;
        let size = canvas.size();
        Ok((canvas.report_png(self.koidraw.cfg.image.cornerRadius)?, size))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::types::ipcheck::NetworkStatus;
    use serde_json::json;

    fn pack() -> LanguagePack {
        let yaml = include_str!("../../../resources/localization/zh-CN.yml");
        LanguagePack::from_yaml_str(yaml).unwrap()
    }

    fn sample() -> NetworkMetricResult {
        let mut ok = NetworkMetrics {
            id: "s1".into(),
            name: "本地后端".into(),
            status: NetworkStatus::ALIVE.into(),
            timestamp: "2026-10-09T00:00:00".into(),
            version: "1.19".into(),
            min_rtt: 10.4,
            avg_rtt: 12.6,
            max_rtt: 15.1,
            url_test: 33.7,
            packet_loss: 0.0,
            jitter: 1.2,
            successful_samples: 10,
            failed_samples: 0,
            std_dev_rtt: 2.0,
            percentile_95_rtt: 15.0,
            ..NetworkMetrics::na()
        };
        let mut unprobed = NetworkMetrics {
            id: "s2".into(),
            name: "反向端".into(),
            version: "1.19".into(),
            url_test: 88.0,
            ..NetworkMetrics::na()
        };
        unprobed.mark_unsupported("不支持");
        ok.id = "s1".into();
        NetworkMetricResult {
            metrics: vec![ok, unprobed],
            slaves: vec![json!({ "id": "s1" }), json!({ "id": "s2" })],
        }
    }

    #[test]
    fn columns_drop_id_and_percentile() {
        let columns = metric_columns(&pack());
        let fields: Vec<&str> = columns.iter().map(|(f, _)| f.as_str()).collect();
        assert_eq!(fields[0], "name", "主键是第一个未弹出字段");
        assert!(!fields.contains(&"id"));
        assert!(!fields.contains(&"percentile_95_rtt"));
        assert!(columns.iter().any(|(f, l)| f == "avg_rtt" && l == "平均延迟"));
        // 语言包缺 timestamp 键 → 退回字段名。
        assert!(columns.iter().any(|(f, l)| f == "timestamp" && l == "timestamp"));
    }

    #[test]
    fn rtt_columns_keep_fractional_milliseconds() {
        let result = sample();
        let (_, table) = metric_table(&result, &pack());
        let avg = table.get("平均延迟").unwrap();
        assert_eq!(avg[0], CellValue::scalar("12.6ms"));
        let url = table.get("真延迟").unwrap();
        assert_eq!(url[0], CellValue::scalar("33.7ms"));
        let loss = table.get("丢包率").unwrap();
        assert_eq!(loss[0], CellValue::scalar("0"), "非 rtt/jitter/url_test 不加后缀");
    }

    #[test]
    fn unsupported_mark_replaces_numeric_columns_only() {
        let result = sample();
        let (_, table) = metric_table(&result, &pack());
        let avg = table.get("平均延迟").unwrap();
        assert_eq!(avg[1], CellValue::scalar("不支持"));
        let url = table.get("真延迟").unwrap();
        assert_eq!(url[1], CellValue::scalar("88ms"), "url_test 是真延迟，不被覆盖");
        let name = table.get("后端名称").unwrap();
        assert_eq!(name[1], CellValue::scalar("反向端"));
    }

    #[test]
    fn json_roundtrip_is_compact_and_ascii_escaped() {
        let result = sample();
        let text = result.to_json();
        assert!(text.contains(r"\u672c\u5730"), "非 ASCII 被转义: {text}");
        assert!(!text.contains(", "), "紧凑分隔符");
        assert!(text.contains("\"metrics\""));
        assert!(text.contains("\"slaves\""));
    }

    #[test]
    fn retry_outcomes_use_localized_text() {
        let mut result = sample();
        result.metrics[0].retries = 1;
        result.metrics[1].retries = 2;
        result.metrics[1].error = "response_timeout".into();
        let (_, table) = metric_table(&result, &pack());
        let retries = table.get("复测结果").unwrap();
        assert_eq!(
            retries.as_slice(),
            &[CellValue::scalar("1 ✅"), CellValue::scalar("2 ❌")]
        );
        assert!(
            crate::export::emoji::to_nodes(&retries[0].display())
                .iter()
                .flatten()
                .any(|node| node.is_emoji && node.content == "✅")
        );
        assert!(
            crate::export::emoji::to_nodes(&retries[1].display())
                .iter()
                .flatten()
                .any(|node| node.is_emoji && node.content == "❌")
        );
    }

    #[test]
    fn warning_icon_is_centered_as_one_bitmap() {
        let mut result = sample();
        result.metrics[0].retries = 1;
        result.metrics[1].status = "⚠️".into();
        result.metrics[1].retries = 1;
        result.metrics[1].error = "response_timeout".into();
        let cfg = DrawConfig {
            resources_dir: std::path::PathBuf::from("../target/no-emoji-resources"),
            ..Default::default()
        };
        let font_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/alibaba-Regular.otf");
        let font = KoiFont::load(font_path, cfg.frontsize).unwrap();
        let mut draw = NetworkMetricsDraw::new(&result, cfg, &pack(), font).unwrap();
        let png = draw.draw().unwrap();
        let rendered = image::load_from_memory(&png).unwrap().into_rgba8();
        assert!(
            rendered.pixels().any(|pixel| pixel.0[..3] == [83, 173, 85]),
            "native health status should render without emoji assets"
        );
        std::fs::write("../target/checkslave-preview.png", png).unwrap();
        let renderer = &draw.koidraw;
        assert_eq!(renderer.get_mid(0, 140, "⚠️"), (140 - renderer.font.size()) / 2);
    }

    #[test]
    fn empty_result_is_rejected() {
        let pack = pack();
        let result = NetworkMetricResult::default();
        assert!(!result.is_truthy());
        let cfg = DrawConfig::default();
        let font = KoiFont::from_bytes(include_bytes!("../../../resources/alibaba-Regular.otf").to_vec(), 16).unwrap();
        assert!(NetworkMetricsDraw::new(&result, cfg, &pack, font).is_err());
    }
}
