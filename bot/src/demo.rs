//! `/demo` 的示例图渲染，对应 Python `bot/impl/command/demo.py::demo_callback`。
//!
//! 用当前 `image` 配置造一批**假数据**（17 种协议 × 配色条数），渲染一张 Koi 图，
//! 让用户直接看到配色/字体/布局的最终效果。
//!
//! 与原版的差异：原版用 `random.randint` 造「每秒速度」与「最大速度」，
//! 这里用固定种子的线性同余发生器 —— 示例图每次一样，便于对比配色改动。

use std::path::Path;

use koipy_core::config::KoiConfig;
use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::export::config::{DrawConfig, ExportLang};
use koipy_core::export::data::{CellValue, InfoTable};
use koipy_core::export::font::KoiFont;
use koipy_core::export::koi_draw::{DEFAULT_DELAY_COLOR, DEFAULT_SPEED_COLOR, KoiDraw, KoiVariant};

use crate::perf::{RenderSource, RenderTimer};

/// 对应 `get_protocols()`。
pub fn protocols() -> Vec<&'static str> {
    vec![
        "SOCKS5",
        "HTTPS",
        "HTTP",
        "Shadowsocks",
        "Vmess",
        "Trojan",
        "Snell",
        "VLESS",
        "TUIC",
        "Hysteria",
        "Hysteria2",
        "Wireguard",
        "ShadowsocksR",
        "Mieru",
        "SSH",
        "AnyTLS",
        "Sudoku",
    ]
}

/// 极简线性同余发生器（等价 `randint`，但可复现）。
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// `[lo, hi]` 闭区间。
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let span = (hi - lo + 1).max(1) as u64;
        lo + ((self.0 >> 33) % span) as i64
    }
}

/// 渲染示例图（对应 `demo_callback` 的数据构造 + `KoiDraw.draw`）。
pub fn render_demo_png(config: &KoiConfig, resources_dir: &Path) -> Result<Vec<u8>, String> {
    let timer = RenderTimer::start(RenderSource::Demo, config.image.memoryMonitor);
    let mut image = config.image.clone();
    image.title = "配色绘图示例".to_string();
    let mut colors = image.color.clone().unwrap_or_default();

    // 配色为空时回落到内置默认（原版 `DEFAULT_SPEED_COLOR` / `DEFAULT_DELAY_COLOR`）。
    let from_pairs = |pairs: &[(f64, &str)]| -> Vec<koipy_core::config::model::Color> {
        pairs
            .iter()
            .map(|(label, value)| koipy_core::config::model::Color {
                label: *label,
                value: (*value).to_string(),
                end_color: (*value).to_string(),
                ..Default::default()
            })
            .collect()
    };
    if colors.speed.is_empty() {
        colors.speed = from_pairs(&DEFAULT_SPEED_COLOR);
    }
    if colors.delay.is_empty() {
        colors.delay = from_pairs(&DEFAULT_DELAY_COLOR);
    }
    colors
        .speed
        .sort_by(|a, b| a.label.partial_cmp(&b.label).unwrap_or(std::cmp::Ordering::Equal));
    colors
        .delay
        .sort_by(|a, b| a.label.partial_cmp(&b.label).unwrap_or(std::cmp::Ordering::Equal));

    let protocols = protocols();
    let nodenum = colors.delay.len().max(colors.speed.len()).max(protocols.len()).max(1);

    // 配色条数不足时用最后一条补齐（原版 `extend(dl_color[-1] ...)`）。
    while colors.delay.len() < nodenum {
        let last = colors.delay.last().cloned().unwrap_or_default();
        colors.delay.push(last);
    }
    while colors.speed.len() < nodenum {
        let last = colors.speed.last().cloned().unwrap_or_default();
        colors.speed.push(last);
    }

    let mut tips = vec![
        "解锁(US)".to_string(),
        "失败".to_string(),
        "待解锁(HK)".to_string(),
        "超时".to_string(),
        "N/A".to_string(),
    ];
    for _ in 0..(nodenum as i64 - 5).unsigned_abs() as usize {
        tips.push("解锁".to_string());
    }

    // 每秒速度：每个节点 0..=10 根柱子（最后一列固定 15 根，展示满格）。
    let mut rng = Lcg::new(0x5EED_1234);
    let mut per_sec: Vec<CellValue> = (0..nodenum)
        .map(|_| {
            let count = rng.range(0, 10);
            let bars: Vec<String> = (0..count).map(|j| (j as f64 * 50.0).to_string()).collect();
            CellValue::Nested(bars)
        })
        .collect();
    if let Some(last) = per_sec.last_mut() {
        let label = colors.speed.last().map(|c| c.label).unwrap_or(0.0);
        *last = CellValue::Nested(vec![label.to_string(); 15]);
    }

    let mut table = InfoTable::new();
    table.insert(
        "节点名称",
        (0..nodenum)
            .map(|i| CellValue::scalar(format!("🚩节点{i} --> {}", tips.get(i).cloned().unwrap_or_default())))
            .collect(),
    );
    table.insert(
        "类型",
        (0..nodenum)
            .map(|i| CellValue::scalar(protocols[i % protocols.len()]))
            .collect(),
    );
    table.insert(
        "HTTPS延迟",
        colors
            .delay
            .iter()
            .map(|c| CellValue::scalar(format!("{}ms", c.label as i64)))
            .collect(),
    );
    table.insert(
        "Netflix",
        (0..nodenum)
            .map(|i| CellValue::scalar(tips.get(i).cloned().unwrap_or_default()))
            .collect(),
    );
    let youtube: Vec<CellValue> = (0..nodenum)
        .map(|i| {
            if i + 1 == nodenum {
                CellValue::scalar("待解锁")
            } else {
                CellValue::scalar(tips.get(i).cloned().unwrap_or_default())
            }
        })
        .collect();
    table.insert("Youtube", youtube);
    table.insert(
        "平均速度",
        colors
            .speed
            .iter()
            .map(|c| CellValue::scalar(format!("{}MB", c.label)))
            .collect(),
    );
    table.insert(
        "最大速度",
        colors
            .speed
            .iter()
            .map(|c| {
                let extra = rng.range(0, 100) * rng.range(1, 10);
                CellValue::scalar(format!("{}MB", c.label + extra as f64))
            })
            .collect(),
    );
    table.insert("每秒速度", per_sec);

    image.color = Some(colors);
    let mut cfg = DrawConfig {
        image,
        resources_dir: resources_dir.to_path_buf(),
        app_version: koipy_core::VERSION.to_string(),
        ..DrawConfig::default()
    };
    cfg.sort = "订阅原序".to_string();
    cfg.slavereq.slave = Some(MiaoSpeedSlave {
        comment: "测试后端".to_string(),
        ..Default::default()
    });
    cfg.slavereq.task_site = "测试订阅".to_string();
    cfg.slavereq.task_name = "测试图片生成任务".to_string();
    cfg.timeused = "1".to_string();

    // 字体路径与任务出图同款解析：`resources_dir` 可能已经就是 `.../resources`。
    let raw = cfg.image.font.trim_start_matches("./");
    let candidate = resources_dir.join(raw);
    let font_path = if candidate.is_file() {
        candidate
    } else {
        resources_dir.join(raw.strip_prefix("resources/").unwrap_or(raw))
    };
    let font_bytes = std::fs::read(&font_path).map_err(|e| format!("读取字体 {} 失败: {e}", font_path.display()))?;
    let font = KoiFont::from_bytes(font_bytes, cfg.frontsize).map_err(|e| e.to_string())?;
    let draw = KoiDraw::new(KoiVariant::Koi, "节点名称", table, cfg, ExportLang::default(), font)
        .map_err(|e| e.to_string())?;
    let canvas = draw.render().map_err(|e| e.to_string())?;
    let size = canvas.size();
    let png = canvas.to_png().map_err(|e| e.to_string())?;
    timer.finish(size, nodenum, png.len());
    Ok(png)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn resources_dir() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../resources")
    }

    /// 示例图必须能渲染出来，且是合法 PNG。
    #[test]
    fn demo_png_renders() {
        let config = KoiConfig::default();
        let png = render_demo_png(&config, &resources_dir()).unwrap();
        assert_eq!(&png[..4], b"\x89PNG", "应为 PNG 魔数");
        assert!(png.len() > 10_000, "示例图太小: {}", png.len());
    }

    /// 配色为空时用内置默认色，不应 panic 或产出空图。
    #[test]
    fn demo_png_handles_empty_colors() {
        let mut config = KoiConfig::default();
        if let Some(color) = config.image.color.as_mut() {
            color.speed.clear();
            color.delay.clear();
        }
        let png = render_demo_png(&config, &resources_dir()).unwrap();
        assert_eq!(&png[..4], b"\x89PNG");
    }
}
