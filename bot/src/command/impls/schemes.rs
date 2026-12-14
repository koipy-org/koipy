//! Parses backend registration links and prepares configuration changes.

use koipy_core::config::MiaoSpeedSlave;
use koipy_core::miaospeed::MiaoSpeedSchemeData;
use serde_json::Value;

use super::lang_text;
use crate::command::{Action, MessageContext};
use crate::query::{Api, InlineButton};
use crate::state::AppState;

/// URL scheme for Miaospeed registration links.
pub const MIAOSPEED_SCHEME_NAME: &str = "miaospeed://";

/// URL schemes handled by the bot.
pub const REGISTERED_SCHEME_NAMES: &[&str] = &[MIAOSPEED_SCHEME_NAME];

/// Checks whether a message starts with a registered scheme.
pub fn is_scheme_message(text: &str) -> bool {
    REGISTERED_SCHEME_NAMES.iter().any(|name| text.starts_with(name))
}

/// Extracts the URL scheme from a message.
pub fn scheme_of(text: &str) -> String {
    let head = text.split("://").next().unwrap_or("");
    format!("{head}://")
}

/// Decodes the registration payload from a backend link.
pub fn decode_payload(text: &str) -> Option<Value> {
    let uri = text.strip_prefix(MIAOSPEED_SCHEME_NAME).unwrap_or(text);
    let payload = uri.strip_prefix(MIAOSPEED_SCHEME_NAME).unwrap_or(uri);
    let bytes = koipy_core::subconvet::util::b64decode_bytes(payload)?;
    let decoded = String::from_utf8(bytes).ok()?;
    serde_json::from_str(&decoded).ok()
}

/// `gen_ms_server` 里的 `loc_text(lang.tmp_slave, slave_num + 1)`。
pub fn tmp_slave_comment(state: &AppState, slave_num: usize) -> String {
    state.language().text("tmp_slave", &[(slave_num + 1).to_string()])
}

/// Builds a backend configuration from decoded link data.
pub fn gen_ms_server(data: &Value, comment: String) -> MiaoSpeedSlave {
    let scheme = MiaoSpeedSchemeData::from_obj(data);
    let mut slave = MiaoSpeedSlave {
        id: Some(uuid4_hex()),
        comment,
        token: Some(scheme.Token.clone()),
        address: Some(scheme.Binder.clone()),
        ..MiaoSpeedSlave::default()
    };
    if scheme.MiaoKoSignedTLS {
        slave.tls = true;
        slave.skipCertVerify = true;
    }
    if !scheme.Path.is_empty() {
        slave.path = Some(scheme.Path.clone());
    }
    slave
}

/// `miaospeed_handler` 的纯计算入口：解码负载并构造 [`MiaoSpeedSlave`]。
///
/// 返回 `None` 表示负载无法解析。
pub fn build_ms_slave(text: &str, state: &AppState) -> Option<MiaoSpeedSlave> {
    let data = decode_payload(text)?;
    let slave_num = state.config().slaveConfig.slaves.as_ref().map_or(0, Vec::len);
    let comment = tmp_slave_comment(state, slave_num);
    Some(gen_ms_server(&data, comment))
}

/// Formats a boolean as `True` or `False`.
fn py_bool(value: bool) -> String {
    if value { "True" } else { "False" }.to_string()
}

/// Formats an optional string with `None` for missing values.
fn py_opt_str(value: Option<&str>) -> String {
    value.unwrap_or("None").to_string()
}

/// Formats values for the backend registration preview.
fn python_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(b) => py_bool(*b),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let escaped = s.replace('\\', "\\\\").replace('\'', "\\'");
            format!("'{escaped}'")
        }
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(python_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("'{}': {}", k, python_repr(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// Adds a temporary backend until the user saves the configuration.
fn append_temp_slave(state: &AppState, slave: &MiaoSpeedSlave) {
    let Ok(slave_value) = serde_yaml::to_value(slave) else {
        tracing::error!("临时后端序列化失败，未写入配置");
        return;
    };
    let mut config = (*state.config()).clone();
    match &mut config.slaveConfig.slaves {
        Some(list) => list.push(slave_value),
        None => config.slaveConfig.slaves = Some(vec![slave_value]),
    }
    state.replace_config(config);
}

/// Routes a link by its registered scheme.
pub fn parse_scheme(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let scheme = scheme_of(&ctx.text);
    if !REGISTERED_SCHEME_NAMES.contains(&scheme.as_str()) {
        return vec![Action::plain(lang_text(state, "scheme_not_found"))];
    }
    if scheme == MIAOSPEED_SCHEME_NAME {
        return miaospeed_actions(&ctx.text, state);
    }
    Vec::new()
}

/// Prepares the registration response for a Miaospeed link.
fn miaospeed_actions(text: &str, state: &AppState) -> Vec<Action> {
    let Some(data) = decode_payload(text) else {
        tracing::warn!("miaospeed:// 负载解析失败");
        return vec![Action::plain(lang_text(state, "error"))];
    };
    let debug = format!("Received data: \n\n `{}`", python_repr(&data));
    let Some(slave) = build_ms_slave(text, state) else {
        return vec![Action::plain(lang_text(state, "error"))];
    };
    append_temp_slave(state, &slave);

    let text_detail = state.language().text(
        "tmp_slave2",
        &[
            slave.id.clone().unwrap_or_default(),
            slave.comment.clone(),
            slave.address.clone().unwrap_or_default(),
            slave.token.clone().unwrap_or_default(),
            py_bool(slave.tls),
            py_opt_str(slave.path.as_deref()),
            py_bool(slave.skipCertVerify),
        ],
    );
    let button = InlineButton::localized(&lang_text(state, "tmp_slave3"), Api::CFG_RELOAD_PAGE);
    vec![Action::plain(debug), Action::keyboard(text_detail, vec![vec![button]])]
}

/// Generates a random UUID without separators.
fn uuid4_hex() -> String {
    use rand::RngCore;
    use std::fmt::Write as _;

    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    // uuid4：第 7 字节高 4 位固定 0100，第 9 字节高 2 位固定 10。
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    let mut out = String::with_capacity(32);
    for byte in bytes {
        // 写入 String 永不失败。
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::command::ChatKind;
    use crate::state::builtin_language;
    use koipy_core::config::KoiConfig;
    use serde_json::json;

    fn ctx(text: &str) -> MessageContext {
        MessageContext {
            chat_id: 1,
            sender_id: Some(2),
            sender_username: None,
            message_id: 3,
            text: text.to_string(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    fn state() -> AppState {
        AppState::new(KoiConfig::default(), builtin_language())
    }

    /// Encoded registration link for the test backend.
    const PAYLOAD: &str = "eyJUb2tlbiI6ICJ0b2sxMjMiLCAiQmluZGVyIjogImV4YW1wbGUuY29tOjQ0MyIsICJNaWFvS29TaWduZWRUTFMiOiB0cnVlLCAiUGF0aCI6ICIvbXMifQ==";

    #[test]
    fn scheme_of_matches_python_split() {
        assert_eq!(scheme_of("miaospeed://abc"), "miaospeed://");
        assert_eq!(scheme_of("miaospeed://miaospeed://abc"), "miaospeed://");
        assert_eq!(scheme_of("hello"), "hello://");
        assert_eq!(scheme_of("http://x"), "http://");
    }

    #[test]
    fn is_scheme_message_matches_registered_prefix() {
        assert!(is_scheme_message("miaospeed://eyJ4IjoxfQ=="));
        assert!(!is_scheme_message("http://example.com"));
        assert!(!is_scheme_message("/test https://a.b/sub"));
        assert!(!is_scheme_message(""));
    }

    #[test]
    fn decode_payload_accepts_single_and_double_prefix() {
        let single = format!("{MIAOSPEED_SCHEME_NAME}{PAYLOAD}");
        let double = format!("{MIAOSPEED_SCHEME_NAME}{MIAOSPEED_SCHEME_NAME}{PAYLOAD}");
        let expected = json!({
            "Token": "tok123",
            "Binder": "example.com:443",
            "MiaoKoSignedTLS": true,
            "Path": "/ms",
        });
        assert_eq!(decode_payload(&single), Some(expected.clone()));
        assert_eq!(decode_payload(&double), Some(expected));
    }

    #[test]
    fn decode_payload_rejects_bad_input() {
        assert!(decode_payload("miaospeed://!!!not-base64!!!").is_none());
        // 合法 base64 但不是 JSON。
        assert!(decode_payload("miaospeed://aGVsbG8=").is_none());
    }

    #[test]
    fn gen_ms_server_builds_expected_fields() {
        let data = json!({
            "Token": "tok123",
            "Binder": "example.com:443",
            "MiaoKoSignedTLS": true,
            "Path": "/ms",
        });
        let slave = gen_ms_server(&data, "临时本地后端8号".to_string());
        assert_eq!(slave.comment, "临时本地后端8号");
        assert_eq!(slave.token.as_deref(), Some("tok123"));
        assert_eq!(slave.address.as_deref(), Some("example.com:443"));
        assert!(slave.tls);
        assert!(slave.skipCertVerify);
        assert_eq!(slave.path.as_deref(), Some("/ms"));
        let id = slave.id.clone().unwrap_or_default();
        assert_eq!(id.len(), 32, "id 应为 32 位十六进制: {id}");
        assert!(id.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert!(!slave.hidden);
        assert_eq!(slave.r#type.as_deref(), Some("miaospeed"));
    }

    #[test]
    fn gen_ms_server_defaults_on_empty_data() {
        let slave = gen_ms_server(&json!({}), "临时本地后端1号".to_string());
        assert_eq!(slave.token.as_deref(), Some(""));
        assert_eq!(slave.address.as_deref(), Some(""));
        assert!(slave.tls);
        assert!(slave.skipCertVerify);
        assert_eq!(slave.path, None, "空 Path 应保持默认 None");
    }

    #[test]
    fn gen_ms_server_respects_disabled_signed_tls_and_absent_path() {
        let data = json!({ "Token": "t2", "Binder": "h", "MiaoKoSignedTLS": false });
        let slave = gen_ms_server(&data, "x".to_string());
        assert!(slave.tls);
        assert!(slave.skipCertVerify);
        assert_eq!(slave.path, None);
    }

    #[test]
    fn tmp_slave_comment_renders_one_based_number() {
        assert_eq!(tmp_slave_comment(&state(), 7), "临时本地后端8号");
        assert_eq!(tmp_slave_comment(&state(), 0), "临时本地后端1号");
    }

    #[test]
    fn build_ms_slave_decodes_and_builds() {
        let text = format!("{MIAOSPEED_SCHEME_NAME}{PAYLOAD}");
        let slave = build_ms_slave(&text, &state()).expect("应能构造 slave");
        assert_eq!(slave.token.as_deref(), Some("tok123"));
        assert_eq!(slave.address.as_deref(), Some("example.com:443"));
        assert_eq!(slave.path.as_deref(), Some("/ms"));
        // 默认配置没有 slaves，序号从 1 开始。
        assert_eq!(slave.comment, "临时本地后端1号");
    }

    #[test]
    fn parse_scheme_reports_unknown_scheme() {
        let actions = parse_scheme(&ctx("http://example.com"), &state());
        match actions.into_iter().next() {
            Some(Action::Reply { text, .. }) => assert_eq!(text, "无法处理此URI"),
            other => panic!("应为 scheme_not_found 回复，实际 {other:?}"),
        }
    }

    #[test]
    fn parse_scheme_miaospeed_appends_slave_and_replies_with_button() {
        let st = state();
        let text = format!("{MIAOSPEED_SCHEME_NAME}{PAYLOAD}");
        let actions = parse_scheme(&ctx(&text), &st);

        // 1) 调试回显：Received data: \n\n `{dict}`
        match actions.first() {
            Some(Action::Reply { text, .. }) => {
                assert!(text.starts_with("Received data: \n\n `"), "实际: {text}");
                assert!(text.contains("tok123"), "应含解码后的字段: {text}");
            }
            other => panic!("首条应为调试回显，实际 {other:?}"),
        }

        // 2) 详情 + 「永久保存」按钮
        match actions.get(1) {
            Some(Action::ReplyKeyboard { text, buttons, .. }) => {
                assert!(text.contains("tok123"), "详情应含 token: {text}");
                assert!(text.contains("example.com:443"), "详情应含地址: {text}");
                assert!(text.contains("加密通信：`True`"), "布尔应按 Python str 渲染: {text}");
                assert_eq!(buttons.len(), 1);
                assert_eq!(buttons[0][0].callback_data, Api::CFG_RELOAD_PAGE);
            }
            other => panic!("第二条应为带按钮详情，实际 {other:?}"),
        }

        // 3) 临时后端已追加到内存配置。
        assert_eq!(st.config().slaveConfig.slaves.as_ref().map_or(0, Vec::len), 1);
    }

    #[test]
    fn parse_scheme_miaospeed_rejects_bad_payload() {
        let st = state();
        let actions = parse_scheme(&ctx("miaospeed://!!!not-base64!!!"), &st);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], Action::Reply { .. }));
        assert_eq!(st.config().slaveConfig.slaves.as_ref().map_or(0, Vec::len), 0);
    }

    #[test]
    fn python_repr_matches_python_for_scalars_and_lists() {
        assert_eq!(python_repr(&json!(null)), "None");
        assert_eq!(python_repr(&json!(true)), "True");
        assert_eq!(python_repr(&json!(false)), "False");
        assert_eq!(python_repr(&json!(42)), "42");
        assert_eq!(python_repr(&json!("x")), "'x'");
        assert_eq!(python_repr(&json!([1, "a", true])), "[1, 'a', True]");
    }
}
