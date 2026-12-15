//! Lays out and renders task results and topology reports.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::Result;
use crate::config::model::{Color, ColorCfg};
use crate::export::color::color_eq;
use crate::export::color::{ColorResolver, STYLE_KEY, getrgb};
use crate::export::config::{DrawConfig, ExportLang};
use crate::export::data::{CellValue, InfoTable};
use crate::export::font::{KoiFont, TextMeter};
use crate::export::helper::atof;
use crate::export::{Canvas, EmojiSource, TextOpts};
use ab_glyph::ScaleFont;
use chrono::Timelike;

const CLOCK_EMOJI_LIST: [&str; 12] = ["🕛", "🕐", "🕑", "🕒", "🕓", "🕔", "🕕", "🕖", "🕗", "🕘", "🕙", "🕚"];

/// Divides two integers with rounding toward negative infinity.
fn py_floor_div(a: i64, b: i64) -> i64 {
    let q = a / b;
    if a % b != 0 && (a < 0) != (b < 0) { q - 1 } else { q }
}

/// Cache key for a resized protocol logo.
type LogoKey = (crate::logo::LogoKind, String, bool, i64);
static LOGO_CACHE: OnceLock<Mutex<HashMap<LogoKey, Arc<image::RgbaImage>>>> = OnceLock::new();

/// Default color scale for speed measurements.
pub const DEFAULT_SPEED_COLOR: [(f64, &str); 7] = [
    (0.0, "#fae0e4"),
    (1.0, "#f7cad0"),
    (10.0, "#f9bec7"),
    (20.0, "#ff85a1"),
    (50.0, "#ff7096"),
    (80.0, "#ff5c8a"),
    (100.0, "#ff477e"),
];

/// Default color scale for latency measurements.
pub const DEFAULT_DELAY_COLOR: [(f64, &str); 9] = [
    (0.0, "#8d8b8e"),
    (1.0, "#e4f8f9"),
    (50.0, "#e4f8f9"),
    (100.0, "#bdedf1"),
    (200.0, "#96e2e8"),
    (300.0, "#78d5de"),
    (500.0, "#67c2cf"),
    (1000.0, "#61b2bd"),
    (2000.0, "#466463"),
];

/// `KoiDraw` 的三个非 Pro 变体（子类差异通过枚举承载）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KoiVariant {
    Koi,
    TopoInbound,
    TopoOutbound,
}

/// Summary counts for service availability tests.
pub fn unlock_stats(info: &InfoTable) -> Vec<(String, Vec<(String, i64)>)> {
    let mut out = Vec::new();
    for (k, col) in info.iter() {
        let Some(CellValue::Scalar(_)) = col.first() else {
            continue;
        };
        let mut pairs: Vec<(String, i64)> = Vec::new();
        for cell in col {
            let CellValue::Scalar(v) = cell else { continue };
            let key = if v.contains("待解") {
                "待解"
            } else if v.contains("解锁") || v.contains("允许") || v.contains("Low") {
                "解锁"
            } else {
                v.as_str()
            };
            counter_bump(&mut pairs, key, 1);
        }
        out.push((k.clone(), pairs));
    }
    out
}

fn counter_bump(pairs: &mut Vec<(String, i64)>, key: &str, by: i64) {
    if let Some(slot) = pairs.iter_mut().find(|(k, _)| k == key) {
        slot.1 += by;
    } else {
        pairs.push((key.to_string(), by));
    }
}

impl std::fmt::Debug for KoiDraw {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KoiDraw")
            .field("variant", &self.variant)
            .field("primarykey", &self.primarykey)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("width_list", &self.width_list)
            .field("is_pro", &self.is_pro)
            .finish_non_exhaustive()
    }
}

pub struct KoiDraw {
    pub cfg: DrawConfig,
    pub lang: ExportLang,
    pub variant: KoiVariant,
    pub primarykey: String,
    pub basedata: Vec<CellValue>,
    pub allinfo: InfoTable,
    pub info: InfoTable,
    pub emoji_enable: bool,
    pub emoji_source: EmojiSource,
    pub end_color_flag: bool,
    pub color: ColorCfg,
    /// Text measurement provider for layout calculations.
    pub meter: Box<dyn TextMeter>,
    /// 渲染字体（与 meter 同一字体文件）。
    pub font: KoiFont,
    pub width: i64,
    pub width_list: Vec<i64>,
    pub height: i64,
    /// Pro 系列（KoiDrawPro/Topo*Pro）复用时的高度行数与嵌套列宽语义。
    pub is_pro: bool,
    pub pro_slave_count: usize,
    /// Pro 后端名列数据（Topo*Pro/KoiDrawPro 注入）。
    pub slave_names: Vec<String>,
}

impl KoiDraw {
    /// Creates a report renderer with default text measurement.
    pub fn new(
        variant: KoiVariant,
        primarykey: &str,
        allinfo: InfoTable,
        cfg: DrawConfig,
        lang: ExportLang,
        font: KoiFont,
    ) -> Result<Self> {
        Self::new_impl(variant, primarykey, allinfo, cfg, lang, font, None, None)
    }

    /// Creates a renderer with a custom text measurement provider.
    pub fn new_with_meter(
        variant: KoiVariant,
        primarykey: &str,
        allinfo: InfoTable,
        cfg: DrawConfig,
        lang: ExportLang,
        font: KoiFont,
        meter: Box<dyn TextMeter>,
        pro_slave_count: Option<usize>,
    ) -> Result<Self> {
        Self::new_impl(
            variant,
            primarykey,
            allinfo,
            cfg,
            lang,
            font,
            Some(meter),
            pro_slave_count,
        )
    }

    pub(super) fn new_impl(
        variant: KoiVariant,
        primarykey: &str,
        mut allinfo: InfoTable,
        mut cfg: DrawConfig,
        lang: ExportLang,
        font: KoiFont,
        meter: Option<Box<dyn TextMeter>>,
        pro_slave_count: Option<usize>,
    ) -> Result<Self> {
        let mut primarykey = primarykey.to_string();
        let basedata = allinfo
            .remove(&primarykey)
            .ok_or_else(|| crate::Error::draw(format!("allinfo 缺少主键列 {primarykey}")))?;
        let basedata_num = basedata.len();

        // get_printinfo
        let mut info = InfoTable::new();
        info.insert(
            "序号",
            (0..basedata_num)
                .map(|i| CellValue::scalar((i + 1).to_string()))
                .collect(),
        );
        info.insert(&primarykey, basedata.clone());
        for (k, col) in allinfo.iter() {
            if k.starts_with('_') {
                continue;
            }
            if col.len() == basedata_num {
                info.insert(k.clone(), col.clone());
            }
        }

        // 旧键名 → 本地化键名
        let mut new_info = InfoTable::new();
        let key_map: [(&str, &String); 24] = [
            ("序号", &lang.Export_Index),
            ("节点名称", &lang.Export_NodeName),
            ("类型", &lang.Export_Type),
            ("簇", &lang.Export_Cluster),
            ("栈", &lang.Export_Stack),
            ("平均速度", &lang.Export_AvgSpeed),
            ("最大速度", &lang.Export_MaxSpeed),
            ("延迟RTT", &lang.Export_DelayRtt),
            ("HTTPS延迟", &lang.Export_HttpsDelay),
            ("HTTP延迟", &lang.Export_HttpDelay),
            ("每秒速度", &lang.Export_SpeedPerSecond),
            ("每秒上行速度", &lang.Export_UpSpeedPerSecond),
            ("UDP类型", &lang.Export_UDPType),
            ("平均上行速度", &lang.Export_UpAvgSpeed),
            ("最大上行速度", &lang.Export_UpMaxSpeed),
            ("MAX RTT", &lang.Export_MaxRtt),
            ("RTT标准差", &lang.Export_RttStdDev),
            ("HTTP标准差", &lang.Export_HttpStdDev),
            ("总RTT", &lang.Export_TotalRtt),
            ("总HTTP", &lang.Export_TotalHttp),
            ("HTTP状态码", &lang.Export_HttpStatusCode),
            ("丢包率", &lang.Export_PacketLoss),
            ("测速劫持", &lang.Export_Hijack),
            ("TLS RTT", &lang.Export_TlsRtt),
        ];
        for (k, v) in info.iter() {
            let new_key = key_map
                .iter()
                .find(|(old, _)| *old == k)
                .map(|(_, new)| (*new).clone())
                .unwrap_or_else(|| k.clone());
            let is_primary = k == &primarykey && k == "节点名称";
            new_info.insert(new_key, v.clone());
            if is_primary {
                primarykey = lang.Export_NodeName.clone();
            }
        }
        let info = new_info;

        cfg.basedata_num = basedata_num;

        let mut color = cfg.image.color.clone().unwrap_or_default();
        if color.delay.is_empty() {
            color.delay = DEFAULT_DELAY_COLOR
                .iter()
                .map(|(label, value)| Color {
                    label: *label,
                    value: (*value).to_string(),
                    end_color: (*value).to_string(),
                    ..Color::default()
                })
                .collect();
        }
        if color.speed.is_empty() {
            color.speed = DEFAULT_SPEED_COLOR
                .iter()
                .map(|(label, value)| Color {
                    label: *label,
                    value: (*value).to_string(),
                    end_color: (*value).to_string(),
                    ..Color::default()
                })
                .collect();
        }
        color
            .delay
            .sort_by(|a, b| a.label.partial_cmp(&b.label).unwrap_or(std::cmp::Ordering::Equal));
        color
            .speed
            .sort_by(|a, b| a.label.partial_cmp(&b.label).unwrap_or(std::cmp::Ordering::Equal));
        color
            .outColor
            .sort_by(|a, b| a.label.partial_cmp(&b.label).unwrap_or(std::cmp::Ordering::Equal));

        let emoji_enable = cfg.image.emoji.enable;
        let emoji_source = EmojiSource::from_config_name(&cfg.image.emoji.source, &cfg.resources_dir);
        let compensation = cfg.last_index_compensation;
        let end_color_flag = cfg.image.endColorsSwitch;

        let mut draw = Self {
            meter: match meter {
                Some(m) => m,
                // Share parsed font data across sizes.
                None => Box::new(font.clone()),
            },
            font,
            variant,
            primarykey,
            basedata,
            allinfo,
            info,
            emoji_enable,
            emoji_source,
            end_color_flag,
            color,
            cfg,
            lang,
            width: 0,
            width_list: Vec::new(),
            height: 0,
            is_pro: false,
            pro_slave_count: 1,
            slave_names: Vec::new(),
        };
        // Measure expanded backend columns when computing the Pro layout.
        if let Some(count) = pro_slave_count {
            draw.is_pro = true;
            draw.pro_slave_count = count;
        }
        // Use white grid lines for topology reports with the default line color.
        if draw.variant != KoiVariant::Koi && draw.cfg.yline_c == "#EAEAEA" {
            draw.cfg.yline_c = "#FFFFFF".to_string();
        }
        let (width, width_list) = draw.get_width(0);
        draw.width = width;
        draw.width_list = width_list;
        draw.height = draw.get_height();
        let _ = compensation;
        Ok(draw)
    }

    /// Replaces the text measurement provider.
    pub fn set_meter(&mut self, meter: Box<dyn TextMeter>) {
        self.meter = meter;
    }

    pub fn text_width(&self, text: &str) -> i64 {
        self.meter.text_width(text)
    }

    pub fn matrix_width(&self, items: impl Iterator<Item = String>) -> i64 {
        items.map(|s| self.text_width(&s)).max().unwrap_or(0)
    }

    pub fn get_key_list(&self) -> Vec<String> {
        self.info.keys().cloned().collect()
    }

    fn speed_block_count(&self, cell: &CellValue) -> usize {
        match cell {
            CellValue::Nested(list) if self.is_pro => {
                list.iter().map(|s| pro_speed_samples(s).count()).max().unwrap_or(0)
            }
            CellValue::Scalar(s) if self.is_pro => pro_speed_samples(s).count(),
            CellValue::Nested(list) => list.len(),
            CellValue::Scalar(_) => 0,
        }
    }

    /// Calculates block dimensions and updates the speed column width.
    pub fn calc_block(&mut self, key: &str) -> i64 {
        let key_width = self.text_width(key) + 40;
        if key != self.lang.Export_SpeedPerSecond && key != self.lang.Export_UpSpeedPerSecond {
            return key_width;
        }
        let mut max_width = key_width;
        let speedblock_num = self
            .info
            .get(key)
            .map(|col| col.iter().map(|cell| self.speed_block_count(cell)).max().unwrap_or(0))
            .unwrap_or(0);
        if speedblock_num > 0 {
            let speedblock_total_width = speedblock_num as i64 * self.cfg.speed_block_width;
            if speedblock_total_width >= key_width {
                max_width = speedblock_total_width;
            } else {
                self.cfg.speed_block_width = (key_width as f64 / speedblock_num as f64).ceil() as i64;
                max_width = speedblock_num as i64 * self.cfg.speed_block_width;
            }
        }
        max_width
    }

    pub fn key_width_list(&mut self) -> Vec<i64> {
        const WIDTH_SPACE: i64 = 65;
        let key_list = self.get_key_list();
        let mut width_list = Vec::with_capacity(key_list.len());
        for key in &key_list {
            let key_width = self.text_width(key);
            let max_width = if *key == self.lang.Export_SpeedPerSecond || *key == self.lang.Export_UpSpeedPerSecond {
                self.calc_block(key)
            } else if *key == self.lang.Export_Cluster {
                108
            } else {
                let col = self.info.get(key).cloned().unwrap_or_default();
                let mut value_width = self.matrix_width_cells(&col);
                if *key == self.lang.Export_Type {
                    value_width += self.cfg.logosize / 2;
                }
                key_width.max(value_width) + WIDTH_SPACE
            };
            width_list.push(max_width);
        }
        width_list
    }

    pub fn get_height(&self) -> i64 {
        let extra = match self.variant {
            KoiVariant::Koi => 5,
            KoiVariant::TopoInbound | KoiVariant::TopoOutbound => 4,
        };
        let rows = if self.is_pro {
            self.cfg.basedata_num as i64 * self.pro_slave_count as i64
        } else {
            self.cfg.basedata_num as i64
        };
        (rows + extra) * self.cfg.linespace
    }

    /// 列宽矩阵取值：Pro 语义下嵌套列表按内层元素取最大宽度。
    fn matrix_width_cells(&self, col: &[CellValue]) -> i64 {
        let mut max_w = 0i64;
        for cell in col {
            match cell {
                CellValue::Nested(items) if self.is_pro => {
                    for item in items {
                        max_w = max_w.max(self.text_width(item));
                    }
                }
                other => {
                    max_w = max_w.max(self.text_width(&other.display()));
                }
            }
        }
        max_w
    }

    pub fn get_basedata_width(&self) -> i64 {
        let basedata_width = self.matrix_width(self.basedata.iter().map(|c| c.display()));
        basedata_width.max(500) + 150
    }

    pub fn get_width(&mut self, compensation: i64) -> (i64, Vec<i64>) {
        let mut infolist_width = self.key_width_list();
        if !self.cfg.contain_geo() && infolist_width.len() > 1 {
            let w1 = infolist_width[1];
            infolist_width[1] = w1.max(500) + 100;
        }
        let mut width_list = infolist_width;

        let img_width: i64 = width_list.iter().sum();
        let mut maxwidth = img_width;
        if !self.cfg.no_footer {
            let f1 = self.footer1();
            let f2 = self.footer2(&self.cfg.clock_emoji(), &self.cfg.tz_name());
            maxwidth = max3(img_width, self.text_width(&f1), self.text_width(&f2));
        }
        let speed_keys = [&self.lang.Export_SpeedPerSecond, &self.lang.Export_UpSpeedPerSecond];
        if !self.info.keys().last().is_some_and(|key| speed_keys.contains(&key)) {
            maxwidth += 28;
        }
        if width_list.is_empty() {
            return (maxwidth, width_list);
        }
        // Distribute extra width proportionally across flexible columns.
        let compensation = if compensation != 0 {
            compensation
        } else {
            self.cfg.last_index_compensation
        };
        if compensation != 0 {
            maxwidth += compensation;
        }
        let extra = maxwidth - img_width;
        if extra != 0 {
            let fixed = self.fixed_width_columns();
            Self::spread_extra_width(&mut width_list, extra, &fixed);
        }
        (maxwidth, width_list)
    }

    /// Identifies columns excluded from width adjustments.
    fn fixed_width_columns(&self) -> std::collections::HashSet<usize> {
        let mut fixed = std::collections::HashSet::new();
        fixed.insert(0);
        for (index, key) in self.info.keys().enumerate() {
            if *key == self.lang.Export_SpeedPerSecond
                || *key == self.lang.Export_UpSpeedPerSecond
                || *key == self.lang.Export_Stack
            {
                fixed.insert(index);
            }
        }
        fixed
    }

    /// Distributes extra space across flexible columns.
    fn spread_extra_width(width_list: &mut [i64], extra: i64, skip: &std::collections::HashSet<usize>) {
        let targets: Vec<usize> = (0..width_list.len()).filter(|i| !skip.contains(i)).collect();
        let total: i64 = targets.iter().map(|i| width_list[*i]).sum();
        if targets.is_empty() || total <= 0 {
            if let Some(last) = width_list.last_mut() {
                *last += extra;
            }
            return;
        }
        let mut allocated = 0;
        for index in &targets[..targets.len() - 1] {
            let share = py_floor_div(extra * width_list[*index], total);
            width_list[*index] += share;
            allocated += share;
        }
        let tail = targets[targets.len() - 1];
        width_list[tail] += extra - allocated;
    }

    pub fn get_mid(&self, start_x: i64, end_x: i64, text: &str) -> i64 {
        let mid = (end_x + start_x) as f64 / 2.0;
        // A standalone emoji bitmap occupies one font size, including variation sequences.
        let w = if Canvas::is_health_status(text)
            || (!text.is_ascii()
                && crate::export::emoji::is_emoji(text)
                && self.emoji_source.get_file_path(text).is_some())
        {
            self.font.size() as f64
        } else {
            self.text_width(text) as f64
        };
        (mid - w / 2.0) as i64
    }

    fn get_base_number(&self) -> f64 {
        match crate::config::model::speed_format_from_str(&self.cfg.image.speedFormat) {
            crate::config::model::SPEED_FORMAT_BYTE_DECIMAL | crate::config::model::SPEED_FORMAT_BIT_DECIMAL => 1000.0,
            _ => 1024.0,
        }
    }

    // ---------------- footer ----------------

    pub fn footer1(&self) -> String {
        let lang = &self.lang;
        let slave_version = if self.cfg.slave_version.is_empty() {
            String::new()
        } else {
            format!("({})", self.cfg.slave_version)
        };
        let slavename = if self.cfg.slavereq.slaves.len() > 1 {
            if lang.Export_Mutil_Backend.is_empty() {
                "集群后端".to_string()
            } else {
                lang.Export_Mutil_Backend.clone()
            }
        } else {
            let comment = self
                .cfg
                .slavereq
                .slave
                .as_ref()
                .map(|s| s.comment.clone())
                .unwrap_or_default();
            format!("{comment}{slave_version}")
        };

        let mut traffic = self.cfg.trafficused;
        const SIZE_UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
        let base = self.get_base_number();
        let mut size_idx = 0usize;
        while traffic >= base && size_idx < SIZE_UNITS.len() - 1 {
            traffic /= base;
            size_idx += 1;
        }
        let traffic_str = if traffic != 0.0 {
            format!("{}={:.1}{}", lang.Export_TrafficUsed, traffic, SIZE_UNITS[size_idx])
        } else {
            String::new()
        };

        let thread_str = if self.cfg.thread_num.is_empty() {
            String::new()
        } else {
            format!("{}={}", lang.Export_Thread, self.cfg.thread_num)
        };

        let mut ping_str = String::new();
        if self.cfg.contain_ping()
            && let Some(slave) = &self.cfg.slavereq.slave
        {
            ping_str = format!("{}{}", slave.option.pingAverageOver, lang.Export_times);
        }
        if !ping_str.is_empty() {
            ping_str = format!("Ping={ping_str}");
        }

        format!(
            "🧬{v}={ver}  {backend}={slave} {traffic}  {thread}  {sort}={sortv}  {time}={wtime}s  {ping}  {filter}={inc} <-> {ex}",
            v = lang.Export_Version,
            ver = self.cfg.app_version,
            backend = lang.Export_Backend,
            slave = slavename,
            traffic = traffic_str,
            thread = thread_str,
            sort = lang.Export_Sort,
            sortv = self.cfg.sort,
            time = lang.Export_TimeUsed,
            wtime = self.cfg.timeused,
            ping = ping_str,
            filter = lang.Export_Filter,
            inc = self.cfg.filter.include,
            ex = self.cfg.filter.exclude,
        )
    }

    /// `footer2_base`（不含 unsafe/app 尾巴）。
    pub fn footer2_base(&self, clock_emoji: &str, tz: &str) -> String {
        let export_time = chrono_local_format(self.cfg.slavereq.task_create_time);
        format!("{}{}={} ({})", clock_emoji, self.lang.Export_timestamp, export_time, tz)
    }

    pub fn footer2(&self, clock_emoji: &str, tz: &str) -> String {
        let base = self.footer2_base(clock_emoji, tz);
        if self.cfg.is_unsafe_backend() && self.cfg.image.showUnsafeTips {
            format!("{base}  {}", self.lang.Export_UntrustedBackendWarning)
        } else {
            format!("{base}  {}", self.lang.Export_App)
        }
    }

    // ---------------- color ----------------

    /// Selects the color for a measurement range.
    pub fn hit_color(&self, key: &str, content: &str) -> Color {
        let lang = &self.lang;
        let interval: Vec<f64> = self.color.delay.iter().map(|c| c.label).collect();
        let speed_interval: Vec<f64> = self.color.speed.iter().map(|c| c.label).collect();

        let has_delay_key = key.contains(lang.Export_Delay_key.as_str()) || key.contains("RTT") || key.contains("rtt");
        let not_stddev = !key.contains(lang.Export_StdDevRtt.as_str());
        if has_delay_key && not_stddev {
            let rtt = atof(content);
            let j = bisect_right(&interval, rtt).saturating_sub(1);
            self.color.delay[j].clone()
        } else if key.contains(lang.Export_Speed_key.as_str()) {
            let content_lower = content.to_lowercase();
            let mut speed_v = atof(&content_lower);
            let base = self.get_base_number();
            if content_lower.contains("kb") && speed_v > 0.0 {
                speed_v = 0.0;
            } else if content_lower.contains("mb") {
                // pass
            } else if content_lower.contains("gb") {
                speed_v *= base;
            } else if content_lower.contains("tb") {
                speed_v *= base * base;
            } else if content_lower.contains("pb") {
                speed_v *= base * base * base;
            } else {
                speed_v = 0.0;
            }
            let j = bisect_right(&speed_interval, speed_v).saturating_sub(1);
            self.color.speed[j].clone()
        } else if content.contains("国创") || content.contains("海外") {
            self.color.ipriskMedium.clone()
        } else if (content.contains("解锁") || content.contains("允许") || content.contains("货币"))
            && !content.contains('待')
        {
            self.color.yes.clone()
        } else if content.contains("失败")
            || content.contains("禁止")
            || content.contains('不')
            || content.contains('无')
        {
            self.color.no.clone()
        } else if content.contains("待解") || content.contains("送中") {
            self.color.wait.clone()
        } else if content.contains("N/A") {
            self.color.na.clone()
        } else if content.contains("Low") {
            self.color.ipriskLow.clone()
        } else if content.contains("Medium") {
            self.color.ipriskMedium.clone()
        } else if content.contains("High") && !content.contains("Very") {
            self.color.ipriskHigh.clone()
        } else if content.contains("Very") {
            self.color.ipriskVeryHigh.clone()
        } else if content.contains("超时") || content.contains("连接错误") {
            self.color.warn.clone()
        } else {
            let bc = Color::default();
            if !color_eq(&self.color.background.script, &bc) {
                self.color.background.script.clone()
            } else if !color_eq(&self.color.background.speed, &bc) {
                self.color.background.speed.clone()
            } else if !color_eq(&self.color.background.inbound, &bc) {
                self.color.background.inbound.clone()
            } else if !color_eq(&self.color.background.outbound, &bc) {
                self.color.background.outbound.clone()
            } else {
                bc
            }
        }
    }

    // ---------------- 渲染公共件 ----------------

    pub(crate) fn draw_background_canvas(&self) -> Result<Canvas> {
        let b_color = &self.color.background.script;
        let alphas = b_color.alpha.clamp(0, 255) as u8;
        let bg_rgb = getrgb(&b_color.value)?;
        let mut img = Canvas::new(
            self.width.max(1) as u32,
            self.height.max(1) as u32,
            [bg_rgb[0], bg_rgb[1], bg_rgb[2], alphas],
        );
        let title_rgb = getrgb(&self.color.background.scriptTitle.value)?;
        let band_h = (self.cfg.linespace * 2).max(1) as u32;
        let band = image::RgbaImage::from_pixel(
            self.width.max(1) as u32,
            band_h,
            image::Rgba([title_rgb[0], title_rgb[1], title_rgb[2], alphas]),
        );
        img.paste(&band, 0, 0);
        img.paste(&band, 0, self.height - self.cfg.linespace * 2);
        Ok(img)
    }

    fn font_color(&self) -> Result<[u8; 3]> {
        getrgb(&self.color.font.value)
    }

    /// Draws report information around the results table.
    pub(crate) fn draw_info(&self, img: &mut Canvas, title: Option<&str>) -> Result<()> {
        let title = match (title, self.variant) {
            (Some(t), _) => t.to_string(),
            (None, _) => {
                let mut t = format!("{} - {}", self.cfg.image.title, self.cfg.slavereq.task_name);
                if !self.cfg.slavereq.task_site.is_empty() {
                    t += &format!(" | {}", self.cfg.slavereq.task_site);
                }
                t
            }
        };
        let font_c = self.font_color()?;
        let ct_y = self.cfg.ctofs as i64 - 7;
        let x = self.get_mid(0, self.width, &title);
        img.draw_str(x, ct_y, &title, font_c, &self.font, self.font.scaled().ascent());

        if !self.cfg.no_footer {
            let footer = self.footer1();
            let footer2 = self.footer2(&self.cfg.clock_emoji(), &self.cfg.tz_name());
            let opts = TextOpts {
                emoji_source: Some(&self.emoji_source),
                emoji_offset: (0, 8),
                invert_emoji: self.cfg.image.invert,
                ..TextOpts::default()
            };
            let y1 = self.height - (self.cfg.linespace - 4) * 2;
            let y2 = self.height - (self.cfg.linespace - 5);
            img.draw_text(10, y1, &footer, font_c, &self.font, &opts);
            img.draw_text(10, y2, &footer2, font_c, &self.font, &opts);
        }
        Ok(())
    }

    /// Draws column labels.
    pub(crate) fn draw_label(&self, img: &mut Canvas) -> Result<()> {
        let mut key_list = self.get_key_list();
        if let Some(pos) = key_list.iter().position(|k| *k == self.lang.Export_Http_s_Delay) {
            let new_text = if self.cfg.slavereq.ping_url.is_empty() {
                "HTTP?延迟".to_string()
            } else if self.cfg.slavereq.ping_url_startswith_https() {
                self.lang.Export_HttpsDelay.clone()
            } else {
                self.lang.Export_HttpDelay.clone()
            };
            key_list[pos] = new_text;
        }
        let mut start_x = 0i64;
        let mut laid_out = Vec::with_capacity(key_list.len());
        for (i, info_width) in self.width_list.iter().enumerate() {
            let end_x = start_x + info_width;
            let key = key_list.get(i).cloned().unwrap_or_default();
            let x = self.get_mid(start_x, end_x, &key);
            laid_out.push((key, x));
            start_x = end_x;
        }
        let font_c = self.font_color()?;
        let ascent = self.font.scaled().ascent();
        for (text, x) in laid_out {
            img.draw_str(
                x,
                self.cfg.linespace + self.cfg.ctofs as i64 - 7,
                &text,
                font_c,
                &self.font,
                ascent,
            );
        }
        Ok(())
    }

    /// Draws the report's data cells.
    fn draw_content(
        &self,
        img: &mut Canvas,
        x: i64,
        y: i64,
        content: &str,
        fill: Option<&str>,
        frame_index: i64,
    ) -> Result<()> {
        if img.draw_health_status(x, y, content, self.font.size()) {
            return Ok(());
        }
        let fill = match fill {
            Some(f) => getrgb(f)?,
            None => self.font_color()?,
        };
        let opts = TextOpts {
            emoji_source: Some(&self.emoji_source),
            emoji_offset: (0, 6),
            invert_emoji: self.cfg.image.invert,
            frame_index,
            ..TextOpts::default()
        };
        img.draw_text(x, y, content, fill, &self.font, &opts);
        Ok(())
    }

    /// 无 emoji 的正文绘制（序号、百分比等）。
    fn draw_content_plain(&self, img: &mut Canvas, x: i64, y: i64, content: &str) -> Result<()> {
        let fill = self.font_color()?;
        img.draw_str(x, y, content, fill, &self.font, self.font.scaled().ascent());
        Ok(())
    }

    /// Draws table lines for the report.
    fn draw_line_koi(&self, img: &mut Canvas) -> Result<()> {
        let lspace = self.cfg.linespace;
        let xline = getrgb(&self.cfg.xline_c)?;
        for t in 0..(self.cfg.basedata_num as i64 + 3) {
            img.line(0, lspace * (t + 1), self.width, lspace * (t + 1), 3, xline);
        }
        img.line(0, self.height - lspace, self.width, self.height - lspace, 3, xline);
        // 竖线
        if self.width_list.len() < 2 {
            return Ok(());
        }
        let mut start_x = self.width_list[0] + self.width_list[1];
        let n = if self.cfg.contain_geo() { 2 } else { 3 };
        for w in self.width_list.iter().skip(2) {
            img.line(
                start_x,
                lspace,
                start_x,
                self.height - lspace * n,
                2,
                getrgb(&self.cfg.yline_c)?,
            );
            start_x += *w;
        }
        Ok(())
    }

    /// Draws a speed measurement block.
    pub(super) fn draw_speed_block(
        &self,
        img: &mut Canvas,
        start_x: i64,
        start_y: i64,
        speed_v_list: &[f64],
    ) -> Result<()> {
        let mut resize = 1.0f64;
        if matches!(
            crate::config::model::speed_format_from_str(&self.cfg.image.speedFormat),
            crate::config::model::SPEED_FORMAT_BIT_DECIMAL | crate::config::model::SPEED_FORMAT_BIT_BINARY
        ) {
            resize = 8.0;
        }
        let max_speed = speed_v_list.iter().cloned().fold(0.0f64, f64::max);
        let plain_speed = 50.0 * resize;
        let speed_interval: Vec<f64> = self.color.speed.iter().map(|c| c.label).collect();
        let mut speedblock_x = start_x;
        for speed_v in speed_v_list {
            let mut ratio_height = if max_speed < plain_speed {
                (self.cfg.linespace as f64 * speed_v / plain_speed) as i64
            } else {
                (self.cfg.linespace as f64 * speed_v / max_speed) as i64
            };
            if ratio_height > self.cfg.linespace {
                ratio_height = self.cfg.linespace;
            }
            let speedblock_y = start_y + (self.cfg.linespace - ratio_height);
            let j = bisect_right(&speed_interval, *speed_v).saturating_sub(1);
            let c = &self.color.speed[j];
            img.draw_block(
                speedblock_x,
                speedblock_y,
                self.cfg.speed_block_width,
                ratio_height,
                getrgb(&c.value)?,
                getrgb(&c.end_color)?,
                c.alpha.clamp(0, 255) as u8,
                self.end_color_flag,
            );
            speedblock_x += self.cfg.speed_block_width;
        }
        Ok(())
    }

    /// Draws a result cell with its background.
    fn draw_block(&self, img: &mut Canvas, index: i64, key_list: &[String], width_list: &[i64]) -> Result<()> {
        let t = index;
        let ls = self.cfg.linespace;
        if key_list.len() < 3 {
            return Ok(());
        }
        let mut width = width_list[0] + width_list[1];
        let width_list = &width_list[2..];
        let key_list = &key_list[2..];
        let style_map = style_map_of(&self.allinfo);
        for (i, key) in key_list.iter().enumerate() {
            let content = self
                .info
                .get(key)
                .and_then(|col| col.get(t as usize))
                .cloned()
                .unwrap_or(CellValue::Scalar(String::new()));
            let content_str = content.display();
            if key.contains(self.lang.Export_Delay_key.as_str()) || key.contains("RTT") || key.contains("rtt") {
                let _ = atof(&content_str);
            }
            if *key == self.lang.Export_SpeedPerSecond || *key == self.lang.Export_UpSpeedPerSecond {
                if let Some(list) = content.as_nested() {
                    let speeds: Vec<f64> = list.iter().filter_map(|s| safe_atof(s)).collect();
                    self.draw_speed_block(img, width, ls * (t + 2), &speeds)?;
                }
            } else {
                let color_obj = self.hit_color(key, &content_str);
                let color_obj = ColorResolver::resolve_background_color(&style_map, key, t as usize, &color_obj, None);
                img.draw_block(
                    width,
                    ls * (t + 2),
                    width_list[i],
                    ls,
                    getrgb(&color_obj.value)?,
                    getrgb(&color_obj.end_color)?,
                    color_obj.alpha.clamp(0, 255) as u8,
                    self.end_color_flag,
                );
            }
            width += width_list[i];
        }
        Ok(())
    }

    /// Draws a percentage value.
    fn draw_percent(&self, img: &mut Canvas) -> Result<()> {
        let wis = &self.width_list;
        let lang = &self.lang;
        let default_ignore = [
            &self.primarykey,
            &lang.Export_Index,
            &lang.Export_Type,
            &lang.Export_AvgSpeed,
            &lang.Export_SpeedPerSecond,
            &lang.Export_MaxSpeed,
            &lang.Export_Http_s_Delay,
            &lang.Export_TlsRtt,
            &lang.Export_DelayRtt,
            &lang.Export_HttpDelay,
        ];
        let ignore: Vec<String> = self
            .allinfo
            .get("percent_ignore")
            .and_then(|col| col.first())
            .map(|cell| match cell {
                CellValue::Nested(list) => list.clone(),
                CellValue::Scalar(s) => vec![s.clone()],
            })
            .unwrap_or_else(|| default_ignore.iter().map(|s| (*s).clone()).collect());

        let key_list = self.get_key_list();
        let stats = unlock_stats(&self.info);
        let height = self.get_height();
        let ls = self.cfg.linespace;
        let y = height - (ls - 2) * 3;
        let mut start = 0i64;
        let font_c = self.font_color()?;
        for (i, key) in key_list.iter().enumerate() {
            if ignore.contains(key) {
                start += wis[i];
                continue;
            }
            let unlocked = stats
                .iter()
                .find(|(k, _)| k == key)
                .and_then(|(_, pairs)| pairs.iter().find(|(k0, _)| k0 == "解锁"))
                .map(|(_, n)| *n)
                .unwrap_or(0);
            let raw_percent = if self.cfg.basedata_num > 0 {
                unlocked as f64 / self.cfg.basedata_num as f64
            } else {
                0.0
            };
            let percent = (raw_percent * 100.0) as i64;
            if percent == 0 {
                start += wis[i];
                continue;
            }
            let percent_str = format!("{percent}%");
            let x = self.get_mid(start, start + wis[i], &percent_str);
            img.draw_block(
                start,
                y - 7,
                wis[i],
                (raw_percent * ls as f64) as i64,
                getrgb(&self.color.yes.value)?,
                getrgb(&self.color.yes.end_color)?,
                self.color.yes.alpha.clamp(0, 255) as u8,
                self.end_color_flag,
            );
            img.draw_str(x, y, &percent_str, font_c, &self.font, self.font.scaled().ascent());
            start += wis[i];
        }
        Ok(())
    }

    /// Draws the IP stack indicator.
    fn draw_stack(&self, img: &mut Canvas, width: i64, t: i64, key: &str) -> Result<()> {
        let ls = self.cfg.linespace;
        let content = self
            .info
            .get(key)
            .and_then(|col| col.get(t as usize))
            .map(|c| c.display())
            .unwrap_or_default();
        let stack4 = self.load_stack_image("4.png")?;
        let stack6 = self.load_stack_image("6.png")?;
        let stack_no = self.load_stack_image("no.png")?;
        let (img_to_paste, paste_x_off) = match content.as_str() {
            "4" => (stack4, 30),
            "6" => (stack6, 30),
            "46" => {
                let paste_location_4 = (width + (40 - 25) / 2 + 20, ls * (t + 2) + (ls - 25) / 2);
                let paste_location_6 = (width + (40 - 25) / 2 + 60, ls * (t + 2) + (ls - 25) / 2);
                img.paste(&stack4, paste_location_4.0, paste_location_4.1);
                img.paste(&stack6, paste_location_6.0, paste_location_6.1);
                return Ok(());
            }
            _ => (stack_no, 30),
        };
        let paste_location = (width + (40 - 25) / 2 + paste_x_off, ls * (t + 2) + (ls - 25) / 2);
        img.paste(&img_to_paste, paste_location.0, paste_location.1);
        Ok(())
    }

    pub(crate) fn load_stack_image(&self, name: &str) -> Result<image::RgbaImage> {
        let path = self.cfg.resources_dir.join("image").join(name);
        // Reuse resized stack icons across nodes.
        let asset = crate::export::canvas::image_asset(&path).ok_or_else(|| {
            crate::Error::io(
                path.clone(),
                std::io::Error::new(std::io::ErrorKind::InvalidData, "栈图标解码失败"),
            )
        })?;
        let bitmap = crate::export::canvas::resized_asset(&asset, 25, 25);
        Ok(bitmap.as_ref().clone())
    }

    #[allow(clippy::too_many_arguments)]
    /// Reuses a protocol logo rendered at the requested size.
    pub(crate) fn logo_for(
        &self,
        kind: crate::logo::LogoKind,
        background: &str,
        is_ssr: bool,
        logosize: i64,
    ) -> Option<Arc<image::RgbaImage>> {
        let key: LogoKey = (kind, background.to_string(), is_ssr, logosize);
        let cache = LOGO_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        {
            let guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(hit) = guard.get(&key) {
                return Some(Arc::clone(hit));
            }
        }
        let full = kind.draw(&self.cfg.resources_dir, Some(background), is_ssr).ok()?;
        let resized = Arc::new(crate::logo::raster::resize_lanczos(
            &full,
            logosize as u32,
            logosize as u32,
        ));
        let mut guard = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.insert(key, Arc::clone(&resized));
        Some(resized)
    }

    // Draws the protocol name and logo in the type column.
    #[allow(clippy::too_many_arguments)]
    fn draw_type(
        &self,
        img: &mut Canvas,
        width: i64,
        t: i64,
        key: &str,
        i2: usize,
        y_idx: f64,
        content: &str,
        frame_index: i64,
    ) -> Result<()> {
        let ls = self.cfg.linespace;
        let mut logosize = self.cfg.logosize;
        let ctofs = self.cfg.ctofs as i64 - 7;
        let display_text = content.to_string();
        let content_lower = content.to_lowercase();
        let col_width = self.width_list.get(i2).copied().unwrap_or(0);

        let bg_color = if self.color.background.script.value.is_empty() {
            self.color.background.speed.value.clone()
        } else {
            self.color.background.script.value.clone()
        };
        let mut logo_img = None;
        if self.cfg.image.logo
            && let Some((kind, size_mul)) = crate::logo::LogoKind::resolve(&content_lower)
        {
            if size_mul != 1.0 {
                logosize = (logosize as f64 * size_mul) as i64;
            }
            logo_img = self.logo_for(kind, &bg_color, content_lower == "shadowsocksr", logosize);
        }

        let x = if let Some(logo) = logo_img.as_ref() {
            let paste_y = (y_idx * ls as f64 + (ls - logosize) as f64 / 2.0) as i64;
            // logo 粘贴在文字前面，预留一些间距
            let logo_x = self.get_mid(width, width + col_width, &display_text);
            img.alpha_composite(logo.as_ref(), logo_x - logosize / 2, paste_y);
            // 文字绘制位置向右偏移
            self.get_mid(width + logosize + 10, width + col_width, &display_text)
        } else {
            self.get_mid(width, width + col_width, &display_text)
        };
        let _ = (key, t);

        self.draw_content(
            img,
            x,
            (ls as f64 * y_idx) as i64 + ctofs,
            &display_text,
            None,
            frame_index,
        )
    }

    // ---------------- 主渲染 ----------------

    /// Renders the report onto a canvas.
    pub fn render(&self) -> Result<Canvas> {
        self.render_frame(-1)
    }

    /// 动画帧渲染：`frame_index >= 0` 时正文逐字符上彩虹色。
    pub fn render_frame(&self, frame_index: i64) -> Result<Canvas> {
        match self.variant {
            KoiVariant::Koi | KoiVariant::TopoInbound => self.render_koi(frame_index),
            KoiVariant::TopoOutbound => self.render_topo_outbound(),
        }
    }

    fn render_koi(&self, frame_index: i64) -> Result<Canvas> {
        let ls = self.cfg.linespace;
        let ctofs = self.cfg.ctofs as i64 - 7;
        let width_list = &self.width_list;
        let key_list = self.get_key_list();

        let mut img = self.draw_background_canvas()?;
        self.draw_info(&mut img, None)?;
        self.draw_label(&mut img)?;

        for t in 0..self.cfg.basedata_num as i64 {
            if !self.cfg.contain_geo() {
                self.draw_block(&mut img, t, &key_list, width_list)?;
            }
            // 序号
            let idx_str = (t + 1).to_string();
            let x = self.get_mid(0, width_list[0], &idx_str);
            self.draw_content_plain(&mut img, x, ls * (t + 2) + ctofs, &idx_str)?;
            // 主键内容
            if self.cfg.contain_geo() {
                let geo_x = width_list[0] + 40;
                let text = self.basedata[t as usize].display();
                self.draw_content(&mut img, geo_x, ls * (t + 2) + ctofs, &text, None, -1)?;
            } else {
                let text = self.basedata[t as usize].display();
                self.draw_content(
                    &mut img,
                    width_list[0] + 10,
                    ls * (t + 2) + ctofs,
                    &text,
                    None,
                    frame_index,
                )?;
            }

            // 其他文本内容（长度检查先行，避免索引越界 panic）
            if key_list.len() < 3 || width_list.len() < 2 {
                continue;
            }
            let mut width = width_list[0] + width_list[1];
            for (i, t2) in key_list.iter().enumerate().skip(2) {
                let i2 = i;
                if t2 == &self.lang.Export_SpeedPerSecond || t2 == &self.lang.Export_UpSpeedPerSecond {
                    width += width_list[i2];
                    continue;
                } else if t2 == &self.lang.Export_Type {
                    let content = self.cell_str(t2, t);
                    self.draw_type(&mut img, width, t, t2, i2, (t + 2) as f64, &content, frame_index)?;
                } else if t2 == &self.lang.Export_Stack && self.emoji_enable {
                    self.draw_stack(&mut img, width, t, t2)?;
                } else {
                    let content = self.cell_str(t2, t);
                    let x = self.get_mid(width, width + width_list[i2], &content);
                    self.draw_content(&mut img, x, ls * (t + 2) + ctofs, &content, None, frame_index)?;
                }
                width += width_list[i2];
            }
        }

        if !self.cfg.contain_geo() {
            self.draw_percent(&mut img)?;
        }
        self.draw_line_koi(&mut img)?;
        self.draw_watermark(&mut img)?;
        Ok(img)
    }

    /// Calculates the vertical offset and divider for merged topology rows.
    pub fn merge_info_public(&self, value_list: &[CellValue], idx: usize) -> (f64, bool, bool) {
        self.merge_info(value_list, idx)
    }

    fn merge_info(&self, value_list: &[CellValue], idx: usize) -> (f64, bool, bool) {
        let display: Vec<String> = value_list.iter().map(|c| c.display()).collect();
        let (left, right) = count_continuous(&display, idx);
        if left == 0 && right == 0 {
            // ok_v = value_list[idx]（truthy 即绘制文本）
            let ok = value_list.get(idx).map(|c| c.display()).unwrap_or_default();
            (0.0, !ok.is_empty(), true)
        } else if left == right {
            (0.0, true, false)
        } else if left + 1 == right {
            (self.cfg.linespace as f64 / 2.0, true, false)
        } else if right == 0 {
            (0.0, false, true)
        } else {
            (0.0, false, false)
        }
    }

    /// Renders the outbound topology report.
    fn render_topo_outbound(&self) -> Result<Canvas> {
        let ls = self.cfg.linespace;
        let ctofs = self.cfg.ctofs as i64 - 7;
        let width_list = &self.width_list;
        let key_list = self.get_key_list();
        let no_merge_cols: Vec<String> = self
            .allinfo
            .get("_no_merge_cols")
            .and_then(|col| col.first())
            .map(|cell| match cell {
                CellValue::Nested(list) => list.clone(),
                CellValue::Scalar(s) => vec![s.clone()],
            })
            .unwrap_or_default();

        let stack4 = self.load_stack_image("4.png")?;
        let stack6 = self.load_stack_image("6.png")?;
        let stack_no = self.load_stack_image("no.png")?;

        let mut img = self.draw_background_canvas()?;
        self.draw_info(&mut img, Some("出口分析"))?;
        self.draw_label(&mut img)?;

        let xline = getrgb(&self.cfg.xline_c)?;
        img.line(0, ls, self.width, ls, 3, xline);
        img.line(0, ls * 2, self.width, ls * 2, 3, xline);
        img.line(0, self.height - ls, self.width, self.height - ls, 3, xline);

        for t in 0..self.cfg.basedata_num as i64 {
            // 序号
            let idx_str = (t + 1).to_string();
            let x = self.get_mid(0, width_list[0], &idx_str);
            self.draw_content_plain(&mut img, x, ls * (t + 2) + ctofs, &idx_str)?;
            img.line(0, ls * (t + 3), 140, ls * (t + 3), 3, xline);
            // 主键内容
            if self.cfg.contain_geo() {
                let (ofs_y, ok, is_draw_line) = self.merge_info(&self.basedata, t as usize);
                let geo_x = self.get_mid(width_list[0] + 100, width_list[1], &self.basedata[t as usize].display()) + 20;
                if ok {
                    let text = self.basedata[t as usize].display();
                    self.draw_content(&mut img, geo_x, ls * (t + 2) + ctofs + ofs_y as i64, &text, None, -1)?;
                }
                if is_draw_line {
                    img.line(140, ls * (t + 3), width_list[0] + 140, ls * (t + 3), 3, xline);
                }
            } else {
                let text = self.basedata[t as usize].display();
                self.draw_content(&mut img, width_list[0] + 10, ls * (t + 2) + ctofs, &text, None, -1)?;
            }

            let mut width = width_list[0] + width_list[1];
            if key_list.len() < 3 {
                continue;
            }
            for (i, t2) in key_list.iter().enumerate().skip(2) {
                let i2 = i;
                if t2 == &self.lang.Export_SpeedPerSecond {
                    width += width_list[i2];
                    continue;
                } else if t2 == &self.lang.Export_Stack && self.emoji_enable {
                    let content = self.cell_str(t2, t);
                    match content.as_str() {
                        "4" => {
                            let px = width + (40 - 25) / 2 + 35;
                            let py = (t + 2) * ls + (ls - 25) / 2;
                            img.paste(&stack4, px, py);
                        }
                        "6" => {
                            let px = width + (40 - 25) / 2 + 35;
                            let py = (t + 2) * ls + (ls - 25) / 2;
                            img.paste(&stack6, px, py);
                        }
                        "46" => {
                            let py = (t + 2) * ls + (ls - 25) / 2;
                            img.paste(&stack4, width + (40 - 25) / 2 + 15, py);
                            img.paste(&stack6, width + (40 - 25) / 2 + 55, py);
                        }
                        _ => {
                            let px = width + (40 - 25) / 2 + 35;
                            let py = (t + 2) * ls + (ls - 25) / 2;
                            img.paste(&stack_no, px, py);
                        }
                    }
                    img.line(width, ls * (t + 3), width + width_list[i2], ls * (t + 3), 3, xline);
                } else {
                    let mut ct = self.cell_str(t2, t);
                    if no_merge_cols.contains(t2) {
                        let x = if t2 != &self.lang.Export_NodeName {
                            self.get_mid(width, width + width_list[i2], &ct)
                        } else {
                            width + 20
                        };
                        self.draw_content(&mut img, x, ls * (t + 2) + ctofs, &ct, None, -1)?;
                        img.line(width, ls * (t + 3), width + width_list[i2], ls * (t + 3), 3, xline);
                        width += width_list[i2];
                        continue;
                    }
                    let (ofs_y, ok, is_draw_line) =
                        self.merge_info(self.info.get(t2).map(Vec::as_slice).unwrap_or(&[]), t as usize);
                    if t2 == &self.lang.Export_Cluster {
                        let col: Vec<String> = self
                            .info
                            .get(t2)
                            .map(|c| c.iter().map(|v| v.display()).collect())
                            .unwrap_or_default();
                        let (left, right) = count_continuous(&col, t as usize);
                        ct = (left + right + 1).to_string();
                    }
                    if ok {
                        let x = if t2 != &self.lang.Export_NodeName {
                            self.get_mid(width, width + width_list[i2], &ct)
                        } else {
                            width + 20
                        };
                        self.draw_content(&mut img, x, ls * (t + 2) + ctofs + ofs_y as i64, &ct, None, -1)?;
                    }
                    if is_draw_line {
                        img.line(width, ls * (t + 3), width + width_list[i2], ls * (t + 3), 3, xline);
                    }
                }
                width += width_list[i2];
            }
        }

        self.draw_line_topo_outbound(&mut img)?;
        self.draw_watermark(&mut img)?;
        Ok(img)
    }

    fn draw_line_topo_outbound(&self, img: &mut Canvas) -> Result<()> {
        let lspace = self.cfg.linespace;
        let yline = getrgb(&self.cfg.yline_c)?;
        if self.width_list.len() < 2 {
            return Ok(());
        }
        let mut start_x = self.width_list[0] + self.width_list[1];
        for w in self.width_list.iter().skip(2) {
            img.line(start_x, lspace, start_x, self.height - lspace * 2, 3, yline);
            start_x += *w;
        }
        Ok(())
    }

    fn cell_str(&self, key: &str, t: i64) -> String {
        self.info
            .get(key)
            .and_then(|col| col.get(t as usize))
            .map(|c| c.display())
            .unwrap_or_default()
    }

    /// Draws the configured watermark.
    pub(crate) fn draw_watermark(&self, img: &mut Canvas) -> Result<()> {
        let watermark = &self.cfg.image.watermark;
        if !watermark.enable {
            return Ok(());
        }
        let mut text = watermark.text.clone();
        if watermark.trace {
            let uid = self
                .cfg
                .slavereq
                .task_creator
                .map(|v| v.to_string())
                .unwrap_or_else(|| "None".to_string());
            text += &format!(" UID:{uid}");
        }
        if watermark.shadow {
            return Ok(());
        }
        let wm_font = self.font.with_size(watermark.size);
        let (wm_width, wm_height) = wm_font.text_bbox_bottom_right(&text);
        let wm_width = wm_width.max(1).max(0) as u32;
        let wm_height = wm_height.max(1) as u32;
        let rgb = crate::localization::color::parse(&watermark.color.value)
            .and_then(|hex| {
                let b = hex.trim_start_matches('#');
                u32::from_str_radix(b, 16)
                    .ok()
                    .map(|v| [(v >> 16) as u8, (v >> 8) as u8, v as u8])
            })
            .unwrap_or([0, 0, 0]);
        let mut text_image = image::RgbaImage::new(wm_width, wm_height);
        let mut tc = Canvas::from_image(text_image);
        let wm_alpha = watermark.alpha.clamp(0, 255) as u8;
        tc.draw_str_rgba(0, 0, &text, rgb, wm_alpha, &wm_font, wm_font.scaled().ascent());
        text_image = tc.into_image();
        let rotated = rotate_bilinear(&text_image, watermark.angle as f32, image::Rgba([0, 0, 0, 0]));

        let mut marks = Canvas::new(self.width.max(1) as u32, self.height.max(1) as u32, [255, 255, 255, 0]);
        let x = self.width / 2 - rotated.width() as i64 / 2;
        let mut row_spacing = watermark.row_spacing;
        if row_spacing < 0 {
            row_spacing = 0;
        }
        let mut y = watermark.start_y;
        loop {
            marks.paste(&rotated, x, y);
            y += rotated.height() as i64 + row_spacing;
            if y >= self.height {
                break;
            }
        }
        // Composite the watermark over the finished report.
        let img2 = std::mem::replace(img, Canvas::new(1, 1, [0, 0, 0, 0]));
        let mut base = img2.into_image();
        image::imageops::overlay(&mut base, &marks.into_image(), 0, 0);
        *img = Canvas::from_image(base);
        Ok(())
    }
}

/// Rotates the image with bilinear sampling and expands its bounds.
pub fn rotate_bilinear(src: &image::RgbaImage, angle_deg: f32, fill: image::Rgba<u8>) -> image::RgbaImage {
    let (w, h) = (src.width() as f32, src.height() as f32);
    let theta = angle_deg.to_radians();
    let (sin_t, cos_t) = theta.sin_cos();
    // Round the output dimensions up to fit the rotated image.
    let nw = (w * cos_t.abs() + h * sin_t.abs()).ceil().max(1.0) as u32;
    let nh = (w * sin_t.abs() + h * cos_t.abs()).ceil().max(1.0) as u32;
    let (cx_in, cy_in) = (w / 2.0, h / 2.0);
    let (cx_out, cy_out) = (nw as f32 / 2.0, nh as f32 / 2.0);
    let mut out = image::RgbaImage::from_pixel(nw, nh, fill);
    for oy in 0..nh {
        for ox in 0..nw {
            let dx = ox as f32 - cx_out;
            let dy = oy as f32 - cy_out;
            // Map destination pixels back to the source in downward-positive coordinates.
            let sx = cos_t * dx + sin_t * dy + cx_in;
            let sy = -sin_t * dx + cos_t * dy + cy_in;
            if sx < -1.0 || sy < -1.0 || sx > w || sy > h {
                continue;
            }
            let x0 = sx.floor();
            let y0 = sy.floor();
            let fx = sx - x0;
            let fy = sy - y0;
            let sample = |px: i64, py: i64| -> [u8; 4] {
                if px < 0 || py < 0 || px >= w as i64 || py >= h as i64 {
                    return fill.0;
                }
                src.get_pixel(px as u32, py as u32).0
            };
            let p00 = sample(x0 as i64, y0 as i64);
            let p10 = sample(x0 as i64 + 1, y0 as i64);
            let p01 = sample(x0 as i64, y0 as i64 + 1);
            let p11 = sample(x0 as i64 + 1, y0 as i64 + 1);
            let mut mixed = [0u8; 4];
            for c in 0..4 {
                let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
                let bot = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
                mixed[c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            }
            out.put_pixel(ox, oy, image::Rgba(mixed));
        }
    }
    out
}

fn safe_atof(s: &str) -> Option<f64> {
    let v = atof(s);
    if v == 0.0 && !s.chars().any(|c| c.is_ascii_digit()) {
        None
    } else {
        Some(v)
    }
}

/// Reads a backend's stringified sample list or a single speed value.
pub(super) fn pro_speed_samples(s: &str) -> impl Iterator<Item = f64> + '_ {
    let s = s.trim();
    let samples = s.strip_prefix('[').and_then(|v| v.strip_suffix(']')).unwrap_or(s);
    samples
        .split(',')
        .filter_map(|v| safe_atof(v.trim().trim_matches(['\'', '"'])))
}

fn count_continuous(display: &[String], idx: usize) -> (usize, usize) {
    crate::export::helper::count_continuous_elements(display, idx)
}

/// Finds the insertion point after equal values.
pub fn bisect_right(sorted: &[f64], x: f64) -> usize {
    sorted.partition_point(|v| *v <= x)
}

/// Selects a clock emoji for the current time.
pub fn clock_emoji_now() -> String {
    let hour = chrono::Local::now().hour12().1 as usize % 12;
    CLOCK_EMOJI_LIST[hour].to_string()
}

/// Returns the local time zone name.
pub fn local_tz_name() -> String {
    let now = chrono::Local::now();
    let offset = now.offset().local_minus_utc();
    let sign = if offset < 0 { '-' } else { '+' };
    let secs = offset.abs();
    format!("UTC{sign}{:02}:{:02}", secs / 3600, (secs % 3600) / 60)
}

/// Formats a timestamp in local time.
fn chrono_local_format(timestamp: f64) -> String {
    use chrono::TimeZone;
    let secs = timestamp.trunc() as i64;
    let nanos = ((timestamp - timestamp.trunc()).abs() * 1e9) as u32;
    match chrono::Local.timestamp_opt(secs, nanos).single() {
        Some(dt) => dt.format("%Y-%m-%dT%H:%M:%S").to_string(),
        None => "1970-01-01T00:00:00".to_string(),
    }
}

/// `allinfo` 里的脚本样式 map（`_cell_styles` 序列化 JSON 存于首格）。
pub(crate) fn style_map_of(allinfo: &InfoTable) -> serde_json::Value {
    allinfo
        .get(STYLE_KEY)
        .and_then(|col| col.first())
        .map(|cell| {
            let text = cell.display();
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null)
        })
        .unwrap_or(serde_json::Value::Null)
}

fn max3(a: i64, b: i64, c: i64) -> i64 {
    a.max(b).max(c)
}
