//! Serializes normalized proxies in the selected subscription format.

use serde_json::json;
use serde_yaml::{Mapping, Value};

use super::util::get;
use super::yaml_dump::{YamlDumpOptions, dump};
use crate::subconvet::SubConvertError;

pub const CLASHMETA_TARGETS: &[&str] = &["clash", "clashmeta", "clash.meta", "meta", "mihomo", "stash"];
pub const JSON_TARGETS: &[&str] = &["json", "plain json", "plainjson"];

/// Resolves output format aliases.
pub fn normalize_target(target: Option<&str>) -> String {
    target.unwrap_or("ClashMeta").trim().to_string()
}

/// Normalizes a proxy for export.
pub fn producer_normalize_proxy(proxy: &Mapping) -> Mapping {
    normalize_owned(proxy.clone())
}

fn normalize_owned(mut item: Mapping) -> Mapping {
    if let Some(Value::String(t)) = item.get_mut("type") {
        if t.is_ascii() {
            t.make_ascii_lowercase();
        } else {
            *t = t.to_lowercase();
        }
    }
    if let Some(port) = item.get_mut("port")
        && let Some(converted) = python_int(port)
    {
        *port = Value::from(converted);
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

    compact_map(&mut item);
    item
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

/// Converts a value to an integer for export.
fn python_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(true) => Some(1),
        Value::Bool(false) => Some(0),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Formats a value as subscription text.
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

/// Formats a value as a quoted literal.
fn py_repr(value: &Value) -> String {
    match value {
        Value::String(s) => {
            // Prefer single quotes unless double quotes avoid an escape.
            if s.contains('\'') && !s.contains('"') {
                format!("\"{s}\"")
            } else {
                format!("'{s}'")
            }
        }
        other => py_str(other),
    }
}

/// Compacts a proxy entry for export.
fn compact_map(map: &mut Mapping) {
    map.retain(|_, value| {
        if is_compact_falsy(value) {
            return false;
        }
        compact(value);
        true
    });
}

fn compact(value: &mut Value) {
    match value {
        Value::Mapping(map) => compact_map(map),
        Value::Sequence(seq) => seq.retain_mut(|v| {
            if matches!(v, Value::Null) || matches!(v, Value::String(s) if s.is_empty()) {
                return false;
            }
            compact(v);
            true
        }),
        _ => {}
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

/// Formats the comments that precede exported proxies.
fn comment_lines(value: &Value) -> Vec<String> {
    match value {
        Value::Sequence(seq) => seq.iter().map(py_str).collect(),
        Value::String(s) => s.chars().map(|c| c.to_string()).collect(),
        Value::Mapping(map) => map.keys().map(py_str).collect(),
        _ => Vec::new(),
    }
}

/// Renders a Clash Meta subscription.
pub fn produce_clashmeta(proxies: &[Mapping], metadata: Option<&Mapping>) -> String {
    render_clashmeta(proxies.iter().cloned(), metadata.cloned().unwrap_or_default())
}

fn clash_node(node: Mapping) -> Option<Value> {
    let mut node = normalize_owned(node);
    match node.get("type").and_then(Value::as_str) {
        Some("masque-surge") => return None,
        Some("anytls") if node.get("reuse").and_then(Value::as_bool) == Some(false) => {
            node.remove("reuse");
            node.insert("disable-reuse".into(), true.into());
        }
        Some("snell") => {
            let version = node.get("version").and_then(python_int).unwrap_or(1);
            if node.contains_key("version") {
                node.insert("version".into(), version.into());
            }
            if version < 3 {
                node.remove("udp");
            }
            if version < 6 {
                node.remove("mode");
            }
            if node.get("plugin").and_then(Value::as_str) == Some("shadow-tls")
                && let Some(Value::Mapping(mut opts)) = node.remove("plugin-opts")
            {
                node.remove("plugin");
                opts.insert("mode".into(), "shadow-tls".into());
                node.insert("obfs-opts".into(), Value::Mapping(opts));
            }
        }
        Some("vless") if node.get("network").and_then(Value::as_str) == Some("xhttp") => {
            let upstream_reality =
                node.contains_key("reality-opts") && node.get("tls").and_then(Value::as_bool) == Some(true);
            if let Some(down) = node
                .get_mut("xhttp-opts")
                .and_then(|opts| opts.get_mut("download-settings"))
                .and_then(Value::as_mapping_mut)
            {
                if down
                    .get("reality-opts")
                    .is_some_and(|opts| opts.get("public-key").and_then(Value::as_str).is_none_or(str::is_empty))
                {
                    return None;
                }
                if upstream_reality
                    && down.get("tls").and_then(Value::as_bool) == Some(true)
                    && !down.contains_key("reality-opts")
                {
                    // Explicitly prevent TLS downloads from inheriting upstream REALITY.
                    let mut none = Mapping::new();
                    none.insert("public-key".into(), "".into());
                    down.insert("reality-opts".into(), Value::Mapping(none));
                }
            }
        }
        _ => (),
    }
    Some(Value::Mapping(node))
}

fn render_clashmeta(proxies: impl Iterator<Item = Mapping>, mut payload: Mapping) -> String {
    let comments = payload.remove("_comments");
    payload.insert(
        Value::String("proxies".to_string()),
        Value::Sequence(proxies.filter_map(clash_node).collect()),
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
        format!("{}\n{}", lines.join("\n"), text)
    }
}

/// Converts a subscription value to JSON.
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

/// Renders a JSON subscription.
pub fn produce_json(proxies: &[Mapping]) -> String {
    render_json(proxies.iter().cloned())
}

fn render_json(proxies: impl Iterator<Item = Mapping>) -> String {
    let arr: Vec<_> = proxies
        .map(normalize_owned)
        .map(|p| value_to_json(&Value::Mapping(p)))
        .collect();
    serde_json::to_string_pretty(&arr).unwrap_or_default()
}

/// Selects the exporter for the requested target.
pub fn produce(
    proxies: &[Mapping],
    target: Option<&str>,
    metadata: Option<&Mapping>,
) -> Result<String, SubConvertError> {
    produce_owned(proxies.iter().cloned(), target, metadata.cloned().unwrap_or_default())
}

pub(super) fn produce_owned(
    proxies: impl Iterator<Item = Mapping>,
    target: Option<&str>,
    metadata: Mapping,
) -> Result<String, SubConvertError> {
    let normalized = normalize_target(target);
    let lower = normalized.to_lowercase();
    if CLASHMETA_TARGETS.contains(&lower.as_str()) {
        Ok(render_clashmeta(proxies, metadata))
    } else if JSON_TARGETS.contains(&lower.as_str()) {
        Ok(render_json(proxies))
    } else {
        Err(SubConvertError::UnsupportedTarget(normalized))
    }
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
