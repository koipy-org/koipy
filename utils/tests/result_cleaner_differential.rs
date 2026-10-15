//! `ResultCleaner` 的 Python/Rust 差分测试。
//!
//! 基线由 `tests/oracle/result_cleaner_oracle.py` 在 Python 侧跑**原版实现**生成
//! （见 `MIGRATION_PLAN.md` Phase 0 的 Python oracle 要求）。这里逐用例比较：
//! 1. 清洗后的**顶层键顺序**（就是结果图的列顺序）；
//! 2. 清洗后的数据（键排序后的 canonical JSON，比数值/文案）。
//!
//! 基线重新生成方式：
//! ```text
//! cd $KOIPY_PY
//! ./.venv/Scripts/python.exe $KOIPY_RUST\tests\oracle\result_cleaner_oracle.py \
//!   > $KOIPY_RUST\tests\fixtures\result_cleaner_baseline.json
//! ```
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use koipy_core::cleaner::ResultCleaner;
use koipy_core::config::ensure_ascii_escape;
use koipy_core::localization::LanguagePack;
use serde_json::Value;
use sha2::{Digest, Sha256};

const CASES: &str = include_str!("../../tests/fixtures/result_cleaner_cases.json");
const BASELINE: &str = include_str!("../../tests/fixtures/result_cleaner_baseline.json");

fn lang() -> Arc<LanguagePack> {
    Arc::new(
        LanguagePack::from_yaml_str(include_str!("../../resources/localization/zh-CN.yml"))
            .unwrap_or_else(|e| panic!("语言包必须可加载: {e}")),
    )
}

fn parse(text: &str, what: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{what} 必须可解析: {e}"))
}

/// Python `json.dumps(..., ensure_ascii=True, sort_keys=True, separators=(",", ":"))`。
fn canonical_json(value: &Value) -> String {
    ensure_ascii_escape(&serde_json::to_string(&sort_keys(value)).expect("序列化失败"))
}

fn sort_keys(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for k in keys {
                out.insert(k.clone(), sort_keys(&map[k]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_keys).collect()),
        other => other.clone(),
    }
}

/// fixture 漂移守卫：基线里的 `input_sha256` 必须与当前用例文件一致。
#[test]
fn baseline_input_not_drifted() {
    let digest = format!("{:x}", Sha256::digest(CASES.as_bytes()));
    let baseline = parse(BASELINE, "基线");
    let expected = baseline["input_sha256"].as_str().unwrap_or_default();
    assert_eq!(
        digest, expected,
        "result_cleaner_cases.json 变了，请重新跑 oracle 生成基线"
    );
}

#[test]
fn result_cleaner_matches_python() {
    let cases = parse(CASES, "用例");
    let baseline = parse(BASELINE, "基线");
    let case_list = cases["cases"].as_array().unwrap_or_else(|| panic!("用例必须是数组"));
    assert!(!case_list.is_empty(), "用例不能为空");

    for case in case_list {
        let name = case["name"].as_str().unwrap_or_default();
        let expected = &baseline["cases"][name];
        assert!(!expected.is_null(), "[{name}] 基线里缺少该用例，请重新跑 oracle");

        let data = case["data"].as_object().cloned().unwrap_or_default();
        let speed_format = case["speedFormat"].as_str().unwrap_or("byte/decimal");
        let sort = case["sort"].as_str().unwrap_or("");

        let cleaner = ResultCleaner::new(lang(), speed_format);
        let out = cleaner.start(data, sort);

        let keys: Vec<String> = out.keys().cloned().collect();
        let expected_keys: Vec<String> = expected["keys"]
            .as_array()
            .unwrap_or_else(|| panic!("[{name}] 基线缺 keys"))
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(keys, expected_keys, "[{name}] 顶层键顺序（列顺序）不一致");

        let canonical = canonical_json(&Value::Object(out));
        assert_eq!(
            canonical,
            expected["data"].as_str().unwrap_or_default(),
            "[{name}] 清洗结果与 Python 基线不一致"
        );
    }
}
