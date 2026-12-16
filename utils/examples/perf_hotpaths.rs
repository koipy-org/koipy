//! Measures offline subscription and report workloads with stable output fingerprints.

use std::fmt::Write;
use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

use koipy_core::cleaner::clash::ClashCleaner;
use koipy_core::export::color::STYLE_KEY;
use koipy_core::export::{
    Canvas, CellValue, DrawConfig, ExportLang, InfoTable, KoiDraw, KoiFont, KoiVariant, ProDraw, ProVariant, TopoDraw,
};
use koipy_core::subconvet;
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn measure<T>(
    label: &str,
    mut run: impl FnMut() -> Result<T>,
    fingerprint: impl FnOnce(T) -> Result<Vec<u8>>,
) -> Result<()> {
    let digest = Sha256::digest(fingerprint(run()?)?);
    let mut times = [0.0; 7];
    for time in &mut times {
        let start = Instant::now();
        let result = black_box(run()?);
        *time = start.elapsed().as_secs_f64() * 1000.0;
        drop(result);
    }
    times.sort_by(f64::total_cmp);
    println!("{label:24} {:10.3} ms  {digest:x}", times[times.len() / 2]);
    Ok(())
}

fn main() -> Result<()> {
    let mut lines = String::new();
    let mut yaml = String::from("proxies:\n");
    for i in 0..1000 {
        let region = if i % 3 == 0 { "JP" } else { "HK" };
        writeln!(
            yaml,
            "- {{name: {region}-{i}, type: ss, server: example.org, port: 443, cipher: aes-256-gcm, password: demo}}"
        )?;
        if i < 300 {
            writeln!(lines, "trojan://demo@example.org:443?security=tls#{region}-{i}")?;
        }
    }
    measure(
        "uri-to-yaml/300",
        || Ok(subconvet::convert(&lines, "ClashMeta", false)?),
        |s| Ok(s.into_bytes()),
    )?;
    measure(
        "uri-to-json/300",
        || Ok(subconvet::convert(&lines, "json", false)?),
        |s| Ok(s.into_bytes()),
    )?;
    measure(
        "clean+filter/1000",
        || {
            let mut cleaner = ClashCleaner::new(Some(&yaml), false);
            cleaner.try_node_filter("HK|JP", "-1[0-9]+$", false)?;
            Ok(cleaner.yaml)
        },
        |v| Ok(serde_json::to_vec(&v)?),
    )?;

    let mut cfg = DrawConfig {
        resources_dir: Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources"),
        clock_emoji_override: Some("🕐".into()),
        tz_override: Some("UTC".into()),
        no_footer: true,
        ..DrawConfig::default()
    };
    cfg.image.emoji.enable = false;
    let font = KoiFont::load(cfg.resources_dir.join("alibaba-Regular.otf"), cfg.frontsize)?;
    let pixels = |canvas: Canvas| Ok(canvas.into_image().into_raw());
    let mut table = InfoTable::new();
    let rows = 300;
    table.insert(
        "节点名称",
        (0..rows).map(|i| CellValue::scalar(format!("HK-{i}"))).collect(),
    );
    table.insert("HTTPS延迟", vec![CellValue::scalar("45ms"); rows]);
    table.insert("解锁", vec![CellValue::scalar("N/A"); rows]);
    let styles = serde_json::json!({"解锁": vec![serde_json::json!({"bg": "#aabbcc"}); rows]});
    table.insert(STYLE_KEY, vec![CellValue::scalar(styles.to_string())]);
    let draw = KoiDraw::new(
        KoiVariant::Koi,
        "节点名称",
        table,
        cfg.clone(),
        ExportLang::default(),
        font.clone(),
    )?;
    measure("styled/300", || Ok(draw.render()?), pixels)?;

    cfg.slavereq.contain_geo = true;
    let mut table = InfoTable::new();
    table.insert(
        "地区",
        (0..rows).map(|i| CellValue::scalar(format!("区{}", i / 10))).collect(),
    );
    table.insert(
        "簇",
        (0..rows).map(|i| CellValue::scalar((i / 5).to_string())).collect(),
    );
    table.insert("组织", vec![CellValue::scalar("Example"); rows]);
    table.insert(
        "节点名称",
        (0..rows).map(|i| CellValue::scalar(format!("HK-{i}"))).collect(),
    );
    let topo = KoiDraw::new(
        KoiVariant::TopoOutbound,
        "地区",
        table.clone(),
        cfg.clone(),
        ExportLang::default(),
        font.clone(),
    )?;
    measure("topo/300", || Ok(topo.render()?), pixels)?;
    table.insert("组织", vec![CellValue::nested(["Example", "Example"]); rows]);
    let pro = ProDraw::new(
        ProVariant::TopoOutboundPro,
        "地区",
        table,
        cfg.clone(),
        ExportLang::default(),
        font.clone(),
        vec!["A".into(), "B".into()],
    )?;
    measure("topo-pro/300x2", || Ok(pro.render()?), pixels)?;

    let mut inbound = InfoTable::new();
    let mut outbound = InfoTable::new();
    inbound.insert("地区", vec![CellValue::scalar("JP"); 40]);
    outbound.insert(
        "入口",
        (0..100).map(|i| CellValue::scalar((i / 10).to_string())).collect(),
    );
    outbound.insert("组织", vec![CellValue::scalar("Example"); 100]);
    let lang = ExportLang::default();
    measure(
        "topo-combined/40+100",
        || Ok(TopoDraw::render(&cfg, &lang, &font, &inbound, &outbound)?.0),
        pixels,
    )?;

    let mut sample = Canvas::new(768, 512, [255; 4]);
    for i in 0..8 {
        sample.draw_block(i * 96, 0, 94, 512, [120, 160, 210], [255, 255, 255], 255, true);
        sample.draw_str(i * 96, 20, "45ms", [20, 20, 20], &font, 42.0);
    }
    let sample = sample.into_image();
    measure(
        "quantize/768x512",
        || {
            let mut canvas = Canvas::from_image(sample.clone());
            canvas.quantize_256();
            Ok(canvas)
        },
        pixels,
    )
}
