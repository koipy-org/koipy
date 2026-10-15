//! cleaner 差分测试：比对 Rust `koipy_core::cleaner` 与 Python 基线。
//!
//! 基线由 `tests/oracle/cleaner_oracle.py` 在 `$KOIPY_PY` 下生成，
//! 输出 `tests/fixtures/cleaner_baseline.json`（含 `input_sha256` 防漂移）。

#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use koipy_core::cleaner::{
    ArgCleaner, ClashCleaner, hide_sensitive_address, is_valid_path, parse_command_option, parse_site, parse_url,
    protocol_join, sub_convert,
};
use koipy_core::config::SubConverterCfg;
use serde_json::{Value, json};

const CASES_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/cleaner_cases.json");
const BASELINE_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/cleaner_baseline.json");

fn load_json(path: &str) -> Value {
    let text = std::fs::read_to_string(path).expect("fixture 文件必须存在");
    serde_json::from_str(&text).expect("fixture 必须是合法 JSON")
}

/// 把 serde_yaml::Value 转成 serde_json::Value（键序无关比较）。
fn yaml_to_json(value: &serde_yaml::Value) -> Value {
    match value {
        serde_yaml::Value::Null => Value::Null,
        serde_yaml::Value::Bool(b) => json!(b),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                json!(i)
            } else if let Some(u) = n.as_u64() {
                json!(u)
            } else {
                json!(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        serde_yaml::Value::String(s) => json!(s),
        serde_yaml::Value::Sequence(seq) => Value::Array(seq.iter().map(yaml_to_json).collect()),
        serde_yaml::Value::Mapping(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let key = koipy_core::subconvet::producers::py_str(k);
                out.insert(key, yaml_to_json(v));
            }
            Value::Object(out)
        }
        serde_yaml::Value::Tagged(tagged) => yaml_to_json(&tagged.value),
    }
}

fn option_to_json(value: Option<Vec<String>>) -> Value {
    match value {
        None => Value::Null,
        Some(list) => json!(list),
    }
}

fn conf_of(raw: &Value) -> Option<SubConverterCfg> {
    if raw.is_null() {
        return None;
    }
    let yaml_value: serde_yaml::Value =
        serde_yaml::from_str(&serde_json::to_string(raw).unwrap()).expect("conf 必须可转 YAML");
    Some(serde_yaml::from_value(yaml_value).expect("conf 必须可反序列化为 SubConverterCfg"))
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

fn assert_case(actual: Value, expected: Value, label: &str) {
    assert_eq!(
        actual, expected,
        "差分失败: {label}\n  actual:   {actual}\n  expected: {expected}"
    );
}

macro_rules! run_section {
    ($cases:expr, $baseline:expr, $section:literal, $runner:expr) => {{
        let cases = $cases[$section].as_array().expect("fixture section 缺失");
        assert!(!cases.is_empty(), "fixture section {} 不应为空", $section);
        for case in cases {
            let name = case["name"].as_str().expect("用例必须有 name");
            let expected = expected_result(&$baseline, $section, name);
            let actual = ($runner)(case);
            assert_case(actual, expected, &format!("{}/{}", $section, name));
        }
    }};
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
        "cleaner_cases.json 已漂移，需要重新生成基线"
    );
}

#[test]
fn differential_clash_clean() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "clash_clean", |case: &Value| {
        let yaml = case["yaml"].as_str().unwrap_or("");
        let cleaner = ClashCleaner::new(Some(yaml), case["strict"].as_bool().unwrap_or(false));
        json!({
            "names": option_to_json(cleaner.nodes_name()),
            "yaml": yaml_to_json(&cleaner.yaml),
        })
    });
}

#[test]
fn differential_node_filter() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "node_filter", |case: &Value| {
        let yaml = case["yaml"].as_str().unwrap_or("");
        let mut cleaner = ClashCleaner::new(Some(yaml), false);
        let returned = cleaner.node_filter(
            case["include"].as_str().unwrap_or(""),
            case["exclude"].as_str().unwrap_or(""),
            false,
        );
        let proxies = cleaner
            .yaml
            .as_mapping()
            .and_then(|map| map.get(serde_yaml::Value::String("proxies".to_string())));
        json!({
            "returned": option_to_json(returned),
            "names": option_to_json(cleaner.nodes_name()),
            "proxies": proxies.map(yaml_to_json).unwrap_or(Value::Null),
        })
    });
}

#[test]
fn differential_parse_url() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "parse_url", |case: &Value| {
        let conf = conf_of(&case["conf"]);
        match parse_url(case["string"].as_str().unwrap_or(""), conf.as_ref()) {
            Some(url) => json!(url),
            None => Value::Null,
        }
    });
}

#[test]
fn differential_parse_site() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "parse_site", |case: &Value| {
        json!(parse_site(case["string"].as_str().unwrap_or("")))
    });
}

#[test]
fn differential_parse_command_option() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "parse_command_option", |case: &Value| {
        parse_command_option(case["command"].as_str().unwrap_or(""))
    });
}

#[test]
fn differential_sub_convert() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "sub_convert", |case: &Value| {
        let conf = conf_of(&case["conf"]).expect("sub_convert 用例必须带 conf");
        json!(sub_convert(case["suburl"].as_str().unwrap_or(""), &conf))
    });
}

#[test]
fn differential_protocol_join() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "protocol_join", |case: &Value| {
        let conf = conf_of(&case["conf"]).expect("protocol_join 用例必须带 conf");
        json!(protocol_join(case["link"].as_str().unwrap_or(""), &conf))
    });
}

#[test]
fn differential_hide_sensitive_address() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "hide_sensitive_address", |case: &Value| {
        json!(hide_sensitive_address(case["text"].as_str().unwrap_or("")))
    });
}

#[test]
fn differential_is_valid_path() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "is_valid_path", |case: &Value| {
        json!(is_valid_path(case["path"].as_str().unwrap_or("")))
    });
}

#[test]
fn differential_arg_cleaner() {
    let cases = load_json(CASES_PATH);
    let baseline = load_json(BASELINE_PATH);
    run_section!(cases, baseline, "arg_cleaner", |case: &Value| {
        match case["kind"].as_str().unwrap_or("") {
            "getarg" => {
                let string = case["string"].as_str().map(str::to_string);
                json!(ArgCleaner::getarg(
                    string.as_deref(),
                    case["sep"].as_str().unwrap_or(" ")
                ))
            }
            "getall" => {
                let instance = case["instance"].as_str().map(str::to_string);
                let string = case["string"].as_str().map(str::to_string);
                option_to_json(ArgCleaner::getall(instance.as_deref(), string.as_deref()))
            }
            "mention" => {
                let text = case["text"].as_str().map(str::to_string);
                let username = case["username"].as_str().map(str::to_string);
                option_to_json(ArgCleaner::remove_standalone_mention(
                    text.as_deref(),
                    username.as_deref(),
                ))
            }
            other => panic!("未知 arg_cleaner kind: {other}"),
        }
    });
}
