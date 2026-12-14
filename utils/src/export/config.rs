#![allow(non_snake_case)]

//! Resolves layout, language, and task options for report rendering.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::model::{ImageCfg, MiaoSpeedSlave};

/// Formats elapsed time without a label.
pub fn format_duration_bare(total_secs: i64) -> String {
    let total = total_secs.max(0);
    let d = total / 86_400;
    let h = (total % 86_400) / 3_600;
    let m = (total % 3_600) / 60;
    let sec = total % 60;
    if d > 0 {
        format!("{d}d{h}h{m}m{sec}")
    } else if h > 0 {
        format!("{h}h{m}m{sec}")
    } else if m > 0 {
        format!("{m}m{sec}")
    } else {
        format!("{sec}")
    }
}

/// 带单位的完整耗时（caption / 文本回退用）。
pub fn format_duration(total_secs: i64) -> String {
    format!("{}s", format_duration_bare(total_secs))
}

/// `DrawFilter`。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DrawFilter {
    pub include: String,
    pub exclude: String,
}

/// Task fields needed for report rendering.
#[derive(Debug, Clone, Default)]
pub struct SlaveReqView {
    /// 单后端（主后端）。
    pub slave: Option<MiaoSpeedSlave>,
    /// 全部后端（多后端时 len > 1）。
    pub slaves: Vec<MiaoSpeedSlave>,
    /// 任务名。
    pub task_name: String,
    /// 目标站点（文件名/标题用，保留 `*` 前缀由绘制端 lstrip）。
    pub task_site: String,
    /// 任务创建者 UID（水印 trace）。
    pub task_creator: Option<i64>,
    /// 任务创建时间戳（秒，浮点）。
    pub task_create_time: f64,
    /// 是否含 geo 测项（`contain_geo()`）。
    pub contain_geo: bool,
    /// 是否含 ping 测项（`contain_ping()`）。
    pub contain_ping: bool,
    /// Indicates whether the primary backend has all required settings.
    pub slave_ready: bool,
    /// `runtime.pingURL`：决定 HTTP(S)延迟 列的表头文案。
    pub ping_url: String,
}

impl SlaveReqView {
    pub fn ping_url_startswith_https(&self) -> bool {
        self.ping_url.starts_with("https")
    }
}

/// Settings used to draw a task report.
#[derive(Debug, Clone)]
pub struct DrawConfig {
    pub basedata_num: usize,
    pub filter: DrawFilter,
    pub frontsize: i64,
    pub logosize: i64,
    pub linespace: i64,
    pub xline_c: String,
    pub yline_c: String,
    pub timeused: String,
    pub trafficused: f64,
    pub sort: String,
    pub slave_version: String,
    pub thread_num: String,
    pub last_index_compensation: i64,
    /// Fixed text offset independent of row spacing.
    pub ctofs: f64,
    pub speed_block_width: i64,
    pub no_footer: bool,
    pub no_unlocked_stats: bool,
    pub image: ImageCfg,
    pub slavereq: SlaveReqView,
    /// Directory containing drawing resources.
    pub resources_dir: PathBuf,
    /// Application version shown on reports.
    pub app_version: String,
    /// Optional clock emoji for reproducible rendering.
    pub clock_emoji_override: Option<String>,
    /// Optional time zone override for the report.
    pub tz_override: Option<String>,
}

impl Default for DrawConfig {
    fn default() -> Self {
        Self {
            basedata_num: 0,
            filter: DrawFilter::default(),
            frontsize: 38,
            logosize: 30,
            linespace: 65,
            xline_c: "#E1E1E1".to_string(),
            yline_c: "#EAEAEA".to_string(),
            timeused: "undefined".to_string(),
            trafficused: 0.0,
            sort: "undefined".to_string(),
            slave_version: String::new(),
            thread_num: String::new(),
            last_index_compensation: 0,
            ctofs: 13.0,
            speed_block_width: 20,
            no_footer: false,
            no_unlocked_stats: false,
            image: ImageCfg::default(),
            slavereq: SlaveReqView::default(),
            resources_dir: PathBuf::from("./resources"),
            app_version: crate::VERSION.to_string(),
            clock_emoji_override: None,
            tz_override: None,
        }
    }
}

impl DrawConfig {
    /// footer2 的钟点 emoji（可覆盖）。
    pub fn clock_emoji(&self) -> String {
        match &self.clock_emoji_override {
            Some(e) => e.clone(),
            None => crate::export::clock_emoji_now(),
        }
    }

    /// footer2 的时区名（可覆盖）。
    pub fn tz_name(&self) -> String {
        match &self.tz_override {
            Some(t) => t.clone(),
            None => crate::export::local_tz_name(),
        }
    }
}

impl DrawConfig {
    /// Applies the configured image settings.
    pub fn set_image_cfg(&mut self, cfg: ImageCfg) -> &mut Self {
        self.xline_c = cfg.color.as_ref().map(|c| c.xline.value.clone()).unwrap_or_default();
        self.yline_c = cfg.color.as_ref().map(|c| c.yline.value.clone()).unwrap_or_default();
        self.image = cfg;
        self
    }

    /// Checks whether the selected backend needs a security warning.
    fn slave_is_unsafe(slave: &MiaoSpeedSlave) -> bool {
        slave.is_unsafe()
    }

    /// Determines whether to show a backend security warning.
    pub fn is_unsafe_backend(&self) -> bool {
        if !self.slavereq.slaves.is_empty() {
            return self.slavereq.slaves.iter().any(Self::slave_is_unsafe);
        }
        match &self.slavereq.slave {
            // Skip transport warnings for incomplete backend settings.
            Some(slave) if self.slavereq.slave_ready => Self::slave_is_unsafe(slave),
            _ => false,
        }
    }

    /// Checks for topology results.
    pub fn contain_geo(&self) -> bool {
        self.slavereq.contain_geo
    }

    /// Checks for ping measurements.
    pub fn contain_ping(&self) -> bool {
        self.slavereq.contain_ping
    }
}

/// Localized text used in exported reports.
#[derive(Debug, Clone)]
pub struct ExportLang {
    pub Export_Mutil_Backend: String,
    pub Export_Sort: String,
    pub Export_TrafficUsed: String,
    pub Export_TimeUsed: String,
    pub Export_Thread: String,
    pub Export_Version: String,
    pub Export_Backend: String,
    pub Export_Filter: String,
    pub Export_App: String,
    pub Export_UntrustedBackendWarning: String,
    pub Export_Type: String,
    pub Export_Cluster: String,
    pub Export_Stack: String,
    pub Export_SpeedPerSecond: String,
    pub Export_UpSpeedPerSecond: String,
    pub Export_NodeName: String,
    pub Export_times: String,
    pub Export_Index: String,
    pub Export_Delay_key: String,
    pub Export_HttpsDelay: String,
    pub Export_HttpDelay: String,
    pub Export_Http_s_Delay: String,
    pub Export_AvgSpeed: String,
    pub Export_UpAvgSpeed: String,
    pub Export_MaxSpeed: String,
    pub Export_UpMaxSpeed: String,
    pub Export_DelayRtt: String,
    pub Export_TlsRtt: String,
    pub Export_Speed_key: String,
    pub Export_StdDevRtt: String,
    pub Export_UDPType: String,
    pub Export_MaxRtt: String,
    pub Export_MaxHttp: String,
    pub Export_RttStdDev: String,
    pub Export_HttpStdDev: String,
    pub Export_TotalRtt: String,
    pub Export_TotalHttp: String,
    pub Export_HttpStatusCode: String,
    pub Export_PacketLoss: String,
    pub Export_Hijack: String,
    pub Export_Hijack_True: String,
    pub Export_Hijack_False: String,
    pub Export_ProtocolNotSupported: String,
    pub Export_Region: String,
    pub Export_Entrance: String,
    pub Export_timestamp: String,
}

impl Default for ExportLang {
    fn default() -> Self {
        Self {
            Export_Mutil_Backend: "集群后端".into(),
            Export_Sort: "排序".into(),
            Export_TrafficUsed: "消耗流量".into(),
            Export_TimeUsed: "耗时".into(),
            Export_Thread: "线程".into(),
            Export_Version: "版本".into(),
            Export_Backend: "后端".into(),
            Export_Filter: "过滤器".into(),
            Export_App: "测试结果仅供参考，以实际情况为准".into(),
            Export_UntrustedBackendWarning: "🤖🔀👂🕵️🔀🖥️ 主端与后端的通信处于不可信环境，中间人攻击成为可能".into(),
            Export_Type: "类型".into(),
            Export_Cluster: "簇".into(),
            Export_Stack: "栈".into(),
            Export_SpeedPerSecond: "每秒速度".into(),
            Export_UpSpeedPerSecond: "每秒上行速度".into(),
            Export_NodeName: "节点名称".into(),
            Export_times: "次".into(),
            Export_Index: "序号".into(),
            Export_Delay_key: "延迟".into(),
            Export_HttpsDelay: "HTTPS延迟".into(),
            Export_HttpDelay: "HTTP延迟".into(),
            Export_Http_s_Delay: "HTTP(S)延迟".into(),
            Export_AvgSpeed: "平均速度".into(),
            Export_UpAvgSpeed: "平均上行速度".into(),
            Export_MaxSpeed: "最大速度".into(),
            Export_UpMaxSpeed: "最大上行速度".into(),
            Export_DelayRtt: "延迟RTT".into(),
            Export_TlsRtt: "TLS RTT".into(),
            Export_Speed_key: "速度".into(),
            Export_StdDevRtt: "标准差".into(),
            Export_UDPType: "UDP类型".into(),
            Export_MaxRtt: "MAX RTT".into(),
            Export_MaxHttp: "MAX HTTP".into(),
            Export_RttStdDev: "RTT标准差".into(),
            Export_HttpStdDev: "HTTP标准差".into(),
            Export_TotalRtt: "总RTT".into(),
            Export_TotalHttp: "总HTTP".into(),
            Export_HttpStatusCode: "HTTP状态码".into(),
            Export_PacketLoss: "丢包率".into(),
            Export_Hijack: "测速劫持".into(),
            Export_Hijack_True: "✅未劫持".into(),
            Export_Hijack_False: "❌被劫持".into(),
            Export_ProtocolNotSupported: "协议不支持".into(),
            Export_Region: "地区".into(),
            Export_Entrance: "入口".into(),
            Export_timestamp: "测试时间".into(),
        }
    }
}

impl ExportLang {
    /// Loads report labels from a language pack.
    pub fn from_pack(pack: &crate::localization::pack::LanguagePack) -> Self {
        let mut lang = Self::default();
        for (field, value) in Self::default().into_field_pairs() {
            let packed = pack.get(&format!("Export-{}", field));
            let packed = packed.map(str::to_string).unwrap_or(value);
            Self::set_field(&mut lang, field, packed);
        }
        lang
    }

    fn into_field_pairs(self) -> Vec<(&'static str, String)> {
        macro_rules! take {
            ($($f:ident),*) => { vec![ $((stringify!($f), self.$f)),* ] };
        }
        take!(
            Export_Mutil_Backend,
            Export_Sort,
            Export_TrafficUsed,
            Export_TimeUsed,
            Export_Thread,
            Export_Version,
            Export_Backend,
            Export_Filter,
            Export_App,
            Export_UntrustedBackendWarning,
            Export_Type,
            Export_Cluster,
            Export_Stack,
            Export_SpeedPerSecond,
            Export_UpSpeedPerSecond,
            Export_NodeName,
            Export_times,
            Export_Index,
            Export_Delay_key,
            Export_HttpsDelay,
            Export_HttpDelay,
            Export_Http_s_Delay,
            Export_AvgSpeed,
            Export_UpAvgSpeed,
            Export_MaxSpeed,
            Export_UpMaxSpeed,
            Export_DelayRtt,
            Export_TlsRtt,
            Export_Speed_key,
            Export_StdDevRtt,
            Export_UDPType,
            Export_MaxRtt,
            Export_MaxHttp,
            Export_RttStdDev,
            Export_HttpStdDev,
            Export_TotalRtt,
            Export_TotalHttp,
            Export_HttpStatusCode,
            Export_PacketLoss,
            Export_Hijack,
            Export_Hijack_True,
            Export_Hijack_False,
            Export_ProtocolNotSupported,
            Export_Region,
            Export_Entrance,
            Export_timestamp
        )
    }

    fn set_field(&mut self, name: &str, value: String) {
        macro_rules! set {
            ($($f:ident),*) => {
                match name {
                    $(stringify!($f) => self.$f = value,)*
                    _ => {}
                }
            };
        }
        set!(
            Export_Mutil_Backend,
            Export_Sort,
            Export_TrafficUsed,
            Export_TimeUsed,
            Export_Thread,
            Export_Version,
            Export_Backend,
            Export_Filter,
            Export_App,
            Export_UntrustedBackendWarning,
            Export_Type,
            Export_Cluster,
            Export_Stack,
            Export_SpeedPerSecond,
            Export_UpSpeedPerSecond,
            Export_NodeName,
            Export_times,
            Export_Index,
            Export_Delay_key,
            Export_HttpsDelay,
            Export_HttpDelay,
            Export_Http_s_Delay,
            Export_AvgSpeed,
            Export_UpAvgSpeed,
            Export_MaxSpeed,
            Export_UpMaxSpeed,
            Export_DelayRtt,
            Export_TlsRtt,
            Export_Speed_key,
            Export_StdDevRtt,
            Export_UDPType,
            Export_MaxRtt,
            Export_MaxHttp,
            Export_RttStdDev,
            Export_HttpStdDev,
            Export_TotalRtt,
            Export_TotalHttp,
            Export_HttpStatusCode,
            Export_PacketLoss,
            Export_Hijack,
            Export_Hijack_True,
            Export_Hijack_False,
            Export_ProtocolNotSupported,
            Export_Region,
            Export_Entrance,
            Export_timestamp
        );
    }
}

#[cfg(test)]
mod duration_tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::{format_duration, format_duration_bare};

    #[test]
    fn duration_formats_by_scale() {
        assert_eq!(format_duration(0), "0s");
        assert_eq!(format_duration(59), "59s");
        assert_eq!(format_duration(60), "1m0s");
        assert_eq!(format_duration(82), "1m22s");
        assert_eq!(format_duration(3_599), "59m59s");
        assert_eq!(format_duration(3_600), "1h0m0s");
        assert_eq!(format_duration(3_660), "1h1m0s");
        assert_eq!(format_duration(86_400), "1d0h0m0s");
        assert_eq!(format_duration(90_000), "1d1h0m0s");
        assert_eq!(format_duration(-5), "0s", "负数按 0 处理");
        // 页脚用的「数值段」（页脚模板自己拼 s）
        assert_eq!(format_duration_bare(0), "0");
        assert_eq!(format_duration_bare(82), "1m22");
    }
}
