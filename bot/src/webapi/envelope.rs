//! Web API 响应封装与 HTTP 头（对应 `config_api.py` 的 `_ok`/`_err`/
//! `_apply_cors`/`_apply_security_headers`/`_resolve_bind_address`/`_schema_of`）。

use serde_json::{Value, json};

use koipy_core::config::model::WebApiCfg;

/// 成功响应（原版 `_ok`）：`{"success": true, "data": ...}`（data 为 null 时省略）。
#[must_use]
pub fn ok_response(data: Value) -> Value {
    let mut payload = json!({ "success": true });
    if !data.is_null() {
        payload["data"] = data;
    }
    payload
}

/// 成功响应但显式无 data（原版 `_ok()` 无参调用）。
#[must_use]
pub fn ok_empty() -> Value {
    json!({ "success": true })
}

/// 失败响应（原版 `_err`）：`{"success": false, "error": msg, "details": ...}`。
#[must_use]
pub fn err_response(message: &str, details: Option<Value>) -> Value {
    let mut payload = json!({ "success": false, "error": message });
    if let Some(details) = details {
        payload["details"] = details;
    }
    payload
}

/// 读取配置里的 CORS 白名单（原版 `_allowed_origins`）：
/// 空/非字符串项剔除；`*` 视为不安全通配被忽略（并告警）；去重保序。
#[must_use]
pub fn allowed_origins(web_cfg: &WebApiCfg) -> Vec<String> {
    let mut cleaned: Vec<String> = Vec::new();
    for origin in &web_cfg.allowOrigins {
        let trimmed = origin.trim();
        if !trimmed.is_empty() {
            cleaned.push(trimmed.to_string());
        }
    }
    if cleaned.iter().any(|o| o == "*") {
        tracing::warn!("Ignoring insecure wildcard in `webapi.allowOrigins` for management API.");
        cleaned.retain(|o| o != "*");
    }
    let mut seen = Vec::new();
    for origin in cleaned {
        if !seen.contains(&origin) {
            seen.push(origin);
        }
    }
    seen
}

/// 依据请求 Origin 与白名单计算 CORS 响应头（原版 `_apply_cors`）。
///
/// 返回 `(name, value)` 列表；Origin 缺失或不在白名单时为空。
#[must_use]
pub fn cors_headers(origin: Option<&str>, allowed: &[String]) -> Vec<(String, String)> {
    let Some(origin) = origin.filter(|o| allowed.iter().any(|a| a == o)) else {
        return Vec::new();
    };
    vec![
        ("Access-Control-Allow-Origin".to_string(), origin.to_string()),
        ("Access-Control-Allow-Credentials".to_string(), "true".to_string()),
        (
            "Access-Control-Allow-Headers".to_string(),
            "Content-Type, X-Access-Password".to_string(),
        ),
        (
            "Access-Control-Allow-Methods".to_string(),
            "GET,POST,PUT,PATCH,DELETE,OPTIONS".to_string(),
        ),
        ("Vary".to_string(), "Origin".to_string()),
    ]
}

/// 安全响应头（原版 `_apply_security_headers`，逐条对齐）。
#[must_use]
pub fn security_headers() -> Vec<(String, String)> {
    vec![
        ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
        ("Referrer-Policy".to_string(), "no-referrer".to_string()),
        (
            "Permissions-Policy".to_string(),
            "geolocation=(), microphone=(), camera=()".to_string(),
        ),
        ("X-Frame-Options".to_string(), "DENY".to_string()),
        (
            "Content-Security-Policy".to_string(),
            "default-src 'self'; \
             script-src 'self'; \
             style-src 'self' 'unsafe-inline'; \
             img-src 'self' data:; \
             connect-src 'self'; \
             font-src 'self' data:; \
             object-src 'none'; \
             base-uri 'self'; \
             form-action 'self'; \
             frame-ancestors 'none'"
                .to_string(),
        ),
    ]
}

/// 解析 `webapi.address` 为 `(host, port)`（原版 `_resolve_bind_address`）。
///
/// 支持：`http(s)://host[:port]`、`[v6]:port`、`host:port`、纯端口、默认 `127.0.0.1:8899`。
#[must_use]
pub fn resolve_bind_address(address: &str) -> (String, u16) {
    const DEFAULT_HOST: &str = "127.0.0.1";
    const DEFAULT_PORT: u16 = 8899;

    let raw = address.trim();
    if raw.is_empty() {
        return (DEFAULT_HOST.to_string(), DEFAULT_PORT);
    }

    if let Some(rest) = raw.strip_prefix("http://").or_else(|| raw.strip_prefix("https://")) {
        // 借助 url crate 的解析语义（原版 urlparse）。
        let with_scheme = if raw.starts_with("http://") {
            format!("http://{rest}")
        } else {
            format!("https://{rest}")
        };
        if let Ok(parsed) = url::Url::parse(&with_scheme) {
            let host = parsed.host_str().unwrap_or(DEFAULT_HOST).to_string();
            let port = parsed.port().unwrap_or(DEFAULT_PORT);
            return (host, port);
        }
        return (DEFAULT_HOST.to_string(), DEFAULT_PORT);
    }

    if let Some(rest) = raw.strip_prefix('[') {
        // [v6]:port 或 [v6]
        if let Some(end) = rest.find(']')
            && end > 0
        {
            let host = &rest[..end];
            let tail = &rest[end + 1..];
            if let Some(port_str) = tail.strip_prefix(':')
                && let Ok(port) = port_str.parse::<u16>()
                && port >= 1
            {
                return (host.to_string(), port);
            }
            return (host.to_string(), DEFAULT_PORT);
        }
    }

    if let Some(colon) = raw.rfind(':') {
        let (host, port_str) = (&raw[..colon], &raw[colon + 1..]);
        if !host.is_empty()
            && let Ok(port) = port_str.parse::<u16>()
            && port >= 1
        {
            return (host.to_string(), port);
        }
    }

    if let Ok(port) = raw.parse::<u16>()
        && port >= 1
    {
        return (DEFAULT_HOST.to_string(), port);
    }

    (raw.to_string(), DEFAULT_PORT)
}

/// 递归生成 JSON schema（原版 `_schema_of`：object/array/boolean/integer/number/null/string）。
#[must_use]
pub fn schema_of(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let properties: serde_json::Map<String, Value> =
                map.iter().map(|(k, v)| (k.clone(), schema_of(v))).collect();
            json!({ "type": "object", "properties": properties })
        }
        Value::Array(items) => {
            let item_schema = items.first().map_or_else(|| json!({ "type": "unknown" }), schema_of);
            json!({ "type": "array", "items": item_schema })
        }
        Value::Bool(_) => json!({ "type": "boolean" }),
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                json!({ "type": "integer" })
            } else {
                json!({ "type": "number" })
            }
        }
        Value::Null => json!({ "type": "null" }),
        Value::String(_) => json!({ "type": "string" }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn ok_envelope_omits_null_data() {
        assert_eq!(ok_empty(), json!({ "success": true }));
        assert_eq!(
            ok_response(json!({ "a": 1 })),
            json!({ "success": true, "data": { "a": 1 } })
        );
    }

    #[test]
    fn err_envelope_details_optional() {
        assert_eq!(err_response("bad", None), json!({ "success": false, "error": "bad" }));
        assert_eq!(
            err_response("bad", Some(json!("why"))),
            json!({ "success": false, "error": "bad", "details": "why" })
        );
    }

    #[test]
    fn wildcard_origin_is_dropped() {
        let cfg = WebApiCfg {
            allowOrigins: vec!["*".to_string(), "http://a.b".to_string(), "http://a.b".to_string()],
            ..WebApiCfg::default()
        };
        let allowed = allowed_origins(&cfg);
        assert_eq!(allowed, vec!["http://a.b".to_string()], "通配被剔除且去重");
    }

    #[test]
    fn cors_headers_only_for_allowed_origin() {
        let allowed = vec!["http://ok".to_string()];
        assert!(cors_headers(Some("http://no"), &allowed).is_empty());
        assert!(cors_headers(None, &allowed).is_empty());
        let headers = cors_headers(Some("http://ok"), &allowed);
        assert!(headers.contains(&("Access-Control-Allow-Origin".to_string(), "http://ok".to_string())));
        assert!(headers.contains(&("Vary".to_string(), "Origin".to_string())));
    }

    #[test]
    fn bind_address_variants() {
        assert_eq!(resolve_bind_address(""), ("127.0.0.1".to_string(), 8899));
        assert_eq!(resolve_bind_address("9000"), ("127.0.0.1".to_string(), 9000));
        assert_eq!(resolve_bind_address("0.0.0.0:1234"), ("0.0.0.0".to_string(), 1234));
        assert_eq!(
            resolve_bind_address("http://1.2.3.4:5678"),
            ("1.2.3.4".to_string(), 5678)
        );
        assert_eq!(
            resolve_bind_address("https://a.b"),
            ("a.b".to_string(), 8899),
            "无端口用默认"
        );
        assert_eq!(resolve_bind_address("[::1]:7777"), ("::1".to_string(), 7777));
        assert_eq!(resolve_bind_address("[::1]"), ("::1".to_string(), 8899));
        assert_eq!(resolve_bind_address("hostonly"), ("hostonly".to_string(), 8899));
        // 非法端口 → 整串当 host
        assert_eq!(resolve_bind_address("host:abc"), ("host:abc".to_string(), 8899));
    }

    #[test]
    fn schema_types() {
        assert_eq!(
            schema_of(&json!({ "a": 1 })),
            json!({ "type": "object", "properties": { "a": { "type": "integer" } } })
        );
        assert_eq!(
            schema_of(&json!([1.5])),
            json!({ "type": "array", "items": { "type": "number" } })
        );
        assert_eq!(schema_of(&json!(true)), json!({ "type": "boolean" }));
        assert_eq!(schema_of(&Value::Null), json!({ "type": "null" }));
        assert_eq!(
            schema_of(&json!([])),
            json!({ "type": "array", "items": { "type": "unknown" } })
        );
    }
}
