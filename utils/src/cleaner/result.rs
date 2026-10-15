//! 对应 Python `utils/cleaner.py::ResultCleaner`（任务结果清洗）。
//!
//! 范围：任务结果路径用到的那几个方法 —— `start()` 的四步
//! （`convert_proxy_typename` → `sort` → `padding` → `koipy_summary`），
//! 以及 `padding` 依赖的 `format_size` / `calc_used` / `normalize_proxy_type`。
//! geo 聚类（`cleaning_geo*`）与 `ip_mask` 在 `bot/src/backend/geo.rs`。
//!
//! 语义要点（逐行对齐原版，别"顺手优化"）：
//! - `padding()` 给 RTT 列补 `ms`；给速度列按 `SpeedFormat` 换算单位；
//! - **`每秒速度` / `每秒上行速度` 列会被乘上 `resize / base²`**
//!   （byte/decimal → ÷1e6）。绘图那边的色块高度与选色就是拿这个缩放后的值算的
//!   —— 不跑这一步，色块会全顶格且颜色全错。
//! - `calc_used()` 把每秒速度累加进 `消耗流量`（并写回 float）；
//! - `sort_by_item()` 只按该列取值做**稳定排序**，行内其它列跟着走；
//!   非等长的键先摘出、排完再挂回末尾。
//! - `start()` 的顺序是 **先 sort 后 padding**（排序用的是原始数值）。

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::config::model::{
    SORT_AVERAGE_SPEED, SORT_AVERAGE_SPEED_R, SORT_HTTP, SORT_HTTP_R, SORT_MAX_SPEED, SORT_MAX_SPEED_R, SORT_ORIGIN,
    SORT_RTT, SORT_RTT_R, SPEED_FORMAT_BIT_BINARY, SPEED_FORMAT_BIT_DECIMAL, SPEED_FORMAT_BYTE_BINARY,
    speed_format_from_str,
};
use crate::localization::LanguagePack;

/// 对应 `utils/types/config.py::CELL_STYLE_KEY`。
pub const CELL_STYLE_KEY: &str = "_cell_styles";

const BYTE_UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
const BIT_UNITS: [&str; 6] = ["bps", "Kbps", "Mbps", "Gbps", "Tbps", "Pbps"];

/// 对应 `ResultCleaner`。
///
/// 原版每个任务构造一个实例（`service.py` 里 `ResultCleaner(...)` 就地 new），
/// 因此**不持有跨任务的内部状态**，可以安全地全局复用。
pub struct ResultCleaner {
    lang: Arc<LanguagePack>,
    base: f64,
    resize: f64,
    size_units: &'static [&'static str; 6],
    speed_format: &'static str,
}

impl std::fmt::Debug for ResultCleaner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResultCleaner")
            .field("base", &self.base)
            .field("resize", &self.resize)
            .field("speed_format", &self.speed_format)
            .finish_non_exhaustive()
    }
}

impl ResultCleaner {
    /// 对应 `ResultCleaner.__init__`（`ping_url` 原版存了但从未使用，这里不保留）。
    pub fn new(lang: Arc<LanguagePack>, speed_format: &str) -> Self {
        let format = speed_format_from_str(speed_format);
        let (base, resize, size_units) = match format {
            SPEED_FORMAT_BYTE_BINARY => (1024.0, 1.0, &BYTE_UNITS),
            SPEED_FORMAT_BIT_BINARY => (1024.0, 8.0, &BIT_UNITS),
            SPEED_FORMAT_BIT_DECIMAL => (1000.0, 8.0, &BIT_UNITS),
            // byte/decimal（原版默认）
            _ => (1000.0, 1.0, &BYTE_UNITS),
        };
        Self {
            lang,
            base,
            resize,
            size_units,
            speed_format: format,
        }
    }

    fn k(&self, key: &str, fallback: &str) -> String {
        self.lang.get_or(key, fallback).to_string()
    }

    /// 对应 `start()`：`convert_proxy_typename` → `sort` → `padding` → `koipy_summary`。
    pub fn start(&self, mut data: Map<String, Value>, sort: &str) -> Map<String, Value> {
        self.convert_proxy_typename(&mut data);
        self.sort(&mut data, sort);
        self.padding(&mut data);
        self.koipy_summary(&mut data);
        data
    }

    /// 对应 `format_size`：`f"{size:.2f}{unit}"`。
    pub fn format_size(&self, size: f64) -> String {
        if size == 0.0 {
            return format!("0{}", self.size_units[0]);
        }
        let mut size = size;
        if self.speed_format == SPEED_FORMAT_BIT_BINARY || self.speed_format == SPEED_FORMAT_BIT_DECIMAL {
            size *= 8.0;
        }
        let mut i = 0usize;
        while size >= self.base && i < self.size_units.len() - 1 {
            size /= self.base;
            i += 1;
        }
        format!("{size:.2}{}", self.size_units[i])
    }

    /// 对应 `convert_proxy_typename`。
    fn convert_proxy_typename(&self, data: &mut Map<String, Value>) {
        let key = self.k("Export_Type", "类型");
        let Some(Value::Array(items)) = data.get(&key).cloned() else {
            return;
        };
        let mapped: Vec<Value> = items.iter().map(|t| Value::String(normalize_proxy_type(t))).collect();
        data.insert(key, Value::Array(mapped));
    }

    /// 对应 `sort`。
    pub fn sort(&self, data: &mut Map<String, Value>, sort_str: &str) {
        let http_key = {
            let http_delay = self.k("Export_HttpDelay", "HTTP延迟");
            if data.contains_key(&http_delay) {
                http_delay
            } else {
                self.k("Export_HttpsDelay", "HTTPS延迟")
            }
        };
        let canonical = crate::config::sort_alias(sort_str).unwrap_or(SORT_ORIGIN);

        if canonical == SORT_HTTP_R {
            self.sort_by_item(data, &http_key, true);
        } else if canonical == SORT_HTTP {
            self.sort_by_item(data, &http_key, false);
        } else if canonical == SORT_AVERAGE_SPEED_R {
            let key = self.k("Export_AvgSpeed", "平均速度");
            self.sort_by_item(data, &key, true);
        } else if canonical == SORT_AVERAGE_SPEED {
            let key = self.k("Export_AvgSpeed", "平均速度");
            self.sort_by_item(data, &key, false);
        } else if canonical == SORT_MAX_SPEED {
            let key = self.k("Export_MaxSpeed", "最大速度");
            self.sort_by_item(data, &key, false);
        } else if canonical == SORT_MAX_SPEED_R {
            let key = self.k("Export_MaxSpeed", "最大速度");
            self.sort_by_item(data, &key, true);
        } else if canonical == SORT_RTT || canonical == SORT_RTT_R {
            let delay_rtt = self.k("Export_DelayRtt", "延迟RTT");
            let key = if data.contains_key(&delay_rtt) {
                delay_rtt
            } else {
                "TLS RTT".to_string()
            };
            self.sort_by_item(data, &key, canonical == SORT_RTT_R);
        }
    }

    /// 对应 `sort_by_item`。
    fn sort_by_item(&self, data: &mut Map<String, Value>, item: &str, reverse: bool) {
        let Some(Value::Array(rows)) = data.get(item).cloned() else {
            return;
        };
        let mut keys = rows;

        // RTT 类且升序时，0（未测到）当成最大值排到最后。
        let rtt_keys = [
            self.k("Export_Http-s-Delay", "HTTP(S)延迟"),
            self.k("Export_HttpsDelay", "HTTPS延迟"),
            self.k("Export_HttpDelay", "HTTP延迟"),
            self.k("Export_DelayRtt", "延迟RTT"),
            self.k("Export_TlsRtt", "TLS RTT"),
            self.k("Export_MaxRtt", "MAX RTT"),
        ];
        if !reverse && rtt_keys.iter().any(|k| k == item) {
            for key in keys.iter_mut() {
                if key.as_f64() == Some(0.0) {
                    *key = Value::from(999_999);
                }
            }
        }

        // 非等长的键（标量、样式表等）先摘出，排完再挂回末尾。
        let detached: Vec<(String, Value)> = data
            .iter()
            .filter(|(_, v)| v.as_array().map(|a| a.len()) != Some(keys.len()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (k, _) in &detached {
            data.remove(k);
        }

        if !keys.is_empty() {
            let mut order: Vec<usize> = (0..keys.len()).collect();
            order.sort_by(|&a, &b| {
                let ord = cmp_json(&keys[a], &keys[b]);
                if reverse { ord.reverse() } else { ord }
            });

            let columns: Vec<String> = data.keys().cloned().collect();
            for k in &columns {
                let Some(Value::Array(arr)) = data.get(k).cloned() else {
                    continue;
                };
                let reordered: Vec<Value> = order.iter().map(|&i| arr[i].clone()).collect();
                data.insert(k.clone(), Value::Array(reordered));
            }

            for (k, v) in detached {
                data.insert(k, v);
            }
            Self::reorder_style_rows(data, &order);
        } else {
            for (k, v) in detached {
                data.insert(k, v);
            }
        }
    }

    /// 对应 `_reorder_style_rows`。
    fn reorder_style_rows(data: &mut Map<String, Value>, order: &[usize]) {
        let Some(Value::Object(style_map)) = data.get(CELL_STYLE_KEY).cloned() else {
            return;
        };
        let mut next = style_map.clone();
        for (key, cells) in &style_map {
            let Some(arr) = cells.as_array() else { continue };
            if arr.len() != order.len() {
                continue;
            }
            let reordered: Vec<Value> = order.iter().map(|&i| arr[i].clone()).collect();
            next.insert(key.clone(), Value::Array(reordered));
        }
        data.insert(CELL_STYLE_KEY.to_string(), Value::Object(next));
    }

    /// 对应 `padding`。
    pub fn padding(&self, data: &mut Map<String, Value>) {
        for key in [
            self.k("Export_HttpsDelay", "HTTPS延迟"),
            self.k("Export_HttpDelay", "HTTP延迟"),
            self.k("Export_TlsRtt", "TLS RTT"),
            self.k("Export_DelayRtt", "延迟RTT"),
            self.k("Export_MaxRtt", "MAX RTT"),
        ] {
            let Some(Value::Array(items)) = data.get(&key).cloned() else {
                continue;
            };
            let padded: Vec<Value> = items.iter().map(|r| Value::String(padding_rtt_one(r))).collect();
            data.insert(key, Value::Array(padded));
        }

        for key in [
            self.k("Export_AvgSpeed", "平均速度"),
            self.k("Export_UpAvgSpeed", "平均上行速度"),
            self.k("Export_UpMaxSpeed", "最大上行速度"),
            self.k("Export_MaxSpeed", "最大速度"),
        ] {
            let Some(Value::Array(items)) = data.get(&key).cloned() else {
                continue;
            };
            let mapped: Vec<Value> = items
                .iter()
                .map(|a| Value::String(self.format_size(a.as_f64().unwrap_or(0.0))))
                .collect();
            data.insert(key, Value::Array(mapped));
        }

        let sps = self.k("Export_SpeedPerSecond", "每秒速度");
        let usps = self.k("Export_UpSpeedPerSecond", "每秒上行速度");
        if data.contains_key(&sps) || data.contains_key(&usps) {
            self.calc_used(data);
            let scale = self.resize / self.base.powi(2);
            for key in [sps, usps] {
                let Some(Value::Array(rows)) = data.get(&key).cloned() else {
                    continue;
                };
                let scaled: Vec<Value> = rows
                    .iter()
                    .map(|row| match row {
                        Value::Array(points) => Value::Array(
                            points
                                .iter()
                                .map(|p| match p.as_f64() {
                                    Some(n) => Value::from(n * scale),
                                    None => p.clone(),
                                })
                                .collect(),
                        ),
                        other => other.clone(),
                    })
                    .collect();
                data.insert(key, Value::Array(scaled));
            }
        }

        let packet_loss = self.k("Export_PacketLoss", "丢包率");
        if let Some(Value::Array(items)) = data.get(&packet_loss).cloned() {
            let mapped: Vec<Value> = items.iter().map(|i| Value::String(format!("{}%", py_int(i)))).collect();
            data.insert(packet_loss, Value::Array(mapped));
        }
    }

    /// 对应 `calc_used`：把每秒速度累加进 `消耗流量`。
    fn calc_used(&self, data: &mut Map<String, Value>) {
        let traffic_key = self.k("Export_TrafficUsed", "消耗流量");
        let base = data.get(&traffic_key).map(to_number).unwrap_or(0.0);
        let mut traffic_used = 0.0f64;
        for key in [
            self.k("Export_SpeedPerSecond", "每秒速度"),
            self.k("Export_UpSpeedPerSecond", "每秒上行速度"),
        ] {
            let Some(Value::Array(rows)) = data.get(&key) else {
                continue;
            };
            for row in rows {
                match row {
                    Value::Array(points) => {
                        for p in points {
                            traffic_used += to_number(p);
                        }
                    }
                    other => traffic_used += to_number(other),
                }
            }
        }
        data.insert(traffic_key, Value::from(base + traffic_used));
    }

    /// 对应 `koipy_summary`：Sudoku 节点的 UDP 类型列改写为「协议不支持」。
    fn koipy_summary(&self, data: &mut Map<String, Value>) {
        let udp_key = self.k("Export_UDPType", "UDP类型");
        let node_key = self.k("Export_NodeName", "节点名称");
        if !data.contains_key(&udp_key) || !data.contains_key(&node_key) {
            return;
        }
        let type_key = self.k("Export_Type", "类型");
        let Some(Value::Array(names)) = data.get(&type_key).cloned() else {
            return;
        };
        let Some(Value::Array(udpts)) = data.get(&udp_key).cloned() else {
            return;
        };
        let unsupported = self.k("Export_ProtocolNotSupported", "协议不支持");
        let mapped: Vec<Value> = udpts
            .iter()
            .enumerate()
            .map(|(i, ut)| {
                // 原版直接 `node_names[i]`（不等长会 IndexError）；这里按缺失即非 Sudoku 处理。
                let is_sudoku = names
                    .get(i)
                    .map(|n| py_str(n).to_lowercase() == "sudoku")
                    .unwrap_or(false);
                if is_sudoku {
                    Value::String(unsupported.clone())
                } else {
                    ut.clone()
                }
            })
            .collect();
        data.insert(udp_key, Value::Array(mapped));
    }
}

/// 对应 `normalize_proxy_type`（`str(value or "")` + 分支 + `capitalize()`）。
pub fn normalize_proxy_type(value: &Value) -> String {
    let raw_type = if py_truthy(value) { py_str(value) } else { String::new() };
    let proxy_type = raw_type.to_lowercase();
    match proxy_type.as_str() {
        "ss" => "Shadowsocks".to_string(),
        "ssr" | "shadowsocksr" => "ShadowsocksR".to_string(),
        "tuic" => "TUIC".to_string(),
        "vless" => "VLESS".to_string(),
        "anytls" => "AnyTLS".to_string(),
        t if t.starts_with("http") || t.starts_with("socks") => raw_type.to_uppercase(),
        _ => py_capitalize(&raw_type),
    }
}

/// `padding_rtt` 对单个值的处理。
fn padding_rtt_one(value: &Value) -> String {
    if let Value::String(s) = value {
        let digits: String = s.trim().replacen('.', "", 1);
        let is_digits = !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit());
        if !is_digits {
            // 已经是文案（如反向端的「不支持」）：不拼单位；已带 ms 的转小写。
            let lower = s.to_lowercase();
            return if lower.ends_with("ms") { lower } else { s.clone() };
        }
    }
    let rendered = py_str(value).to_lowercase();
    if rendered.ends_with("ms") {
        rendered
    } else {
        format!("{rendered}ms")
    }
}

/// Python `str()`。
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|i| {
                    if i.is_string() {
                        format!("'{}'", py_str(i))
                    } else {
                        py_str(i)
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(map) => {
            let inner: Vec<String> = map.iter().map(|(k, v)| format!("'{}': {}", k, py_str(v))).collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// Python 真值判断（`value or ""`）。
fn py_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python `str.capitalize()`：首字符大写、**其余全部小写**。
fn py_capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
        None => String::new(),
    }
}

/// `calc_used` 里的 `to_number`。
fn to_number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Python `int(value)`：数值向零截断；字符串按整数解析（失败按 0）。
fn py_int(value: &Value) -> i64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0).trunc() as i64,
        Value::Bool(b) => i64::from(*b),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

/// 稳定排序用的比较：同为数字比数字，否则按 Python `str()` 比字符串。
fn cmp_json(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => py_str(a).cmp(&py_str(b)),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    fn pack() -> Arc<LanguagePack> {
        Arc::new(
            LanguagePack::from_yaml_str(include_str!("../../../resources/localization/zh-CN.yml"))
                .expect("语言包加载失败"),
        )
    }

    fn cleaner() -> ResultCleaner {
        ResultCleaner::new(pack(), "byte/decimal")
    }

    fn data(value: serde_json::Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// RTT 列补 `ms`；已是文案的不拼单位；已带 ms 的转小写。
    #[test]
    fn padding_appends_ms_to_rtt_columns() {
        let c = cleaner();
        let mut d = data(json!({
            "延迟RTT": [613, "不支持", "700MS", 0],
        }));
        c.padding(&mut d);
        assert_eq!(d["延迟RTT"], json!(["613ms", "不支持", "700ms", "0ms"]));
    }

    /// 速度列按 byte/decimal（base=1000）换算。
    #[test]
    fn padding_converts_speed_units() {
        let c = cleaner();
        let mut d = data(json!({
            "平均速度": [0, 999, 1500, 2_500_000, 3_000_000_000.0],
        }));
        c.padding(&mut d);
        assert_eq!(d["平均速度"], json!(["0B", "999.00B", "1.50KB", "2.50MB", "3.00GB"]));
    }

    /// 每秒速度列被缩放 `1 / base²`（byte/decimal → ÷1e6）；
    /// `calc_used` 用的是**缩放前**的原始值（原版先累加、后缩放）。
    #[test]
    fn padding_scales_per_second_speed_and_accumulates_traffic() {
        let c = cleaner();
        let mut d = data(json!({
            "每秒速度": [[1_000_000.0, 2_000_000.0], [500_000.0]],
            "每秒上行速度": [[1_000_000.0]],
        }));
        c.padding(&mut d);
        assert_eq!(d["每秒速度"], json!([[1.0, 2.0], [0.5]]));
        assert_eq!(d["每秒上行速度"], json!([[1.0]]));
        // 1e6+2e6+5e5+1e6 = 4.5e6（原始字节数，页脚再按 base 逐级换算）
        assert_eq!(d["消耗流量"], json!(4_500_000.0));
    }

    /// `calc_used` 会把已有 `消耗流量` 当基数累加。
    #[test]
    fn calc_used_uses_existing_traffic_as_base() {
        let c = cleaner();
        let mut d = data(json!({
            "消耗流量": 10.0,
            "每秒速度": [[1.0, 2.0]],
        }));
        c.calc_used(&mut d);
        assert_eq!(d["消耗流量"], json!(13.0));
    }

    /// 丢包率取整加 `%`。
    #[test]
    fn padding_formats_packet_loss() {
        let c = cleaner();
        let mut d = data(json!({"丢包率": [0.0, 12.7, 100.0]}));
        c.padding(&mut d);
        assert_eq!(d["丢包率"], json!(["0%", "12%", "100%"]));
    }

    /// 类型列换显示名（`ss` → Shadowsocks，`http` → 原样大写，其余 capitalize）。
    #[test]
    fn convert_proxy_typename_maps_types() {
        let c = cleaner();
        let mut d = data(json!({"类型": ["ss", "ssr", "http", "socks5", "anytls", "vmess"]}));
        c.convert_proxy_typename(&mut d);
        assert_eq!(
            d["类型"],
            json!(["Shadowsocks", "ShadowsocksR", "HTTP", "SOCKS5", "AnyTLS", "Vmess"])
        );
    }

    /// 稳定排序：只按目标列取值排，行内其它列跟着走；升序时 0 视为最大值排到最后
    /// —— **但列里存的值不变**（原版只改排序用的副本，`new_list` 里回填的是原列）。
    #[test]
    fn sort_by_item_is_stable_and_pushes_zero_last() {
        let c = cleaner();
        let mut d = data(json!({
            "节点名称": ["a", "b", "c", "d"],
            "延迟RTT": [100, 0, 50, 100],
            "标记": ["a", "b", "c", "d"],
        }));
        c.sort(&mut d, "rtt");
        assert_eq!(d["节点名称"], json!(["c", "a", "d", "b"]));
        assert_eq!(d["延迟RTT"], json!([50, 100, 100, 0]), "0 只用于排序，值本身保留");
        assert_eq!(d["标记"], json!(["c", "a", "d", "b"]), "其它列跟着走");
    }

    /// 未知排序串按「订阅原序」处理（不重排）。
    #[test]
    fn unknown_sort_keeps_order() {
        let c = cleaner();
        let mut d = data(json!({"节点名称": ["a", "b"], "延迟RTT": [100, 50]}));
        c.sort(&mut d, "nonsense");
        assert_eq!(d["节点名称"], json!(["a", "b"]));
    }

    /// `koipy_summary`：类型为 sudoku 的节点，UDP 列改成「协议不支持」。
    #[test]
    fn koipy_summary_rewrites_sudoku_udp_type() {
        let c = cleaner();
        let mut d = data(json!({
            "节点名称": ["n1", "n2"],
            "类型": ["Sudoku", "ss"],
            "UDP类型": ["FullCone", "FullCone"],
        }));
        c.koipy_summary(&mut d);
        assert_eq!(d["UDP类型"], json!(["协议不支持", "FullCone"]));
    }

    /// `start()` 四步串联：排序发生在补单位之前（用原始数值排）。
    #[test]
    fn start_sorts_before_padding() {
        let c = cleaner();
        let out = c.start(
            data(json!({
                "节点名称": ["slow", "fast"],
                "延迟RTT": [300, 30],
                "平均速度": [1_000_000.0, 2_000_000.0],
            })),
            "rtt",
        );
        assert_eq!(out["节点名称"], json!(["fast", "slow"]));
        assert_eq!(out["延迟RTT"], json!(["30ms", "300ms"]));
        // 速度列跟着行一起搬：fast 的 2MB 排到了第一行。
        assert_eq!(out["平均速度"], json!(["2.00MB", "1.00MB"]));
    }
}
