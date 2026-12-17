#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Checks the structure and dimensions of rendered reports.

use koipy_core::config::model::{Color, ColorCfg, MiaoSpeedSlave};
use koipy_core::export::Canvas;
use koipy_core::export::config::{DrawConfig, ExportLang};
use koipy_core::export::data::{CellValue, InfoTable};
use koipy_core::export::font::KoiFont;
use koipy_core::export::koi_draw::{KoiDraw, KoiVariant};
use koipy_core::export::pro::{ProDraw, ProVariant};

const FONT: &[u8] = include_bytes!("../../resources/alibaba-Regular.otf");

fn resources_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../resources")
}

fn test_color_cfg() -> ColorCfg {
    let mk = |label: f64, name: &str, value: &str| Color {
        label,
        name: name.to_string(),
        value: value.to_string(),
        alpha: 255,
        end_color: "#ffffff".to_string(),
    };
    ColorCfg {
        delay: vec![
            mk(0.0, "d1", "#8d8b8e"),
            mk(50.0, "d3", "#e4f8f9"),
            mk(500.0, "d7", "#67c2cf"),
        ],
        speed: vec![
            mk(0.0, "s1", "#fae0e4"),
            mk(10.0, "s3", "#f9bec7"),
            mk(100.0, "s7", "#ff477e"),
        ],
        outColor: vec![mk(0.0, "o1", "#111111")],
        ..ColorCfg::default()
    }
}

fn test_cfg() -> DrawConfig {
    let mut cfg = DrawConfig::default();
    cfg.image.color = Some(test_color_cfg());
    cfg.image.emoji.enable = true;
    cfg.resources_dir = resources_dir();
    cfg.app_version = "2.1.1-dev-oracle".into();
    cfg.clock_emoji_override = Some("🕐".into());
    cfg.tz_override = Some("TZMASK".into());
    cfg.slavereq.task_name = "差分任务".into();
    cfg.slavereq.task_site = "example.com".into();
    cfg.slavereq.slave = Some(MiaoSpeedSlave {
        comment: "本地后端".into(),
        ..MiaoSpeedSlave::default()
    });
    cfg
}

fn basic_table() -> InfoTable {
    let mut t = InfoTable::new();
    t.insert(
        "序号",
        vec![CellValue::scalar("1"), CellValue::scalar("2"), CellValue::scalar("3")],
    );
    t.insert(
        "节点名称",
        vec![
            CellValue::scalar("节点甲 ✅"),
            CellValue::scalar("节点乙"),
            CellValue::scalar("节点丙超长名称测试用例"),
        ],
    );
    t.insert(
        "类型",
        vec![
            CellValue::scalar("vmess"),
            CellValue::scalar("hysteria2"),
            CellValue::scalar("shadowsocksr"),
        ],
    );
    t.insert(
        "HTTP(S)延迟",
        vec![
            CellValue::scalar("12.34ms"),
            CellValue::scalar("987.6ms"),
            CellValue::scalar("N/A"),
        ],
    );
    t.insert(
        "每秒速度",
        vec![
            CellValue::scalar("12.34MB/s"),
            CellValue::scalar("3.2KB/s"),
            CellValue::scalar("N/A"),
        ],
    );
    t.insert(
        "栈",
        vec![CellValue::scalar("46"), CellValue::scalar("6"), CellValue::scalar("no")],
    );
    t.insert(
        "地区解锁",
        vec![
            CellValue::Nested(vec!["解锁".into(), "N/A".into()]),
            CellValue::Nested(vec!["待解".into(), "失败".into()]),
            CellValue::Nested(vec!["失败".into(), "失败".into()]),
        ],
    );
    t
}

/// 统计矩形区域内与背景色不同的不透明像素数。
fn non_background_pixels(img: &Canvas, x0: i64, y0: i64, x1: i64, y1: i64, bg: [u8; 3]) -> usize {
    let mut count = 0usize;
    for y in y0.max(0)..y1.min(img.height() as i64) {
        for x in x0.max(0)..x1.min(img.width() as i64) {
            let p = img.get_pixel(x as u32, y as u32);
            if p[3] == 255 && (p[0] != bg[0] || p[1] != bg[1] || p[2] != bg[2]) {
                count += 1;
            }
        }
    }
    count
}

/// 回归：水印配置必须真正画到图上，且**按 `watermark.alpha` 半透明叠加**。
///
/// 曾经的 bug：`draw_watermark` 用 `draw_str` 画在 alpha 全 0 的透明底上，
/// 只写了 RGB、alpha 仍是 0，最后 `alpha_composite` 合了个寂寞 —— 配置怎么改都看不出来。
#[test]
fn watermark_is_rendered_with_alpha() {
    let render = |enable: bool| {
        let mut cfg = test_cfg();
        cfg.image.watermark.enable = enable;
        cfg.image.watermark.text = "koipy".into();
        cfg.image.watermark.alpha = 32;
        cfg.image.watermark.size = 64;
        let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
        KoiDraw::new(
            KoiVariant::Koi,
            "节点名称",
            basic_table(),
            cfg,
            ExportLang::default(),
            font,
        )
        .unwrap()
        .render()
        .unwrap()
    };

    let plain = render(false);
    let marked = render(true);
    assert_eq!(plain.size(), marked.size());

    let mut changed = 0usize;
    let mut over_bg = 0usize;
    let mut strong = 0usize;
    let mut min_channel = 255u8;
    for y in 0..plain.height() {
        for x in 0..plain.width() {
            let a = plain.get_pixel(x, y);
            let b = marked.get_pixel(x, y);
            if a != b {
                changed += 1;
                // 只统计「白底上」的变化：黑字上的水印仍是黑的，不能拿来判断 alpha。
                if a[0] == 255 && a[1] == 255 && a[2] == 255 {
                    over_bg += 1;
                    min_channel = min_channel.min(b[0]);
                    if b[0] < 240 {
                        strong += 1;
                    }
                }
            }
        }
    }
    assert!(changed > 5_000, "开启水印后应有大量像素变化，实际 {changed}");
    assert!(over_bg > 2_000, "水印应覆盖到背景区域，实际 {over_bg}");
    // alpha=32 叠在白底上 → 约 255*(1-32/255)=223，绝不该是纯黑（0）。
    assert!(
        min_channel >= 150,
        "水印应半透明叠加，白底上最暗通道 {min_channel} 太小（alpha 未生效？）"
    );
    // 笔画中心才该压到 ~223；边缘抗锯齿是 254 这种浅色，所以按「明显变暗」的像素数断言。
    assert!(strong > 1_000, "水印笔画应有可见痕迹，实际明显变暗像素 {strong}");
}

/// 回归：`image.endColorsSwitch` 关闭时必须画纯色块，不能继续渐变。
///
/// 曾经 5 处色块（速度块 / 普通列 / 百分比条 / Pro 两处）都直接调
/// `Canvas::gradient_block`，`KoiDraw::end_color_flag` 读进来了却没人用。
#[test]
fn end_colors_switch_disables_gradient() {
    let render = |grad: bool| {
        let mut cfg = test_cfg();
        cfg.image.endColorsSwitch = grad;
        let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
        let kd = KoiDraw::new(
            KoiVariant::Koi,
            "节点名称",
            basic_table(),
            cfg,
            ExportLang::default(),
            font,
        )
        .unwrap();
        (kd.width_list.clone(), kd.cfg.linespace, kd.render().unwrap())
    };

    let (_, _, off) = render(false);
    let (_, _, on) = render(true);

    // 延迟列首行的配色 value=#8d8b8e、end_color=#ffffff：
    // 纯色块整块都是 #8d8b8e；渐变块只有首行接近它，其余逐行变浅。
    let solid_hits = |img: &Canvas| -> usize {
        (0..img.width())
            .flat_map(|x| (0..img.height()).map(move |y| (x, y)))
            .filter(|(x, y)| {
                let p = img.get_pixel(*x, *y);
                p[0] == 0x8d && p[1] == 0x8b && p[2] == 0x8e
            })
            .count()
    };
    let (off_hits, on_hits) = (solid_hits(&off), solid_hits(&on));
    assert!(
        off_hits > on_hits * 2,
        "关闭渐变后应出现大面积纯色块（off={off_hits}, on={on_hits}）"
    );
}

#[test]
fn koi_basic_render_structure() {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let kd = KoiDraw::new(
        KoiVariant::Koi,
        "节点名称",
        basic_table(),
        test_cfg(),
        ExportLang::default(),
        font,
    )
    .unwrap();

    assert!(kd.width > 1000, "宽度应随内容展开，实际 {}", kd.width);
    assert_eq!(kd.height, 520);

    let img = kd.render().unwrap();
    assert_eq!(
        img.size(),
        (kd.width as u32, kd.height as u32),
        "画布尺寸应等于布局尺寸"
    );

    let bg: [u8; 3] = [255, 255, 255];
    let ls = kd.cfg.linespace;
    let xline = [0xE1, 0xE1, 0xE1]; // DrawConfig 默认 xline_c

    // Sample the single-pixel divider below the header.
    let mut hits = 0;
    let samples = 50;
    for i in 0..samples {
        let x = (i as i64 + 1) * kd.width / (samples as i64 + 1);
        let p = img.get_pixel(x as u32, ls as u32);
        if p[0] == xline[0] && p[1] == xline[1] && p[2] == xline[2] && p[3] == 255 {
            hits += 1;
        }
    }
    assert!(hits >= samples * 4 / 5, "分隔线覆盖带应大量命中，命中 {hits}/{samples}");

    // 标题行有中文墨水（感知阈值：不比对字形，只验墨水存在）。
    let ink = non_background_pixels(&img, 0, 0, kd.width, ls, bg);
    assert!(ink > 100, "标题区墨水像素 {ink} 应 > 100");

    // 表头文字有墨水。
    let header_ink = non_background_pixels(&img, 0, ls, kd.width, ls * 2, bg);
    assert!(header_ink > 100, "表头墨水像素 {header_ink} 应 > 100");
}

#[test]
fn koi_basic_render_png_and_emoji() {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let kd = KoiDraw::new(
        KoiVariant::Koi,
        "节点名称",
        basic_table(),
        test_cfg(),
        ExportLang::default(),
        font,
    )
    .unwrap();

    let rendered = kd.render_png().unwrap();
    assert_eq!(rendered.size, (kd.width as u32, kd.height as u32));
    assert_eq!(&rendered.png[..4], b"\x89PNG", "应为 PNG 魔数");
}

/// Verifies that caching a logo preserves the rendered pixels.
#[test]
fn logo_cache_is_output_preserving() {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let kd = KoiDraw::new(
        KoiVariant::Koi,
        "节点名称",
        basic_table(),
        test_cfg(),
        ExportLang::default(),
        font,
    )
    .unwrap();

    let cold = kd.render_png().unwrap().png;
    for i in 0..2 {
        let warm = kd.render_png().unwrap().png;
        assert_eq!(cold, warm, "第 {i} 次热缓存渲染与冷缓存不一致：缓存改变了输出");
    }
}

/// 解码 render_png 产物为 RgbaImage（尾处理 invert/compress 在 render_png 的 finalize 中生效）。
fn decode_png(png: &[u8]) -> image::RgbaImage {
    image::load_from_memory(png).expect("decode png").to_rgba8()
}

fn decode_plain() -> image::RgbaImage {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    decode_png(
        &KoiDraw::new(
            KoiVariant::Koi,
            "节点名称",
            basic_table(),
            test_cfg(),
            ExportLang::default(),
            font,
        )
        .unwrap()
        .render_png()
        .unwrap()
        .png,
    )
}

fn decode_inverted() -> image::RgbaImage {
    let mut cfg = test_cfg();
    cfg.image.invert = true;
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    decode_png(
        &KoiDraw::new(
            KoiVariant::Koi,
            "节点名称",
            basic_table(),
            cfg,
            ExportLang::default(),
            font,
        )
        .unwrap()
        .render_png()
        .unwrap()
        .png,
    )
}

#[test]
fn invert_tail_inverts_rgb() {
    let plain = decode_plain();
    let inverted = decode_inverted();

    assert_eq!(plain.dimensions(), inverted.dimensions());
    let mut total = 0;
    let mut complement = 0;
    for y in (0..plain.height()).step_by(7) {
        for x in (0..plain.width()).step_by(7) {
            let a = plain.get_pixel(x, y);
            let b = inverted.get_pixel(x, y);
            if a[3] != 255 {
                continue;
            }
            total += 1;
            if a[0] as u16 + b[0] as u16 == 255 {
                complement += 1;
            }
        }
    }
    assert!(total > 1000, "采样点过少: {total}");
    let ratio = complement as f64 / total as f64;
    assert!(ratio >= 0.9, "互补点占比 {ratio:.3} 应 >= 0.9");
}

#[test]
fn compress_tail_quantizes() {
    let plain = decode_plain();
    let mut cfg = test_cfg();
    cfg.image.compress = true;
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let quantized = decode_png(
        &KoiDraw::new(
            KoiVariant::Koi,
            "节点名称",
            basic_table(),
            cfg,
            ExportLang::default(),
            font,
        )
        .unwrap()
        .render_png()
        .unwrap()
        .png,
    );

    assert_eq!(plain.dimensions(), quantized.dimensions());
    // Allow small color shifts after palette reduction.
    let p = quantized.get_pixel(1, 1);
    assert!(
        p[0] >= 200 && p[1] >= 200 && p[2] >= 200,
        "量化后背景应仍近白，实际 {p:?}"
    );
}

#[test]
fn koi_pro_renders_each_backend_speed_series() {
    for key in ["每秒速度", "每秒上行速度"] {
        let mut table = InfoTable::new();
        table.insert("序号", vec![CellValue::scalar("1")]);
        table.insert("节点名称", vec![CellValue::scalar("node")]);
        table.insert(
            key,
            vec![CellValue::nested([
                "['500.1', '0', '500.1', '0']",
                "['0', '500.1', '0', '500.1']",
                "['500.1', '0']",
            ])],
        );
        let pro = ProDraw::new(
            ProVariant::KoiPro,
            "节点名称",
            table,
            test_cfg(),
            ExportLang::default(),
            KoiFont::from_bytes(FONT.to_vec(), 38).unwrap(),
            vec!["A".into(), "B".into(), "C".into()],
        )
        .unwrap();
        let img = pro.render().unwrap();
        let col = pro.get_key_list().iter().position(|k| k == key).unwrap();
        let left: i64 = pro.width_list[..col].iter().sum();
        let step = pro.cfg.speed_block_width;
        for row in 0..3 {
            let y = (row + 2) * pro.cfg.linespace + pro.cfg.linespace / 2;
            let pixel = |i: i64| img.get_pixel((left + i * step + step / 2) as u32, y as u32);
            assert_ne!(pixel(0), pixel(1), "{key} row {row}");
            assert!(pro.width_list[col] >= 4 * step);
            assert_eq!(pixel(2), if row == 2 { pixel(1) } else { pixel(0) });
            assert_eq!(pixel(3), pixel(1));
        }
    }
}

#[test]
fn koi_pro_render_structure() {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let names = vec!["节点A-1".to_string(), "节点A-2".to_string()];

    let mut t = InfoTable::new();
    t.insert("序号", vec![CellValue::scalar("1")]);
    t.insert(
        "节点名称",
        vec![CellValue::Nested(vec!["节点A-1".into(), "节点A-2".into()])],
    );
    t.insert("类型", vec![CellValue::Nested(vec!["vmess".into(), "ss".into()])]);
    t.insert(
        "HTTP(S)延迟",
        vec![CellValue::Nested(vec!["56.78ms".into(), "1.2ms".into()])],
    );
    t.insert(
        "每秒速度",
        vec![CellValue::Nested(vec!["12.34MB/s".into(), "99ms".into()])],
    );
    t.insert("后端", vec![CellValue::Nested(names.clone())]);

    let pro = ProDraw::new(
        ProVariant::KoiPro,
        "节点名称",
        t,
        test_cfg(),
        ExportLang::default(),
        font,
        names,
    )
    .unwrap();
    let img = pro.render().unwrap();

    // 尺寸精确（构造期已按 Pro 语义重算）。
    assert_eq!(
        img.size(),
        (pro.inner.width as u32, pro.inner.height as u32),
        "Pro 画布尺寸应等于布局尺寸"
    );
    assert!(img.width() > 1000, "Pro 宽度应随后端列展开");
}

#[test]
fn twemoji_assets_resolvable() {
    let source = koipy_core::export::TwemojiLocalSource::new(resources_dir());
    // ✅ (2705) 与 🕐 (1f550) 都是导出图常用 emoji。
    assert!(source.get_file_path("✅").is_some(), "✅ 资源应存在");
    assert!(source.get_file_path("🕐").is_some(), "🕐 资源应存在");
    assert!(source.get_file_path("🧬").is_some(), "🧬 资源应存在");
}

fn single_node(text: &str) -> InfoTable {
    let mut table = InfoTable::new();
    table.insert("节点名称", vec![CellValue::scalar(text)]);
    table
}

fn ink_bounds(img: &Canvas, left: i64, right: i64, top: i64, height: i64) -> (i64, i64) {
    let mut ink = (0..height).filter(|dy| (left..right).any(|x| img.get_pixel(x as u32, (top + dy) as u32)[0] < 210));
    (ink.next().unwrap(), ink.next_back().unwrap() + 1)
}

fn assert_centered((top, bottom): (i64, i64), height: i64) {
    assert!(
        (top + bottom - height).abs() <= 3,
        "ink {top}..{bottom} within {height}"
    );
}

#[test]
fn text_and_emoji_center_and_shift_independently() {
    use koipy_core::export::font::TextMeter;
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let render = |height, font_offset, emoji_offset| {
        let mut cfg = test_cfg();
        cfg.linespace = height;
        cfg.image.fontOffsetY = font_offset;
        cfg.image.emojiOffsetY = emoji_offset;
        // The turtle sprite has substantial transparent padding above the shell.
        let draw = KoiDraw::new(
            KoiVariant::Koi,
            "节点名称",
            single_node("Hg中 🐢"),
            cfg,
            ExportLang::default(),
            font.clone(),
        )
        .unwrap();
        let img = draw.render().unwrap();
        assert_eq!(draw.cfg.linespace, height);
        let left = draw.width_list[0] + 10;
        let split = left + font.text_width("Hg中 ");
        (
            ink_bounds(&img, left, split, 2 * height, height),
            ink_bounds(&img, split, split + font.size(), 2 * height, height),
        )
    };
    for height in [65, 90] {
        let (text, emoji) = render(height, 0, 0);
        assert_centered(text, height);
        assert_centered(emoji, height);
        assert_eq!(render(height, 5, 0), ((text.0 + 5, text.1 + 5), emoji));
        assert_eq!(render(height, 0, -4), (text, (emoji.0 - 4, emoji.1 - 4)));
    }
}

#[test]
fn multiline_cells_and_backend_names_expand_rows() {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let text = "Hg中 ✅\nHg中 ✅";
    let draw = KoiDraw::new(
        KoiVariant::Koi,
        "节点名称",
        single_node(text),
        test_cfg(),
        ExportLang::default(),
        font.clone(),
    )
    .unwrap();
    let img = draw.render().unwrap();
    let height = draw.cfg.linespace;
    assert!(height > 65);
    let left = draw.width_list[0] + 10;
    let bounds = ink_bounds(&img, left, left + 100, 2 * height, height);
    assert_centered(bounds, height);
    assert!(bounds.0 >= 2 && bounds.1 <= height - 2 && bounds.1 - bounds.0 > 65);

    let pro = ProDraw::new(
        ProVariant::KoiPro,
        "节点名称",
        single_node("Hg中"),
        test_cfg(),
        ExportLang::default(),
        font,
        vec![text.into(), "B".into()],
    )
    .unwrap();
    assert_eq!(pro.cfg.linespace, height);
    let left = pro.width_list[0] + 10;
    assert_centered(
        ink_bounds(&pro.render().unwrap(), left, left + 100, 2 * height, 2 * height),
        2 * height,
    );
}

#[test]
fn topology_removes_two_measured_inbound_footer_rows() {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let cfg = test_cfg();
    let lang = ExportLang::default();
    let mut inbound = InfoTable::new();
    inbound.insert("地区", vec![CellValue::scalar("香港\n香港\n香港")]);
    let mut outbound = InfoTable::new();
    outbound.insert("入口", vec![CellValue::scalar("1")]);
    let (img, _) = koipy_core::export::pro::TopoDraw::render(&cfg, &lang, &font, &inbound, &outbound).unwrap();
    let draw = KoiDraw::new(KoiVariant::TopoInbound, "地区", inbound, cfg.clone(), lang, font).unwrap();
    assert!(draw.cfg.linespace > cfg.linespace);
    assert_eq!(i64::from(img.height()), 3 * draw.cfg.linespace + 5 * cfg.linespace);
}
