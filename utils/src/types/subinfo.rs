//! 订阅流量信息，对应 Python `utils/types/subinfo.py` 的 `SubInfo`。
//!
//! 未移植：`pretty_str` / `get_fields_with_lang`（依赖 `Translation` 语言包，
//! 属于展示层，待本地化与命令输出接线时补）。

use serde::{Deserialize, Serialize};

/// 对应 `SubInfo`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubInfo {
    pub upload: f64,
    pub download: f64,
    pub total: f64,
    pub used: f64,
    pub remain: f64,
    pub expire: f64,
    pub site: Option<String>,
    pub update_interval: Option<i64>,
}

impl SubInfo {
    /// 对应 `SubInfo.from_obj`：先逐字段填充（DictCFG 语义：只有出现的键才覆盖，
    /// 未知键忽略），再做 used / remain 推导。
    pub fn from_obj(obj: &serde_json::Value) -> Self {
        let mut info = Self::default();
        if let Some(map) = obj.as_object() {
            if let Some(v) = map.get("upload").and_then(as_f64) {
                info.upload = v;
            }
            if let Some(v) = map.get("download").and_then(as_f64) {
                info.download = v;
            }
            if let Some(v) = map.get("total").and_then(as_f64) {
                info.total = v;
            }
            if let Some(v) = map.get("used").and_then(as_f64) {
                info.used = v;
            }
            if let Some(v) = map.get("remain").and_then(as_f64) {
                info.remain = v;
            }
            if let Some(v) = map.get("expire").and_then(as_f64) {
                info.expire = v;
            }
            if let Some(v) = map.get("site").and_then(|v| v.as_str()) {
                info.site = Some(v.to_string());
            }
            if let Some(v) = map.get("update_interval") {
                // DictCFG 兼容规则：None 保持默认；数字/数字字符串可接受。
                if let Some(n) = as_i64(v) {
                    info.update_interval = Some(n);
                }
            }
        }

        if info.upload != 0.0 {
            info.used += info.upload;
        }
        if info.download != 0.0 {
            info.used += info.download;
        }
        if info.total != 0.0 {
            info.remain = info.total - info.used;
        }
        info
    }

    /// 对应 `expired`；`now` 为当前 Unix 时间戳（秒）。
    pub fn expired_at(&self, now: f64) -> bool {
        if self.expire <= 0.0 {
            return false;
        }
        0.0 < self.expire && self.expire < now
    }

    pub fn expired(&self) -> bool {
        self.expired_at(unix_now())
    }

    /// 对应 `diff`；返回 `(days, hours, minutes)`，均为「差的绝对值」。
    pub fn diff_at(&self, now: f64) -> (f64, f64, f64) {
        let delta = self.expire - now;
        let abs_delta = delta.abs();
        let days = (abs_delta / (24.0 * 60.0 * 60.0)).floor();
        let remaining_seconds = abs_delta % (24.0 * 60.0 * 60.0);
        let hours = (remaining_seconds / (60.0 * 60.0)).floor();
        let remaining_seconds = remaining_seconds % (60.0 * 60.0);
        let minutes = (remaining_seconds / 60.0).floor();
        (days, hours, minutes)
    }

    /// 对应 `day_diff`：`None` 表示原版的 `"∞"`（expire <= 0）。
    pub fn day_diff(&self) -> Option<i64> {
        if self.expire <= 0.0 {
            return None;
        }
        Some(self.diff_at(unix_now()).0 as i64)
    }

    /// 对应 `hour_diff`：`None` 表示原版的 `""`。
    pub fn hour_diff(&self) -> Option<i64> {
        if self.expire <= 0.0 {
            return None;
        }
        Some(self.diff_at(unix_now()).1 as i64)
    }

    /// 对应 `minute_diff`：`None` 表示原版的 `""`。
    pub fn minute_diff(&self) -> Option<i64> {
        if self.expire <= 0.0 {
            return None;
        }
        Some(self.diff_at(unix_now()).2 as i64)
    }

    pub fn format_upload(&self) -> f64 {
        py_round(Self::get_uint(self.upload).1)
    }

    pub fn format_download(&self) -> f64 {
        py_round(Self::get_uint(self.download).1)
    }

    pub fn format_total(&self) -> f64 {
        py_round(Self::get_uint(self.total).1)
    }

    /// 对应 `format_used`，保留 1 位小数。
    pub fn format_used(&self) -> f64 {
        py_round1(Self::get_uint(self.used).1)
    }

    pub fn format_remain(&self) -> f64 {
        py_round(Self::get_uint(self.total - self.used).1)
    }

    /// 对应 `SubInfo.get_uint(value)`（默认从 "B" 起步）。
    /// 返回 `(单位, 数值)`。
    pub fn get_uint(value: f64) -> (String, f64) {
        const UNITS: [&str; 9] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB", "ZiB", "YiB"];
        let mut value = value;
        let mut cur_unit = UNITS[0];
        for unit in UNITS.iter().skip(1) {
            if value >= 1024.0 {
                value /= 1024.0;
                cur_unit = unit;
            } else {
                break;
            }
        }
        (cur_unit.to_string(), value)
    }

    /// 对应 `expstr` 的分类；本地化时间串由调用方用 `expire` 自行格式化。
    pub fn expire_state(&self) -> ExpireState {
        if self.expire <= 0.0 {
            ExpireState::Permanent
        } else if self.expired() {
            ExpireState::Expired
        } else {
            ExpireState::Until(self.expire)
        }
    }

    /// 对应 `expstr()`：`长期有效` / `已过期` / 本地时间 `%Y-%m-%d %H:%M:%S`。
    pub fn expstr(&self) -> String {
        if self.expire <= 0.0 {
            return "长期有效".to_string();
        }
        if self.expired() {
            return "已过期".to_string();
        }
        use chrono::TimeZone;
        chrono::Local
            .timestamp_opt(self.expire as i64, 0)
            .single()
            .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_default()
    }

    /// 对应 `pretty_str(lang)`：把流量信息渲染成多行文案。
    ///
    /// 字段标签取自语言包 `SubInfo_<field>`（加载后是下划线形态）。
    pub fn pretty_str(&self, lang: &crate::localization::LanguagePack) -> String {
        let t = |key: &str, fallback: &str| lang.get_or(key, fallback).to_string();
        let mut s = String::new();
        let site_text = match self.site.as_deref().filter(|v| !v.is_empty()) {
            Some(v) => v.to_string(),
            None => t("subinfo16", "无法获取"),
        };
        s.push_str(&format!("{}{}\n", t("SubInfo_site", "🌐官网："), site_text));
        if let Some(interval) = self.update_interval.filter(|v| *v != 0) {
            s.push_str(&format!(
                "{}{}{}\n",
                t("SubInfo_update_interval", "♻️更新间隔："),
                interval,
                t("hour", "小时")
            ));
        }
        let up_unit = Self::get_uint(self.upload).0;
        let down_unit = Self::get_uint(self.download).0;
        let total_unit = Self::get_uint(self.total).0;
        let used_unit = Self::get_uint(self.used).0;
        let remain_unit = Self::get_uint(self.total - self.used).0;
        s.push_str(&format!(
            "{}{} {}\n",
            t("SubInfo_upload", "⬆️已用上行："),
            self.format_upload() as i64,
            up_unit
        ));
        s.push_str(&format!(
            "{}{} {}\n",
            t("SubInfo_download", "⬇️已用下行："),
            self.format_download() as i64,
            down_unit
        ));
        s.push_str(&format!(
            "{}{} {}\n",
            t("SubInfo_total", "💧总流量："),
            self.format_total() as i64,
            total_unit
        ));
        let used_str = format!("{:.1}", self.format_used());
        s.push_str(&format!(
            "{}{} {}\n",
            t("SubInfo_used", "🚗总共使用："),
            used_str,
            used_unit
        ));
        s.push_str(&format!(
            "{}{} {}\n",
            t("SubInfo_remain", "⏳剩余流量："),
            self.format_remain() as i64,
            remain_unit
        ));
        s.push_str(&format!("{}{} ", t("SubInfo_expire", "⏱️过期时间："), self.expstr()));
        match self.day_diff() {
            None => s.push_str(&format!(
                "{}{}{}{}\n",
                t("subinfo4", "剩余("),
                "∞",
                t("day", "天"),
                t("subinfo5", ")")
            )),
            Some(days) => s.push_str(&format!(
                "{}{}{}{}{}{}{}{}\n",
                t("subinfo4", "剩余("),
                days,
                t("day", "天"),
                self.hour_diff().unwrap_or(0),
                t("hour", "小时"),
                self.minute_diff().unwrap_or(0),
                t("minute", "分钟"),
                t("subinfo5", ")")
            )),
        }
        s
    }
}

/// `expstr` 的三种形态。
#[derive(Debug, Clone, PartialEq)]
pub enum ExpireState {
    /// 「长期有效」
    Permanent,
    /// 「已过期」
    Expired,
    /// 未过期，附带到期时间的 Unix 秒（原版用 `time.localtime` 格式化）。
    Until(f64),
}

fn as_f64(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn as_i64(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Python `round(x)`：五成双（half-to-even）。
pub fn py_round(value: f64) -> f64 {
    let floored = value.floor();
    let diff = value - floored;
    if (diff - 0.5).abs() < f64::EPSILON {
        // 恰好 .5：取偶数
        if floored % 2.0 == 0.0 { floored } else { floored + 1.0 }
    } else {
        value.round()
    }
}

/// Python `round(x, 1)` 的近似：放大 10 倍后五成双。
pub fn py_round1(value: f64) -> f64 {
    py_round(value * 10.0) / 10.0
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn from_obj_accumulates_used_and_remain() {
        let info = SubInfo::from_obj(&json!({
            "upload": 10.0, "download": 20.0, "total": 1000.0, "expire": 1700000000.0
        }));
        assert_eq!(info.upload, 10.0);
        assert_eq!(info.used, 30.0);
        assert_eq!(info.remain, 970.0);
        assert_eq!(info.site, None);
        assert_eq!(info.update_interval, None);
    }

    #[test]
    fn from_obj_ignores_unknown_and_missing() {
        let info = SubInfo::from_obj(&json!({"upload": 5.0, "unknown_key": 1.0}));
        assert_eq!(info.upload, 5.0);
        assert_eq!(info.used, 5.0);
        // total 为 0 时 remain 不推导
        assert_eq!(info.remain, 0.0);
    }

    #[test]
    fn from_obj_takes_site_and_interval() {
        let info = SubInfo::from_obj(&json!({"site": "https://a.com", "update_interval": 24}));
        assert_eq!(info.site.as_deref(), Some("https://a.com"));
        assert_eq!(info.update_interval, Some(24));
    }

    #[test]
    fn expired_semantics() {
        let mut info = SubInfo::default();
        assert!(!info.expired_at(1000.0));
        info.expire = -1.0;
        assert!(!info.expired_at(1000.0));
        info.expire = 999.0;
        assert!(info.expired_at(1000.0));
        info.expire = 1001.0;
        assert!(!info.expired_at(1000.0));
    }

    #[test]
    fn get_uint_units() {
        assert_eq!(SubInfo::get_uint(0.0), ("B".to_string(), 0.0));
        assert_eq!(SubInfo::get_uint(1023.0), ("B".to_string(), 1023.0));
        assert_eq!(SubInfo::get_uint(1024.0), ("KiB".to_string(), 1.0));
        assert_eq!(SubInfo::get_uint(1536.0), ("KiB".to_string(), 1.5));
        assert_eq!(SubInfo::get_uint(1073741824.0), ("GiB".to_string(), 1.0));
    }

    #[test]
    fn diff_splits_days_hours_minutes() {
        let info = SubInfo {
            expire: 24.0 * 60.0 * 60.0 + 2.0 * 60.0 * 60.0 + 30.0 * 60.0,
            ..Default::default()
        };
        let (days, hours, minutes) = info.diff_at(0.0);
        assert_eq!((days, hours, minutes), (1.0, 2.0, 30.0));
    }

    #[test]
    fn day_diff_series() {
        // expire <= 0 → None（原版 "∞" / ""）
        assert_eq!(SubInfo::default().day_diff(), None);
        assert_eq!(SubInfo::default().hour_diff(), None);
        assert_eq!(SubInfo::default().minute_diff(), None);
        // 远未来 → Some 且为正
        let info = SubInfo {
            expire: 4.0e12,
            ..Default::default()
        };
        assert!(info.day_diff().unwrap() > 1000);
    }
}
