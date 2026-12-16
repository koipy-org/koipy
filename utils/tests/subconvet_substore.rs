//! Subscription compatibility cases for Sub-Store through 08f69a5e.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use base64::{Engine as _, engine::general_purpose::STANDARD};
use koipy_core::subconvet::{convert, parse_subscription};
use serde_yaml::Value;

fn nodes(input: &str) -> Vec<Value> {
    let yaml = convert(input, "mihomo", true).unwrap();
    let mut doc = serde_yaml::from_str::<Value>(&yaml).unwrap();
    std::mem::take(doc["proxies"].as_sequence_mut().unwrap())
}

#[test]
fn trojan_ipv6_flags_and_encoded_password() {
    let n = nodes(
        "trojan://a%253Ab%40x@[2001:db8::1]?ws&tfo&wspath=%2Fws%3Fed%3D1024%26a%3D1&vcn=first.test%2Cother.test#My%20Node",
    );
    assert_eq!(n[0]["name"], "My Node");
    assert_eq!(n[0]["port"], 443);
    assert_eq!(n[0]["password"], "a%3Ab@x");
    assert_eq!(n[0]["tfo"], true);
    assert_eq!(n[0]["name-cert-verify"], "first.test");
    assert_eq!(n[0]["ws-opts"]["path"], "/ws?a=1");
    assert_eq!(n[0]["ws-opts"]["max-early-data"], 1024);
    let bare = nodes("trojan://p@2001:db8::1:8443#Bare");
    assert_eq!(bare[0]["server"], "2001:db8::1");
    assert_eq!(bare[0]["port"], 8443);
    for host in ["host:0", "host:65536", "host:123:443", "host:bad"] {
        assert!(parse_subscription(&format!("trojan://p@{host}"), true).is_err());
    }
}

#[test]
fn mieru_preserves_order_and_rejects_partial_bindings() {
    let raw = "mierus://user%3Aname:p%40ss@[2001:db8::1]?port=443&port=8000-8002&protocol=tcp&protocol=UDP&profile=Default&traffic-pattern=CI%2B%2FAQ%3D%3D#Mieru%20Node";
    let n = nodes(&STANDARD.encode(raw));
    assert_eq!(n.len(), 2);
    assert_eq!(n[0]["username"], "user:name");
    assert_eq!(n[0]["name"], "Mieru Node:443/TCP");
    assert_eq!(n[0]["traffic-pattern"], "CI+/AQ==");
    assert_eq!(n[1]["name"], "Mieru Node:8000-8002/UDP");
    assert_eq!(n[1]["port-range"], "8000-8002");
    assert!(n[1].get("port").is_none());
    let good = "mierus://a:b@host?profile=One+Node&port=1&transport=tcp";
    for tail in [
        "port=65536&protocol=udp",
        "port=22-1&protocol=tcp",
        "port=66",
        "port=3&protocol=quic",
    ] {
        let raw = format!("{good}\nmierus://a:b@host?port=443&protocol=tcp&{tail}\n{good}");
        assert!(parse_subscription(&raw, true).is_err());
        let n = parse_subscription(&raw, false).unwrap();
        assert_eq!(n.len(), 2);
        assert_eq!(n[1]["name"], "One Node");
    }
}

#[test]
fn shadowrocket_vless_plain_and_base64() {
    for addr in [
        "uuid@example.org:443".to_string(),
        STANDARD.encode("auto:uuid@example.org:443"),
    ] {
        let n = nodes(&format!(
            "vless://{addr}?tls=1&xtls=2&pbk=pk&sid=08&support-x25519mlkem768=1&fingerprint=chrome&obfs=grpc&path=service&remarks=node"
        ));
        assert_eq!(n[0]["uuid"], "uuid");
        assert_eq!(n[0]["flow"], "xtls-rprx-vision");
        assert_eq!(n[0]["grpc-opts"]["grpc-service-name"], "service");
        assert_eq!(n[0]["reality-opts"]["support-x25519mlkem768"], true);
        assert_eq!(n[0]["reality-opts"]["short-id"], "08");
        assert_eq!(n[0]["client-fingerprint"], "chrome");
    }
}

#[test]
fn xhttp_download_reality_is_independent() {
    for security in ["tls", "reality"] {
        let mut extra = serde_json::json!({"maxReceiveBufferPerStream":65536,"xmux":{"maxConcurrency":"3-8"},"downloadSettings":{"security":security,"address":"down.test","port":8443,"xhttpSettings":{"path":"/down","extra":{"maxReceiveBufferPerStream":2147483648u64}}}});
        if security == "reality" {
            extra["downloadSettings"]["realitySettings"] = serde_json::json!({"publicKey":"down-key","shortId":"01"});
        }
        let n = nodes(&format!(
            "vless://u@up.test:443?type=xhttp&security=reality&pbk=up-key&path=%2Fup&mode=auto&extra={extra}"
        ));
        let opts = &n[0]["xhttp-opts"];
        assert_eq!(opts["path"], "/up");
        assert_eq!(opts["max-receive-buffer-per-stream"], 65536);
        assert_eq!(opts["reuse-settings"]["max-concurrency"], "3-8");
        let down = &opts["download-settings"];
        assert_eq!(down["path"], "/down");
        assert_eq!(down["server"], "down.test");
        assert!(down.get("max-receive-buffer-per-stream").is_none());
        assert_eq!(
            down["reality-opts"]["public-key"],
            if security == "tls" { "" } else { "down-key" }
        );
    }
}

#[test]
fn hy2_hopping_ech_and_anytls_password() {
    let n = nodes(
        "hy2://pw@example.org:443-445,8443?ech=ZXhhbXBsZQ%3D%3D&obfs=gecko&obfs-password=abc\nanytls://a%2540b@example.org:443?disable-reuse=1",
    );
    assert_eq!(n[0]["ports"], "443-445,8443");
    assert_eq!(n[0]["port"], 443);
    assert_eq!(n[0]["ech-opts"]["config"], "ZXhhbXBsZQ==");
    assert_eq!(n[1]["password"], "a%40b");
    assert_eq!(n[1]["disable-reuse"], true);
}

#[test]
fn qx_credentials_and_transport_fields() {
    let n = nodes(
        "hysteria2=example.org:443, password=a,b,c, gecko-password=hello,world, tls-alpn=h3,h2, tls-verification=verify.test, tag=HK",
    );
    assert_eq!(n[0]["password"], "a,b,c");
    assert_eq!(n[0]["obfs-password"], "hello,world");
    assert_eq!(n[0]["alpn"][1], "h2");
    assert_eq!(n[0]["name-cert-verify"], "verify.test");
}

#[test]
fn vmess_h2_keeps_host_list() {
    let body = serde_json::json!({"id":"id","add":"example.org","port":443,"net":"h2","host":"one.test,two.test"});
    let n = nodes(&format!("vmess://{}", STANDARD.encode(body.to_string())));
    assert_eq!(n[0]["h2-opts"]["host"][1], "two.test");
}

#[test]
fn mihomo_structured_input_and_snell_shadow_tls() {
    let n = nodes(
        "proxies:\n- {name: One, type: snell, server: example.org, port: 443, version: '6', mode: test, plugin: shadow-tls, plugin-opts: {password: demo}}\n- {name: Two, type: wireguard, server: example.org, port: 443, allowed-ips: '0.0.0.0/0, ::/0'}\n- {name: Three, type: zerotier}\n- {name: Four, type: masque-surge, server: example.org}",
    );
    assert_eq!(n.len(), 3);
    assert_eq!(n[0]["obfs-opts"]["mode"], "shadow-tls");
    assert_eq!(n[0]["version"], 6);
    assert_eq!(n[1]["allowed-ips"][1], "::/0");
    assert_eq!(n[2]["type"], "zerotier");
}

#[test]
fn invalid_download_reality_does_not_fall_back_to_tls() {
    let raw = r#"vless://u@up.test:443?type=xhttp&security=tls&extra={"downloadSettings":{"security":"reality","address":"down.test"}}"#;
    assert!(parse_subscription(raw, true).is_err());
    assert!(parse_subscription(raw, false).unwrap().is_empty());
}

#[test]
fn embedded_ech_resolver_is_not_a_subscription_url() {
    let mut config = koipy_core::config::model::KoiConfig::default();
    config.subconverter.enable = true;
    let raw = "hy2://p@node.test:443?ech=example.org%2Bhttps://dns.example.org/query#test";
    let source = koipy_core::cleaner::parse_url(&format!("/test {raw}"), Some(&config.subconverter)).unwrap();
    assert_eq!(source, raw);
    assert_eq!(nodes(&source)[0]["ech-opts"]["query-server-name"], "example.org");
}
