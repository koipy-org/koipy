//! Checks serialized configuration and redacted copies.
#![allow(clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use koipy_core::config::model::{DEFAULT_FONT_PATH, KoiConfig};
use koipy_core::config::to_canonical_json;
use serde_yaml::Value;
use sha2::{Digest, Sha256};

const INPUT: &str = include_str!("../../tests/fixtures/config_export_input.yaml");
const BASELINE: &str = include_str!("../../tests/fixtures/config_export_baseline.json");

fn baseline() -> serde_json::Value {
    let mut root: serde_json::Value =
        serde_json::from_str(BASELINE).unwrap_or_else(|e| panic!("Invalid baseline: {e}"));
    // Remove only the retired fields from Python's expected exports.
    for path in [
        "/to_dict_retain_raw_false",
        "/to_dict_retain_raw_true",
        "/to_yaml_data",
        "/to_json_data",
        "/safe_copy_to_dict",
        "/apply_patch/to_dict_retain_raw_false",
        "/apply_patch/to_dict_retain_raw_true",
    ] {
        let field = root
            .pointer_mut(path)
            .unwrap_or_else(|| panic!("Missing export: {path}"));
        let mut value = parse_yaml(field.as_str().unwrap_or_default());
        for (section, key) in [
            ("network", "socks5Proxy"),
            ("slaveConfig", "geoClustering"),
            ("image", "speedEndColorSwitch"),
            ("background", "speedTitle"),
            ("background", "topoTitle"),
        ] {
            let parent = if section == "background" {
                value
                    .get_mut("image")
                    .and_then(|image| image.get_mut("color"))
                    .and_then(|color| color.get_mut(section))
            } else {
                value.get_mut(section)
            };
            if let Some(map) = parent.and_then(Value::as_mapping_mut) {
                map.remove(key);
            }
        }
        *field = serde_json::Value::String(to_canonical_json(&value).unwrap_or_else(|e| panic!("Invalid export: {e}")));
    }
    root
}

fn baseline_str(field: &str) -> String {
    baseline()
        .get(field)
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("基线里缺少字段 {field}"))
        .to_string()
}

fn load_input() -> KoiConfig {
    KoiConfig::from_yaml_str(INPUT).unwrap_or_else(|e| panic!("fixture 必须可加载: {e}"))
}

/// 把 `image.font` 换成占位符（只碰这一条路径，不碰 `image.color.font`）。
fn scrub_font(value: &mut Value) {
    match value {
        Value::Mapping(map) => {
            if let Some(Value::Mapping(image)) = map.get_mut(Value::String("image".to_string()))
                && image.contains_key(Value::String("font".to_string()))
            {
                image.insert(Value::String("font".to_string()), Value::String("<FONT>".to_string()));
            }
            for (_, child) in map.iter_mut() {
                scrub_font(child);
            }
        }
        Value::Sequence(seq) => {
            for child in seq.iter_mut() {
                scrub_font(child);
            }
        }
        _ => {}
    }
}

/// Sorts backend IDs before comparing exported settings.
fn sort_slaveid(value: &mut Value) {
    match value {
        Value::Mapping(map) => {
            if let Some(Value::Sequence(seq)) = map.get_mut(Value::String("slaveid".to_string())) {
                seq.sort_by(|a, b| a.as_str().unwrap_or_default().cmp(b.as_str().unwrap_or_default()));
            }
            for (_, child) in map.iter_mut() {
                sort_slaveid(child);
            }
        }
        Value::Sequence(seq) => {
            for child in seq.iter_mut() {
                sort_slaveid(child);
            }
        }
        _ => {}
    }
}

fn canonical(mut value: Value) -> String {
    scrub_font(&mut value);
    sort_slaveid(&mut value);
    to_canonical_json(&value).unwrap_or_else(|e| panic!("规范化 JSON 失败: {e}"))
}

fn parse_yaml(text: &str) -> Value {
    serde_yaml::from_str(text).unwrap_or_else(|e| panic!("导出结果必须可解析: {e}"))
}

#[test]
fn fixture_matches_the_baseline_input_hash() {
    let actual = format!("{:x}", Sha256::digest(INPUT.as_bytes()));
    assert_eq!(
        actual,
        baseline_str("input_sha256"),
        "tests/fixtures/config_export_input.yaml 与基线不一致，请重新运行 Python oracle"
    );
}

#[test]
fn to_dict_without_raw_matches_python() {
    let config = load_input();
    let value = config.to_dict_value(false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(canonical(value), baseline_str("to_dict_retain_raw_false"));
}

#[test]
fn to_dict_with_raw_keeps_unknown_top_level_keys() {
    let config = load_input();
    let value = config.to_dict_value(true).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(canonical(value.clone()), baseline_str("to_dict_retain_raw_true"));

    // Preserve the original spelling of raw configuration keys.
    let Value::Mapping(map) = &value else {
        panic!("应为映射");
    };
    assert!(
        map.contains_key(Value::String("log_level".to_string())),
        "内部键必须存在"
    );
    assert!(
        map.contains_key(Value::String("log-level".to_string())),
        "原始键必须被回填"
    );
    assert!(map.contains_key(Value::String("unknown-top-level".to_string())));
}

#[test]
fn exported_yaml_data_matches_python() {
    let config = load_input();
    let text = config.to_yaml_string().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(canonical(parse_yaml(&text)), baseline_str("to_yaml_data"));
}

#[test]
fn exported_json_data_matches_python() {
    let config = load_input();
    let text = config.to_json_string().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(canonical(parse_yaml(&text)), baseline_str("to_json_data"));
}

#[test]
fn export_uses_shallow_key_renaming_inside_sequences() {
    let config = load_input();
    let text = config.to_yaml_string().unwrap_or_else(|e| panic!("{e}"));
    let Value::Mapping(root) = parse_yaml(&text) else {
        panic!("应为映射");
    };
    let image = root.get(Value::String("image".to_string())).and_then(Value::as_mapping);
    let color = image
        .and_then(|m| m.get(Value::String("color".to_string())))
        .and_then(Value::as_mapping)
        .unwrap_or_else(|| panic!("image.color 必须存在"));

    let background_inbound = color
        .get(Value::String("background".to_string()))
        .and_then(Value::as_mapping)
        .and_then(|m| m.get(Value::String("inbound".to_string())))
        .and_then(Value::as_mapping)
        .unwrap_or_else(|| panic!("background.inbound 必须存在"));
    assert!(
        background_inbound.contains_key(Value::String("end-color".to_string())),
        "嵌套映射里的键必须被改名成 end-color"
    );

    let speed = color
        .get(Value::String("speed".to_string()))
        .and_then(Value::as_sequence)
        .unwrap_or_else(|| panic!("color.speed 必须存在"));
    let first = speed
        .first()
        .and_then(Value::as_mapping)
        .unwrap_or_else(|| panic!("首个颜色"));
    assert!(
        first.contains_key(Value::String("end_color".to_string())),
        "列表元素里的键必须保持内部形态 end_color"
    );
}

#[test]
fn safe_copy_matches_python() {
    let config = load_input();
    let safe = config.safe_copy();
    let value = safe.to_dict_value(false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(canonical(value), baseline_str("safe_copy_to_dict"));

    assert_eq!(safe.bot.bot_token.as_deref(), Some("***"));
    assert_eq!(safe.bot.api_id, Some(0));
    assert_eq!(safe.bot.api_hash.as_deref(), Some("***"));
    assert_eq!(safe.subscription.age.secretKey, "***");
    assert!(safe.rules.is_empty());
    assert!(safe.scriptConfig.is_none());
    assert!(safe.slaveConfig.slaves.is_none());
    assert!(safe.image.color.is_none());
    // The redacted copy retains the license field.
    assert_eq!(safe.license, config.license);
}

#[test]
fn apply_patch_matches_python() {
    let patch = baseline()
        .get("apply_patch")
        .and_then(|v| v.get("patch"))
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("基线缺少 apply_patch.patch"))
        .to_string();
    let patch: Value = parse_yaml(&patch);

    let mut config = load_input();
    config.apply_patch(&patch).unwrap_or_else(|e| panic!("{e}"));

    let flat = config.to_dict_value(false).unwrap_or_else(|e| panic!("{e}"));
    let flat_expected = baseline()
        .get("apply_patch")
        .and_then(|v| v.get("to_dict_retain_raw_false"))
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("基线缺少 apply_patch.to_dict_retain_raw_false"))
        .to_string();
    assert_eq!(canonical(flat), flat_expected);

    let with_raw = config.to_dict_value(true).unwrap_or_else(|e| panic!("{e}"));
    let with_raw_expected = baseline()
        .get("apply_patch")
        .and_then(|v| v.get("to_dict_retain_raw_true"))
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("基线缺少 apply_patch.to_dict_retain_raw_true"))
        .to_string();
    assert_eq!(canonical(with_raw), with_raw_expected);
}

#[test]
fn apply_patch_merges_nested_fields_and_slaves_by_id() {
    let patch: Value = parse_yaml(
        r#"{"bot":{"cacheTime":5},
            "slaveConfig":{"slaves":[{"id":"local","type":"miaospeed","comment":"patch备注"}]}}"#,
    );
    let mut config = load_input();
    config.apply_patch(&patch).unwrap_or_else(|e| panic!("{e}"));

    assert_eq!(config.bot.cacheTime, 5, "出现的字段必须被覆盖");
    assert!(
        (config.bot.echoLimit - 1.0).abs() < f64::EPSILON,
        "未出现的字段必须保留"
    );

    let slaves = config.slaveConfig.parsed_slaves();
    assert_eq!(slaves.len(), 2, "同 id 同类型应就地合并，不新增条目");
    match &slaves[0] {
        koipy_core::config::model::ParsedSlave::MiaoSpeed(s) => {
            assert_eq!(s.comment, "patch备注");
            assert_eq!(s.address.as_deref(), Some("127.0.0.1:8765"), "未打补丁的字段必须保留");
            assert_eq!(s.token.as_deref(), Some("PLACEHOLDER_SLAVE_TOKEN"));
        }
        other => panic!("期望 miaospeed，实际 {other:?}"),
    }
}

#[test]
fn apply_patch_ignores_an_empty_allow_origins_list() {
    let patch: Value = parse_yaml("webapi:\n  allowOrigins: []\n");
    let mut config = load_input();
    let before = config.webapi.allowOrigins.clone();
    config.apply_patch(&patch).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(config.webapi.allowOrigins, before, "空列表不应清空 allowOrigins");
}

#[test]
fn color_numeric_coercion_matches_python() {
    // Opacity truncates to an integer while labels accept fractional values.
    let cases: [(&str, &str); 7] = [
        ("alpha_float_truncates", "alpha: 16.5"),
        ("alpha_int_kept", "alpha: 32"),
        ("alpha_negative_float", "alpha: -3.9"),
        ("label_int_to_float", "label: 7"),
        ("label_float_kept", "label: 1.5"),
        ("label_string_ignored", "label: \"nope\""),
        ("alpha_string_ignored", "alpha: \"nope\""),
    ];
    let baseline = baseline();

    for (name, spec) in cases {
        let text = format!("image:\n  color:\n    speed:\n      - {spec}\n");
        let config = KoiConfig::from_yaml_str(&text).unwrap_or_else(|e| panic!("{name} 必须可加载: {e}"));
        let color = config
            .image
            .color
            .as_ref()
            .and_then(|c| c.speed.first())
            .unwrap_or_else(|| panic!("{name} 缺少 color.speed[0]"));
        let expected = baseline
            .get("color_cases")
            .and_then(|v| v.get(name))
            .unwrap_or_else(|| panic!("基线缺少 color_cases.{name}"));
        let expected_label = expected.get("label").and_then(|v| v.as_f64()).unwrap_or_default();
        let expected_alpha = expected.get("alpha").and_then(|v| v.as_i64()).unwrap_or_default();
        assert!(
            (color.label - expected_label).abs() < f64::EPSILON,
            "{name}: label 期望 {expected_label}，实际 {}",
            color.label
        );
        assert_eq!(color.alpha, expected_alpha, "{name}: alpha 不一致");
    }
}

fn font_case_files() -> (PathBuf, PathBuf, PathBuf, String) {
    let dir = std::env::temp_dir();
    let otf = dir.join("koipy-font-probe.otf");
    let ttf = dir.join("koipy-font-probe.ttf");
    let missing_woff = dir.join("koipy-font-probe-missing.woff");
    std::fs::write(&otf, b"").unwrap_or_else(|e| panic!("{e}"));
    for stale in [&ttf, &missing_woff] {
        if stale.exists() {
            std::fs::remove_file(stale).unwrap_or_else(|e| panic!("{e}"));
        }
    }
    let prefix = dir.to_string_lossy().replace('\\', "/");
    (otf, ttf, missing_woff, prefix.trim_end_matches('/').to_string())
}

fn font_of(value: &str, prefix: &str) -> String {
    let text = format!("image:\n  font: \"{value}\"\n");
    let config = KoiConfig::from_yaml_str(&text).unwrap_or_else(|e| panic!("{e}"));
    if config.image.font == DEFAULT_FONT_PATH {
        return "<DEFAULT_FONT>".to_string();
    }
    config.image.font.replace(prefix, "<TMP>")
}

#[test]
fn font_fallback_matches_python() {
    // Try the alternate font extension when the configured file is missing.
    let (otf, ttf, missing_woff, prefix) = font_case_files();
    let baseline = baseline();
    let cases: BTreeMap<&str, String> = [
        (
            "existing_otf_kept",
            font_of(&otf.to_string_lossy().replace('\\', "/"), &prefix),
        ),
        (
            "missing_ttf_falls_back_to_otf",
            font_of(&ttf.to_string_lossy().replace('\\', "/"), &prefix),
        ),
        (
            "missing_unknown_suffix_keeps_default",
            font_of(&missing_woff.to_string_lossy().replace('\\', "/"), &prefix),
        ),
    ]
    .into_iter()
    .collect();

    for (name, actual) in cases {
        let expected = baseline
            .get("font_cases")
            .and_then(|v| v.get(name))
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("基线缺少 font_cases.{name}"));
        assert_eq!(actual, expected, "{name} 的字体回退结果不一致");
    }
}

#[test]
fn font_fallback_keeps_the_default_for_a_missing_unknown_suffix() {
    let (_otf, _ttf, missing_woff, prefix) = font_case_files();
    let result = font_of(&missing_woff.to_string_lossy().replace('\\', "/"), &prefix);
    assert_eq!(result, "<DEFAULT_FONT>");
}

#[test]
fn raw_config_is_the_unrenamed_original_mapping() {
    let config = load_input();
    let raw = config.raw_config().unwrap_or_else(|| panic!("加载后必须有 raw_config"));
    assert!(
        raw.contains_key(Value::String("log-level".to_string())),
        "raw_config 必须保留未改名的原始键"
    );
    assert!(!raw.contains_key(Value::String("log_level".to_string())));

    // 默认实例（没加载过任何文件）没有原始映射。
    assert!(KoiConfig::default().raw_config().is_none());
}

#[test]
fn yaml_export_round_trips_through_the_loader() {
    let config = load_input();
    let text = config.to_yaml_string().unwrap_or_else(|e| panic!("{e}"));
    let reloaded = KoiConfig::from_yaml_str(&text).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        canonical(reloaded.to_dict_value(false).unwrap_or_else(|e| panic!("{e}"))),
        canonical(config.to_dict_value(false).unwrap_or_else(|e| panic!("{e}"))),
        "导出 → 重新加载必须稳定"
    );
}

#[test]
fn empty_mapping_values_are_dropped_from_yaml() {
    // `remove_none_values` 会把空映射整体移除，但**空序列保留**。
    let config = KoiConfig::default();
    let text = config.to_yaml_string().unwrap_or_else(|e| panic!("{e}"));
    let Value::Mapping(root) = parse_yaml(&text) else {
        panic!("应为映射");
    };
    let subconverter = root
        .get(Value::String("subconverter".to_string()))
        .and_then(Value::as_mapping)
        .unwrap_or_else(|| panic!("subconverter 必须存在"));
    assert!(
        !subconverter.contains_key(Value::String("defaults".to_string())),
        "空映射 defaults 必须被移除，实际: {text}"
    );
    assert!(
        root.contains_key(Value::String("rules".to_string())),
        "空序列 rules 必须保留，实际: {text}"
    );
}
