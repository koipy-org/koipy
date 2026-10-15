//! collector 差分测试：比对 Rust `koipy_core::collector` / `koipy_core::types::subinfo`
//! 与 Python 基线（`tests/oracle/collector_oracle.py` 生成）。
//!
//! 只差分离线可复现的部分：SubCollector 构造（headers / cvt_url）、
//! SubInfo.from_obj、SubInfo.get_uint。网络行为不写真实联网测试。

#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use koipy_core::collector::SubCollector;
use koipy_core::config::KoiConfig;
use koipy_core::types::subinfo::SubInfo;
use serde_json::{Value, json};

const CASES_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/collector_cases.json");
const BASELINE_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/collector_baseline.json");

fn load_json(path: &str) -> Value {
    let text = std::fs::read_to_string(path).expect("fixture 文件必须存在");
    serde_json::from_str(&text).expect("fixture 必须是合法 JSON")
}

/// Python 的 int/float 在 JSON 里分别是 `0` / `0.0`，Rust 侧统一是 f64。
/// 比较前把所有数字规范成 f64，避免假阳性。
fn normalize_numbers(value: &Value) -> Value {
    match value {
        Value::Number(n) => json!(n.as_f64().unwrap_or(f64::NAN)),
        Value::Array(items) => Value::Array(items.iter().map(normalize_numbers).collect()),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), normalize_numbers(v));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn expected_result(baseline: &Value, section: &str, name: &str) -> Value {
    baseline["sections"][section]
        .as_array()
        .expect("基线 section 必须是数组")
        .iter()
        .find(|case| case["name"] == json!(name))
        .unwrap_or_else(|| panic!("基线缺少用例 {section}/{name}"))["result"]
        .clone()
}

fn run_section<F: Fn(&Value) -> Value>(cases: &Value, baseline: &Value, section: &str, runner: F) {
    let case_list = cases[section].as_array().expect("fixture section 缺失");
    assert!(!case_list.is_empty(), "fixture section {section} 不应为空");
    for case in case_list {
        let name = case["name"].as_str().expect("用例必须有 name");
        let expected = normalize_numbers(&expected_result(baseline, section, name));
        let actual = normalize_numbers(&runner(case));
        assert_eq!(
            actual, expected,
            "差分失败: {section}/{name}\n  actual:   {actual}\n  expected: {expected}"
        );
    }
}

#[test]
fn fixture_sha256_unchanged() {
    let baseline = load_json(BASELINE_PATH);
    let bytes = std::fs::read(CASES_PATH).expect("cases 文件必须存在");
    let digest = {
        use sha2::Digest as _;
        let mut hasher = sha2::Sha256::new();
        hasher.update(&bytes);
        hasher.finalize()
    };
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        baseline["input_sha256"],
        json!(hex),
        "collector_cases.json 已漂移，需要重新生成基线"
    );
}

#[test]
fn differential_sub_collector_construction() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section(&cases, &baseline, "sub_collector", |case| {
        let config: Option<KoiConfig> = if case["config"].is_null() {
            None
        } else {
            Some(serde_json::from_value(case["config"].clone()).expect("config 必须能反序列化为 KoiConfig"))
        };
        let collector = SubCollector::new(case["suburl"].as_str().unwrap_or(""), config.as_ref());
        json!({
            "headers": collector.headers.iter().map(|(k, v)| [k, v]).collect::<Vec<_>>(),
            "raw_url": collector.raw_url,
            "cvt_url": collector.cvt_url,
            "has_subcvt_conf": collector.subcvt_conf.is_some(),
            "has_sub_age": collector.sub_age.is_some(),
        })
    });
}

#[test]
fn differential_subinfo_from_obj() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section(&cases, &baseline, "subinfo", |case| {
        let info = SubInfo::from_obj(&case["obj"]);
        serde_json::to_value(&info).expect("SubInfo 必须可序列化")
    });
}

#[test]
fn differential_subinfo_get_uint() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section(&cases, &baseline, "get_uint", |case| {
        let (unit, value) = SubInfo::get_uint(case["value"].as_f64().unwrap_or(0.0));
        json!([unit, value])
    });
}
