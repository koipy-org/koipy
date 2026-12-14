#![allow(non_snake_case)]
//! Encodes and decodes Miaospeed reverse connection frames.

use chrono::Utc;
use serde_json::{Value, json};

/// Default interval between reverse connection heartbeats in seconds.
pub const DEFAULT_REVERSE_HEARTBEAT_SECS: i64 = 30;

/// Wire values for reverse message types, roles, and protocol versions.
pub mod values {
    pub const TYPE_HELLO: &str = "hello";
    pub const TYPE_ACK: &str = "ack";
    pub const TYPE_ERROR: &str = "error";
    pub const TYPE_SCALE: &str = "scale";
    pub const ROLE_SESSION: &str = "session";
    pub const ROLE_CONTROL: &str = "control";
    pub const PROTOCOL_V1: &str = "msr-v1";
}

/// Failure while decoding a reverse protocol message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReverseDecodeError {
    /// 对端发来的东西完全不可用（超时/非文本帧/坏 JSON/非对象），不发错误帧回去。
    #[error("{0}")]
    Silent(String),
    /// 帧解码了但 Type 不认识；reason 会回给对端。
    #[error("{0}")]
    Rejected(String),
}

/// Formats a protocol value as a literal.
fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map.iter().map(|(k, v)| format!("'{}': {}", k, py_repr(v))).collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// Extracts text from a protocol field.
fn as_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map.iter().map(|(k, v)| format!("'{}': {}", k, py_repr(v))).collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// Initial handshake message from a reverse backend.
#[derive(Debug, Clone, PartialEq)]
pub struct ReverseHello {
    pub Type: String,
    pub Protocol: String,
    pub Version: String,
    pub Nonce: String,
    /// Timestamp supplied by the connecting backend.
    pub Timestamp: Value,
    pub Sign: String,
    pub Role: String,
}

impl Default for ReverseHello {
    fn default() -> Self {
        Self {
            Type: values::TYPE_HELLO.to_string(),
            Protocol: values::PROTOCOL_V1.to_string(),
            Version: String::new(),
            Nonce: String::new(),
            Timestamp: Value::Null,
            Sign: String::new(),
            Role: String::new(),
        }
    }
}

impl ReverseHello {
    /// Parses a reverse handshake from its wire representation.
    pub fn from_obj(raw: &Value) -> Self {
        let mut h = Self::default();
        let Some(obj) = raw.as_object() else {
            return h;
        };
        h.Type = as_text(obj.get("Type").unwrap_or(&Value::Null));
        h.Protocol = as_text(obj.get("Protocol").unwrap_or(&Value::Null));
        h.Version = as_text(obj.get("Version").unwrap_or(&Value::Null));
        h.Nonce = as_text(obj.get("Nonce").unwrap_or(&Value::Null));
        h.Sign = as_text(obj.get("Sign").unwrap_or(&Value::Null));
        h.Role = as_text(obj.get("Role").unwrap_or(&Value::Null));
        h.Timestamp = obj.get("Timestamp").cloned().unwrap_or(Value::Null);
        h
    }

    /// Checks whether the connection carries control messages.
    pub fn is_control(&self) -> bool {
        self.Role == values::ROLE_CONTROL
    }

    /// Computes the difference between the handshake and local timestamps.
    pub fn timestamp_drift(&self) -> Option<f64> {
        let value = match &self.Timestamp {
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    i as f64
                } else if let Some(u) = n.as_u64() {
                    u as f64
                } else {
                    n.as_f64()?
                }
            }
            Value::String(s) => {
                let trimmed = s.trim();
                let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                trimmed.parse::<f64>().ok()?
            }
            _ => return None,
        };
        let now = Utc::now().timestamp_millis() as f64 / 1000.0;
        Some(now - value)
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Type": self.Type,
            "Protocol": self.Protocol,
            "Version": self.Version,
            "Nonce": self.Nonce,
            "Timestamp": self.Timestamp,
            "Sign": self.Sign,
            "Role": self.Role,
        })
    }

    /// Serializes the handshake as JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.to_wire_value()).unwrap_or_default()
    }
}

/// Acknowledgment of a reverse handshake.
#[derive(Debug, Clone, PartialEq)]
pub struct ReverseAck {
    pub Type: String,
    pub Protocol: String,
    pub Sign: String,
    pub Version: String,
    pub Name: String,
    pub Timestamp: i64,
    pub SessionID: String,
    pub Heartbeat: i64,
    pub MaxTasks: i64,
    /// 握手时协商的初始池大小：只增不减，控制链上线后由 ReverseScale 接管。
    pub Pool: i64,
    /// 本侧是否服务控制链并持有池。
    pub Control: bool,
}

impl Default for ReverseAck {
    fn default() -> Self {
        Self {
            Type: values::TYPE_ACK.to_string(),
            Protocol: values::PROTOCOL_V1.to_string(),
            Sign: String::new(),
            Version: String::new(),
            Name: String::new(),
            Timestamp: 0,
            SessionID: String::new(),
            Heartbeat: DEFAULT_REVERSE_HEARTBEAT_SECS,
            MaxTasks: 0,
            Pool: 0,
            Control: true,
        }
    }
}

impl ReverseAck {
    /// Parses a handshake acknowledgment.
    pub fn from_obj(raw: &Value) -> Self {
        let mut a = Self::default();
        let Some(obj) = raw.as_object() else {
            return a;
        };
        if let Some(v) = obj.get("Type").and_then(Value::as_str) {
            a.Type = v.to_string();
        }
        if let Some(v) = obj.get("Protocol").and_then(Value::as_str) {
            a.Protocol = v.to_string();
        }
        if let Some(v) = obj.get("Sign").and_then(Value::as_str) {
            a.Sign = v.to_string();
        }
        if let Some(v) = obj.get("Version").and_then(Value::as_str) {
            a.Version = v.to_string();
        }
        if let Some(v) = obj.get("Name").and_then(Value::as_str) {
            a.Name = v.to_string();
        }
        if let Some(v) = obj.get("Timestamp").and_then(Value::as_i64) {
            a.Timestamp = v;
        }
        if let Some(v) = obj.get("SessionID").and_then(Value::as_str) {
            a.SessionID = v.to_string();
        }
        if let Some(v) = obj.get("Heartbeat").and_then(Value::as_i64) {
            a.Heartbeat = v;
        }
        if let Some(v) = obj.get("MaxTasks").and_then(Value::as_i64) {
            a.MaxTasks = v;
        }
        if let Some(v) = obj.get("Pool").and_then(Value::as_i64) {
            a.Pool = v;
        }
        if let Some(v) = obj.get("Control").and_then(Value::as_bool) {
            a.Control = v;
        }
        a
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Type": self.Type,
            "Protocol": self.Protocol,
            "Sign": self.Sign,
            "Version": self.Version,
            "Name": self.Name,
            "Timestamp": self.Timestamp,
            "SessionID": self.SessionID,
            "Heartbeat": self.Heartbeat,
            "MaxTasks": self.MaxTasks,
            "Pool": self.Pool,
            "Control": self.Control,
        })
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.to_wire_value()).unwrap_or_default()
    }
}

/// Error returned by a reverse endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct ReverseError {
    pub Type: String,
    pub Error: String,
}

impl Default for ReverseError {
    fn default() -> Self {
        Self {
            Type: values::TYPE_ERROR.to_string(),
            Error: String::new(),
        }
    }
}

impl ReverseError {
    pub fn from_obj(raw: &Value) -> Self {
        let mut e = Self::default();
        let Some(obj) = raw.as_object() else {
            return e;
        };
        if let Some(v) = obj.get("Type").and_then(Value::as_str) {
            e.Type = v.to_string();
        }
        if let Some(v) = obj.get("Error").and_then(Value::as_str) {
            e.Error = v.to_string();
        }
        e
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Type": self.Type,
            "Error": self.Error,
        })
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.to_wire_value()).unwrap_or_default()
    }
}

/// Request to adjust the reverse connection pool size.
#[derive(Debug, Clone, PartialEq)]
pub struct ReverseScale {
    pub Type: String,
    pub Pool: i64,
    /// 本侧自己的计数器，对端仅用于匹配应答，不去重。
    pub Seq: i64,
}

impl Default for ReverseScale {
    fn default() -> Self {
        Self {
            Type: values::TYPE_SCALE.to_string(),
            Pool: 1,
            Seq: 0,
        }
    }
}

impl ReverseScale {
    pub fn from_obj(raw: &Value) -> Self {
        let mut s = Self::default();
        let Some(obj) = raw.as_object() else {
            return s;
        };
        if let Some(v) = obj.get("Type").and_then(Value::as_str) {
            s.Type = v.to_string();
        }
        if let Some(v) = obj.get("Pool").and_then(Value::as_i64) {
            s.Pool = v;
        }
        if let Some(v) = obj.get("Seq").and_then(Value::as_i64) {
            s.Seq = v;
        }
        s
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Type": self.Type,
            "Pool": self.Pool,
            "Seq": self.Seq,
        })
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.to_wire_value()).unwrap_or_default()
    }
}

/// Acknowledgment of a pool size change.
#[derive(Debug, Clone, PartialEq)]
pub struct ReverseScaleAck {
    pub Type: String,
    pub Seq: i64,
    pub Pool: i64,
    pub Error: String,
}

impl Default for ReverseScaleAck {
    fn default() -> Self {
        Self {
            Type: values::TYPE_SCALE.to_string(),
            Seq: 0,
            Pool: 1,
            Error: String::new(),
        }
    }
}

impl ReverseScaleAck {
    pub fn from_obj(raw: &Value) -> Self {
        let mut s = Self::default();
        let Some(obj) = raw.as_object() else {
            return s;
        };
        if let Some(v) = obj.get("Type").and_then(Value::as_str) {
            s.Type = v.to_string();
        }
        if let Some(v) = obj.get("Seq").and_then(Value::as_i64) {
            s.Seq = v;
        }
        if let Some(v) = obj.get("Pool").and_then(Value::as_i64) {
            s.Pool = v;
        }
        if let Some(v) = obj.get("Error").and_then(Value::as_str) {
            s.Error = v.to_string();
        }
        s
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Type": self.Type,
            "Seq": self.Seq,
            "Pool": self.Pool,
            "Error": self.Error,
        })
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.to_wire_value()).unwrap_or_default()
    }
}

/// Message exchanged over a reverse connection.
#[derive(Debug, Clone, PartialEq)]
pub enum ReverseFrame {
    Hello(ReverseHello),
    Ack(ReverseAck),
    Error(ReverseError),
    Scale(ReverseScale),
}

impl ReverseFrame {
    /// Parses a received object into a typed reverse frame.
    pub fn decode(raw: &Value) -> Result<Self, ReverseDecodeError> {
        let Some(obj) = raw.as_object() else {
            return Err(ReverseDecodeError::Silent("no reverse handshake frame".into()));
        };
        if obj.is_empty() {
            return Err(ReverseDecodeError::Silent("no reverse handshake frame".into()));
        }
        let frame_type = obj.get("Type").unwrap_or(&Value::Null);
        match frame_type.as_str() {
            Some(values::TYPE_HELLO) => Ok(ReverseFrame::Hello(ReverseHello::from_obj(raw))),
            Some(values::TYPE_ACK) => Ok(ReverseFrame::Ack(ReverseAck::from_obj(raw))),
            Some(values::TYPE_ERROR) => Ok(ReverseFrame::Error(ReverseError::from_obj(raw))),
            Some(values::TYPE_SCALE) => Ok(ReverseFrame::Scale(ReverseScale::from_obj(raw))),
            _ => Err(ReverseDecodeError::Rejected(format!(
                "invalid reverse handshake, unexpected Type {}",
                py_repr(frame_type)
            ))),
        }
    }

    /// Decodes a reply from the reverse endpoint.
    pub fn decode_reply(raw: &Value) -> Result<ReverseScaleAck, ReverseDecodeError> {
        let Some(obj) = raw.as_object() else {
            return Err(ReverseDecodeError::Silent("no reverse control reply".into()));
        };
        if obj.is_empty() {
            return Err(ReverseDecodeError::Silent("no reverse control reply".into()));
        }
        let frame_type = obj.get("Type").unwrap_or(&Value::Null);
        match frame_type.as_str() {
            Some(values::TYPE_SCALE) => Ok(ReverseScaleAck::from_obj(raw)),
            _ => Err(ReverseDecodeError::Rejected(format!(
                "unexpected reverse control reply Type {}",
                py_repr(frame_type)
            ))),
        }
    }

    pub fn to_wire_value(&self) -> Value {
        match self {
            ReverseFrame::Hello(f) => f.to_wire_value(),
            ReverseFrame::Ack(f) => f.to_wire_value(),
            ReverseFrame::Error(f) => f.to_wire_value(),
            ReverseFrame::Scale(f) => f.to_wire_value(),
        }
    }
}

/// Signs reverse connection messages.
#[derive(Debug, Clone)]
pub struct ReverseSigner {
    pub token: String,
    pub buildtoken: String,
}

impl ReverseSigner {
    pub fn new(token: impl Into<String>, buildtoken: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            buildtoken: buildtoken.into(),
        }
    }

    /// 签 hello：`hash_ms(buildtoken, token, "reverse-hello|<Nonce>|<Timestamp>")`。
    /// Timestamp 保持 wire 上的原始形态（Go 用 %d 写），否则字节匹配会被静默破坏。
    pub fn hello(&self, nonce: &str, timestamp: &str) -> String {
        super::signature::hash_ms(
            &self.buildtoken,
            &self.token,
            &format!("reverse-hello|{nonce}|{timestamp}"),
        )
    }

    /// 签 ack：`hash_ms(token, hello.Sign)`。
    pub fn ack(&self, hello_sign: &str) -> String {
        super::signature::hash_ms(&self.buildtoken, &self.token, hello_sign)
    }
}
