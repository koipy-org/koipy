#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//! OPS-02 运维工具的 Python oracle 差分测试。
//!
//! 基线由 `tests/oracle/tools_oracle.py` 在 $KOIPY_PY 下用它的 venv 生成：
//! - version_strip：get_koipy_version.py 的 `split("-")[0]` 规则
//! - substore_json：substore_deploy.write_sub_store_json 的确切文件内容（逐字节）

use serde_json::Value;
use sha2::Digest;
use std::fs;
use std::path::PathBuf;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("tests/fixtures")
        .join(name)
}

fn load_json(name: &str) -> Value {
    let text = fs::read_to_string(fixture_path(name)).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn find_section<'a>(baseline: &'a Value, section: &str, name: &str) -> &'a Value {
    baseline["sections"][section]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("baseline 缺少用例 {section}/{name}"))
}

#[test]
fn baseline_input_not_drifted() {
    let cases = fs::read(fixture_path("tools_cases.json")).unwrap();
    let baseline = load_json("tools_baseline.json");
    let expected = baseline["input_sha256"].as_str().unwrap();
    let mut hasher = sha2::Sha256::new();
    hasher.update(&cases);
    let actual: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(actual, expected, "tools_cases.json 已漂移，请重新生成基线");
}

#[test]
fn version_strip_matches_python() {
    let cases = load_json("tools_cases.json");
    let baseline = load_json("tools_baseline.json");
    for case in cases["version_strip"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let entry = find_section(&baseline, "version_strip", name);
        assert!(entry["ok"].as_bool().unwrap(), "oracle 用例失败: {name}");
        let version = case["version"].as_str().unwrap();
        let expected = entry["result"]["release"].as_str().unwrap();
        assert_eq!(xtask::version::strip_pre_release(version), expected, "case {name}");
    }
}

#[test]
fn substore_json_matches_python_byte_for_byte() {
    let cases = load_json("tools_cases.json");
    let baseline = load_json("tools_baseline.json");
    for case in cases["substore_json"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let entry = find_section(&baseline, "substore_json", name);
        assert!(entry["ok"].as_bool().unwrap(), "oracle 用例失败: {name}");
        let expected = entry["result"]["file"].as_str().unwrap();

        let proxy = case["proxy"].as_str();
        let dir = std::env::temp_dir().join(format!(
            "koipy_xtask_diff_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sub-store.json");
        xtask::substore::write_sub_store_json(&path, proxy).unwrap();
        let actual = fs::read_to_string(&path).unwrap();
        assert_eq!(actual, expected, "sub-store.json 逐字节比对失败: {name}");
        let _ = fs::remove_dir_all(&dir);
    }
}
