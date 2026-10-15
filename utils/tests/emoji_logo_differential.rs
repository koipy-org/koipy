#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! DRAW-04 差分测试：emoji 源定位 / 源选择 / 彩虹帧色 / logo 缓存名 /
//! ssh SVG 多边形解析，逐值比对 Python oracle 基线。
//!
//! 重新生成基线：
//! ```bash
//! cd $KOIPY_PY
//! ./.venv/Scripts/python.exe $KOIPY_RUST\tests\oracle\emoji_logo_oracle.py \
//!     > $KOIPY_RUST\tests\fixtures\emoji_logo_baseline.json
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use koipy_core::export::emoji::{EmojiSource, OpenmojiLocalSource, TwemojiLocalSource};
use koipy_core::logo::cache_file_path;
use koipy_core::logo::ssh::{get_bezier_points, parse_svg_path};

const BASELINE: &str = include_str!("../../tests/fixtures/emoji_logo_baseline.json");

fn resources_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../resources")
}

fn baseline() -> Value {
    serde_json::from_str(BASELINE).unwrap()
}

/// 与 oracle 的 rel_or_none 对齐：相对 resources 的 posix 路径，None 表示空。
fn rel_or_none(resources: &Path, path: Option<PathBuf>) -> Option<String> {
    let path = path?;
    Some(
        path.strip_prefix(resources)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/"),
    )
}

const CORPUS: [&str; 30] = [
    "🧬",
    "4️⃣",
    "6️⃣",
    "⬆️",
    "⬇️",
    "⬅️",
    "➡️",
    "✅",
    "🚗",
    "👍",
    "👍🏽",
    "👍🏿",
    "👩‍👩‍👧‍👦",
    "🇨🇳",
    "🇺🇸",
    "🕐",
    "🧑‍💻",
    "❤️",
    "❤",
    "☃️",
    "Å",
    "A",
    " ",
    "🗿",
    // dev 分支 2dabfac 新增回退路径才会命中的样本
    "👨‍❤‍👨",
    "👨🏿‍❤‍👨🏻",
    "🧑🏿‍❤‍🧑🏻",
    "4⃣",
    "#⃣",
    "🅰",
];

/// 分词语料（对应 `RainbowDraw.split_nodes`）。
const TOKENIZE_CORPUS: [&str; 7] = [
    "版本=2.0 🧬测试",
    "4⃣ 4️⃣ 6⃣",
    "👨‍❤‍👨 和 🇨🇳",
    "a#⃣b",
    "🇭🇰香港 01|1x",
    "🅰️🅰 ⬆️⬆",
    "😀😀😀",
];

#[test]
fn twemoji_file_lookup_matches_python() {
    let base = baseline();
    let table = base["twemoji_paths"].as_object().unwrap();
    let src = TwemojiLocalSource::new(resources_dir());
    assert_eq!(table.len(), CORPUS.len(), "语料与基线不同步");
    for emoji in CORPUS {
        let expected = table[emoji].as_str();
        let actual = rel_or_none(&resources_dir(), src.get_file_path(emoji));
        assert_eq!(actual.as_deref(), expected, "twemoji 定位不一致: {emoji}");
    }
}

/// dev 分支 `2dabfac`：`split_nodes` 改用 `emoji.emoji_list`（基于 `EMOJI_DATA` 的
/// 最长匹配）取代 `pilmoji.to_nodes`，逐节点比对纯文本与 emoji 切分。
#[test]
fn tokenize_matches_python() {
    let base = baseline();
    let table = base["tokenize"].as_object().unwrap();
    assert_eq!(table.len(), TOKENIZE_CORPUS.len(), "分词语料与基线不同步");
    for text in TOKENIZE_CORPUS {
        let expected = table[text].as_array().unwrap();
        let actual = koipy_core::export::emoji::to_nodes(text);
        assert_eq!(actual.len(), expected.len(), "行数不一致: {text}");
        for (line_idx, line) in expected.iter().enumerate() {
            let exp = line.as_array().unwrap();
            let act = &actual[line_idx];
            assert_eq!(act.len(), exp.len(), "行 {line_idx} 节点数不一致: {text}");
            for (node_idx, node) in exp.iter().enumerate() {
                assert_eq!(
                    act[node_idx].is_emoji,
                    node["emoji"].as_bool().unwrap(),
                    "节点类型不一致: {text} 行{line_idx} 节点{node_idx}"
                );
                assert_eq!(
                    act[node_idx].content,
                    node["content"].as_str().unwrap(),
                    "节点内容不一致: {text} 行{line_idx} 节点{node_idx}"
                );
            }
        }
    }
}

#[test]
fn openmoji_path_computation_matches_python() {
    // Python 版不检查文件存在性，语料里 openmoji 目录实际不存在也照样给路径
    let base = baseline();
    let table = base["openmoji_paths"].as_object().unwrap();
    let src = OpenmojiLocalSource::new(resources_dir());
    for emoji in CORPUS {
        let expected = table[emoji].as_str();
        let actual = rel_or_none(&resources_dir(), src.get_file_path(emoji));
        assert_eq!(actual.as_deref(), expected, "openmoji 路径不一致: {emoji}");
    }
}

#[test]
fn source_selection_matches_python() {
    // __all__ 里的源名（RainbowDraw 刻意排除）+ 非法名
    let names = [
        "ApplePediaSource",
        "GooglePediaSource",
        "SamsungPediaSource",
        "MicrosoftPediaSource",
        "WhatsAppPediaSource",
        "TwitterPediaSource",
        "FacebookPediaSource",
        "MicrosoftTeamsPediaSource",
        "SkypePediaSource",
        "JoyPixelsPediaSource",
        "TossFacePediaSource",
        "TwemojiLocalSource",
        "OpenmojiLocalSource",
        "NoSuchSource",
        "",
    ];
    let base = baseline();
    let table = base["source_selection"].as_object().unwrap();
    for name in names {
        let expected = table[name].as_str().unwrap();
        let src = EmojiSource::from_config_name(name, resources_dir());
        // 网络源（*PediaSource）为已批准差异：离线渲染回退 Twemoji
        let actual = src.kind_name();
        if expected.ends_with("PediaSource") {
            assert_eq!(actual, "TwemojiLocalSource", "Pedia 源应回退 Twemoji: {name}");
        } else {
            assert_eq!(actual, expected, "源选择不一致: {name}");
        }
    }
}

#[test]
fn frame_colors_match_colorsys() {
    let base = baseline();
    let table = base["frame_colors"].as_object().unwrap();
    for (key, expected) in table {
        let (f, c) = key.split_once('_').unwrap();
        let rgb = koipy_core::export::canvas::frame_color(f.parse::<i64>().unwrap(), c.parse::<usize>().unwrap());
        let exp: Vec<u8> = expected
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap() as u8)
            .collect();
        assert_eq!(rgb, exp[..], "帧色不一致: {key}");
    }
}

#[test]
fn cache_file_names_match_python() {
    let base = baseline();
    let table = base["cache_names"].as_object().unwrap();
    let dir = Path::new("/tmp/img");
    let py_str = |b: bool| if b { "True" } else { "False" }.to_string();

    let cases: BTreeMap<&str, PathBuf> = BTreeMap::from([
        (
            "xray_bg_color",
            cache_file_path(
                dir,
                "xray",
                &[
                    ("background", Some("#aed0ee".into())),
                    ("color", Some("#000000".into())),
                ],
            ),
        ),
        (
            "xray_none",
            cache_file_path(dir, "xray", &[("background", None), ("color", None)]),
        ),
        (
            "shadowsocks_all",
            cache_file_path(
                dir,
                "shadowsocks",
                &[
                    ("background", Some("#fff".into())),
                    ("color", Some("#e482a3".into())),
                    ("reverse", Some(py_str(true))),
                ],
            ),
        ),
        (
            "shadowsocks_reverse_only",
            cache_file_path(
                dir,
                "shadowsocks",
                &[("background", None), ("color", None), ("reverse", Some(py_str(false)))],
            ),
        ),
        (
            "hysteria",
            cache_file_path(
                dir,
                "hysteria",
                &[("background", None), ("color2", Some("#000000".into()))],
            ),
        ),
        (
            "surge",
            cache_file_path(
                dir,
                "surge",
                &[("background", None), ("color", None), ("reverse", Some(py_str(false)))],
            ),
        ),
        (
            "ssh",
            cache_file_path(
                dir,
                "ssh",
                &[("color", Some("#FF0000".into())), ("reverse", Some(py_str(false)))],
            ),
        ),
        (
            "sudoku",
            cache_file_path(dir, "sudoku", &[("reverse", Some(py_str(true)))]),
        ),
    ]);
    for (key, path) in cases {
        let expected = table[key].as_str().unwrap();
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            expected,
            "缓存名不一致: {key}"
        );
    }
}

#[test]
fn ssh_svg_parsing_matches_python() {
    let base = baseline();
    let table = base["ssh_polygons"].as_object().unwrap();
    for (key, expected) in table {
        let idx: usize = key.trim_start_matches("path").parse().unwrap();
        let polys = parse_svg_path(koipy_core::logo::ssh::SSH_PATHS[idx]);
        let exp: Vec<Vec<Vec<f64>>> = serde_json::from_value(expected.clone()).unwrap();
        assert_eq!(polys.len(), exp.len(), "多边形数量不一致: {key}");
        for (p, e) in polys.iter().zip(exp.iter()) {
            assert_eq!(p.len(), e.len(), "顶点数不一致: {key}");
            for ((px, py), ev) in p.iter().zip(e.iter()) {
                let (ex, ey) = (ev[0], ev[1]);
                assert!((px - ex).abs() < 1.5e-6, "x 不一致: {key} {px} vs {ex}");
                assert!((py - ey).abs() < 1.5e-6, "y 不一致: {key} {py} vs {ey}");
            }
        }
    }
}

#[test]
fn bezier_samples_match_python() {
    let base = baseline();
    let bezier = &base["bezier"];
    for (name, (p0, p1, p2, p3, steps)) in [
        (
            "sample1",
            ((115.7, 119.8), (115.7, 119.8), (78.7, 109.3), (65.2, 104.8), 10.0),
        ),
        ("sample2", ((0.0, 0.0), (1.0, 1.0), (2.0, 0.0), (3.0, 3.0), 5.0)),
    ] {
        let pts = get_bezier_points(p0, p1, p2, p3, steps);
        let exp: Vec<Vec<f64>> = serde_json::from_value(bezier[name].clone()).unwrap();
        assert_eq!(pts.len(), exp.len());
        for ((px, py), ev) in pts.iter().zip(exp.iter()) {
            let (ex, ey) = (ev[0], ev[1]);
            assert!((px - ex).abs() < 1.5e-6, "{name} x: {px} vs {ex}");
            assert!((py - ey).abs() < 1.5e-6, "{name} y: {py} vs {ey}");
        }
    }
}
