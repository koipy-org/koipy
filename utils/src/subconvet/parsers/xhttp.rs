//! Maps Xray XHTTP settings to Mihomo transport options.
use super::{Mapping, Proxy, Value, ensure_map, query_str, set};
use serde_json::Value as Json;

fn strings(out: &mut Mapping, input: &Json, keys: &[(&str, &str)]) {
    for &(from, to) in keys {
        if let Some(s) = input[from].as_str().filter(|s| !s.trim().is_empty()) {
            set(out, to, s);
        }
    }
}

fn integer(value: &Json) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())
}

fn range(value: &Json, min: u64, as_text: bool) -> Option<Value> {
    let parse = |s: &str| {
        s.trim()
            .parse::<u64>()
            .ok()
            .filter(|&v| (min..=9007199254740991).contains(&v))
    };
    let n = if let Some(s) = value.as_str() {
        if let Some((a, b)) = s.split_once('-') {
            let (a, b) = (parse(a)?, parse(b)?);
            if a > b {
                return None;
            }
            if a != b {
                return Some(Value::String(format!("{a}-{b}")));
            }
            a
        } else {
            parse(s)?
        }
    } else {
        value.as_u64().filter(|&v| (min..=9007199254740991).contains(&v))?
    };
    Some(if as_text {
        Value::String(n.to_string())
    } else {
        Value::from(n)
    })
}

fn fields(out: &mut Mapping, extra: &Json) {
    if !extra.is_object() {
        return;
    }
    if let Some(headers) = extra["headers"].as_object() {
        for (key, value) in headers {
            if let Some(text) = value.as_str() {
                let headers = ensure_map(out, "headers");
                if key.eq_ignore_ascii_case("host") {
                    if !headers.contains_key("Host") {
                        set(headers, "Host", text);
                    }
                } else {
                    set(headers, key, text);
                }
            }
        }
    }
    strings(
        out,
        extra,
        &[
            ("xPaddingKey", "x-padding-key"),
            ("xPaddingHeader", "x-padding-header"),
            ("xPaddingPlacement", "x-padding-placement"),
            ("xPaddingMethod", "x-padding-method"),
            ("uplinkHTTPMethod", "uplink-http-method"),
            ("sessionPlacement", "session-placement"),
            ("sessionIDPlacement", "session-placement"),
            ("sessionKey", "session-key"),
            ("sessionIDKey", "session-key"),
            ("sessionIDTable", "session-table"),
            ("seqPlacement", "seq-placement"),
            ("seqKey", "seq-key"),
            ("uplinkDataPlacement", "uplink-data-placement"),
            ("uplinkDataKey", "uplink-data-key"),
        ],
    );
    for (from, to) in [
        ("noGRPCHeader", "no-grpc-header"),
        ("xPaddingObfsMode", "x-padding-obfs-mode"),
    ] {
        if extra[from] == true {
            set(out, to, true);
        }
    }
    for (from, to, min, text) in [
        ("xPaddingBytes", "x-padding-bytes", 1, true),
        ("sessionIDLength", "session-length", 1, true),
        ("uplinkChunkSize", "uplink-chunk-size", 0, false),
        ("scMaxEachPostBytes", "sc-max-each-post-bytes", 1, false),
        ("scMinPostsIntervalMs", "sc-min-posts-interval-ms", 0, false),
    ] {
        if let Some(v) = range(&extra[from], min, text) {
            set(out, to, v);
        }
    }
    if let Some(n) = integer(&extra["maxReceiveBufferPerStream"]).filter(|n| (0..=2147483647).contains(n)) {
        set(out, "max-receive-buffer-per-stream", n);
    }
    let xmux = &extra["xmux"];
    if xmux.is_object() {
        let mut reuse = Mapping::new();
        for (from, to) in [
            ("maxConnections", "max-connections"),
            ("maxConcurrency", "max-concurrency"),
            ("cMaxReuseTimes", "c-max-reuse-times"),
            ("hMaxRequestTimes", "h-max-request-times"),
            ("hMaxReusableSecs", "h-max-reusable-secs"),
        ] {
            if let Some(v) = range(&xmux[from], 0, true) {
                set(&mut reuse, to, v);
            }
        }
        if let Some(n) = integer(&xmux["hKeepAlivePeriod"]) {
            set(&mut reuse, "h-keep-alive-period", n);
        }
        if !reuse.is_empty() {
            set(out, "reuse-settings", Value::Mapping(reuse));
        }
    }
}

fn download(input: &Json) -> Option<Mapping> {
    let mut out = Mapping::new();
    if input["network"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("xhttp") || s.eq_ignore_ascii_case("splithttp"))
    {
        set(&mut out, "network", "xhttp");
    }
    strings(&mut out, input, &[("address", "server")]);
    if let Some(port) = integer(&input["port"]).filter(|p| (1..=65535).contains(p)) {
        set(&mut out, "port", port);
    }
    if input["security"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("tls") || s.eq_ignore_ascii_case("reality"))
    {
        set(&mut out, "tls", true);
    }
    let tls = &input["tlsSettings"];
    let reality = &input["realitySettings"];
    for source in [tls, reality] {
        strings(
            &mut out,
            source,
            &[("serverName", "servername"), ("fingerprint", "client-fingerprint")],
        );
    }
    if let Some(alpn) = tls["alpn"]
        .as_array()
        .filter(|a| !a.is_empty() && a.iter().all(|v| v.as_str().is_some_and(|s| !s.is_empty())))
        && let Ok(value) = serde_yaml::to_value(alpn)
    {
        set(&mut out, "alpn", value);
    }
    if tls["allowInsecure"] == true {
        set(&mut out, "skip-cert-verify", true);
    }
    if let Some(ech) = tls["echConfigList"].as_str() {
        super::apply_ech(&mut out, ech);
    }
    let requires_key = input["security"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("reality"));
    if requires_key && reality["publicKey"].as_str().is_none_or(|s| s.trim().is_empty()) {
        return None;
    }
    if reality.is_object() {
        let mut opts = Mapping::new();
        strings(
            &mut opts,
            reality,
            &[("publicKey", "public-key"), ("shortId", "short-id")],
        );
        if !opts.is_empty() {
            set(&mut out, "reality-opts", Value::Mapping(opts));
        }
    }
    let settings = &input["xhttpSettings"];
    strings(
        &mut out,
        settings,
        &[("path", "path"), ("host", "host"), ("mode", "mode")],
    );
    fields(&mut out, settings);
    fields(&mut out, &settings["extra"]);
    Some(out)
}

pub(super) fn apply(proxy: &mut Proxy, query: &Mapping) -> super::Result<()> {
    let opts = ensure_map(proxy, "xhttp-opts");
    for key in ["path", "host", "mode"] {
        if let Some(s) = query_str(query, key) {
            set(opts, key, s);
        }
    }
    if let Some(raw) = query_str(query, "extra")
        && let Ok(extra) = serde_json::from_str::<Json>(raw)
    {
        fields(opts, &extra);
        if extra["downloadSettings"].is_object() {
            let down = download(&extra["downloadSettings"])
                .ok_or_else(|| super::ParseError::Invalid("missing XHTTP download REALITY public key".into()))?;
            if !down.is_empty() {
                set(opts, "download-settings", Value::Mapping(down));
            }
        }
    }
    Ok(())
}
