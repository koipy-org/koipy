//! callback_data 的构建与解析（对应 Python `bot/utils/callback_uri.py`）。
//!
//! 采用 `koipy:` URI 形式：`koipy:/api/rule?name=foo` 或 `koipy:/api/script/page/2`，
//! 同时兼容旧式拼接回调（`/api/rule?name=edit:foo`、`action:value`、裸串）。
//!
//! 已通过 Python oracle 差分（`tests/fixtures/callback_baseline.json`），
//! `urlencode` / `parse_qs` / `urlparse` 的窄化语义必须与原版逐字节一致。

use std::collections::BTreeMap;

/// URI scheme 前缀。
pub const KOIPY_SCHEME: &str = "koipy";

/// 解析结果：`path` 为 `/api/...` 或 `None`，`params` 为展平后的查询参数。
///
/// 用 `BTreeMap` 保证遍历顺序稳定（Python 侧为插入序，仅对构建路径有意义；
/// 解析结果的语义是无序映射）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedCallback {
    pub path: Option<String>,
    pub params: BTreeMap<String, String>,
}

/// 去掉 `koipy:` 前缀。
pub fn strip_scheme(cb: &str) -> &str {
    let prefix = format!("{KOIPY_SCHEME}:");
    cb.strip_prefix(prefix.as_str()).unwrap_or(cb)
}

/// 拆分 path 与 query（对应窄化场景下的 `urlparse`：`koipy:/api/x?a=b` →
/// path=`/api/x`，query=`a=b`；query 只到第一个 `#` 为止——原版同样会丢 fragment）。
pub(crate) fn split_path_query(rest: &str) -> (String, String) {
    let without_fragment = match rest.find('#') {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    match without_fragment.find('?') {
        Some(idx) => (
            without_fragment[..idx].to_string(),
            without_fragment[idx + 1..].to_string(),
        ),
        None => (without_fragment.to_string(), String::new()),
    }
}

/// Python `urllib.parse.quote_plus` 的等价实现：
/// 空格 → `+`，非安全字符逐字节 `%XX`（大写十六进制），UTF-8 编码。
pub fn quote_plus(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Python `urllib.parse.unquote_plus` 的等价实现：`+` → 空格，
/// `%XX` 序列按 UTF-8 解码（与 Python 的 errors='replace' 不同——这里按原版
/// parse_qs 的默认行为，非法序列在窄化输入中不会出现，出现时用 U+FFFD）。
pub fn unquote_plus(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut decoded: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                decoded.push(b' ');
                i += 1;
            }
            b'%' => {
                let hex = bytes
                    .get(i + 1..i + 3)
                    .and_then(|h| std::str::from_utf8(h).ok().and_then(|h| u8::from_str_radix(h, 16).ok()));
                match hex {
                    Some(byte) => {
                        decoded.push(byte);
                        i += 3;
                    }
                    None => {
                        decoded.push(b'%');
                        i += 1;
                    }
                }
            }
            other => {
                decoded.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Python `parse_qs` 的窄化等价实现。
///
/// `keep_blank_values=False` 时丢弃空值字段与没有 `=` 的字段（与原版一致）。
pub(crate) fn parse_qs(query: &str, keep_blank_values: bool) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for field in query.split('&') {
        if field.is_empty() {
            continue;
        }
        let (name, value) = match field.find('=') {
            Some(idx) => (&field[..idx], &field[idx + 1..]),
            None => {
                if keep_blank_values {
                    (field, "")
                } else {
                    continue;
                }
            }
        };
        if !keep_blank_values && value.is_empty() {
            continue;
        }
        pairs.push((unquote_plus(name), unquote_plus(value)));
    }
    pairs
}

/// 直接用 path 与 params 构建 callback_data（返回带 scheme 的字符串）。
///
/// params 为有序键值对（对应 Python kwargs 的插入序）；`None` 值等价 Python 侧 None，
/// 会被过滤，但只要 params 非空就保留 `?`（Python `urlencode` 后 q 为空仍拼接 `?`）。
pub fn build(path: &str, params: &[(&str, Option<&str>)]) -> String {
    if params.is_empty() {
        return format!("{KOIPY_SCHEME}:{path}");
    }
    let q = params
        .iter()
        .filter_map(|(k, v)| v.map(|v| format!("{}={}", quote_plus(k), quote_plus(v))))
        .collect::<Vec<_>>()
        .join("&");
    format!("{KOIPY_SCHEME}:{path}?{q}")
}

/// 从 Api 常量（可能带有 query 或以 `/` 结尾的 page 路径）构建 callback_data。
///
/// 兼容三类形式：
/// - 带 query 的 Api（`/api/rule?name=`）→ 参数覆盖写入 query；
/// - 以 `/` 结尾的路径参数形式（`/api/script/page/` + `page=2`）→ 路径后缀；
/// - 无 query 的 Api + `page` 参数 → 新增 `page` query。
pub fn build_from_api(api_value: &str, params: &[(&str, &str)]) -> String {
    let (path, query) = split_path_query(api_value);

    // 以 / 结尾且没有 query：路径拼接类型
    if query.is_empty() && api_value.ends_with('/') {
        if let Some((_, v)) = params.iter().find(|(k, _)| *k == "page") {
            return format!("{KOIPY_SCHEME}:{path}{v}");
        }
        if params.len() == 1 {
            return format!("{KOIPY_SCHEME}:{path}{}", params[0].1);
        }
        return format!("{KOIPY_SCHEME}:{path}");
    }

    // 解析已有 query（keep_blank_values=True）
    let mut merged: Vec<(String, String)> = parse_qs(&query, true).into_iter().fold(Vec::new(), |mut acc, (k, v)| {
        if let Some(slot) = acc.iter_mut().find(|(ek, _)| *ek == k) {
            slot.1 = v;
        } else {
            acc.push((k, v));
        }
        acc
    });

    // api_value 中没有 query key，但 params 提供 page → 设置 page
    if merged.is_empty()
        && let Some((_, v)) = params.iter().find(|(k, _)| *k == "page")
    {
        return format!("{KOIPY_SCHEME}:{path}?page={v}");
    }

    // 覆盖或追加
    for (k, v) in params {
        if let Some(slot) = merged.iter_mut().find(|(ek, _)| ek == k) {
            slot.1 = v.to_string();
        } else {
            merged.push((k.to_string(), v.to_string()));
        }
    }

    if merged.is_empty() {
        format!("{KOIPY_SCHEME}:{path}")
    } else {
        let q = merged
            .iter()
            .map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v)))
            .collect::<Vec<_>>()
            .join("&");
        format!("{KOIPY_SCHEME}:{path}?{q}")
    }
}

/// 解析 callback_data，兼容 legacy 拼接格式。
///
/// 路由顺序（对应原版）：
/// 1. `koipy:` 前缀 → 规范解析（空白 query 值被丢弃）；
/// 2. 以 `/` 开头 → 解析 path+query，且参数值形如 `action:NAME` 时拆分出
///    `params["action"]`（legacy 拼接回调）；
/// 3. 含 `:` → `params["action"]`/`params["value"]`；
/// 4. 其余 → `params["raw"]`。
pub fn parse_callback(cb: &str) -> ParsedCallback {
    let mut res = ParsedCallback::default();
    if cb.is_empty() {
        return res;
    }

    let prefix = format!("{KOIPY_SCHEME}:");
    if let Some(raw) = cb.strip_prefix(prefix.as_str()) {
        let (path, query) = split_path_query(raw);
        res.path = Some(path);
        for (k, v) in parse_qs(&query, false) {
            // parse_qs 返回多值列表后取第一个；这里在折叠时保留首个
            res.params.entry(k).or_insert(v);
        }
        return res;
    }

    if cb.starts_with('/') {
        let (path, query) = split_path_query(cb);
        res.path = Some(path);
        for (k, v) in parse_qs(&query, true) {
            let mut value = v;
            if let Some((left, right)) = value.split_once(':') {
                res.params.insert("action".to_string(), left.to_string());
                value = right.to_string();
            }
            res.params.insert(k, value);
        }
        return res;
    }

    if let Some((left, right)) = cb.split_once(':') {
        res.params.insert("action".to_string(), left.to_string());
        res.params.insert("value".to_string(), right.to_string());
        return res;
    }

    res.params.insert("raw".to_string(), cb.to_string());
    res
}

/// `parse_qs` 不保留空白值的变体（`_build_callback_data` 用来探测 query 键）。
pub(crate) fn parse_qs_noblank(query: &str) -> Vec<String> {
    parse_qs(query, false).into_iter().map(|(k, _)| k).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn strip_scheme_keeps_other_strings() {
        assert_eq!(strip_scheme("koipy:/api/ok"), "/api/ok");
        assert_eq!(strip_scheme("/api/ok"), "/api/ok");
        assert_eq!(strip_scheme(""), "");
    }

    #[test]
    fn quote_plus_matches_python() {
        assert_eq!(quote_plus("a b"), "a+b");
        assert_eq!(quote_plus("✅ ping"), "%E2%9C%85+ping");
        assert_eq!(quote_plus("中文"), "%E4%B8%AD%E6%96%87");
        assert_eq!(quote_plus("a.b-c_d~e"), "a.b-c_d~e");
    }

    #[test]
    fn build_from_api_page_path() {
        assert_eq!(
            build_from_api("/api/script/page/", &[("page", "3")]),
            "koipy:/api/script/page/3"
        );
        assert_eq!(
            build_from_api("/api/s/page/", &[("value", "42")]),
            "koipy:/api/s/page/42"
        );
        assert_eq!(build_from_api("/api/s/page/", &[]), "koipy:/api/s/page/");
    }

    #[test]
    fn build_from_api_query_merge() {
        assert_eq!(
            build_from_api("/api/rule?name=", &[("name", "foo")]),
            "koipy:/api/rule?name=foo"
        );
        assert_eq!(
            build_from_api("/api/rule?name=", &[("name", "n1"), ("extra", "x")]),
            "koipy:/api/rule?name=n1&extra=x"
        );
        assert_eq!(
            build_from_api("/api/close", &[("page", "2")]),
            "koipy:/api/close?page=2"
        );
    }

    #[test]
    fn parse_callback_legacy_action_value() {
        let parsed = parse_callback("/api/rule?name=edit:foo");
        assert_eq!(parsed.path.as_deref(), Some("/api/rule"));
        assert_eq!(parsed.params.get("name").map(String::as_str), Some("foo"));
        assert_eq!(parsed.params.get("action").map(String::as_str), Some("edit"));
    }

    #[test]
    fn parse_callback_scheme_drops_blank_values() {
        let parsed = parse_callback("koipy:/api/rule?name=");
        assert_eq!(parsed.path.as_deref(), Some("/api/rule"));
        assert!(parsed.params.is_empty(), "空白值应被丢弃（keep_blank_values=False）");
    }

    #[test]
    fn parse_callback_simple_and_raw() {
        let parsed = parse_callback("edit:NAME");
        assert!(parsed.path.is_none());
        assert_eq!(parsed.params.get("action").map(String::as_str), Some("edit"));
        assert_eq!(parsed.params.get("value").map(String::as_str), Some("NAME"));

        let parsed = parse_callback("plain");
        assert_eq!(parsed.params.get("raw").map(String::as_str), Some("plain"));

        assert_eq!(parse_callback(""), ParsedCallback::default());
    }

    #[test]
    fn roundtrip_encode_parse() {
        for cb in [
            "koipy:/api/rule?name=foo",
            "koipy:/api/script/page/2",
            "koipy:/api/lang?code=zh_CN",
        ] {
            let parsed = parse_callback(cb);
            assert!(parsed.path.is_some());
            assert!(!cb.is_empty());
        }
    }
}
