//! 订阅产出，对应 Python 的 `utils/subconvet/producers.py`。
//!
//! 注意：本模块的 `_normalize_proxy` 与 `parsers.py` 的同名函数**不是**同一个函数
//! —— producers 版会补默认 `name`，且列表内的空映射/空序列会被保留
//! （`util::normalize_proxy` 对应 parsers 版，别混用）。

use serde_json::json;
use serde_yaml::{Mapping, Value};

use super::util::get;
use super::yaml_dump::{YamlDumpOptions, dump};
use crate::subconvet::SubConvertError;

pub const CLASHMETA_TARGETS: &[&str] = &["clash", "clashmeta", "clash.meta", "meta", "mihomo", "stash"];
pub const JSON_TARGETS: &[&str] = &["json", "plain json", "plainjson"];

/// 对应 `normalize_target`。
pub fn normalize_target(target: Option<&str>) -> String {
    target.unwrap_or("ClashMeta").trim().to_string()
}

fn matches(targets: &[&str], target: Option<&str>) -> bool {
    let normalized = normalize_target(target);
    targets.iter().any(|t| *t == normalized.to_lowercase())
}

/// 对应 `producers._normalize_proxy`（producers 版）。
pub fn producer_normalize_proxy(proxy: &Mapping) -> Mapping {
    let mut item = proxy.clone();

    if let Some(Value::String(t)) = get(&item, "type").cloned() {
        let lowered = t.to_lowercase();
        if lowered != t {
            set(&mut item, "type", Value::String(lowered));
        }
    }

    if let Some(port) = get(&item, "port").cloned()
        && let Some(converted) = python_int(&port)
    {
        set(&mut item, "port", Value::from(converted));
        // Python 的 `except (TypeError, ValueError): pass` —— 转换失败保持原值。
    }

    let name_empty = match get(&item, "name") {
        None => true,
        Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(_) => false,
    };
    if name_empty {
        let server = match get(&item, "server") {
            Some(v) => py_str(v),
            None => "proxy".to_string(),
        };
        let port = match get(&item, "port") {
            Some(v) => py_str(v),
            None => String::new(),
        };
        let ptype = match get(&item, "type") {
            Some(v) => py_str(v),
            None => "proxy".to_string(),
        };
        set(
            &mut item,
            "name",
            Value::String(rstrip_colon(format!("{ptype} {server}:{port}"))),
        );
    }

    compact(&Value::Mapping(item)).as_mapping().cloned().unwrap_or_default()
}

fn rstrip_colon(mut text: String) -> String {
    while text.ends_with(':') {
        text.pop();
    }
    text
}

fn set(proxy: &mut Mapping, key: &str, value: Value) {
    proxy.insert(Value::String(key.to_string()), value);
}

/// Python `int(value)` 的等价转换（失败返回 None）。
fn python_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(true) => Some(1),
        Value::Bool(false) => Some(0),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Python `str()` 语义。
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                super::yaml_dump::py_float_repr(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::Null => "None".to_string(),
        Value::Sequence(seq) => {
            let inner: Vec<String> = seq.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Mapping(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", py_repr(k), py_repr(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
        Value::Tagged(tagged) => py_str(&tagged.value),
    }
}

/// Python `repr()` 的近似：字符串带单引号，容器递归。
fn py_repr(value: &Value) -> String {
    match value {
        Value::String(s) => {
            // Python repr 对字符串优先用单引号；含 ' 且不含 " 时用双引号。
            if s.contains('\'') && !s.contains('"') {
                format!("\"{s}\"")
            } else {
                format!("'{s}'")
            }
        }
        other => py_str(other),
    }
}

/// 对应 `_compact`：映射丢 None/""/[]/{}；序列丢 None/""（保留空映射/空序列元素）。
fn compact(value: &Value) -> Value {
    match value {
        Value::Mapping(map) => {
            let mut out = Mapping::new();
            for (k, v) in map {
                if is_compact_falsy(v) {
                    continue;
                }
                out.insert(k.clone(), compact(v));
            }
            Value::Mapping(out)
        }
        Value::Sequence(seq) => {
            let out: Vec<Value> = seq
                .iter()
                .filter(|v| !matches!(v, Value::Null) && !matches!(v, Value::String(s) if s.is_empty()))
                .map(compact)
                .collect();
            Value::Sequence(out)
        }
        other => other.clone(),
    }
}

fn is_compact_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Sequence(seq) => seq.is_empty(),
        Value::Mapping(map) => map.is_empty(),
        _ => false,
    }
}

fn normalize_proxies(proxies: &[Mapping]) -> Vec<Mapping> {
    proxies.iter().map(producer_normalize_proxy).collect()
}

/// 对应 `"\n".join(str(line) for line in comments)`。
fn comment_lines(value: &Value) -> Vec<String> {
    match value {
        Value::Sequence(seq) => seq.iter().map(py_str).collect(),
        Value::String(s) => s.chars().map(|c| c.to_string()).collect(),
        Value::Mapping(map) => map.keys().map(py_str).collect(),
        _ => Vec::new(),
    }
}

/// 对应 `ClashMetaProducer.produce`。
pub fn produce_clashmeta(proxies: &[Mapping], metadata: Option<&Mapping>) -> String {
    let mut payload = metadata.cloned().unwrap_or_default();
    let comments = payload.remove(Value::String("_comments".to_string()));
    payload.insert(
        Value::String("proxies".to_string()),
        Value::Sequence(normalize_proxies(proxies).into_iter().map(Value::Mapping).collect()),
    );
    let text = dump(
        &Value::Mapping(payload),
        YamlDumpOptions {
            allow_unicode: true,
            sort_keys: false,
        },
    );
    let lines = comments.map(|v| comment_lines(&v)).unwrap_or_default();
    if lines.is_empty() {
        text
    } else {
        // 只有写在文档正文之前，YAML 注释才不会被后续解析吞掉。
        format!("{}\n{}", lines.join("\n"), text)
    }
}

/// 把 `serde_yaml::Value` 转成 `serde_json::Value`（用于 JSON 产出与差分）。
pub fn value_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Null => serde_json::Value::Null,
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                json!(i)
            } else if let Some(u) = n.as_u64() {
                json!(u)
            } else {
                json!(n.as_f64())
            }
        }
        Value::String(s) => serde_json::Value::String(s.clone()),
        Value::Sequence(seq) => serde_json::Value::Array(seq.iter().map(value_to_json).collect()),
        Value::Mapping(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map {
                let key = match k {
                    Value::String(s) => s.clone(),
                    other => serde_yaml::to_string(other).unwrap_or_default().trim_end().to_string(),
                };
                obj.insert(key, value_to_json(v));
            }
            serde_json::Value::Object(obj)
        }
        Value::Tagged(tagged) => value_to_json(&tagged.value),
    }
}

/// 对应 `JsonProducer.produce`（`json.dumps(..., ensure_ascii=False, indent=2)`）。
pub fn produce_json(proxies: &[Mapping]) -> String {
    let arr: Vec<serde_json::Value> = normalize_proxies(proxies)
        .iter()
        .map(|p| value_to_json(&Value::Mapping(p.clone())))
        .collect();
    serde_json::to_string_pretty(&serde_json::Value::Array(arr)).unwrap_or_default()
}

/// 对应 `ProducerRegistry.produce`。
pub fn produce(
    proxies: &[Mapping],
    target: Option<&str>,
    metadata: Option<&Mapping>,
) -> Result<String, SubConvertError> {
    let normalized = normalize_target(target);
    if matches(CLASHMETA_TARGETS, target) {
        return Ok(produce_clashmeta(proxies, metadata));
    }
    if matches(JSON_TARGETS, target) {
        return Ok(produce_json(proxies));
    }
    Err(SubConvertError::UnsupportedTarget(normalized))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::panic,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::field_reassign_with_default
    )]

    use super::*;

    #[test]
    fn normalize_target_defaults_and_trims() {
        assert_eq!(normalize_target(None), "ClashMeta");
        assert_eq!(normalize_target(Some("  clash ")), "clash");
    }

    #[test]
    fn producer_normalize_adds_default_name() {
        let mut proxy = Mapping::new();
        set(&mut proxy, "type", "VLESS".into());
        set(&mut proxy, "server", "example.com".into());
        set(&mut proxy, "port", Value::from(443));
        let normalized = producer_normalize_proxy(&proxy);
        assert_eq!(
            get(&normalized, "name").and_then(Value::as_str),
            Some("vless example.com:443")
        );
    }

    #[test]
    fn producer_normalize_keeps_existing_name_and_compacts() {
        let mut proxy = Mapping::new();
        set(&mut proxy, "name", "  n1".into());
        set(&mut proxy, "type", "ss".into());
        set(&mut proxy, "drop", Value::Null);
        set(&mut proxy, "port", Value::String("443".into()));
        let normalized = producer_normalize_proxy(&proxy);
        assert_eq!(get(&normalized, "name").and_then(Value::as_str), Some("  n1"));
        assert!(get(&normalized, "drop").is_none());
        assert_eq!(get(&normalized, "port").and_then(Value::as_i64), Some(443));
    }

    #[test]
    fn unsupported_target_errors() {
        let proxies: Vec<Mapping> = Vec::new();
        let err = produce(&proxies, Some("surge"), None).unwrap_err();
        assert!(matches!(err, SubConvertError::UnsupportedTarget(t) if t == "surge"));
    }

    #[test]
    fn json_producer_pretty_prints_two_space_indent() {
        let mut proxy = Mapping::new();
        set(&mut proxy, "name", "n1".into());
        set(&mut proxy, "type", "ss".into());
        set(&mut proxy, "port", Value::from(443));
        let out = produce_json(&[proxy]);
        assert_eq!(
            out,
            "[\n  {\n    \"name\": \"n1\",\n    \"type\": \"ss\",\n    \"port\": 443\n  }\n]"
        );
    }
}
