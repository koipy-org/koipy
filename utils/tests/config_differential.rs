//! 配置规范化的 Python/Rust 差分测试。
//!
//! 基线由 `tests/oracle/config_normalize_oracle.py` 在 Python 侧生成
//! （见 `MIGRATION_PLAN.md` Phase 0 的 Python oracle 要求）。
//! 这里把 Rust 实现的结果与基线做**逐字节**比较。
//!
//! 基线重新生成方式：
//! ```text
//! cd $KOIPY_PY
//! cp $KOIPY_RUST\tests\oracle\config_normalize_oracle.py .
//! ./.venv/Scripts/python.exe config_normalize_oracle.py > \
//!   $KOIPY_RUST\tests\fixtures\config_normalize_baseline.json
//! ```
#![allow(clippy::panic)] // 测试里用 panic! 表达断言失败是合理的

use koipy_core::config::{
    remove_none_values, rename_to_internal, rename_to_internal_deep, rename_to_obj, rename_to_yaml,
    rename_to_yaml_deep, to_canonical_json,
};
use serde_yaml::Value;
use sha2::{Digest, Sha256};

const EXAMPLE: &str = include_str!("../../resources/config.example.yaml");
const BASELINE: &str = include_str!("../../tests/fixtures/config_normalize_baseline.json");

fn baseline() -> serde_json::Value {
    serde_json::from_str(BASELINE).unwrap_or_else(|e| panic!("基线 fixture 必须可解析: {e}"))
}

fn baseline_field(name: &str) -> String {
    baseline()
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("基线里缺少字段 {name}"))
        .to_string()
}

fn example_value() -> Value {
    serde_yaml::from_str(EXAMPLE).unwrap_or_else(|e| panic!("config.example.yaml 必须可解析: {e}"))
}

fn canonical(value: &Value) -> String {
    to_canonical_json(value).unwrap_or_else(|e| panic!("规范化 JSON 失败: {e}"))
}

#[test]
fn example_config_matches_the_baseline_input_hash() {
    // 防止 config.example.yaml 改了但基线没重新生成，导致差分测试变成假绿。
    let actual = format!("{:x}", Sha256::digest(EXAMPLE.as_bytes()));
    let expected = baseline_field("input_sha256");
    assert_eq!(
        actual, expected,
        "resources/config.example.yaml 与基线不一致，请重新运行 Python oracle 生成基线"
    );
}

#[test]
fn rename_to_internal_matches_python() {
    let value = rename_to_internal(&example_value());
    assert_eq!(
        canonical(&value),
        baseline_field("rename_to_internal"),
        "rename_to_obj(keep_none=False) 的结果与 Python 基线不一致"
    );
}

#[test]
fn rename_to_internal_keep_none_matches_python() {
    let value = rename_to_obj(&example_value(), false, true);
    assert_eq!(
        canonical(&value),
        baseline_field("rename_to_internal_keep_none"),
        "rename_to_obj(keep_none=True) 的结果与 Python 基线不一致"
    );
}

#[test]
fn rename_to_yaml_matches_python() {
    let value = rename_to_yaml(&example_value());
    assert_eq!(
        canonical(&value),
        baseline_field("rename_to_yaml"),
        "rename_to_obj(reverse=True) 的结果与 Python 基线不一致"
    );
}

#[test]
fn remove_none_values_matches_python() {
    let value = remove_none_values(&example_value());
    assert_eq!(
        canonical(&value),
        baseline_field("remove_none_values"),
        "remove_none_values 的结果与 Python 基线不一致"
    );
}

#[test]
fn deep_rename_to_internal_matches_python() {
    // 加载器的净效果：递归进序列，把所有映射的键都规范化。
    let value = rename_to_internal_deep(&example_value());
    assert_eq!(
        canonical(&value),
        baseline_field("deep_rename_to_internal"),
        "深度改名（读取方向）的结果与 Python 基线不一致"
    );
}

#[test]
fn deep_rename_to_yaml_matches_python() {
    let internal = rename_to_internal_deep(&example_value());
    let value = rename_to_yaml_deep(&internal);
    assert_eq!(
        canonical(&value),
        baseline_field("deep_rename_to_yaml"),
        "深度改名（写出方向）的结果与 Python 基线不一致"
    );
}

#[test]
fn shallow_and_deep_differ_only_inside_sequences() {
    // 固化 OB-001：浅层改名不会碰序列里的键，深度改名会。
    let source = serde_yaml::from_str("rules:\n  - rule-name: x\n").unwrap_or_else(|e| panic!("{e}"));
    let shallow = canonical(&rename_to_internal(&source));
    let deep = canonical(&rename_to_internal_deep(&source));

    assert!(shallow.contains("rule-name"), "浅层改名必须保留序列内的键名: {shallow}");
    assert!(
        deep.contains("rule_name") && !deep.contains("rule-name"),
        "深度改名必须规范化序列内的键名: {deep}"
    );
}
