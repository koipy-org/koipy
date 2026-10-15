//! `miaospeed://` 深链处理，对应 Python `bot/impl/schemes/`。
//!
//! 原版分三块：
//! - `constants.py`：scheme 名称常量；
//! - `route.py`：scheme 分派（`parse_scheme`）；
//! - `miaospeed.py`：`miaospeed://` 负载的解码与 [`MiaoSpeedSlave`] 构造。
//!
//! 本文件移植**纯计算**部分（scheme 识别、base64+JSON 解码、`gen_ms_server`）
//! 并接上消息分发：`miaospeed://` 深链 → 解析 → 追加临时后端到配置（仅内存，
//! 对应原版 `CONFIG.slaveConfig.slaves.append`）→ 回复带「永久保存」按钮。

use koipy_core::config::MiaoSpeedSlave;
use koipy_core::miaospeed::MiaoSpeedSchemeData;
use serde_json::Value;

use super::lang_text;
use crate::command::{Action, MessageContext};
use crate::query::{Api, InlineButton};
use crate::state::AppState;

/// 对应 `constants.py::MIAOSPEED_SCHEME_NAME`。
pub const MIAOSPEED_SCHEME_NAME: &str = "miaospeed://";

/// 对应 `route.py::REGISTERED_SCHEME_NAMES`。
pub const REGISTERED_SCHEME_NAMES: &[&str] = &[MIAOSPEED_SCHEME_NAME];

/// 该消息文本是否以已注册的 scheme 开头。
///
/// 对应原版 `loader.py` 里注册 scheme handler 用的
/// `prefix_filter(MIAOSPEED_SCHEME_NAME)`（前缀判定）。
pub fn is_scheme_message(text: &str) -> bool {
    REGISTERED_SCHEME_NAMES.iter().any(|name| text.starts_with(name))
}

/// 对应 `route.py`：`str(message.text.split("://")[0]) + "://"`。
///
/// 文本里没有 `://` 时，Python 的 `split` 仍返回整串，因此结果是 `text + "://"`。
pub fn scheme_of(text: &str) -> String {
    let head = text.split("://").next().unwrap_or("");
    format!("{head}://")
}

/// 对应 `miaospeed_handler` 的解码部分：去掉（最多两层）scheme 前缀
/// → base64 解码 → UTF-8 → JSON。
///
/// 原版用 `str.removeprefix` 连做两次，因此 `miaospeed://miaospeed://<payload>`
/// 与 `miaospeed://<payload>` 都能解析。解码 / UTF-8 / JSON 任一步失败返回
/// `None`（原版会抛异常中断 handler）。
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

/// 对应 `miaospeed.py::gen_ms_server` 的字段构造部分。
///
/// 与原版的差异：`comment`（原版内部用 `lang.tmp_slave` 渲染）作为参数传入，
/// 让本函数保持纯粹、可离线单测；调用方用 [`tmp_slave_comment`] 生成。
/// `id` 对应 `uuid.uuid4().hex`（32 位小写十六进制，随机）。
pub fn gen_ms_server(data: &Value, comment: String) -> MiaoSpeedSlave {
    let scheme = MiaoSpeedSchemeData::from_obj(data);
    let mut slave = MiaoSpeedSlave {
        id: Some(uuid4_hex()),
        comment,
        token: Some(scheme.Token.clone()),
        address: Some(scheme.Binder.clone()),
        ..MiaoSpeedSlave::default()
    };
    // 原版：`if ms_data.MiaoKoSignedTLS: ms.tls = True; ms.skipCertVerify = True`。
    if scheme.MiaoKoSignedTLS {
        slave.tls = true;
        slave.skipCertVerify = true;
    }
    // 原版：`if ms_data.Path: ms.path = ms_data.Path`（空串保持默认 `None`）。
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

/// Python `str()` 对布尔值的呈现（`True`/`False`）。
fn py_bool(value: bool) -> String {
    if value { "True" } else { "False" }.to_string()
}

/// Python `str()` 对可空字符串的呈现（`None` 或原值）。
fn py_opt_str(value: Option<&str>) -> String {
    value.unwrap_or("None").to_string()
}

/// Python `str(dict)` / `repr` 的等价实现（用于 `Received data:` 调试回显）。
///
/// 仅覆盖 JSON 值形态（dict/list/str/int/float/bool/null）。**已知差异**：serde_json
/// 未开 `preserve_order` 时对象键按字典序迭代，原版按 JSON 原始顺序 —— 仅影响该
/// 调试回显的键序，不影响功能。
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

/// 把临时后端追加到配置（仅内存），对应原版 `CONFIG.slaveConfig.slaves.append(ms)`。
///
/// 原版此时**不落盘**——「永久保存」由回复附带的按钮（`Api.cfg_reload_page`）触发。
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

/// 对应 `route.py::parse_scheme` + `miaospeed.py::miaospeed_handler`。
///
/// 未注册的 scheme 回 `lang.scheme_not_found`；`miaospeed://` 依次产出：
/// 1. 调试回显（原版 `Received data: \n\n \`{dict}\``）；
/// 2. 追加临时后端到配置（仅内存）；
/// 3. `lang.tmp_slave2` 详情 + 「永久保存」按钮（`Api.cfg_reload_page`）。
///
/// 接线点：`bot/src/telegram/mod.rs::handle_update` 的 `NewMessage` 分支
/// （`Ignore(NotACommand)` 且 [`is_scheme_message`] 且发送者为管理员）。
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

/// `miaospeed://` 深链的消息分发（原版 `miaospeed_handler` 的消息侧部分）。
fn miaospeed_actions(text: &str, state: &AppState) -> Vec<Action> {
    let Some(data) = decode_payload(text) else {
        // 原版解码失败会抛异常中断 handler（无回复）；这里回一条错误提示，避免静默。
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

/// 对应 `uuid.uuid4().hex`：16 字节随机数按 uuid4 置版本位后编码成 32 位十六进制。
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

    /// Python 实测：`base64.b64encode(json.dumps(d).encode())`，d 见下。
    const PAYLOAD: &str = "eyJUb2tlbiI6ICJ0b2sxMjMiLCAiQmluZGVyIjogImV4YW1wbGUuY29tOjQ0MyIsICJNaWFvS29TaWduZWRUTFMiOiB0cnVlLCAiUGF0aCI6ICIvbXMifQ==";

    #[test]
    fn scheme_of_matches_python_split() {
        // Python: `str(t.split("://")[0]) + "://"`。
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
        // Python 实测（CONFIG.slaveConfig.slaves 有 7 项 → 序号 8）：
        //   comment='临时本地后端8号', token='tok123', address='example.com:443',
        //   tls=True, skipCertVerify=True, path='/ms', id 为 32 位小写十六进制。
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
        // Python 实测：空 dict → token='', address='', tls=True, skip=True, path=None。
        let slave = gen_ms_server(&json!({}), "临时本地后端1号".to_string());
        assert_eq!(slave.token.as_deref(), Some(""));
        assert_eq!(slave.address.as_deref(), Some(""));
        assert!(slave.tls);
        assert!(slave.skipCertVerify);
        assert_eq!(slave.path, None, "空 Path 应保持默认 None");
    }

    #[test]
    fn gen_ms_server_respects_disabled_signed_tls_and_absent_path() {
        // Python 实测：MiaoKoSignedTLS=False 且无 Path → tls=True（默认）、path=None。
        let data = json!({ "Token": "t2", "Binder": "h", "MiaoKoSignedTLS": false });
        let slave = gen_ms_server(&data, "x".to_string());
        assert!(slave.tls);
        assert!(slave.skipCertVerify);
        assert_eq!(slave.path, None);
    }

    #[test]
    fn tmp_slave_comment_renders_one_based_number() {
        // Python 实测：loc_text(lang.tmp_slave, 8) == '临时本地后端8号'。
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
        // Python: scheme 'http://' 不在 REGISTERED_SCHEME_NAMES → lang.scheme_not_found。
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
