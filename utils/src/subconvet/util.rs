//! 订阅解析用到的底层工具。
//!
//! 这里的每个函数都刻意对齐 Python 的行为，因为差异会直接反映到解析结果上：
//! - `urlsplit` 语义（Python 的 `urlsplit` 比 `url::Url` 宽松，且**不会**去掉默认端口）
//! - `base64.b64decode(validate=False)`（忽略非字母表字符）
//! - `parse_qsl` 的 `+` → 空格、百分号解码
//! - `unquote` 的 UTF-8 lossy 解码

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use percent_encoding::percent_decode_str;
use serde_yaml::{Mapping, Value};

/// 一个代理节点。用 `Mapping` 是为了保留字段插入顺序（原版是 dict）。
pub type Proxy = Mapping;

pub fn get<'a>(proxy: &'a Proxy, key: &str) -> Option<&'a Value> {
    proxy.get(Value::String(key.to_string()))
}

pub fn get_str<'a>(proxy: &'a Proxy, key: &str) -> Option<&'a str> {
    get(proxy, key).and_then(Value::as_str)
}

pub fn set<V: Into<Value>>(proxy: &mut Proxy, key: &str, value: V) {
    proxy.insert(Value::String(key.to_string()), value.into());
}

pub fn set_if_some<V: Into<Value>>(proxy: &mut Proxy, key: &str, value: Option<V>) {
    if let Some(value) = value {
        set(proxy, key, value);
    }
}

/// 对应 Python 的 `unquote`。
pub fn unquote(value: &str) -> String {
    percent_decode_str(value).decode_utf8_lossy().to_string()
}

/// 对应 Python 的 `unquote_plus`（`parse_qsl` 内部使用）。
pub fn unquote_plus(value: &str) -> String {
    unquote(&value.replace('+', " "))
}

/// 对应 `_bool`。
pub fn to_bool(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// 对应 `_bool`，但入参可能是任意 `Value`。
pub fn value_to_bool(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Number(n) => matches!(n.as_i64(), Some(1)),
        Value::String(s) => to_bool(s),
        _ => false,
    }
}

/// 对应 `_int_or_none`。
pub fn int_or_none(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        Value::Bool(_) => None,
        _ => None,
    }
}

pub fn str_int_or_none(value: &str) -> Option<i64> {
    value.trim().parse::<i64>().ok()
}

/// 对应 `_b64decode_bytes`：先去换行、URL-safe 字母表转标准字母表、补 `=`，
/// 再按 `validate=False` 丢弃非字母表字符。
pub fn b64decode_bytes(value: &str) -> Option<Vec<u8>> {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|c| !matches!(c, '\n' | '\r'))
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .collect();

    let alphabet = |c: char| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=';
    let mut filtered: String = cleaned.chars().filter(|c| alphabet(*c)).collect();
    while !filtered.len().is_multiple_of(4) {
        filtered.push('=');
    }

    STANDARD.decode(filtered.as_bytes()).ok()
}

/// 对应 `_b64decode_text`：解码失败返回空串。
pub fn b64decode_text(value: &str) -> String {
    match b64decode_bytes(value) {
        Some(bytes) => String::from_utf8_lossy(&bytes).to_string(),
        None => String::new(),
    }
}

/// 对应 `_b64decode_component`：先 `unquote` 再解码再 `strip`。
pub fn b64decode_component(value: &str) -> String {
    b64decode_text(&unquote(value)).trim().to_string()
}

/// 对应 `_parse_query`（`parse_qsl(keep_blank_values=True)` 后转 dict，后者覆盖前者）。
pub fn parse_query(query: &str) -> Mapping {
    let mut out = Mapping::new();
    if query.is_empty() {
        return out;
    }
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        out.insert(Value::String(unquote_plus(key)), Value::String(unquote_plus(value)));
    }
    out
}

/// `urlsplit` 的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlSplit {
    pub scheme: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub hostname: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

/// 对应 Python 的 `urlsplit`。
///
/// 与 `url::Url` 的关键差异：**不去掉默认端口**、不做规范化。
pub fn urlsplit(raw: &str) -> UrlSplit {
    let mut rest = raw;
    let mut scheme = String::new();

    if let Some(idx) = rest.find(':') {
        let candidate = &rest[..idx];
        let valid = !candidate.is_empty()
            && candidate.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && candidate
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if valid {
            scheme = candidate.to_ascii_lowercase();
            rest = &rest[idx + 1..];
        }
    }

    let mut fragment = String::new();
    if let Some(idx) = rest.find('#') {
        fragment = rest[idx + 1..].to_string();
        rest = &rest[..idx];
    }

    let mut query = String::new();
    if let Some(idx) = rest.find('?') {
        query = rest[idx + 1..].to_string();
        rest = &rest[..idx];
    }

    let mut netloc = "";
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = &after[..end];
        rest = &after[end..];
    }

    let (username, password, hostname, port) = split_netloc(netloc);

    UrlSplit {
        scheme,
        username,
        password,
        hostname,
        port,
        path: rest.to_string(),
        query,
        fragment,
    }
}

/// 对应 `_split_host_port`。
pub fn split_host_port(host_port: &str, default_port: Option<u16>) -> (String, Option<u16>) {
    let (_, _, hostname, port) = split_netloc(host_port);
    (hostname, port.or(default_port))
}

/// 拆 netloc 为 `(username, password, hostname, port)`。
///
/// `hostname` 会转小写（对应 Python `urlsplit(...).hostname`）；
/// `port` 非法时返回 `None`（对应 Python 访问 `.port` 抛 `ValueError` 后被吞掉）。
fn split_netloc(netloc: &str) -> (Option<String>, Option<String>, String, Option<u16>) {
    let (userinfo, host_port) = match netloc.rfind('@') {
        Some(idx) => (Some(&netloc[..idx]), &netloc[idx + 1..]),
        None => (None, netloc),
    };

    let (username, password) = match userinfo {
        Some(info) => match info.find(':') {
            Some(idx) => (Some(info[..idx].to_string()), Some(info[idx + 1..].to_string())),
            None => (Some(info.to_string()), None),
        },
        None => (None, None),
    };

    let (host, port) = if let Some(inner) = host_port.strip_prefix('[') {
        match inner.find(']') {
            Some(idx) => {
                let host = inner[..idx].to_string();
                let tail = &inner[idx + 1..];
                let port = tail.strip_prefix(':').and_then(parse_port);
                (host, port)
            }
            None => (host_port.to_string(), None),
        }
    } else {
        match host_port.rfind(':') {
            Some(idx) => {
                let tail = &host_port[idx + 1..];
                if tail.is_empty() {
                    (host_port[..idx].to_string(), None)
                } else {
                    (host_port[..idx].to_string(), parse_port(tail))
                }
            }
            None => (host_port.to_string(), None),
        }
    };

    (username, password, host.to_ascii_lowercase(), port)
}

fn parse_port(text: &str) -> Option<u16> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u16>().ok()
}

/// 对应 `_split_fragment`：按**第一个** `#` 切分，片段做 `unquote`。
pub fn split_fragment(raw: &str) -> (String, String) {
    match raw.find('#') {
        Some(idx) => (raw[..idx].to_string(), unquote(&raw[idx + 1..])),
        None => (raw.to_string(), String::new()),
    }
}

/// 对应 `_split_userinfo_hostport`：按**最后一个** `@` 切分。
pub fn split_userinfo_hostport(value: &str) -> (String, String) {
    match value.rfind('@') {
        Some(idx) => (value[..idx].to_string(), value[idx + 1..].to_string()),
        None => (String::new(), value.to_string()),
    }
}

/// 对应 `_default_name`。
pub fn default_name(ptype: &str, server: &str, port: Option<u16>) -> String {
    match port {
        Some(port) => format!("{ptype} {server}:{port}"),
        None => format!("{ptype} {server}"),
    }
}

/// 对应 `_name`。
pub fn name(fragment: &str, ptype: &str, server: &str, port: Option<u16>) -> String {
    if fragment.is_empty() {
        default_name(ptype, server, port)
    } else {
        fragment.to_string()
    }
}

/// 对应 `_normalize_proxy`：递归丢弃空值、`type` 转小写、`port` 转整数。
pub fn normalize_proxy(proxy: &Proxy) -> Proxy {
    let mut normalized = Mapping::new();
    for (key, value) in proxy {
        let cleaned = match value {
            Value::Null => None,
            Value::String(s) if s.is_empty() => None,
            Value::Sequence(seq) if seq.is_empty() => None,
            Value::Mapping(map) if map.is_empty() => None,
            Value::Mapping(map) => {
                let inner = normalize_proxy(map);
                if inner.is_empty() {
                    None
                } else {
                    Some(Value::Mapping(inner))
                }
            }
            other => Some(other.clone()),
        };
        if let Some(value) = cleaned {
            normalized.insert(key.clone(), value);
        }
    }

    if let Some(Value::String(t)) = normalized.get(Value::String("type".to_string()))
        && t != &t.to_ascii_lowercase()
    {
        let lowered = t.to_ascii_lowercase();
        normalized.insert(Value::String("type".to_string()), Value::String(lowered));
    }

    if let Some(port) = normalized.get(Value::String("port".to_string())).cloned()
        && let Some(parsed) = int_or_none(&port)
    {
        normalized.insert(Value::String("port".to_string()), Value::from(parsed));
    }

    normalized
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::*;

    #[test]
    fn urlsplit_keeps_default_ports() {
        let parsed = urlsplit("http://example.com:80/x");
        assert_eq!(parsed.scheme, "http");
        assert_eq!(parsed.hostname, "example.com");
        assert_eq!(parsed.port, Some(80), "不能像 url::Url 那样丢掉默认端口");
        assert_eq!(parsed.path, "/x");
    }

    #[test]
    fn urlsplit_handles_ipv6_and_userinfo() {
        let parsed = urlsplit("vless://uuid@[2001:db8::1]:443?x=1#n");
        assert_eq!(parsed.username.as_deref(), Some("uuid"));
        assert_eq!(parsed.hostname, "2001:db8::1");
        assert_eq!(parsed.port, Some(443));
        assert_eq!(parsed.query, "x=1");
        assert_eq!(parsed.fragment, "n");
    }

    #[test]
    fn urlsplit_lowercases_hostname_and_keeps_password() {
        let parsed = urlsplit("trojan://pass@Example.COM:8443");
        assert_eq!(parsed.hostname, "example.com");
        assert_eq!(parsed.username.as_deref(), Some("pass"));
        assert!(parsed.password.is_none());
    }

    #[test]
    fn urlsplit_rejects_invalid_port() {
        let parsed = urlsplit("ss://host:notaport");
        assert_eq!(parsed.port, None);
        let parsed = urlsplit("ss://host:99999");
        assert_eq!(parsed.port, None);
    }

    #[test]
    fn base64_ignores_non_alphabet_characters() {
        // Python 的 validate=False 会丢弃非字母表字符
        let decoded = b64decode_text("aGVs bG8=").to_string();
        assert_eq!(decoded, "hello");
    }

    #[test]
    fn base64_handles_url_safe_and_missing_padding() {
        assert_eq!(b64decode_text("aGVsbG8"), "hello");
        assert_eq!(b64decode_text("a-b_c"), b64decode_text("a+b/c"));
    }

    #[test]
    fn query_plus_becomes_space_and_duplicates_keep_last() {
        let q = parse_query("a=1+2&a=3&b=%E4%B8%AD");
        assert_eq!(q.get(Value::String("a".to_string())).and_then(Value::as_str), Some("3"));
        assert_eq!(
            q.get(Value::String("b".to_string())).and_then(Value::as_str),
            Some("中")
        );
    }

    #[test]
    fn normalize_drops_empty_and_lowercases_type() {
        let mut proxy = Proxy::new();
        set(&mut proxy, "type", "VLESS");
        set(&mut proxy, "empty", "");
        set(&mut proxy, "port", "443");
        let normalized = normalize_proxy(&proxy);
        assert_eq!(get_str(&normalized, "type"), Some("vless"));
        assert!(get(&normalized, "empty").is_none());
        assert_eq!(get(&normalized, "port").and_then(Value::as_i64), Some(443));
    }

    #[test]
    fn bool_matches_python_truthy_set() {
        for yes in ["1", "true", "TRUE", " yes ", "on"] {
            assert!(to_bool(yes), "{yes} 应为真");
        }
        for no in ["0", "false", "off", "", "no"] {
            assert!(!to_bool(no), "{no} 应为假");
        }
    }

    #[test]
    fn split_helpers_match_python() {
        assert_eq!(
            split_fragment("a#b#c"),
            ("a".to_string(), "b#c".to_string()),
            "按第一个 # 切分"
        );
        assert_eq!(
            split_userinfo_hostport("u@h@x"),
            ("u@h".to_string(), "x".to_string()),
            "按最后一个 @ 切分"
        );
        assert_eq!(split_host_port("host:8080", None), ("host".to_string(), Some(8080)));
        assert_eq!(split_host_port("host", Some(443)), ("host".to_string(), Some(443)));
    }
}
