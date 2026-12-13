//! `KoiConfig` 字段树的结构差分：与 Python 侧的 dataclass 字段树逐路径比对。
//!
//! 只比对**结构**（键与嵌套形状），不比对值，因此不受运行环境影响。
//! 目的是抓出「Rust 结构体多了/少了字段」这类偏差。
//! 基线由 `tests/oracle/config_fields_oracle.py` 生成。
#![allow(clippy::panic)]

use std::collections::BTreeSet;

use koipy_core::config::model::KoiConfig;
use serde_yaml::Value;

const BASELINE: &str = include_str!("../../tests/fixtures/config_fields_baseline.json");

/// 把 Python 导出的字段树 JSON 摊平成点分路径集合。
fn flatten_json(value: &serde_json::Value, prefix: &str, out: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                out.insert(prefix.to_string());
                return;
            }
            for (k, v) in map {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_json(v, &path, out);
            }
        }
        _ => {
            out.insert(prefix.to_string());
        }
    }
}

/// 把 Rust 配置序列化后的 YAML 值摊平成点分路径集合。
///
/// 序列不向下钻取元素：Python 侧的 `field_tree` 对 list 字段也只给一个叶子，
/// 两边保持同样的粒度才能公平比对。
fn flatten_yaml(value: &Value, prefix: &str, out: &mut BTreeSet<String>) {
    match value {
        Value::Mapping(map) if !map.is_empty() => {
            for (k, v) in map {
                let Some(key) = k.as_str() else {
                    continue;
                };
                let path = if prefix.is_empty() {
                    key.to_string()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_yaml(v, &path, out);
            }
        }
        _ => {
            out.insert(prefix.to_string());
        }
    }
}

fn python_paths() -> BTreeSet<String> {
    let json: serde_json::Value =
        serde_json::from_str(BASELINE).unwrap_or_else(|e| panic!("字段树基线必须可解析: {e}"));
    let mut out = BTreeSet::new();
    flatten_json(&json, "", &mut out);
    out
}

fn rust_paths() -> BTreeSet<String> {
    let value = serde_yaml::to_value(KoiConfig::default()).unwrap_or_else(|e| panic!("KoiConfig 必须可序列化: {e}"));
    let mut out = BTreeSet::new();
    flatten_yaml(&value, "", &mut out);
    out
}

#[test]
fn top_level_keys_match_python() {
    let py: BTreeSet<String> = python_paths().into_iter().filter(|p| !p.contains('.')).collect();
    let rs: BTreeSet<String> = rust_paths().into_iter().filter(|p| !p.contains('.')).collect();

    let missing: Vec<&String> = py.difference(&rs).collect();
    let extra: Vec<&String> = rs.difference(&py).collect();
    assert!(missing.is_empty(), "Rust 缺少顶层字段: {missing:?}\nPython: {py:?}");
    assert!(extra.is_empty(), "Rust 多出顶层字段: {extra:?}");
}

#[test]
fn every_python_field_path_exists_in_rust() {
    let py = python_paths();
    let rs = rust_paths();

    // 只检查 Python 侧声明的路径是否都能在 Rust 侧找到（序列里的元素形状单独看）。
    let missing: Vec<&String> = py.difference(&rs).collect();
    assert!(
        missing.is_empty(),
        "以下 Python 字段在 Rust 结构体里找不到对应路径（共 {} 条）:\n{}",
        missing.len(),
        missing.iter().map(|s| format!("  {s}")).collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn no_extra_rust_field_paths() {
    let py = python_paths();
    let rs = rust_paths();

    let extra: Vec<&String> = rs.difference(&py).collect();
    assert!(
        extra.is_empty(),
        "以下 Rust 字段在 Python 侧不存在（共 {} 条）:\n{}",
        extra.len(),
        extra.iter().map(|s| format!("  {s}")).collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn render_memory_monitor_is_an_opt_in_rust_extension() {
    let config: KoiConfig =
        serde_yaml::from_str("image: {memoryMonitor: true}").unwrap_or_else(|error| panic!("{error}"));
    assert!(config.image.memoryMonitor);
    let exported = serde_yaml::to_value(config).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(exported["image"]["memoryMonitor"].as_bool(), Some(true));
    assert!(!KoiConfig::default().image.memoryMonitor);
}
