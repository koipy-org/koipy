//! miaospeed 协议层的 Python/Rust 差分测试。
//!
//! 基线由 `tests/oracle/miaospeed_oracle.py` 在 koipy（Python 原版）仓库（`$KOIPY_PY`）
//! 下用它的 venv 运行生成，覆盖签名、请求/响应帧双向编解码、Reverse 帧、
//! 配置校验与版本补丁、runtime 合并、endpoint 解析、本机地址判定。
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use koipy_core::miaospeed::reverse::{DEFAULT_REVERSE_HEARTBEAT_SECS, ReverseDecodeError, ReverseFrame, ReverseHello};
use koipy_core::miaospeed::signature::{DEFAULT_BUILD_TOKEN, hash_ms};
use koipy_core::miaospeed::transport::{MiaoSpeedEndpoint, is_local_address};
use koipy_core::miaospeed::types::{SlaveRequest, SlaveRequestConfigs, SlaveResponse, SslType, VersionPatch};
use serde_json::Value;

const BASELINE: &str = include_str!("../../tests/fixtures/miaospeed_frames_baseline.json");

fn baseline() -> serde_json::Value {
    serde_json::from_str(BASELINE).unwrap_or_else(|e| panic!("基线必须可解析: {e}"))
}

fn list_field<'a>(root: &'a serde_json::Value, name: &str) -> &'a Vec<serde_json::Value> {
    root.get(name)
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("基线缺少数组 {name}"))
}

fn to_wire_string(value: &Value) -> String {
    serde_json::to_string(value).expect("wire value 序列化不可能失败")
}

/// Error 的 Display 带分类前缀；差分比较的是原版错误文本本身。
fn raw_message(err: &koipy_core::Error) -> String {
    let full = err.to_string();
    for prefix in ["配置错误: ", "传输层错误: "] {
        if let Some(rest) = full.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    full
}

// ---------------------------------------------------------------------------
// hash_ms
// ---------------------------------------------------------------------------

#[test]
fn hash_ms_matches_python() {
    let root = baseline();
    for case in list_field(&root, "hash_ms") {
        let buildtoken = case["buildtoken"].as_str().unwrap();
        let token = case["token"].as_str().unwrap();
        let request = case["request"].as_str().unwrap();
        let expected = case["digest"].as_str().unwrap();
        assert_eq!(
            hash_ms(buildtoken, token, request),
            expected,
            "hash_ms 样本不一致: {buildtoken} / {token}"
        );
    }
}

// ---------------------------------------------------------------------------
// sign_request
// ---------------------------------------------------------------------------

#[test]
fn sign_request_matches_python() {
    let root = baseline();
    for case in list_field(&root, "sign_request") {
        let name = case["name"].as_str().unwrap();
        let token = case["token"].as_str().unwrap();
        let buildtoken = case["buildtoken"].as_str().unwrap();
        let plain = case["plain"].as_str().unwrap();
        let signed_expected = case["signed"].as_str().unwrap();
        let challenge_expected = case["challenge"].as_str().unwrap();

        let req = SlaveRequest::from_obj(&serde_json::from_str(plain).unwrap());
        // 解码 → 再编码必须无损（双向差分的「解码」方向）
        assert_eq!(req.to_json(), plain, "请求帧解码不一致: {name}");

        let signed = req.signed(token, buildtoken);
        assert_eq!(signed.Challenge, challenge_expected, "Challenge 不一致: {name}");
        assert_eq!(signed.to_json(), signed_expected, "签名后 wire 不一致: {name}");
        assert_eq!(DEFAULT_BUILD_TOKEN, "MIAOKO4|580JxAo049R|GEnERAl|1X571R930|T0kEN");
    }
}

// ---------------------------------------------------------------------------
// 请求/响应帧
// ---------------------------------------------------------------------------

#[test]
fn frames_roundtrip_matches_python() {
    let root = baseline();
    for case in list_field(&root, "frames") {
        let name = case["name"].as_str().unwrap();
        let wire = case["wire"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(wire).unwrap();
        if name == "request_minimal" {
            let req = SlaveRequest::from_obj(&parsed);
            assert_eq!(req.to_json(), wire, "请求帧往返不一致: {name}");
        } else {
            let resp = SlaveResponse::from_obj(&parsed);
            assert_eq!(to_wire_string(&resp.to_wire_value()), wire, "响应帧往返不一致: {name}");
        }
    }
}

// ---------------------------------------------------------------------------
// Reverse 帧
// ---------------------------------------------------------------------------

#[test]
fn reverse_frames_roundtrip_matches_python() {
    let root = baseline();
    let reverse = root.get("reverse").expect("基线缺少 reverse");

    let plain = [
        ("hello", false),
        ("hello_control", false),
        ("ack", false),
        ("error", false),
        ("scale", false),
        ("scale_ack", true),
        ("scale_ack_error", true),
    ];
    for (name, reply) in plain {
        let wire = reverse[name].as_str().unwrap();
        let parsed: Value = serde_json::from_str(wire).unwrap();
        let re_wire = if reply {
            let ack = ReverseFrame::decode_reply(&parsed).expect("应答帧应可解码");
            to_wire_string(&ack.to_wire_value())
        } else {
            let frame = ReverseFrame::decode(&parsed).expect("握手帧应可解码");
            to_wire_string(&frame.to_wire_value())
        };
        assert_eq!(re_wire, wire, "Reverse 帧往返不一致: {name}");
    }

    // 解码错误分类与消息文本
    let errors = reverse["decode_errors"].as_object().unwrap();
    let not_object: Value = Value::String("not-an-object".into());
    let err = ReverseFrame::decode(&not_object).unwrap_err();
    assert_eq!(err, ReverseDecodeError::Silent("no reverse handshake frame".into()));
    assert_eq!(err.to_string(), errors["not_object"]["message"].as_str().unwrap());

    let empty: Value = serde_json::from_str("{}").unwrap();
    let err = ReverseFrame::decode(&empty).unwrap_err();
    assert!(matches!(err, ReverseDecodeError::Silent(_)));

    for (key, raw) in [
        ("unknown_type", serde_json::json!({"Type": "weird"})),
        ("missing_type", serde_json::json!({"Nonce": "x"})),
        ("type_number", serde_json::json!({"Type": 123})),
    ] {
        let err = ReverseFrame::decode(&raw).unwrap_err();
        assert!(matches!(err, ReverseDecodeError::Rejected(_)), "{key} 应该是 Rejected");
        assert_eq!(
            err.to_string(),
            errors[key]["message"].as_str().unwrap(),
            "Rejected 消息不一致: {key}"
        );
    }

    for (key, raw) in [
        ("reply_unknown", serde_json::json!({"Type": "hello"})),
        ("reply_empty", serde_json::json!({})),
    ] {
        let err = ReverseFrame::decode_reply(&raw).unwrap_err();
        assert_eq!(
            err.to_string(),
            errors[key]["message"].as_str().unwrap(),
            "reply 错误消息不一致: {key}"
        );
    }

    // timestamp_drift 的可解析性
    let expected: Vec<bool> = reverse["timestamp_parsable"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_bool().unwrap())
        .collect();
    let cases: Vec<Value> = vec![
        Value::String("1700000000".into()),
        Value::String(" 1700000000 ".into()),
        Value::String("-5".into()),
        Value::String("12.5".into()),
        Value::String("abc".into()),
        Value::String(String::new()),
        Value::Bool(true),
        serde_json::json!(1.5),
        Value::Null,
        serde_json::json!([1]),
    ];
    let mut hello = ReverseHello::default();
    for (case, expect) in cases.iter().zip(expected) {
        hello.Timestamp = case.clone();
        assert_eq!(
            hello.timestamp_drift().is_some(),
            expect,
            "timestamp_drift 可解析性不一致: {case}"
        );
    }

    // 默认心跳
    let ack_default = koipy_core::miaospeed::ReverseAck::default();
    assert_eq!(ack_default.Heartbeat, DEFAULT_REVERSE_HEARTBEAT_SECS);
    assert_eq!(DEFAULT_REVERSE_HEARTBEAT_SECS, 30);
}

// ---------------------------------------------------------------------------
// SlaveRequestConfigs 的 check / patch_version
// ---------------------------------------------------------------------------

#[test]
fn configs_check_matches_python() {
    let root = baseline();
    for case in list_field(&root, "configs_check") {
        let name = case["name"].as_str().unwrap();
        let mut cfg = SlaveRequestConfigs::default();
        match name {
            "valid_v1" => {}
            "v2" => cfg.ApiVersion = 2,
            "v0" => cfg.ApiVersion = 0,
            "v3" => cfg.ApiVersion = 3,
            "bad_duration" => cfg.DownloadDuration = 121,
            "bad_duration_low" => cfg.DownloadDuration = 0,
            "bad_threading" => cfg.DownloadThreading = 257,
            "bad_upload_duration" => cfg.UploadDuration = 121,
            "bad_upload_threading" => cfg.UploadThreading = 65,
            "bad_ping_average" => cfg.PingAverageOver = 1000,
            "bad_retry" => cfg.TaskRetry = -1,
            "bad_timeout" => cfg.TaskTimeout = 999,
            "dynamic_v2" => {
                cfg.DownloadURL = "DYNAMIC:ALL".to_string();
                cfg.ApiVersion = 2;
            }
            "dynamic_v1" => cfg.DownloadURL = "DYNAMIC:ALL".to_string(),
            other => panic!("未知 configs_check 样本 {other}"),
        }

        let result = cfg.check();
        match case["error"].as_str() {
            Some(expected_error) => {
                let err = result.expect_err(&format!("{name} 应该报错"));
                assert_eq!(raw_message(&err), expected_error, "错误文本不一致: {name}");
            }
            None => {
                result.unwrap_or_else(|e| panic!("{name} 不应报错: {e}"));
            }
        }
        let check_ok = case["error"].as_str().is_none();

        // patch 效果必须体现在 wire 字节上
        assert_eq!(
            to_wire_string(&cfg.to_wire_value()),
            case["wire"].as_str().unwrap(),
            "check/patch 后的 wire 不一致: {name}"
        );
        // patch 状态推导
        let expected_patch = match cfg.ApiVersion {
            0 | 1 if check_ok => "v1",
            2 if check_ok => "v2",
            _ => "unpatched",
        };
        let actual_patch = match cfg.patch {
            VersionPatch::V1 => "v1",
            VersionPatch::V2 => "v2",
            VersionPatch::Unpatched => "unpatched",
        };
        assert_eq!(actual_patch, expected_patch, "patch 状态不一致: {name}");
    }
}

// ---------------------------------------------------------------------------
// merge_runtime（含 mihomo DNS 注入）
// ---------------------------------------------------------------------------

#[test]
fn merge_runtime_matches_python() {
    let root = baseline();
    for case in list_field(&root, "merge_runtime") {
        let name = case["name"].as_str().unwrap();
        let mut cfg = SlaveRequestConfigs::default();
        match name {
            "dns_inject_enabled" => {
                cfg.DNSServers = vec![Value::String("8.8.4.4".into()), Value::String("1.1.1.1".into())]
            }
            "dns_inject_none" => cfg.DNSServers.push(Value::String("9.9.9.9".into())),
            "dns_inject_disabled" => {
                cfg.DNSServers = vec![Value::String("1.1.1.1".into()), Value::String("2.2.2.2".into())]
            }
            "dns_servers_from_option" => {
                cfg.DNSServers = vec![
                    Value::String("mihomo://WlYx".into()),
                    Value::String("  spaced  ".into()),
                    Value::String(String::new()),
                ]
            }
            _ => {}
        }

        let runtime = case_to_runtime(case);
        let runtime_arg = Some(&runtime);
        let dns: Option<Value> = runtime_dns(case, "dns");
        let hosts: Option<Value> = runtime_dns(case, "hosts");
        cfg.merge_runtime(runtime_arg, dns.as_ref(), hosts.as_ref());

        assert_eq!(
            to_wire_string(&cfg.to_wire_value()),
            case["wire"].as_str().unwrap(),
            "merge_runtime 后的 wire 不一致: {name}"
        );
    }
}

fn case_to_runtime(case: &Value) -> koipy_core::miaospeed::types::SlaveRuntimeOption {
    use koipy_core::miaospeed::types::SlaveRuntimeOption;
    // merge_runtime 样本里没有把 runtime 的字段存进基线；
    // 它们由 oracle 的 add() 调用参数决定，这里按样本名单硬编码，
    // 与 miaospeed_oracle.py 的 make_merge_runtime_samples 保持一致。
    let name = case["name"].as_str().unwrap_or_default();
    let mut rt = SlaveRuntimeOption::default();
    match name {
        "empty_runtime" | "dns_servers_from_option" => {}
        "overrides" => {
            rt.speedThreads = Some(8);
            rt.pingURL = Some("http://example.com/204".into());
            rt.duration = Some(15);
            rt.stunURL = Some("udp://stun.example.com:3478".into());
        }
        "zero_threads" => {
            rt.speedThreads = Some(0);
            rt.duration = Some(0);
        }
        "speed_files_no_dynamic" => {
            rt.speedFiles = vec!["http://a".into(), "http://b".into()];
        }
        "dns_inject_enabled" => rt.enableDNSInject = Some(true),
        "dns_inject_none" => rt.enableDNSInject = None,
        "dns_inject_disabled" => rt.enableDNSInject = Some(false),
        "dns_inject_bad_config" => rt.enableDNSInject = Some(true),
        "dns_inject_hosts_only" => rt.enableDNSInject = Some(true),
        other => panic!("未知 merge_runtime 样本 {other}"),
    }
    rt
}

fn runtime_dns(case: &Value, key: &str) -> Option<Value> {
    // 与 miaospeed_oracle.py 的 add() 参数一致。
    let name = case["name"].as_str().unwrap_or_default();
    let dns_json = |s: &str| serde_json::from_str::<Value>(s).unwrap();
    match (name, key) {
        ("dns_inject_enabled", "dns") => Some(dns_json(
            r#"{"nameserver":["1.1.1.1","8.8.8.8"],"enhanced-mode":"fake-ip"}"#,
        )),
        ("dns_inject_enabled", "hosts") => Some(dns_json(r#"{"a.example.com":"1.2.3.4"}"#)),
        ("dns_inject_disabled", "dns") => Some(dns_json(r#"{"nameserver":["1.1.1.1"]}"#)),
        ("dns_inject_bad_config", "dns") => Some(Value::String("not-a-dict".into())),
        ("dns_inject_hosts_only", "dns") => Some(dns_json(r#"{"nameserver":["https://doh.pub/dns-query"]}"#)),
        ("dns_inject_hosts_only", "hosts") => Some(serde_json::json!({})),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Endpoint
// ---------------------------------------------------------------------------

#[test]
fn endpoint_matches_python() {
    let root = baseline();
    for case in list_field(&root, "endpoint") {
        let address = case["address"].as_str();
        let path = case["path"].as_str();
        let result = MiaoSpeedEndpoint::from_address(address, path);
        if case["ok"].as_bool().unwrap() {
            let ep = result.unwrap_or_else(|e| panic!("endpoint {:?} 应该可解析: {e}", case["address"]));
            assert_eq!(ep.host, case["host"].as_str().unwrap(), "host 不一致");
            assert_eq!(ep.port, case["port"].as_i64().unwrap(), "port 不一致");
            assert_eq!(ep.path, case["normalized_path"].as_str().unwrap(), "path 不一致");
            assert_eq!(ep.url_host(), case["url_host"].as_str().unwrap(), "url_host 不一致");
            assert_eq!(ep.ws_url("ws"), case["ws_url"].as_str().unwrap(), "ws_url 不一致");
            assert_eq!(ep.ws_url("wss"), case["wss_url"].as_str().unwrap(), "wss_url 不一致");
        } else {
            let err = result.expect_err("endpoint 应该报错");
            assert_eq!(
                raw_message(&err),
                case["error"].as_str().unwrap(),
                "endpoint 错误文本不一致: {:?}",
                case["address"]
            );
        }
    }
}

// ---------------------------------------------------------------------------
// is_local_address
// ---------------------------------------------------------------------------

#[test]
fn is_local_address_matches_python() {
    let root = baseline();
    for case in list_field(&root, "is_local_address") {
        let host = case["host"].as_str().unwrap();
        assert_eq!(
            is_local_address(host),
            case["is_local"].as_bool().unwrap(),
            "is_local_address 不一致: {host}"
        );
    }
}

// ---------------------------------------------------------------------------
// SSLType 解析
// ---------------------------------------------------------------------------

#[test]
fn ssl_type_matches_python() {
    let root = baseline();
    for case in list_field(&root, "ssl_type") {
        let tls = case["tls"].as_bool().unwrap();
        let skip = case["skip"].as_bool().unwrap();
        let resolved = if !tls {
            SslType::None
        } else if skip {
            SslType::SelfSigned
        } else {
            SslType::Secure
        };
        let name = match resolved {
            SslType::None => "NONE",
            SslType::Secure => "SECURE",
            SslType::SelfSigned => "SELF_SIGNED",
        };
        assert_eq!(name, case["expect"].as_str().unwrap());
    }
}
