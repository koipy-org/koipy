//! 配置「导出形态」的 Python/Rust 差分测试。
//!
//! 覆盖 CFG-01 的尾巴与 GAP-001~003：
//! `to_dict(retain_raw)` / `to_yaml` / `to_json` / `safe_copy` / `apply_patch` /
//! `Color` 数值互转 / `ImageCfg.font` 回退。
//!
//! 基线由 `tests/oracle/config_export_oracle.py` 在 Python 侧生成（见文件头注释）。
//!
//! 两处**有意规范化**（MIGRATION_PLAN 7.3 要求说明原因）：
//! - `image.font` → `<FONT>`：字体取值依赖进程 cwd 与文件系统，
//!   单独由 `font_cases` 段覆盖。
//! - 键顺序：Python 的 `asdict` 按 dataclass 字段序，Rust 按结构体字段序，
//!   因此一律比较**排序后**的规范化 JSON（值集合等价即通过）。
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
    serde_json::from_str(BASELINE).unwrap_or_else(|e| panic!("基线 fixture 必须可解析: {e}"))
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

/// 把 `slaveid` 列表排序。
///
/// 原版 `Rule.from_obj` 用的是 `list(set(...))`，顺序随 Python 进程哈希随机，
/// 因此比较前统一排序（MIGRATION_PLAN 7.3：只规范化真正非确定的字段）。
/// Rust 侧保留「首次出现顺序」，见 `docs/compat/known-issues.md` 的 AD-003。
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
    // 防止 fixture 改了但基线没重新生成，导致差分测试变成假绿。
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

    // OB-003：原始文件的 `log-level` 与内部的 `log_level` 键名不相等，
    // 于是被当成「未知键」又塞回来一份 —— 两个键并存。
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
    // 原版 `to_yaml` 用的是浅层 `rename_to_yaml`：只递归映射、不递归列表。
    // 所以列表元素里的 `end_color` 会原样导出（而映射里的会变成 `end-color`）。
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

    // 逐项对齐原版 safe_copy 的脱敏点。
    assert_eq!(safe.bot.bot_token.as_deref(), Some("***"));
    assert_eq!(safe.bot.api_id, Some(0));
    assert_eq!(safe.bot.api_hash.as_deref(), Some("***"));
    assert_eq!(safe.subscription.age.secretKey, "***");
    assert!(safe.rules.is_empty());
    assert!(safe.scriptConfig.is_none());
    assert!(safe.slaveConfig.slaves.is_none());
    assert!(safe.image.color.is_none());
    // 原版没有清空 license，保持一致。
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
    // 原版写的是 `if raw_v and isinstance(raw_v, list)`，空列表会被忽略。
    let patch: Value = parse_yaml("webapi:\n  allowOrigins: []\n");
    let mut config = load_input();
    let before = config.webapi.allowOrigins.clone();
    config.apply_patch(&patch).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(config.webapi.allowOrigins, before, "空列表不应清空 allowOrigins");
}

#[test]
fn color_numeric_coercion_matches_python() {
    // GAP-003：alpha 的 float → int 截断；label 的 int → float。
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
    // GAP-002：字体文件不存在时尝试 .ttf <-> .otf 互换。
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
    // 单独固化：未知后缀（.woff）时原版把键 pop 掉，`font` 回落到默认值。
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
