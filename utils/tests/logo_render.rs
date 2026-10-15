#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! DRAW-04 渲染结构断言：logo 绘制 / draw_type 集成 / 动画帧。
//! HANDOFF §7：栅格自绘不与 PIL 像素级比对，断言结构不变量。

use std::path::PathBuf;

use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::export::anime::KoiAnimeDraw;
use koipy_core::export::config::{DrawConfig, ExportLang};
use koipy_core::export::data::{CellValue, InfoTable};
use koipy_core::export::font::KoiFont;
use koipy_core::export::koi_draw::{KoiDraw, KoiVariant};

const FONT: &[u8] = include_bytes!("../../resources/alibaba-Regular.otf");

fn resources_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../resources")
}

fn test_cfg() -> DrawConfig {
    let mut cfg = DrawConfig::default();
    cfg.image.logo = true;
    cfg.resources_dir = resources_dir();
    cfg.app_version = "2.1.1-dev-oracle".into();
    cfg.clock_emoji_override = Some("🕐".into());
    cfg.tz_override = Some("TZMASK".into());
    cfg.slavereq.task_name = "测试任务".into();
    cfg.slavereq.task_site = "example.com".into();
    cfg.slavereq.slave = Some(MiaoSpeedSlave {
        comment: "本地后端".into(),
        ..MiaoSpeedSlave::default()
    });
    cfg
}

fn basic_table(types: &[&str]) -> InfoTable {
    let mut t = InfoTable::new();
    t.insert(
        "节点名称",
        types.iter().map(|s| CellValue::scalar(s.to_string())).collect(),
    );
    t.insert("类型", types.iter().map(|s| CellValue::scalar(s.to_string())).collect());
    t
}

fn count_non_transparent(img: &image::RgbaImage) -> usize {
    img.pixels().filter(|p| p.0[3] > 0).count()
}

#[test]
fn logo_draws_have_expected_sizes() {
    let dir = resources_dir();
    let expected: &[(&str, (u32, u32))] = &[
        ("hysteria", (442, 323)),
        ("miu", (512, 512)),
        ("shadowsocks", (1000, 1086)),
        ("shadowsocksr", (1000, 1086)),
        ("ssh", (1000, 1000)),
        ("surge", (1000, 1000)),
        ("sudoku", (1000, 1000)),
        ("xray", (1000, 1000)),
    ];
    for (name, want) in expected {
        let img = match *name {
            "hysteria" => koipy_core::logo::hysteria::draw(&dir, Some("#aed0ee")).unwrap(),
            "miu" => koipy_core::logo::miu::draw(&dir).unwrap(),
            "shadowsocks" => koipy_core::logo::shadowsocks::draw(&dir, false, None, Some("#aed0ee")).unwrap(),
            "shadowsocksr" => koipy_core::logo::shadowsocks::draw(&dir, true, Some("#e482a3"), None).unwrap(),
            "ssh" => koipy_core::logo::ssh::draw(&dir, false, None).unwrap(),
            "surge" => koipy_core::logo::surge::draw(&dir, false, None, None).unwrap(),
            "sudoku" => koipy_core::logo::sudoku::draw(&dir, false).unwrap(),
            "xray" => koipy_core::logo::xray::draw(&dir, Some("#aed0ee"), None).unwrap(),
            _ => unreachable!(),
        };
        assert_eq!(img.dimensions(), *want, "{name} 尺寸不符");
        assert!(count_non_transparent(&img) > 100, "{name} 几乎没有墨水");
    }
}

#[test]
fn asset_logos_are_non_empty() {
    let dir = resources_dir();
    let vmess = koipy_core::logo::vmess::draw(&dir, Some("#aed0ee")).unwrap();
    let wg = koipy_core::logo::wireguard::draw(&dir, None).unwrap();
    assert!(count_non_transparent(&vmess) > 100);
    assert!(count_non_transparent(&wg) > 100);
    // 缺失资源文件时报原版文案
    let empty = std::path::Path::new("/");
    let err = koipy_core::logo::vmess::draw(empty, None).unwrap_err().to_string();
    assert!(err.contains("Vmess logo not found"), "{err}");
}

#[test]
fn mirror_tool_flips_pixels() {
    let mut img = image::RgbaImage::new(4, 2);
    img.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
    let m = koipy_core::logo::raster::mirror(&img);
    assert_eq!(m.get_pixel(3, 0).0, [255, 0, 0, 255]);
    assert_eq!(m.get_pixel(0, 0).0, [0, 0, 0, 0]);
}

#[test]
fn contrast_outline_added_on_low_contrast_bg() {
    let dir = resources_dir();
    // 白底 + 白色 logo（color 参数指定白色）→ ensure_contrast 走 vmess 路径
    let img = koipy_core::logo::vmess::draw(&dir, Some("#FFFFFF")).unwrap();
    assert!(count_non_transparent(&img) > 100);
    // pick_contrast 背景判定
    assert!(koipy_core::logo::contrast::is_light_color("#FFFFFF").unwrap());
    assert_eq!(
        koipy_core::logo::contrast::pick_contrast_color_safe(Some("#FFFFFF"), "#000", "#FFFFFF", "#000000"),
        "#000000"
    );
}

#[test]
fn draw_type_renders_with_protocol_logos() {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let mut table = basic_table(&["vless", "hysteria2", "vmess"]);
    table.insert("序号", (1..=3).map(|i| CellValue::scalar(i.to_string())).collect());
    let mut cfg = test_cfg();
    cfg.basedata_num = 3;
    let draw = KoiDraw::new(KoiVariant::Koi, "节点名称", table, cfg, ExportLang::default(), font).unwrap();
    let canvas = draw.render().unwrap();
    assert_eq!(canvas.size().0, draw.width.max(1) as u32);
    assert_eq!(canvas.size().1, draw.height.max(1) as u32);
    // logo 已缓存到 resources/image（缓存文件名带 background/color 参数）
    let image_dir = resources_dir().join("image");
    let has_xray_cache = std::fs::read_dir(&image_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().starts_with("xray_"));
    assert!(has_xray_cache, "xray logo 缓存应生成于 {:?}", image_dir);
}

#[test]
fn anime_frame_bytes_are_rgb24() {
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let mut table = basic_table(&["vmess", "ssh"]);
    table.insert("序号", (1..=2).map(|i| CellValue::scalar(i.to_string())).collect());
    let mut cfg = test_cfg();
    cfg.basedata_num = 2;
    let draw = KoiDraw::new(KoiVariant::Koi, "节点名称", table, cfg, ExportLang::default(), font).unwrap();
    let anime = KoiAnimeDraw::new(draw);
    assert!(anime.is_anime());
    let (w, h, bytes) = anime.render_frame_bytes(0).unwrap();
    assert_eq!(bytes.len(), (w * h * 3) as usize, "帧应为 RGB24 字节流");
    let (w2, h2, bytes2) = anime.render_frame_bytes(7).unwrap();
    assert_eq!((w, h), (w2, h2), "各帧尺寸一致");
    assert_eq!(bytes.len(), bytes2.len());
}

#[test]
fn video_errors_when_ffmpeg_missing() {
    // 本机无 ffmpeg：spawn 失败应返回原版同文案错误；若环境装了 ffmpeg 则跳过
    if which_ffmpeg() {
        return;
    }
    let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
    let mut table = basic_table(&["vmess"]);
    table.insert("序号", vec![CellValue::scalar("1")]);
    let mut cfg = test_cfg();
    cfg.basedata_num = 1;
    let draw = KoiDraw::new(KoiVariant::Koi, "节点名称", table, cfg, ExportLang::default(), font).unwrap();
    let anime = KoiAnimeDraw::new(draw);
    let out_dir = std::env::temp_dir();
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(anime.draw_video(&out_dir, 2, 30));
    let msg = match err {
        Err(e) => e.to_string(),
        Ok(_) => panic!("无 ffmpeg 时应报错"),
    };
    assert!(msg.contains("FFmpeg"), "错误文案应与原版一致: {msg}");
}

fn which_ffmpeg() -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|p| {
        #[cfg(windows)]
        {
            p.join("ffmpeg.exe").is_file()
        }
        #[cfg(not(windows))]
        {
            p.join("ffmpeg").is_file()
        }
    })
}
