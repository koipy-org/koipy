//! Checks that serialized configuration includes the expected field paths.
#![allow(clippy::panic)]

use std::collections::BTreeSet;

use koipy_core::config::model::KoiConfig;
use serde_yaml::Value;

const BASELINE: &str = include_str!("../../tests/fixtures/config_fields_baseline.json");

/// Collects nested field paths from the expected JSON structure.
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

/// Collects field paths from the serialized YAML configuration.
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
fn retained_python_field_paths_exist_in_rust() {
    let mut py = python_paths();
    py.retain(|path| {
        !matches!(
            path.as_str(),
            "network.socks5Proxy" | "slaveConfig.geoClustering" | "image.speedEndColorSwitch"
        ) && !path.starts_with("image.color.background.speedTitle.")
            && !path.starts_with("image.color.background.topoTitle.")
    });
    let rs = rust_paths();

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
