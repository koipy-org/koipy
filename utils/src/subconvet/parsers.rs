//! Parses structured subscriptions and individual proxy links.

use std::borrow::Cow;

mod mieru;
mod xhttp;

use serde_yaml::{Mapping, Value};

use super::util::{
    Proxy, b64decode_component, b64decode_text, default_name, get, get_str, int_or_none, name, normalize_in_place,
    parse_query, set, split_fragment, split_host_port, split_userinfo_hostport, to_bool, unquote, urlsplit,
    value_to_bool,
};

/// Proxy protocols recognized by the parser.
pub const SUPPORTED_PROXY_TYPES: &[&str] = &[
    "anytls",
    "http",
    "hysteria",
    "hysteria2",
    "miu",
    "mieru",
    "ss",
    "ssr",
    "socks5",
    "trojan",
    "tuic",
    "vless",
    "vmess",
    "wireguard",
    "x365",
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("{0}")]
    NotMatched(String),
    #[error("{0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, ParseError>;

/// Parsed proxies and comments from a subscription.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubscriptionDocument {
    pub proxies: Vec<Proxy>,
    pub metadata: Mapping,
    /// Comments retained from structured input.
    pub comments: Vec<String>,
}

// ---------------------------------------------------------------- 平台无关小工具

/// Returns the first nonempty value.
fn first_truthy<'a>(candidates: &[Option<&'a Value>]) -> Option<&'a Value> {
    candidates.iter().flatten().copied().find(|v| truthy(v))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Sequence(seq) => !seq.is_empty(),
        Value::Mapping(map) => !map.is_empty(),
        Value::Tagged(_) => true,
    }
}

/// Converts a subscription value to text.
fn as_py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::Null => "None".to_string(),
        other => serde_yaml::to_string(other).unwrap_or_default().trim_end().to_string(),
    }
}

fn query_str<'a>(query: &'a Mapping, key: &str) -> Option<&'a str> {
    query.get(key).and_then(Value::as_str)
}

/// `query.get(a) or query.get(b) or ...` 后取字符串。
fn query_first<'a>(query: &'a Mapping, keys: &[&str]) -> Option<Cow<'a, str>> {
    keys.iter()
        .filter_map(|key| query.get(*key))
        .find(|value| truthy(value))
        .map(|value| match value {
            Value::String(s) => Cow::Borrowed(s.as_str()),
            other => Cow::Owned(as_py_str(other)),
        })
}

fn ensure_map<'a>(proxy: &'a mut Proxy, key: &str) -> &'a mut Mapping {
    let entry = proxy
        .entry(Value::String(key.to_string()))
        .or_insert_with(|| Value::Mapping(Mapping::new()));
    if !matches!(entry, Value::Mapping(_)) {
        *entry = Value::Mapping(Mapping::new());
    }
    match entry {
        Value::Mapping(map) => map,
        _ => unreachable!("刚保证过是 Mapping"),
    }
}

// ---------------------------------------------------------------- transport / tls / reality

/// Applies transport settings to a proxy.
fn set_transport(proxy: &mut Proxy, query: &Mapping, network: Option<&str>) -> Result<()> {
    let raw = network
        .map(Cow::Borrowed)
        .or_else(|| query_first(query, &["type", "network", "net"]));
    let Some(net) = raw else { return Ok(()) };
    let net = if net == "splithttp" {
        Cow::Borrowed("xhttp")
    } else {
        net
    };
    if net.is_empty() || net == "tcp" || net == "none" {
        return Ok(());
    }

    if net == "httpupgrade" {
        set(proxy, "network", "ws");
        ensure_map(proxy, "ws-opts").insert(Value::String("v2ray-http-upgrade".to_string()), Value::Bool(true));
    } else {
        set(proxy, "network", net.as_ref());
    }

    let decoded = |keys: &[&str]| query_first(query, keys).map(Cow::into_owned).unwrap_or_default();
    let path = || decoded(&["path", "wspath", "ws-path"]);
    let host = || decoded(&["host", "wsHost", "ws-host"]);
    match net.as_ref() {
        "xhttp" => xhttp::apply(proxy, query)?,
        "ws" | "httpupgrade" => {
            let opts = ensure_map(proxy, "ws-opts");
            let (mut path, host) = (path(), host());
            if let Some((base, params)) = path.split_once('?') {
                let mut keep = Vec::new();
                for param in params.split('&') {
                    if let Some(size) = param.strip_prefix("ed=").and_then(|n| n.parse::<u32>().ok()) {
                        set(opts, "max-early-data", size);
                        set(opts, "early-data-header-name", "Sec-WebSocket-Protocol");
                    } else {
                        keep.push(param);
                    }
                }
                if opts.contains_key("max-early-data") {
                    path = if keep.is_empty() {
                        base.to_string()
                    } else {
                        format!("{base}?{}", keep.join("&"))
                    };
                }
            }
            if !path.is_empty() {
                set(opts, "path", path);
            }
            if !host.is_empty() {
                set(ensure_map(opts, "headers"), "Host", host);
            }
        }
        "grpc" => {
            let opts = ensure_map(proxy, "grpc-opts");
            let service_name = decoded(&["serviceName", "service-name"]);
            if !service_name.is_empty() {
                opts.insert(
                    Value::String("grpc-service-name".to_string()),
                    Value::String(service_name),
                );
            }
            if let Some(authority) = query_str(query, "authority") {
                opts.insert(
                    Value::String("grpc-authority".to_string()),
                    Value::String(authority.to_string()),
                );
            }
        }
        "h2" | "http" => {
            let opts = ensure_map(proxy, "h2-opts");
            let (path, host) = (path(), host());
            if !path.is_empty() {
                opts.insert(Value::String("path".to_string()), Value::String(path));
            }
            if !host.is_empty() {
                opts.insert(
                    Value::String("host".to_string()),
                    Value::Sequence(
                        host.split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(Value::from)
                            .collect(),
                    ),
                );
            }
        }
        _ => {}
    }
    Ok(())
}

/// Applies TLS settings to a proxy.
fn apply_cert(proxy: &mut Proxy, query: &Mapping) {
    if let Some(vcn) = query_first(query, &["vcn", "name-cert-verify"])
        && let Some(first) = vcn.split(',').map(str::trim).find(|part| !part.is_empty())
    {
        set(proxy, "name-cert-verify", first);
    }
    if let Some(ech) = query_str(query, "ech") {
        apply_ech(proxy, ech);
    }
    if let Some(fp) = query_str(query, "pcs") {
        set(proxy, "tls-fingerprint", fp);
    }
}

fn apply_ech(proxy: &mut Proxy, ech: &str) {
    if !ech.trim().is_empty() {
        let opts = ensure_map(proxy, "ech-opts");
        set(opts, "enable", true);
        if !ech.contains("://") {
            set(opts, "config", ech);
        } else if let Some((name, _)) = ech.split_once('+') {
            set(opts, "query-server-name", name);
        }
    }
}

fn apply_flags(proxy: &mut Proxy, query: &Mapping) {
    for key in ["udp", "tfo"] {
        if let Some(value) = query_str(query, key) {
            set(proxy, key, value.is_empty() || to_bool(value));
        }
    }
}

fn apply_tls(proxy: &mut Proxy, query: &Mapping, security: Option<&str>) {
    apply_cert(proxy, query);
    let sec = security
        .map(Cow::Borrowed)
        .or_else(|| query_first(query, &["security", "tls"]));
    if sec.is_some_and(|s| s.eq_ignore_ascii_case("tls") || s.eq_ignore_ascii_case("reality"))
        || query.get("tls").is_some_and(value_to_bool)
    {
        set(proxy, "tls", true);
    }

    if let Some(sni) = query_first(query, &["sni", "peer", "servername"]) {
        let decoded = unquote(&sni);
        set(proxy, "servername", decoded.clone());
        set(proxy, "sni", decoded);
    }
    if let Some(fp) = query_first(query, &["fp", "client-fingerprint", "fingerprint"]) {
        set(proxy, "client-fingerprint", fp.into_owned());
    }
    if let Some(alpn) = query_first(query, &["alpn"]) {
        let parts: Vec<Value> = unquote(&alpn)
            .split(',')
            .filter(|part| !part.is_empty())
            .map(|part| Value::String(part.to_string()))
            .collect();
        set(proxy, "alpn", Value::Sequence(parts));
    }
    if let Some(insecure) = first_truthy(&[
        query.get("allowInsecure"),
        query.get("insecure"),
        query.get("skip-cert-verify"),
    ]) && value_to_bool(insecure)
    {
        set(proxy, "skip-cert-verify", true);
    }
}

/// Applies Reality settings to a proxy.
fn apply_reality(proxy: &mut Proxy, query: &Mapping) {
    let mut opts = Mapping::new();
    if query.contains_key("pbk")
        && query
            .get("support-x25519mlkem768")
            .is_some_and(|v| value_to_bool(v) || v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("t")))
    {
        set(&mut opts, "support-x25519mlkem768", true);
    }
    if let Some(pbk) = query_str(query, "pbk") {
        opts.insert(Value::String("public-key".to_string()), Value::String(pbk.to_string()));
    }
    if let Some(sid) = query_str(query, "sid") {
        opts.insert(Value::String("short-id".to_string()), Value::String(sid.to_string()));
    }
    if let Some(spx) = query_str(query, "spx") {
        opts.insert(Value::String("spider-x".to_string()), Value::String(unquote(spx)));
    }
    if !opts.is_empty() {
        set(proxy, "reality-opts", Value::Mapping(opts));
    }
}

// ---------------------------------------------------------------- 各协议 URI

/// Parses a Shadowsocks link into a proxy entry.
fn parse_ss_uri(line: &str) -> Result<Proxy> {
    let body = line.strip_prefix("ss://").unwrap_or(line);
    let (raw, fragment) = split_fragment(body);
    let (content, query_raw) = match raw.split_once('?') {
        Some((c, q)) => (c.to_string(), q.to_string()),
        None => (raw, String::new()),
    };
    let query = parse_query(&query_raw);

    let (userinfo, host_port) = if content.contains('@') {
        let (userinfo, host_port) = split_userinfo_hostport(&content);
        let userinfo = unquote(&userinfo);
        let userinfo = if userinfo.contains(':') {
            userinfo
        } else {
            b64decode_component(&userinfo)
        };
        (userinfo, host_port)
    } else {
        let decoded = b64decode_component(&content);
        split_userinfo_hostport(&decoded)
    };

    let Some((cipher, password)) = userinfo.split_once(':') else {
        return Err(ParseError::Invalid("invalid ss userinfo".to_string()));
    };
    let (server, port) = split_host_port(host_port.trim_end_matches('/'), None);

    let mut proxy = Proxy::new();
    set(&mut proxy, "name", name(&fragment, "ss", &server, port));
    set(&mut proxy, "type", "ss");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    set(&mut proxy, "cipher", cipher);
    set(&mut proxy, "password", password);

    apply_ss_plugin(&mut proxy, query_str(&query, "plugin"));
    apply_flags(&mut proxy, &query);
    if query.contains_key("security") || query.contains_key("type") {
        apply_tls(&mut proxy, &query, None);
        apply_reality(&mut proxy, &query);
        set_transport(&mut proxy, &query, None)?;
    }
    Ok(proxy)
}

fn set_if_port(proxy: &mut Proxy, port: Option<u16>) {
    if let Some(port) = port {
        set(proxy, "port", i64::from(port));
    } else {
        set(proxy, "port", Value::Null);
    }
}

/// Adds Shadowsocks plugin options to a proxy.
fn apply_ss_plugin(proxy: &mut Proxy, plugin_raw: Option<&str>) {
    let Some(plugin_raw) = plugin_raw.filter(|p| !p.is_empty()) else {
        return;
    };
    let parts: Vec<String> = plugin_raw
        .split(';')
        .filter(|part| !part.is_empty())
        .map(unquote)
        .collect();
    let Some(plugin_name) = parts.first() else {
        return;
    };

    let mut params: Mapping = Mapping::new();
    for part in &parts[1..] {
        match part.split_once('=') {
            Some((k, v)) => {
                params.insert(Value::String(k.to_string()), Value::String(v.to_string()));
            }
            None => {
                params.insert(Value::String(part.clone()), Value::Bool(true));
            }
        }
    }

    match plugin_name.as_str() {
        "obfs-local" | "simple-obfs" | "obfs" => {
            set(proxy, "plugin", "obfs");
            let mut opts = Mapping::new();
            let mode = query_first(&params, &["obfs", "mode"]).map(Cow::into_owned);
            let host = query_first(&params, &["obfs-host", "host"]).map(Cow::into_owned);
            opts.insert(
                Value::String("mode".to_string()),
                mode.map_or(Value::Null, Value::String),
            );
            opts.insert(
                Value::String("host".to_string()),
                host.map_or(Value::Null, Value::String),
            );
            set(proxy, "plugin-opts", Value::Mapping(opts));
        }
        "v2ray-plugin" => {
            set(proxy, "plugin", "v2ray-plugin");
            let mut opts = Mapping::new();
            let mode = query_first(&params, &["mode"]).map(Cow::into_owned);
            let host = query_first(&params, &["host", "obfs-host"]).map(Cow::into_owned);
            let path = query_first(&params, &["path"]).map(Cow::into_owned);
            let tls = params.get("tls").is_some_and(value_to_bool);
            opts.insert(
                Value::String("mode".to_string()),
                Value::String(mode.unwrap_or_else(|| "websocket".to_string())),
            );
            opts.insert(
                Value::String("host".to_string()),
                host.map_or(Value::Null, Value::String),
            );
            opts.insert(
                Value::String("path".to_string()),
                path.map_or(Value::Null, Value::String),
            );
            opts.insert(Value::String("tls".to_string()), Value::Bool(tls));
            set(proxy, "plugin-opts", Value::Mapping(opts));
        }
        _ => {}
    }
}

/// Parses a ShadowsocksR link into a proxy entry.
fn parse_ssr_uri(line: &str) -> Result<Proxy> {
    let decoded = b64decode_component(line.strip_prefix("ssr://").unwrap_or(line));
    let (main, query_raw) = match decoded.split_once("/?") {
        Some((m, q)) => (m.to_string(), q.to_string()),
        None => (decoded, String::new()),
    };
    let parts: Vec<&str> = main.split(':').collect();
    if parts.len() < 6 {
        return Err(ParseError::Invalid("invalid ssr uri".to_string()));
    }
    let (server, port_raw, protocol, method, obfs, password_raw) =
        (parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]);

    let query = parse_query(&query_raw);
    let password = b64decode_component(password_raw);
    let remarks = match query_str(&query, "remarks") {
        Some(value) if !value.is_empty() => b64decode_component(value),
        _ => String::new(),
    };
    let port = int_or_none(&Value::String(port_raw.to_string()));

    let mut proxy = Proxy::new();
    let display = if remarks.is_empty() {
        default_name("ssr", server, port.map(|p| p as u16))
    } else {
        remarks
    };
    set(&mut proxy, "name", display);
    set(&mut proxy, "type", "ssr");
    set(&mut proxy, "server", server);
    set(&mut proxy, "port", port.map_or(Value::Null, Value::from));
    set(&mut proxy, "cipher", method);
    set(&mut proxy, "password", password);
    set(&mut proxy, "protocol", protocol);
    set(&mut proxy, "obfs", obfs);
    let protoparam = match query_str(&query, "protoparam") {
        Some(value) if !value.is_empty() => b64decode_component(value),
        _ => String::new(),
    };
    let obfsparam = match query_str(&query, "obfsparam") {
        Some(value) if !value.is_empty() => b64decode_component(value),
        _ => String::new(),
    };
    set(&mut proxy, "protocol-param", protoparam);
    set(&mut proxy, "obfs-param", obfsparam);
    Ok(proxy)
}

/// Parses a VMess link into a proxy entry.
fn parse_vmess_uri(line: &str) -> Result<Proxy> {
    let body = b64decode_component(line.strip_prefix("vmess://").unwrap_or(line));
    let data: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| ParseError::Invalid(format!("invalid vmess json: {e}")))?;
    let obj = data
        .as_object()
        .ok_or_else(|| ParseError::Invalid("vmess payload is not an object".to_string()))?;

    let pick = |keys: &[&str]| -> Option<serde_json::Value> {
        keys.iter()
            .filter_map(|key| obj.get(*key))
            .find(|value| json_truthy(value))
            .cloned()
    };
    let pick_str = |keys: &[&str]| -> Option<String> {
        pick(keys).map(|value| match value {
            serde_json::Value::String(s) => s,
            other => other.to_string(),
        })
    };

    let server = pick_str(&["add", "server"]).unwrap_or_default();
    let port = pick(&["port"]).and_then(|v| json_int(&v));

    let mut proxy = Proxy::new();
    let display = pick_str(&["ps", "name"]).unwrap_or_else(|| default_name("vmess", &server, port.map(|p| p as u16)));
    set(&mut proxy, "name", display);
    set(&mut proxy, "type", "vmess");
    set(&mut proxy, "server", server);
    set(&mut proxy, "port", port.map_or(Value::Null, Value::from));
    set(
        &mut proxy,
        "uuid",
        pick_str(&["id", "uuid"]).map_or(Value::Null, Value::String),
    );
    set(
        &mut proxy,
        "alterId",
        pick(&["aid", "alterId"]).and_then(|v| json_int(&v)).unwrap_or(0),
    );
    set(
        &mut proxy,
        "cipher",
        pick_str(&["scy", "cipher"]).unwrap_or_else(|| "auto".to_string()),
    );

    let mut query = Mapping::new();
    for (key, json_key) in [
        ("type", "net"),
        ("path", "path"),
        ("host", "host"),
        ("security", "tls"),
        ("sni", "sni"),
        ("alpn", "alpn"),
        ("fp", "fp"),
        ("pbk", "pbk"),
        ("sid", "sid"),
        ("vcn", "vcn"),
        ("support-x25519mlkem768", "support-x25519mlkem768"),
        ("ech", "ech"),
    ] {
        if let Some(value) = obj.get(json_key) {
            query.insert(
                Value::String(key.to_string()),
                serde_yaml::to_value(value).unwrap_or(Value::Null),
            );
        }
    }

    apply_tls(&mut proxy, &query, None);
    set_transport(&mut proxy, &query, None)?;

    apply_reality(&mut proxy, &query);
    if obj.get("skip-cert-verify").and_then(serde_json::Value::as_bool) == Some(true) {
        set(&mut proxy, "skip-cert-verify", true);
    }
    Ok(proxy)
}

fn json_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(a) => !a.is_empty(),
        serde_json::Value::Object(o) => !o.is_empty(),
    }
}

fn json_int(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Parses a VLESS link into a proxy entry.
fn parse_vless_uri(line: &str) -> Result<Proxy> {
    let body = &line["vless://".len()..];
    let end = body.find(['?', '#']).unwrap_or(body.len());
    let encoded = !body[..end].contains('@');
    let parsed = if encoded {
        let address = b64decode_text(&body[..end]);
        let address = address
            .split_once(':')
            .filter(|(prefix, _)| !prefix.contains('@'))
            .map_or(address.as_str(), |(_, tail)| tail);
        let expanded = format!("vless://{address}{}", &body[end..]);
        urlsplit(&expanded)
    } else {
        urlsplit(line)
    };
    let mut query = parse_query(&parsed.query);
    let (server, port) = (parsed.hostname, parsed.port);
    if server.is_empty() || port.unwrap_or(0) == 0 || parsed.username.as_deref().is_none_or(str::is_empty) {
        return Err(ParseError::Invalid("invalid VLESS address".into()));
    }
    let legacy = !query.contains_key("type") && query.contains_key("obfs");
    if legacy && let Some(obfs) = query.get("obfs").cloned() {
        set(&mut query, "type", obfs);
    }
    if (legacy || encoded)
        && query_str(&query, "type") == Some("grpc")
        && !query.contains_key("serviceName")
        && let Some(path) = query.get("path").cloned()
    {
        set(&mut query, "serviceName", path);
    }
    let label = if parsed.fragment.is_empty() {
        query_first(&query, &["remarks", "remark"])
            .unwrap_or_default()
            .into_owned()
    } else {
        unquote(&parsed.fragment)
    };
    let mut proxy = Proxy::new();
    set(&mut proxy, "name", name(&label, "vless", &server, port));
    set(&mut proxy, "type", "vless");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    set(&mut proxy, "uuid", unquote(parsed.username.as_deref().unwrap_or("")));
    set(&mut proxy, "udp", true);

    if let Some(flow) = query_str(&query, "flow").or_else(|| match query_str(&query, "xtls") {
        Some("1") => Some("xtls-rprx-direct"),
        Some("2") => Some("xtls-rprx-vision"),
        _ => None,
    }) {
        set(&mut proxy, "flow", flow);
    }
    match query_str(&query, "packetEncoding") {
        Some("packet") => set(&mut proxy, "packet-encoding", "packetaddr"),
        Some("xudp") => set(&mut proxy, "packet-encoding", "xudp"),
        _ => (),
    }
    if let Some(enc) = query_str(&query, "encryption").filter(|v| *v != "none") {
        set(&mut proxy, "encryption", enc);
    }
    if let Some(fm) = query_str(&query, "fm")
        && let Ok(mask) = serde_json::from_str::<serde_json::Value>(fm)
        && mask.is_object()
        && let Ok(mask) = serde_yaml::to_value(mask)
    {
        set(&mut proxy, "finalmask", mask);
    }
    apply_flags(&mut proxy, &query);
    apply_tls(&mut proxy, &query, None);
    set_transport(&mut proxy, &query, None)?;
    if query.contains_key("pbk") || query_str(&query, "security").is_some_and(|s| s.eq_ignore_ascii_case("reality")) {
        set(&mut proxy, "tls", true);
        apply_reality(&mut proxy, &query);
    }
    Ok(proxy)
}

/// Parses a Trojan link into a proxy entry.
fn parse_trojan_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    let mut query = parse_query(&parsed.query);
    let authority = line["trojan://".len()..]
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim_end_matches('/');
    let Some((password, host)) = authority.rsplit_once('@') else {
        return Err(ParseError::Invalid("missing Trojan password".into()));
    };
    let server = parsed.hostname;
    let has_port = host
        .strip_prefix('[')
        .map_or_else(|| host.contains(':'), |s| !s.ends_with(']'));
    if password.is_empty()
        || server.is_empty()
        || host.contains('/')
        || server.chars().any(char::is_whitespace)
        || (server.contains(':') && server.parse::<std::net::Ipv6Addr>().is_err())
        || (has_port && parsed.port.unwrap_or(0) == 0)
    {
        return Err(ParseError::Invalid("invalid Trojan address".into()));
    }
    let port = parsed.port.or(Some(443));
    if !query.contains_key("type") && query_str(&query, "ws").is_some_and(|s| s.is_empty() || to_bool(s)) {
        set(&mut query, "type", "ws");
    }
    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "trojan", &server, port),
    );
    set(&mut proxy, "type", "trojan");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    set(&mut proxy, "password", unquote(password));
    set(&mut proxy, "udp", true);
    apply_flags(&mut proxy, &query);
    apply_tls(&mut proxy, &query, Some("tls"));
    apply_reality(&mut proxy, &query);
    set_transport(&mut proxy, &query, None)?;
    Ok(proxy)
}

/// Parses a Hysteria 2 link into a proxy entry.
fn parse_hysteria2_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    let query = parse_query(&parsed.query);
    let server = parsed.hostname;
    let authority = line
        .split_once("://")
        .map_or(line, |(_, s)| s)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let ports = host.rsplit_once(':').map(|(_, v)| v).filter(|_| !host.ends_with(']'));
    let port = if let Some(ports) = ports {
        for binding in ports.split([',', ';']) {
            mieru::port_start(binding)?;
        }
        Some(mieru::port_start(ports.split([',', ';']).next().unwrap_or_default())?)
    } else {
        Some(443)
    };
    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "hysteria2", &server, port),
    );
    set(&mut proxy, "type", "hysteria2");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    set(
        &mut proxy,
        "password",
        unquote(parsed.username.as_deref().unwrap_or("")),
    );

    if let Some(sni) = query_str(&query, "sni") {
        set(&mut proxy, "sni", unquote(sni));
    }
    if let Some(alpn) = query_str(&query, "alpn") {
        set(&mut proxy, "alpn", split_list(alpn));
    }
    if let Some(obfs) = query_str(&query, "obfs") {
        set(&mut proxy, "obfs", obfs.to_string());
    }
    if let Some(obfs_password) = query_first(&query, &["obfs-password", "obfsParam"]) {
        set(&mut proxy, "obfs-password", obfs_password.into_owned());
    }
    apply_cert(&mut proxy, &query);
    for (key, field) in [("upmbps", "up"), ("downmbps", "down")] {
        if let Some(v) = query_str(&query, key) {
            set(&mut proxy, field, v);
        }
    }
    if let Some(pin) = query_str(&query, "pinSHA256") {
        set(&mut proxy, "tls-fingerprint", pin);
    }
    if let Some(hop) = query_first(&query, &["hop-interval", "hop_interval"]) {
        set(&mut proxy, "hop-interval", hop.into_owned());
    }
    if let Some(keepalive) = query_str(&query, "keepalive").and_then(|v| v.parse::<u32>().ok()) {
        set(&mut proxy, "keepalive", keepalive);
    }
    if let Some(range) = ports.filter(|s| s.contains(['-', ',', ';'])) {
        set(&mut proxy, "ports", range);
    }
    if let Some(ports) = query_first(&query, &["mport", "ports"]) {
        set(&mut proxy, "ports", ports.into_owned());
    }
    if first_truthy(&[query.get("insecure"), query.get("allowInsecure")]).is_some_and(value_to_bool) {
        set(&mut proxy, "skip-cert-verify", true);
    }
    Ok(proxy)
}

fn split_list(raw: &str) -> Value {
    Value::Sequence(
        raw.split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(|part| Value::String(part.to_string()))
            .collect(),
    )
}

/// Parses a Hysteria link into a proxy entry.
fn parse_hysteria_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    let query = parse_query(&parsed.query);
    let (server, port) = (parsed.hostname, parsed.port);

    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "hysteria", &server, port),
    );
    set(&mut proxy, "type", "hysteria");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);

    let auth = {
        let from_user = unquote(parsed.username.as_deref().unwrap_or(""));
        if from_user.is_empty() {
            query_first(&query, &["auth", "auth_str"]).map(Cow::into_owned)
        } else {
            Some(from_user)
        }
    };
    if let Some(auth) = auth {
        set(&mut proxy, "auth-str", auth);
    }
    if let Some(protocol) = query_str(&query, "protocol") {
        set(&mut proxy, "protocol", protocol.to_string());
    }
    if let Some(sni) = query_first(&query, &["sni", "peer"]) {
        set(&mut proxy, "sni", unquote(&sni));
    }
    if let Some(obfs) = query_first(&query, &["obfs", "obfsParam"]) {
        set(&mut proxy, "obfs", obfs.into_owned());
    }
    if let Some(up) = query_str(&query, "upmbps") {
        set(&mut proxy, "up", up.to_string());
    }
    if let Some(down) = query_str(&query, "downmbps") {
        set(&mut proxy, "down", down.to_string());
    }
    if first_truthy(&[query.get("insecure"), query.get("allowInsecure")]).is_some_and(value_to_bool) {
        set(&mut proxy, "skip-cert-verify", true);
    }
    Ok(proxy)
}

/// Parses a TUIC link into a proxy entry.
fn parse_tuic_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    let query = parse_query(&parsed.query);
    let (server, port) = (parsed.hostname, parsed.port);

    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "tuic", &server, port),
    );
    set(&mut proxy, "type", "tuic");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    set(&mut proxy, "uuid", unquote(parsed.username.as_deref().unwrap_or("")));
    set(
        &mut proxy,
        "password",
        unquote(parsed.password.as_deref().unwrap_or("")),
    );
    set(&mut proxy, "udp", true);

    if let Some(value) = query_first(&query, &["congestion_control", "congestion-controller"]) {
        set(&mut proxy, "congestion-controller", value.into_owned());
    }
    if let Some(value) = query_first(&query, &["udp_relay_mode", "udp-relay-mode"]) {
        set(&mut proxy, "udp-relay-mode", value.into_owned());
    }
    if let Some(sni) = query_str(&query, "sni") {
        set(&mut proxy, "sni", unquote(sni));
    }
    if let Some(alpn) = query_str(&query, "alpn") {
        set(&mut proxy, "alpn", split_list(alpn));
    }
    if first_truthy(&[query.get("allow_insecure"), query.get("insecure")]).is_some_and(value_to_bool) {
        set(&mut proxy, "skip-cert-verify", true);
    }
    if first_truthy(&[query.get("disable_sni"), query.get("disable-sni")]).is_some_and(value_to_bool) {
        set(&mut proxy, "disable-sni", true);
    }
    Ok(proxy)
}

/// Parses an AnyTLS link into a proxy entry.
fn parse_anytls_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    let query = parse_query(&parsed.query);
    let (server, port) = (parsed.hostname, parsed.port.or(Some(443)));

    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "anytls", &server, port),
    );
    set(&mut proxy, "type", "anytls");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    set(
        &mut proxy,
        "password",
        unquote(parsed.username.as_deref().unwrap_or("")),
    );
    apply_tls(&mut proxy, &query, Some("tls"));
    apply_flags(&mut proxy, &query);
    apply_reality(&mut proxy, &query);
    set_transport(&mut proxy, &query, None)?;
    if let Some(v) = query.get("disable-reuse").or_else(|| query.get("disable_reuse")) {
        set(&mut proxy, "disable-reuse", value_to_bool(v));
    }
    Ok(proxy)
}

/// Parses an X365 link into a proxy entry.
fn parse_x365_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    let query = parse_query(&parsed.query);
    let (server, port) = (parsed.hostname, parsed.port);
    if server.is_empty() || port.is_none() {
        return Err(ParseError::Invalid("invalid x365 uri".to_string()));
    }

    let network = query_first(&query, &["type", "network"])
        .as_deref()
        .unwrap_or("")
        .to_lowercase();
    let alpn = match network.as_str() {
        "h1" | "http" => Some(vec![Value::String("http/1.1".to_string())]),
        "" | "xhttp" | "splithttp" => None,
        other => {
            return Err(ParseError::Invalid(format!("unsupported x365 transport: {other}")));
        }
    };

    let fingerprint = match query_first(&query, &["fp"]).as_deref().unwrap_or("") {
        "" | "chrome120" => "chrome".to_string(),
        other => other.to_string(),
    };
    let host = unquote(query_first(&query, &["host"]).as_deref().unwrap_or(""));
    let sni = unquote(query_first(&query, &["sni"]).as_deref().unwrap_or(""));

    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "x365", &server, port),
    );
    set(&mut proxy, "type", "x365");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    set(&mut proxy, "uuid", unquote(parsed.username.as_deref().unwrap_or("")));
    set(&mut proxy, "client-fingerprint", fingerprint);
    if let Some(alpn) = alpn {
        set(&mut proxy, "alpn", Value::Sequence(alpn));
    }
    if !sni.is_empty() {
        set(&mut proxy, "servername", sni);
    } else if !host.is_empty() {
        set(&mut proxy, "servername", host.clone());
    }
    if let Some(pbk) = query_str(&query, "pbk") {
        let mut opts = Mapping::new();
        opts.insert(Value::String("public-key".to_string()), Value::String(pbk.to_string()));
        opts.insert(
            Value::String("short-id".to_string()),
            Value::String(query_str(&query, "sid").unwrap_or("").to_string()),
        );
        set(&mut proxy, "reality-opts", Value::Mapping(opts));
    }

    let mut xhttp = Mapping::new();
    if let Some(path) = query_str(&query, "path") {
        xhttp.insert(Value::String("path".to_string()), Value::String(unquote(path)));
    }
    if !host.is_empty() {
        xhttp.insert(Value::String("host".to_string()), Value::String(host));
    }
    if let Some(token) = query_str(&query, "token") {
        let mut headers = Mapping::new();
        headers.insert(
            Value::String("Authorization".to_string()),
            Value::String(format!("Bearer {token}")),
        );
        xhttp.insert(Value::String("headers".to_string()), Value::Mapping(headers));
    }
    if !xhttp.is_empty() {
        set(&mut proxy, "xhttp-opts", Value::Mapping(xhttp));
    }
    Ok(proxy)
}

/// Parses a MIU link into a proxy entry.
fn parse_miu_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    let query = parse_query(&parsed.query);
    let (server, port) = (parsed.hostname, parsed.port);
    if server.is_empty() || port.is_none() {
        return Err(ParseError::Invalid("invalid miu uri".to_string()));
    }

    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "miu", &server, port),
    );
    set(&mut proxy, "type", "miu");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    set(&mut proxy, "psk", unquote(parsed.username.as_deref().unwrap_or("")));
    set(&mut proxy, "udp", query_str(&query, "udp").is_some_and(to_bool));
    set(&mut proxy, "tls", true);
    set(&mut proxy, "network", "tcp");
    let insecure = first_truthy(&[
        query.get("allowInsecure"),
        query.get("insecure"),
        query.get("skip-cert-verify"),
    ])
    .is_some_and(value_to_bool);
    set(&mut proxy, "skip-cert-verify", insecure);

    let sni = unquote(
        query_first(&query, &["sni", "servername", "peer"])
            .as_deref()
            .unwrap_or(""),
    );
    if !sni.is_empty() {
        set(&mut proxy, "sni", sni);
    }
    if let Some(fp) = query_str(&query, "fp") {
        set(&mut proxy, "client-fingerprint", unquote(fp));
    }
    if let Some(pbk) = query_str(&query, "pbk") {
        let mut opts = Mapping::new();
        opts.insert(Value::String("public-key".to_string()), Value::String(pbk.to_string()));
        opts.insert(
            Value::String("short-id".to_string()),
            Value::String(query_str(&query, "sid").unwrap_or("").to_string()),
        );
        set(&mut proxy, "reality-opts", Value::Mapping(opts));
    }
    let pin = unquote(
        query_first(&query, &["tls-fingerprint", "fingerprint", "pin"])
            .as_deref()
            .unwrap_or(""),
    );
    if !pin.is_empty() {
        set(&mut proxy, "tls-fingerprint", pin.clone());
        set(&mut proxy, "fingerprint", pin);
    }
    Ok(proxy)
}

/// Parses a SOCKS link into a proxy entry.
fn parse_socks_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    let (server, port) = (parsed.hostname, parsed.port);

    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "socks5", &server, port),
    );
    set(&mut proxy, "type", "socks5");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    if let Some(username) = &parsed.username {
        set(&mut proxy, "username", unquote(username));
    }
    if let Some(password) = &parsed.password {
        set(&mut proxy, "password", unquote(password));
    }
    if parsed.scheme.to_lowercase().ends_with("+tls") {
        set(&mut proxy, "tls", true);
    }
    Ok(proxy)
}

/// Parses an HTTP proxy link into a proxy entry.
fn parse_http_proxy_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    if parsed.port.is_none() && parsed.username.is_none() && parsed.fragment.is_empty() {
        return Err(ParseError::NotMatched(
            "plain http url is not treated as a proxy node".to_string(),
        ));
    }
    let server = parsed.hostname;
    let default_port = if parsed.scheme == "https" { 443 } else { 80 };
    let port = parsed.port.unwrap_or(default_port);

    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "http", &server, Some(port)),
    );
    set(&mut proxy, "type", "http");
    set(&mut proxy, "server", server);
    set(&mut proxy, "port", i64::from(port));
    set(&mut proxy, "tls", parsed.scheme == "https");
    if let Some(username) = &parsed.username {
        set(&mut proxy, "username", unquote(username));
    }
    if let Some(password) = &parsed.password {
        set(&mut proxy, "password", unquote(password));
    }
    Ok(proxy)
}

/// Parses a WireGuard link into a proxy entry.
fn parse_wireguard_uri(line: &str) -> Result<Proxy> {
    let parsed = urlsplit(line);
    let query = parse_query(&parsed.query);
    let (server, port) = (parsed.hostname, parsed.port);

    let mut proxy = Proxy::new();
    set(
        &mut proxy,
        "name",
        name(&unquote(&parsed.fragment), "wireguard", &server, port),
    );
    set(&mut proxy, "type", "wireguard");
    set(&mut proxy, "server", server);
    set_if_port(&mut proxy, port);
    set(
        &mut proxy,
        "private-key",
        query_first(&query, &["private-key", "privateKey"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
    );
    set(
        &mut proxy,
        "public-key",
        query_first(&query, &["public-key", "publicKey"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
    );
    set(
        &mut proxy,
        "ip",
        query_first(&query, &["ip", "address"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
    );
    set(&mut proxy, "udp", true);
    if let Some(allowed) = query_str(&query, "allowed-ips") {
        set(&mut proxy, "allowed-ips", split_list(allowed));
    }
    if let Some(reserved) = query_str(&query, "reserved") {
        let values: Vec<Value> = reserved
            .split(',')
            .map(|part| part.trim().parse::<i64>().map_or(Value::Null, Value::from))
            .collect();
        set(&mut proxy, "reserved", Value::Sequence(values));
    }
    Ok(proxy)
}

// ---------------------------------------------------------------- 平台行

/// Splits comma-separated proxy fields.
pub fn split_csv(value: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut bracket_depth = 0i32;

    for ch in value.chars() {
        if let Some(q) = quote {
            current.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
            continue;
        }
        if matches!(ch, '[' | '{' | '(') {
            bracket_depth += 1;
        } else if matches!(ch, ']' | '}' | ')') && bracket_depth > 0 {
            bracket_depth -= 1;
        }
        if ch == ',' && bracket_depth == 0 {
            items.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        items.push(current.trim().to_string());
    }
    items.into_iter().filter(|item| !item.is_empty()).collect()
}

/// Extracts options from platform-specific fields.
fn platform_options(tokens: &[String]) -> Mapping {
    let mut options = Mapping::new();
    for token in tokens {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
        options.insert(Value::String(key), Value::String(value.to_string()));
    }
    options
}

/// Parses a platform-specific proxy definition.
fn parse_platform_line(line: &str) -> Option<Proxy> {
    let (left, right) = line.split_once('=')?;
    let left = left.trim();
    let tokens = split_csv(right);
    if tokens.is_empty() {
        return None;
    }

    let first = tokens[0].trim().to_ascii_lowercase();
    const NAMED: &[&str] = &[
        "shadowsocks",
        "ss",
        "shadowsocksr",
        "ssr",
        "trojan",
        "vmess",
        "vless",
        "http",
        "https",
        "socks5",
        "socks5-tls",
        "snell",
        "hysteria2",
        "mieru",
        "anytls",
    ];
    if NAMED.contains(&first.as_str()) {
        return parse_named_platform(left, &first, &tokens[1..]);
    }

    const QX: &[&str] = &[
        "shadowsocks",
        "ss",
        "shadowsocksr",
        "ssr",
        "trojan",
        "vmess",
        "vless",
        "http",
        "https",
        "socks5",
        "hysteria2",
        "mieru",
        "anytls",
    ];
    let lower_left = left.to_ascii_lowercase();
    if QX.contains(&lower_left.as_str()) {
        let mut merged: Vec<String> = Vec::with_capacity(tokens.len());
        for token in tokens {
            if !token.contains('=')
                && let Some(previous) = merged.last_mut()
                && previous.split_once('=').is_some_and(|(k, _)| {
                    matches!(
                        k.trim(),
                        "password" | "gecko-password" | "salamander-password" | "tls-alpn"
                    )
                })
            {
                previous.push(',');
                previous.push_str(&token);
            } else {
                merged.push(token);
            }
        }
        if lower_left == "hysteria2"
            && merged.iter().any(|s| s.starts_with("gecko-password="))
            && merged.iter().any(|s| s.starts_with("salamander-password="))
        {
            return None;
        }
        return parse_qx_platform(&lower_left, &merged);
    }
    None
}

fn parse_named_platform(name: &str, ptype: &str, tokens: &[String]) -> Option<Proxy> {
    let options = platform_options(tokens);
    let positional: Vec<&String> = tokens.iter().filter(|t| !t.contains('=')).collect();
    let normalized_type = match ptype {
        "shadowsocks" => "ss",
        "shadowsocksr" => "ssr",
        "socks5-tls" => "socks5",
        "https" => "http",
        other => other,
    };

    let server = positional
        .first()
        .map(|s| s.to_string())
        .or_else(|| query_first(&options, &["server"]).map(Cow::into_owned));
    let port = positional
        .get(1)
        .and_then(|s| s.trim().parse::<i64>().ok())
        .or_else(|| query_first(&options, &["port"]).and_then(|s| s.trim().parse().ok()));

    let mut proxy = Proxy::new();
    set(&mut proxy, "name", name);
    set(&mut proxy, "type", normalized_type);
    set(&mut proxy, "server", server.map_or(Value::Null, Value::String));
    set(&mut proxy, "port", port.map_or(Value::Null, Value::from));
    if ptype == "socks5-tls" || ptype == "https" {
        set(&mut proxy, "tls", true);
    }
    apply_platform_options(&mut proxy, &options, &positional).ok()?;
    Some(proxy)
}

fn parse_qx_platform(ptype: &str, tokens: &[String]) -> Option<Proxy> {
    let options = platform_options(tokens);
    let positional: Vec<&String> = tokens.iter().filter(|t| !t.contains('=')).collect();
    let normalized_type = if ptype == "shadowsocks" { "ss" } else { ptype };

    let host_port = positional
        .first()
        .map(|s| s.to_string())
        .or_else(|| query_first(&options, &["server"]).map(Cow::into_owned))
        .unwrap_or_default();

    let (server, port) = if host_port.contains(':') && query_first(&options, &["server"]).is_none() {
        let (host, port) = split_host_port(&host_port, None);
        (host, port.map(i64::from))
    } else {
        let server = query_first(&options, &["server"])
            .map(Cow::into_owned)
            .unwrap_or(host_port);
        let port = query_first(&options, &["port"]).and_then(|s| s.trim().parse::<i64>().ok());
        (server, port)
    };

    let display = query_first(&options, &["tag", "name"])
        .map(Cow::into_owned)
        .unwrap_or_else(|| default_name(normalized_type, &server, port.map(|p| p as u16)));

    let mut proxy = Proxy::new();
    set(&mut proxy, "name", display);
    set(&mut proxy, "type", normalized_type);
    set(&mut proxy, "server", server);
    set(&mut proxy, "port", port.map_or(Value::Null, Value::from));
    apply_platform_options(&mut proxy, &options, &positional).ok()?;
    if normalized_type == "mieru" {
        let udp = options.get("udp-relay").is_some_and(value_to_bool)
            && options.get("udp-over-tcp").is_some_and(value_to_bool);
        set(&mut proxy, "udp", udp);
        if !options.contains_key("transport") {
            proxy.remove("transport");
        }
    }
    if normalized_type == "hysteria2" {
        set(&mut proxy, "tls", true);
    }
    Some(proxy)
}

fn apply_platform_options(proxy: &mut Proxy, options: &Mapping, positional: &[&String]) -> Result<()> {
    let ptype = get_str(proxy, "type").unwrap_or("").to_string();
    let positional_at = |idx: usize| positional.get(idx).map(|s| s.to_string());

    match ptype.as_str() {
        "ss" | "ssr" => {
            let cipher = query_first(options, &["encrypt-method", "method"])
                .map(Cow::into_owned)
                .or_else(|| positional_at(2));
            set(proxy, "cipher", cipher.map_or(Value::Null, Value::String));
            let password = query_first(options, &["password"])
                .map(Cow::into_owned)
                .or_else(|| positional_at(3));
            set(proxy, "password", password.map_or(Value::Null, Value::String));
            if ptype == "ssr" {
                set(
                    proxy,
                    "protocol",
                    query_first(options, &["protocol"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
                );
                set(
                    proxy,
                    "obfs",
                    query_first(options, &["obfs"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
                );
            }
        }
        "snell" => {
            if let Some(psk) = query_str(options, "psk") {
                set(proxy, "psk", psk);
            }
            if let Some(version) = options.get("version").and_then(int_or_none) {
                set(proxy, "version", version);
            }
            if let Some(port) = options.get("udp-port").and_then(int_or_none) {
                set(proxy, "udp-port", port);
            }
            if let Some(mode) = query_str(options, "obfs") {
                let opts = ensure_map(proxy, "obfs-opts");
                set(opts, "mode", mode);
                if let Some(host) = query_str(options, "obfs-host") {
                    set(opts, "host", host);
                }
            }
        }
        "mieru" => {
            for key in [
                "username",
                "password",
                "traffic-pattern",
                "handshake-mode",
                "multiplexing",
            ] {
                if let Some(v) = query_str(options, key) {
                    set(proxy, key, v);
                }
            }
            let transport =
                query_str(options, "transport").unwrap_or(if options.get("udp-over-tcp").is_some_and(value_to_bool) {
                    "TCP"
                } else {
                    "UDP"
                });
            set(proxy, "transport", transport.to_ascii_uppercase());
        }
        "hysteria2" | "anytls" => {
            if let Some(pw) = query_first(options, &["password", "auth"]) {
                set(proxy, "password", pw.into_owned());
            }
            for (key, mode) in [("gecko-password", "gecko"), ("salamander-password", "salamander")] {
                if let Some(password) = query_str(options, key) {
                    set(proxy, "obfs", mode);
                    set(proxy, "obfs-password", password);
                }
            }
        }
        "trojan" => {
            let password = query_first(options, &["password"])
                .map(Cow::into_owned)
                .or_else(|| positional_at(2));
            set(proxy, "password", password.map_or(Value::Null, Value::String));
            set(proxy, "udp", true);
        }
        "vmess" => {
            set(
                proxy,
                "uuid",
                query_first(options, &["username", "uuid"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
            );
            set(
                proxy,
                "alterId",
                query_first(options, &["alterId", "alter-id"])
                    .and_then(|s| s.trim().parse::<i64>().ok())
                    .unwrap_or(0),
            );
            set(
                proxy,
                "cipher",
                query_first(options, &["vmess-aead", "cipher"])
                    .map(Cow::into_owned)
                    .unwrap_or_else(|| "auto".to_string()),
            );
        }
        "vless" => {
            set(
                proxy,
                "uuid",
                query_first(options, &["username", "uuid"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
            );
            set(proxy, "udp", true);
        }
        "http" | "socks5" => {
            if let Some(username) = query_first(options, &["username"]) {
                set(proxy, "username", username.into_owned());
            }
            if let Some(password) = query_first(options, &["password"]) {
                set(proxy, "password", password.into_owned());
            }
        }
        _ => {}
    }

    if let Some(key) = query_first(options, &["reality-public-key", "reality-base64-pubkey", "public-key"]) {
        let reality = ensure_map(proxy, "reality-opts");
        set(reality, "public-key", key.into_owned());
        for (from, to) in [
            ("reality-short-id", "short-id"),
            ("reality-hex-shortid", "short-id"),
            ("reality-mldsa65-verify", "mldsa65-verify"),
        ] {
            if let Some(value) = query_str(options, from) {
                set(reality, to, value);
            }
        }
        set(proxy, "tls", true);
    }
    if ptype == "vless" {
        if let Some(flow) = query_first(options, &["flow", "vless-flow"]) {
            set(proxy, "flow", flow.into_owned());
        }
        if let Some(enc) = query_first(options, &["encryption", "vless-encryption"]) {
            set(proxy, "encryption", enc.into_owned());
        }
    }
    if let Some(alpn) = query_first(options, &["tls-alpn", "alpn"]) {
        set(proxy, "alpn", split_list(&alpn));
    }
    if let Some(verify) = query_str(options, "tls-verification").filter(|s| !matches!(*s, "true" | "false" | "1" | "0"))
    {
        set(proxy, "name-cert-verify", verify);
    }
    if let Some(v) = query_first(options, &["server-cert-verify-name", "name-cert-verify"]) {
        set(proxy, "name-cert-verify", v.into_owned());
    }
    if let Some(fp) = query_str(options, "client-fingerprint") {
        set(proxy, "client-fingerprint", fp);
    }
    if let Some(tls) = options.get("tls")
        && value_to_bool(tls)
    {
        set(proxy, "tls", true);
    }
    if let Some(sni) = query_first(options, &["sni", "tls-name", "servername", "tls-host"]) {
        set(proxy, "sni", sni.into_owned());
    }
    if let Some(skip) = options.get("skip-cert-verify")
        && value_to_bool(skip)
    {
        set(proxy, "skip-cert-verify", true);
    }
    if let Some(udp) = options.get("udp").or_else(|| options.get("udp-relay")) {
        set(proxy, "udp", value_to_bool(udp));
    }

    let network = if options.get("xhttp").is_some_and(value_to_bool) {
        Some("xhttp".into())
    } else if options.get("http-upgrade").is_some_and(value_to_bool) {
        Some("httpupgrade".into())
    } else if options.get("grpc").is_some_and(value_to_bool) {
        Some("grpc".into())
    } else if options.get("ws").is_some_and(value_to_bool) {
        Some("ws".to_string())
    } else if let Some(network) = query_first(options, &["network"]) {
        Some(network.to_string())
    } else {
        query_first(options, &["type"])
            .filter(|t| matches!(t.as_ref(), "ws" | "grpc" | "h2" | "http" | "httpupgrade" | "xhttp"))
            .map(Cow::into_owned)
    };

    let mut transport_query = Mapping::new();
    transport_query.insert(
        Value::String("type".to_string()),
        network.clone().map_or(Value::Null, Value::String),
    );
    transport_query.insert(
        Value::String("path".to_string()),
        query_first(options, &["xhttp-path", "ws-path", "path"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
    );
    transport_query.insert(
        Value::String("host".to_string()),
        query_first(options, &["xhttp-host", "ws-host", "host"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
    );
    transport_query.insert(
        Value::String("serviceName".to_string()),
        query_first(options, &["grpc-service-name"]).map_or(Value::Null, |v| Value::String(v.into_owned())),
    );
    for key in ["mode", "extra"] {
        if let Some(v) = options.get(format!("xhttp-{key}")).or_else(|| options.get(key)) {
            set(&mut transport_query, key, v.clone());
        }
    }
    set_transport(proxy, &transport_query, network.as_deref())
}

// ---------------------------------------------------------------- 结构化文档

/// Moves a supported proxy out of a structured subscription.
fn structured_proxy(value: Value) -> Option<Proxy> {
    let Value::Mapping(mut map) = value else { return None };
    let Some(Value::String(ty)) = map.get("type") else {
        return None;
    };
    if !map.contains_key("server")
        && !["direct", "easytier", "zerotier", "tailscale"]
            .iter()
            .any(|kind| ty.eq_ignore_ascii_case(kind))
    {
        return None;
    }
    if ty.eq_ignore_ascii_case("wireguard")
        && let Some(Value::String(ips)) = map.get("allowed-ips")
    {
        let allowed = split_list(ips);
        set(&mut map, "allowed-ips", allowed);
    }
    if let Some(Value::Sequence(peers)) = map.get_mut("peers") {
        for peer in peers.iter_mut().filter_map(Value::as_mapping_mut) {
            if let Some(Value::String(ips)) = peer.get("allowed-ips") {
                let allowed = split_list(ips);
                set(peer, "allowed-ips", allowed);
            }
        }
    }
    normalize_in_place(&mut map);
    Some(map)
}

fn extract_structured_proxies(mut data: Value) -> Vec<Proxy> {
    if let Value::Mapping(map) = &mut data
        && let Some(Value::Sequence(proxies)) = map.get_mut("proxies")
    {
        return std::mem::take(proxies)
            .into_iter()
            .filter_map(structured_proxy)
            .collect();
    }
    match data {
        Value::Sequence(items) => items.into_iter().filter_map(structured_proxy).collect(),
        single => structured_proxy(single).into_iter().collect(),
    }
}

/// Splits subscription text at line boundaries.
fn python_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        let is_break = matches!(
            ch,
            '\n' | '\r'
                | '\u{000B}'
                | '\u{000C}'
                | '\u{001C}'
                | '\u{001D}'
                | '\u{001E}'
                | '\u{0085}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !is_break {
            continue;
        }
        lines.push(&text[start..index]);
        if ch == '\r'
            && let Some(&(next_index, '\n')) = chars.peek()
        {
            chars.next();
            start = next_index + 1;
            continue;
        }
        start = index + ch.len_utf8();
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// Collects comments from a structured subscription.
fn extract_comments(text: &str) -> Vec<String> {
    python_splitlines(text)
        .iter()
        .map(|line| line.trim())
        .filter(|line| line.starts_with("#!"))
        .map(str::to_string)
        .collect()
}

/// Parses a structured subscription document.
fn parse_structured_document(text: &str) -> Option<SubscriptionDocument> {
    let data: Value = serde_yaml::from_str(text).ok()?;
    let mut metadata = Mapping::new();
    if let Value::Mapping(map) = &data
        && let Some(Value::Mapping(dns)) = map.get("dns")
        && !dns.is_empty()
    {
        metadata.insert(Value::String("dns".to_string()), Value::Mapping(dns.clone()));
    }
    let proxies = extract_structured_proxies(data);
    if proxies.is_empty() {
        return None;
    }
    Some(SubscriptionDocument {
        proxies,
        metadata,
        comments: extract_comments(text),
    })
}

/// Parses a single structured proxy entry.
fn parse_structured_line(line: &str) -> Option<Proxy> {
    if !(line.starts_with('{') || line.starts_with("- {")) {
        return None;
    }
    let body = if let Some(rest) = line.strip_prefix("- ") {
        rest.trim()
    } else {
        line
    };
    let data: Value = serde_yaml::from_str(body).ok()?;
    let proxies = extract_structured_proxies(data);
    if proxies.len() == 1 {
        proxies.into_iter().next()
    } else {
        None
    }
}

/// Decodes the subscription when its contents are base64 encoded.
fn maybe_decode_subscription_base64(text: &str) -> Option<String> {
    if text.len() < 12 || text.contains("://") {
        return None;
    }
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 12
        || !compact
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'+' | b'/' | b'='))
    {
        return None;
    }
    let decoded = b64decode_text(&compact);
    (decoded != text && (decoded.contains("://") || decoded.contains("proxies:") || decoded.contains('\n')))
        .then_some(decoded)
}

/// Borrows each non-comment line directly from the input.
fn iter_subscription_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(['#', ';']))
        .map(|line| line.strip_prefix("- ").map(str::trim).unwrap_or(line))
}

// ---------------------------------------------------------------- 顶层解析器

/// Supported formats for a subscription line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Structured,
    Prefix(&'static str),
    Platform,
}

/// Parsers used to recognize individual proxy lines.
const LINE_PARSERS: &[(LineKind, &str)] = &[
    (LineKind::Structured, "structured"),
    (LineKind::Prefix("ss://"), "ss-uri"),
    (LineKind::Prefix("ssr://"), "ssr-uri"),
    (LineKind::Prefix("vmess://"), "vmess-uri"),
    (LineKind::Prefix("vless://"), "vless-uri"),
    (LineKind::Prefix("trojan://"), "trojan-uri"),
    (LineKind::Prefix("hysteria2://"), "hysteria2-uri"),
    (LineKind::Prefix("hy2://"), "hysteria2-uri"),
    (LineKind::Prefix("hysteria://"), "hysteria-uri"),
    (LineKind::Prefix("hy://"), "hysteria-uri"),
    (LineKind::Prefix("tuic://"), "tuic-uri"),
    (LineKind::Prefix("anytls://"), "anytls-uri"),
    (LineKind::Prefix("x365://"), "x365-uri"),
    (LineKind::Prefix("miu://"), "miu-uri"),
    (LineKind::Prefix("mierus://"), "mieru-uri"),
    (LineKind::Prefix("socks://"), "socks-uri"),
    (LineKind::Prefix("socks5://"), "socks-uri"),
    (LineKind::Prefix("socks5+tls://"), "socks-uri"),
    (LineKind::Prefix("http://"), "http-proxy-uri"),
    (LineKind::Prefix("https://"), "http-proxy-uri"),
    (LineKind::Prefix("wireguard://"), "wireguard-uri"),
    (LineKind::Platform, "platform"),
];

/// Checks the scheme before looking for embedded HTTP parameters.
pub fn is_proxy_link(input: &str) -> bool {
    let Some((scheme, rest)) = input.split_once([':', '：']) else {
        return false;
    };
    rest.starts_with("//")
        && LINE_PARSERS.iter().any(|(kind, _)| match kind {
            LineKind::Prefix(prefix) if !matches!(*prefix, "http://" | "https://") => {
                prefix.trim_end_matches("://").eq_ignore_ascii_case(scheme)
            }
            _ => false,
        })
}

fn dispatch_prefix(prefix: &str, line: &str) -> Result<Proxy> {
    match prefix {
        "ss://" => parse_ss_uri(line),
        "ssr://" => parse_ssr_uri(line),
        "vmess://" => parse_vmess_uri(line),
        "vless://" => parse_vless_uri(line),
        "trojan://" => parse_trojan_uri(line),
        "hysteria2://" | "hy2://" => parse_hysteria2_uri(line),
        "hysteria://" | "hy://" => parse_hysteria_uri(line),
        "tuic://" => parse_tuic_uri(line),
        "anytls://" => parse_anytls_uri(line),
        "x365://" => parse_x365_uri(line),
        "miu://" => parse_miu_uri(line),
        "mierus://" => mieru::parse(line)?
            .into_iter()
            .next()
            .ok_or_else(|| ParseError::Invalid("missing Mieru port".into())),
        "socks://" | "socks5://" | "socks5+tls://" => parse_socks_uri(line),
        "http://" | "https://" => parse_http_proxy_uri(line),
        "wireguard://" => parse_wireguard_uri(line),
        other => Err(ParseError::NotMatched(format!("no parser for {other}"))),
    }
}

/// Extracts proxy entries from supported subscription formats.
#[derive(Debug, Clone, Copy, Default)]
pub struct SubscriptionParser {
    pub strict: bool,
}

impl SubscriptionParser {
    pub fn new(strict: bool) -> Self {
        Self { strict }
    }

    /// 解析一行。
    pub fn parse_line(&self, line: &str) -> Result<Proxy> {
        let line = line.trim();
        if line.is_empty() {
            return Err(ParseError::NotMatched("empty line".to_string()));
        }

        for (kind, _) in LINE_PARSERS {
            match kind {
                LineKind::Structured => {
                    if line.starts_with('{') || line.starts_with("- {") {
                        return parse_structured_line(line)
                            .ok_or_else(|| ParseError::NotMatched("not a structured proxy line".to_string()));
                    }
                }
                LineKind::Prefix(prefix) => {
                    if line.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix)) {
                        return dispatch_prefix(prefix, line);
                    }
                }
                LineKind::Platform => {
                    if line.contains('=') {
                        return parse_platform_line(line)
                            .ok_or_else(|| ParseError::NotMatched("not a supported platform line".to_string()));
                    }
                }
            }
        }

        let head: String = line.chars().take(48).collect();
        Err(ParseError::NotMatched(format!("unsupported line: {head}")))
    }

    /// 解析整份订阅。
    pub fn parse(&self, raw: &str) -> Result<Vec<Proxy>> {
        Ok(self.parse_document(raw)?.proxies)
    }

    /// Parses a subscription and preserves structured comments.
    pub fn parse_document(&self, raw: &str) -> Result<SubscriptionDocument> {
        let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        if let Some(document) = parse_structured_document(raw) {
            return Ok(document);
        }
        let decoded = maybe_decode_subscription_base64(raw);
        if let Some(text) = &decoded
            && let Some(document) = parse_structured_document(text)
        {
            return Ok(document);
        }

        let mut proxies = Vec::new();
        for line in iter_subscription_lines(decoded.as_deref().unwrap_or(raw)) {
            if line
                .get(.."mierus://".len())
                .is_some_and(|s| s.eq_ignore_ascii_case("mierus://"))
            {
                match mieru::parse(line) {
                    Ok(nodes) => proxies.extend(nodes),
                    Err(error) if self.strict => return Err(error),
                    Err(_) => (),
                }
                continue;
            }
            match self.parse_line(line) {
                Ok(mut proxy) => {
                    normalize_in_place(&mut proxy);
                    proxies.push(proxy);
                }
                Err(error) if self.strict => return Err(error),
                Err(_) => continue,
            }
        }
        Ok(SubscriptionDocument {
            proxies,
            ..SubscriptionDocument::default()
        })
    }
}

/// Collects proxy entries from a subscription.
pub fn parse_subscription(raw: &str, strict: bool) -> Result<Vec<Proxy>> {
    SubscriptionParser::new(strict).parse(raw)
}

/// Parses one subscription line into a proxy entry.
pub fn parse_line(line: &str) -> Result<Proxy> {
    SubscriptionParser::default().parse_line(line)
}

/// 模块级 `_parse_structured`。
pub fn parse_structured(text: &str) -> Vec<Proxy> {
    parse_structured_document(text)
        .map(|document| document.proxies)
        .unwrap_or_default()
}

/// 供测试与调试：`get` 的便捷包装。
pub fn field<'a>(proxy: &'a Proxy, key: &str) -> Option<&'a Value> {
    get(proxy, key)
}
