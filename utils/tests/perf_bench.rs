#![allow(clippy::all, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! 临时性能基准：koipy-rust 侧，与 `perf-bench-python.py` 逐操作对齐。
//! 跑完即删（脚本留存 `.workbuddy-ai/tools/perf-bench-rust.rs.txt`）。
//!
//! 运行：
//! ```text
//! PERF_CONFIG=<sanitized config> PERF_OUT=<结果 json> \
//!   cargo test --release -p koipy-core --test perf_bench -- --nocapture --test-threads=1
//! ```

use std::time::Instant;

use koipy_core::cleaner::ResultCleaner;
use koipy_core::config::loader::load_file;
use koipy_core::config::{
    remove_none_values, rename_to_internal, rename_to_internal_deep, rename_to_obj, rename_to_yaml,
    rename_to_yaml_deep,
};
use koipy_core::export::config::{DrawConfig, ExportLang};
use koipy_core::export::data::{CellValue, InfoTable};
use koipy_core::export::font::KoiFont;
use koipy_core::export::koi_draw::{KoiDraw, KoiVariant};
use koipy_core::localization::LanguagePack;
use koipy_core::localization::markdown::parse_markdown;
use koipy_core::logo::raster;
use koipy_core::logo::vmess as vmess_logo;
use koipy_core::subconvet::parsers::{SubscriptionParser, parse_line};
use serde_json::{Map, Value};

const LINES: &str = include_str!("../../tests/fixtures/subscription_lines.txt");
const DOCS: &str = include_str!("../../tests/fixtures/subscription_docs.json");
const EXAMPLE: &str = include_str!("../../resources/config.example.yaml");
const RESULT_CASES: &str = include_str!("../../tests/fixtures/result_cleaner_cases.json");
const MARKDOWN_CASES: &str = include_str!("../../tests/fixtures/markdown_cases.json");
const ZH_CN: &str = include_str!("../../resources/localization/zh-CN.yml");
const FONT: &[u8] = include_bytes!("../../resources/alibaba-Regular.otf");

const ITERS_SUBCONVET: usize = 50;
const ITERS_CONFIG: usize = 100;
const ITERS_LOAD: usize = 50;
const ITERS_CLEANER: usize = 100;
const ITERS_MARKDOWN: usize = 100;
const ITERS_DRAW: usize = 10;
const ITERS_LOGO: usize = 5;
const LOGO_CALLS: usize = 30;
const WARMUP: usize = 3;

fn resources_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../resources")
}

fn stats(samples: &[f64], iters: usize) -> Value {
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = if sorted.len() % 2 == 1 {
        sorted[sorted.len() / 2]
    } else {
        (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
    };
    let min = sorted.first().copied().unwrap_or(0.0);
    let mean = samples.iter().sum::<f64>() / samples.len().max(1) as f64;
    serde_json::json!({
        "median_ms": median * 1000.0,
        "min_ms": min * 1000.0,
        "mean_ms": mean * 1000.0,
        "iters": iters,
    })
}

fn bench<F: FnMut()>(out: &mut Map<String, Value>, name: &str, mut f: F, iters: usize, warmup: usize) {
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let s = Instant::now();
        f();
        samples.push(s.elapsed().as_secs_f64());
    }
    out.insert(name.to_string(), stats(&samples, iters));
    let mut sorted = samples.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_ms = if sorted.len() % 2 == 1 {
        sorted[sorted.len() / 2]
    } else {
        (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
    } * 1000.0;
    let min_ms = sorted.first().copied().unwrap_or(0.0) * 1000.0;
    println!("  {name:34} median {median_ms:9.3} ms  min {min_ms:9.3} ms  (n={iters})");
}

fn lang() -> std::sync::Arc<LanguagePack> {
    std::sync::Arc::new(LanguagePack::from_yaml_str(ZH_CN).unwrap())
}

fn test_color_cfg() -> koipy_core::config::model::ColorCfg {
    use koipy_core::config::model::Color;
    let mk = |label: f64, name: &str, value: &str| Color {
        label,
        name: name.to_string(),
        value: value.to_string(),
        alpha: 255,
        end_color: "#ffffff".to_string(),
    };
    koipy_core::config::model::ColorCfg {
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
        ..Default::default()
    }
}

fn test_cfg() -> DrawConfig {
    let mut cfg = DrawConfig::default();
    cfg.image.color = Some(test_color_cfg());
    cfg.image.emoji.enable = std::env::var("BENCH_EMOJI").map(|v| v != "0").unwrap_or(true);
    cfg.resources_dir = resources_dir();
    cfg.app_version = "2.1.1-dev-oracle".into();
    cfg.clock_emoji_override = Some("🕐".into());
    cfg.tz_override = Some("TZMASK".into());
    cfg.slavereq.task_name = "基准任务".into();
    cfg.slavereq.task_site = "example.com".into();
    cfg.slavereq.slave = Some(koipy_core::config::model::MiaoSpeedSlave {
        comment: "本地后端".into(),
        ..Default::default()
    });
    cfg
}

/// 与 Python 侧 bench 相同的「N 节点 × 8 列」表。
fn big_table(n: usize) -> InfoTable {
    let mut t = InfoTable::new();
    t.insert("序号", (1..=n).map(|i| CellValue::scalar(i.to_string())).collect());
    t.insert(
        "节点名称",
        (1..=n)
            .map(|i| CellValue::scalar(format!("🇭🇰香港 {i:02} | 1x 中转超长名称")))
            .collect(),
    );
    t.insert(
        "类型",
        (1..=n)
            .map(|i| CellValue::scalar(if i % 3 == 0 { "vmess" } else { "hysteria2" }))
            .collect(),
    );
    t.insert(
        "HTTP(S)延迟",
        (1..=n).map(|i| CellValue::scalar(format!("{}ms", 100 + i * 7))).collect(),
    );
    t.insert(
        "每秒速度",
        (1..=n)
            .map(|i| {
                CellValue::Nested(vec![format!("{}", i % 40), "20.5".into(), "200.0".into()])
            })
            .collect(),
    );
    t.insert("栈", (1..=n).map(|i| CellValue::scalar((i % 10).to_string())).collect());
    t.insert(
        "地区解锁",
        (1..=n)
            .map(|i| {
                CellValue::scalar(if i % 3 == 0 {
                    "解锁"
                } else if i % 3 == 1 {
                    "待解"
                } else {
                    "失败"
                })
            })
            .collect(),
    );
    t.insert(
        "流媒体",
        (1..=n)
            .map(|i| CellValue::scalar(if i % 2 == 0 { "Netflix" } else { "Disney" }))
            .collect(),
    );
    t
}

#[test]
fn perf_bench_all() {
    let mut out: Map<String, Value> = Map::new();

    // ---- 订阅解析 ----
    {
        let lines: Vec<&str> = LINES.split('\n').filter(|l| !l.trim().is_empty()).collect();
        let docs: Value = serde_json::from_str(DOCS).unwrap();
        let doc_list = docs.as_array().cloned().unwrap_or_default();

        let mut run = || {
            for raw in &lines {
                let _ = parse_line(raw);
            }
            for doc in &doc_list {
                let text = doc.get("text").and_then(|v| v.as_str()).unwrap_or_default();
                let strict = doc.get("strict").and_then(|v| v.as_bool()).unwrap_or(false);
                let _ = SubscriptionParser::new(strict).parse_document(text);
            }
        };
        bench(&mut out, "subconvet_parse", &mut run, ITERS_SUBCONVET, 5);
    }

    // ---- 配置规范化 ----
    {
        let value: serde_yaml::Value = serde_yaml::from_str(EXAMPLE).unwrap();
        bench(&mut out, "config_norm_rename_to_internal", || { let _ = rename_to_internal(&value); }, ITERS_CONFIG, WARMUP);
        bench(
            &mut out,
            "config_norm_rename_keep_none",
            || { let _ = rename_to_obj(&value, false, true); },
            ITERS_CONFIG,
            WARMUP,
        );
        bench(&mut out, "config_norm_rename_to_yaml", || { let _ = rename_to_yaml(&value); }, ITERS_CONFIG, WARMUP);
        bench(&mut out, "config_norm_remove_none", || { let _ = remove_none_values(&value); }, ITERS_CONFIG, WARMUP);
        bench(
            &mut out,
            "config_norm_deep_rename_in",
            || { let _ = rename_to_internal_deep(&value); },
            ITERS_CONFIG,
            WARMUP,
        );
        bench(
            &mut out,
            "config_norm_deep_rename_yaml",
            || {
                let internal = rename_to_internal_deep(&value);
                let _ = rename_to_yaml_deep(&internal);
            },
            ITERS_CONFIG,
            WARMUP,
        );
    }

    // ---- 配置文件加载（脱敏副本，与 Python 同一文件）----
    {
        let path = std::env::var("PERF_CONFIG").expect("需要 PERF_CONFIG 指向脱敏配置");
        let _ = load_file(&path).unwrap();
        bench(&mut out, "config_load_file", || { let _ = load_file(&path).unwrap(); }, ITERS_LOAD, 5);
    }

    // ---- 结果清洗 ----
    {
        let cases: Value = serde_json::from_str(RESULT_CASES).unwrap();
        let case_list = cases["cases"].as_array().cloned().unwrap_or_default();
        let pack = lang();

        let mut run = || {
            for case in &case_list {
                let data = case["data"].as_object().cloned().unwrap_or_default();
                let fmt = case["speedFormat"].as_str().unwrap_or("byte/decimal");
                let sort = case["sort"].as_str().unwrap_or("");
                ResultCleaner::new(pack.clone(), fmt).start(data, sort);
            }
        };
        bench(&mut out, "result_cleaner", &mut run, ITERS_CLEANER, WARMUP);
    }

    // ---- markdown → entities ----
    {
        let cases: Value = serde_json::from_str(MARKDOWN_CASES).unwrap();
        let case_list = cases["cases"].as_array().cloned().unwrap_or_default();

        let mut run = || {
            for case in &case_list {
                let input = case["text"].as_str().unwrap_or_default();
                let _ = parse_markdown(input, true);
            }
        };
        bench(&mut out, "markdown_parse", &mut run, ITERS_MARKDOWN, WARMUP);
    }

    // ---- KoiDraw 渲染 ----
    {
        let n: usize = std::env::var("BENCH_NODES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30);
        let iters: usize = std::env::var("BENCH_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(ITERS_DRAW);

        let font = KoiFont::from_bytes(FONT.to_vec(), 38).unwrap();
        let kd = KoiDraw::new(
            KoiVariant::Koi,
            "节点名称",
            big_table(n),
            test_cfg(),
            ExportLang::default(),
            font,
        )
        .unwrap();
        println!("画布: {}x{}", kd.width, kd.height);

        bench(&mut out, "koi_render", || { let _ = kd.render().unwrap(); }, iters, 1);
        bench(&mut out, "koi_render_png", || { let _ = kd.render_png().unwrap(); }, iters, 1);
    }

    // ---- logo 微基准 ----
    {
        let rd = resources_dir();
        {
            let mut run = || {
                for _ in 0..LOGO_CALLS {
                    let _ = vmess_logo::draw(&rd, Some("#ffffff")).unwrap();
                }
            };
            bench(&mut out, "logo_vmess_draw_x30", &mut run, ITERS_LOGO, 1);
        }
        let logo = vmess_logo::draw(&rd, Some("#ffffff")).unwrap();
        {
            let mut run = || {
                for _ in 0..LOGO_CALLS {
                    let _ = raster::resize_lanczos(&logo, 38, 38);
                }
            };
            bench(&mut out, "logo_resize_x30", &mut run, ITERS_LOGO, 1);
        }
    }

    let payload = serde_json::json!({
        "side": "rust",
        "profile": "release (opt-level=z, fat LTO, codegen-units=1)",
        "cpus": std::thread::available_parallelism().map(|v| v.get()).unwrap_or(0),
        "results": Value::Object(out),
    });
    let out_path = std::env::var("PERF_OUT").unwrap_or_else(|_| "perf-rust.json".to_string());
    std::fs::write(&out_path, serde_json::to_string_pretty(&payload).unwrap()).unwrap();
    println!("结果 → {out_path}");
}
