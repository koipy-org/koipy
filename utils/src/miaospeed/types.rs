#![allow(non_snake_case)]
//! Defines Miaospeed request and response formats.

use serde_json::{Map, Value, json};

use crate::config::model::{
    DEFAULT_PING_ADDRESS, DEFAULT_SPEEDFILE, DEFAULT_UPLOAD_SPEEDFILE, MiaoSpeedSlave, SlaveOption,
};

use super::signature::hash_ms;

fn wire_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key).and_then(Value::as_str).map(str::to_string)
}

fn wire_i64(obj: &Map<String, Value>, key: &str) -> Option<i64> {
    obj.get(key).and_then(|v| {
        let n = v.as_number()?;
        if n.is_i64() { n.as_i64() } else { None }
    })
}

fn wire_bool(obj: &Map<String, Value>, key: &str) -> Option<bool> {
    obj.get(key).and_then(Value::as_bool)
}

fn obj_of(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

// ---------------------------------------------------------------------------
// 枚举
// ---------------------------------------------------------------------------

/// Script format sent to the backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptType {
    Media,
    Ip,
}

impl ScriptType {
    pub fn as_str(&self) -> &'static str {
        match self {
            ScriptType::Media => "media",
            ScriptType::Ip => "ip",
        }
    }

    pub fn from_wire(raw: &str) -> Self {
        match raw {
            "ip" => ScriptType::Ip,
            _ => ScriptType::Media,
        }
    }
}

/// TLS mode for a backend request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SslType {
    None,
    Secure,
    SelfSigned,
}

impl SslType {
    pub fn as_i64(&self) -> i64 {
        match self {
            SslType::None => 0,
            SslType::Secure => 1,
            SslType::SelfSigned => 2,
        }
    }

    pub fn from_i64(raw: i64) -> Self {
        match raw {
            1 => SslType::Secure,
            2 => SslType::SelfSigned,
            _ => SslType::None,
        }
    }
}

/// Measurement type requested in a matrix entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlaveRequestMatrixType {
    SpeedAverage,
    SpeedMax,
    SpeedPerSecond,
    UspeedAverage,
    UspeedMax,
    UspeedPerSecond,
    UdpType,
    GeoipInbound,
    GeoipOutbound,
    TestScript,
    TestPingConn,
    TestPingRtt,
    TestPingMaxConn,
    TestPingMaxRtt,
    TestPingSdConn,
    TestPingSdRtt,
    TestHttpCode,
    TestPingTotalRtt,
    TestPingTotalConn,
    TestPingPacketLoss,
    TestHijackDetection,
    DebugSleep,
    Invalid,
}

impl SlaveRequestMatrixType {
    pub const ALL: &'static [SlaveRequestMatrixType] = &[
        SlaveRequestMatrixType::SpeedAverage,
        SlaveRequestMatrixType::SpeedMax,
        SlaveRequestMatrixType::SpeedPerSecond,
        SlaveRequestMatrixType::UspeedAverage,
        SlaveRequestMatrixType::UspeedMax,
        SlaveRequestMatrixType::UspeedPerSecond,
        SlaveRequestMatrixType::UdpType,
        SlaveRequestMatrixType::GeoipInbound,
        SlaveRequestMatrixType::GeoipOutbound,
        SlaveRequestMatrixType::TestScript,
        SlaveRequestMatrixType::TestPingConn,
        SlaveRequestMatrixType::TestPingRtt,
        SlaveRequestMatrixType::TestPingMaxConn,
        SlaveRequestMatrixType::TestPingMaxRtt,
        SlaveRequestMatrixType::TestPingSdConn,
        SlaveRequestMatrixType::TestPingSdRtt,
        SlaveRequestMatrixType::TestHttpCode,
        SlaveRequestMatrixType::TestPingTotalRtt,
        SlaveRequestMatrixType::TestPingTotalConn,
        SlaveRequestMatrixType::TestPingPacketLoss,
        SlaveRequestMatrixType::TestHijackDetection,
        SlaveRequestMatrixType::DebugSleep,
        SlaveRequestMatrixType::Invalid,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            SlaveRequestMatrixType::SpeedAverage => "SPEED_AVERAGE",
            SlaveRequestMatrixType::SpeedMax => "SPEED_MAX",
            SlaveRequestMatrixType::SpeedPerSecond => "SPEED_PER_SECOND",
            SlaveRequestMatrixType::UspeedAverage => "USPEED_AVERAGE",
            SlaveRequestMatrixType::UspeedMax => "USPEED_MAX",
            SlaveRequestMatrixType::UspeedPerSecond => "USPEED_PER_SECOND",
            SlaveRequestMatrixType::UdpType => "UDP_TYPE",
            SlaveRequestMatrixType::GeoipInbound => "GEOIP_INBOUND",
            SlaveRequestMatrixType::GeoipOutbound => "GEOIP_OUTBOUND",
            SlaveRequestMatrixType::TestScript => "TEST_SCRIPT",
            SlaveRequestMatrixType::TestPingConn => "TEST_PING_CONN",
            SlaveRequestMatrixType::TestPingRtt => "TEST_PING_RTT",
            SlaveRequestMatrixType::TestPingMaxConn => "TEST_PING_MAX_CONN",
            SlaveRequestMatrixType::TestPingMaxRtt => "TEST_PING_MAX_RTT",
            SlaveRequestMatrixType::TestPingSdConn => "TEST_PING_SD_CONN",
            SlaveRequestMatrixType::TestPingSdRtt => "TEST_PING_SD_RTT",
            SlaveRequestMatrixType::TestHttpCode => "TEST_HTTP_CODE",
            SlaveRequestMatrixType::TestPingTotalRtt => "TEST_PING_TOTAL_RTT",
            SlaveRequestMatrixType::TestPingTotalConn => "TEST_PING_TOTAL_CONN",
            SlaveRequestMatrixType::TestPingPacketLoss => "TEST_PING_PACKET_LOSS",
            SlaveRequestMatrixType::TestHijackDetection => "TEST_HIJACK_DETECTION",
            SlaveRequestMatrixType::DebugSleep => "DEBUG_SLEEP",
            SlaveRequestMatrixType::Invalid => "INVALID",
        }
    }

    /// Parses the measurement type from its wire name.
    pub fn from_wire(raw: &str) -> Self {
        SlaveRequestMatrixType::ALL
            .iter()
            .find(|t| t.as_str() == raw)
            .copied()
            .unwrap_or(SlaveRequestMatrixType::Invalid)
    }
}

/// Backend implementation identified by the protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VendorType {
    Local,
    Clash,
    Invalid,
    Empty,
}

impl VendorType {
    pub fn as_str(&self) -> &'static str {
        match self {
            VendorType::Local => "Local",
            VendorType::Clash => "Clash",
            VendorType::Invalid => "Invalid",
            VendorType::Empty => "",
        }
    }

    /// Parses the vendor from its wire name.
    pub fn from_wire(raw: &str) -> Self {
        match raw {
            "Local" => VendorType::Local,
            "Clash" => VendorType::Clash,
            "Invalid" => VendorType::Invalid,
            _ => VendorType::Invalid,
        }
    }
}

// ---------------------------------------------------------------------------
// 请求侧类型
// ---------------------------------------------------------------------------

/// Script definition for a backend test.
#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    pub ID: String,
    pub Type: String,
    pub Content: String,
    pub TimeoutMillis: i64,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            ID: String::new(),
            Type: ScriptType::Media.as_str().to_string(),
            Content: String::new(),
            TimeoutMillis: 0,
        }
    }
}

impl Script {
    pub fn from_obj(value: &Value) -> Self {
        let mut s = Self::default();
        let Some(obj) = obj_of(value) else {
            return s;
        };
        if let Some(raw) = obj.get("Type")
            && let Some(text) = raw.as_str()
        {
            s.Type = ScriptType::from_wire(text).as_str().to_string();
        }
        if let Some(v) = wire_str(obj, "ID") {
            s.ID = v;
        }
        if let Some(v) = wire_str(obj, "Content") {
            s.Content = v;
        }
        if let Some(v) = wire_i64(obj, "TimeoutMillis") {
            s.TimeoutMillis = v;
        }
        s
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "ID": self.ID,
            "Type": self.Type,
            "Content": self.Content,
            "TimeoutMillis": self.TimeoutMillis,
        })
    }
}

/// Fields affected by backend API version restrictions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VersionPatch {
    /// 未调用 `patch_version`：所有字段照常序列化。
    #[default]
    Unpatched,
    /// ApiVersion 0/1：删掉 ApiVersion 与全部 Upload 字段。
    V1,
    /// ApiVersion 2：只删 Upload 字段。
    V2,
}

/// Configuration sent with a measurement request.
#[derive(Debug, Clone, PartialEq)]
pub struct SlaveRequestConfigs {
    pub STUNURL: String,
    pub DownloadURL: String,
    pub DownloadDuration: i64,
    pub DownloadThreading: i64,
    pub PingAverageOver: i64,
    pub PingAddress: String,
    pub TaskRetry: i64,
    pub DNSServers: Vec<Value>,
    pub TaskTimeout: i64,
    pub Scripts: Vec<Script>,
    pub ApiVersion: i64,
    pub UploadURL: String,
    pub UploadDuration: i64,
    pub UploadThreading: i64,
    /// Tracks which fields to omit for the selected API version.
    pub patch: VersionPatch,
}

impl Default for SlaveRequestConfigs {
    fn default() -> Self {
        Self {
            STUNURL: "udp://stunserver2025.stunprotocol.org:3478".to_string(),
            DownloadURL: DEFAULT_SPEEDFILE.to_string(),
            DownloadDuration: 8,
            DownloadThreading: 4,
            PingAverageOver: 5,
            PingAddress: DEFAULT_PING_ADDRESS.to_string(),
            TaskRetry: 3,
            DNSServers: Vec::new(),
            TaskTimeout: 2500,
            Scripts: Vec::new(),
            ApiVersion: 1,
            UploadURL: DEFAULT_UPLOAD_SPEEDFILE.to_string(),
            UploadDuration: 8,
            UploadThreading: 4,
            patch: VersionPatch::Unpatched,
        }
    }
}

impl SlaveRequestConfigs {
    pub fn from_obj(value: &Value) -> Self {
        let mut c = Self::default();
        let Some(obj) = obj_of(value) else {
            return c;
        };
        if let Some(raw) = obj.get("Scripts")
            && let Some(list) = raw.as_array()
        {
            c.Scripts = list.iter().map(Script::from_obj).collect();
        }
        if let Some(v) = wire_str(obj, "STUNURL") {
            c.STUNURL = v;
        }
        if let Some(v) = wire_str(obj, "DownloadURL") {
            c.DownloadURL = v;
        }
        if let Some(v) = wire_i64(obj, "DownloadDuration") {
            c.DownloadDuration = v;
        }
        if let Some(v) = wire_i64(obj, "DownloadThreading") {
            c.DownloadThreading = v;
        }
        if let Some(v) = wire_i64(obj, "PingAverageOver") {
            c.PingAverageOver = v;
        }
        if let Some(v) = wire_str(obj, "PingAddress") {
            c.PingAddress = v;
        }
        if let Some(v) = wire_i64(obj, "TaskRetry") {
            c.TaskRetry = v;
        }
        if let Some(raw) = obj.get("DNSServers") {
            if let Some(list) = raw.as_array() {
                c.DNSServers = list.clone();
            }
        }
        if let Some(v) = wire_i64(obj, "TaskTimeout") {
            c.TaskTimeout = v;
        }
        if let Some(v) = wire_i64(obj, "ApiVersion") {
            c.ApiVersion = v;
        }
        if let Some(v) = wire_str(obj, "UploadURL") {
            c.UploadURL = v;
        }
        if let Some(v) = wire_i64(obj, "UploadDuration") {
            c.UploadDuration = v;
        }
        if let Some(v) = wire_i64(obj, "UploadThreading") {
            c.UploadThreading = v;
        }
        c
    }

    /// Builds request settings from backend options.
    pub fn from_option(option: &SlaveOption) -> Self {
        Self {
            STUNURL: option.stunURL.clone(),
            DownloadURL: option.downloadURL.clone(),
            DownloadDuration: option.downloadDuration,
            DownloadThreading: option.downloadThreading,
            PingAverageOver: option.pingAverageOver,
            PingAddress: option.pingAddress.clone(),
            TaskRetry: option.taskRetry,
            DNSServers: option.dnsServer.iter().map(|s| Value::String(s.clone())).collect(),
            TaskTimeout: option.taskTimeout,
            ApiVersion: option.apiVersion,
            UploadURL: option.uploadURL.clone(),
            UploadDuration: option.uploadDuration,
            UploadThreading: option.uploadThreading,
            ..Self::default()
        }
    }

    /// Applies Mihomo DNS settings to the request.
    pub fn apply_mihomo_dns_inject(
        &mut self,
        runtime_cfg: Option<&SlaveRuntimeOption>,
        dns_cfg: Option<&Value>,
        hosts_cfg: Option<&Value>,
    ) {
        let enabled = runtime_cfg.is_some_and(|r| r.enableDNSInject != Some(false));
        let injector = MihomoDnsInjector::new(dns_cfg, hosts_cfg);
        self.DNSServers = injector
            .apply(&self.DNSServers, enabled)
            .into_iter()
            .map(Value::String)
            .collect();
    }

    /// Merges runtime overrides into request settings.
    pub fn merge_runtime(
        &mut self,
        runtime_cfg: Option<&SlaveRuntimeOption>,
        dns_cfg: Option<&Value>,
        hosts_cfg: Option<&Value>,
    ) {
        let Some(runtime_cfg) = runtime_cfg else {
            return;
        };
        if let Some(threads) = runtime_cfg.speedThreads
            && threads != 0
        {
            self.DownloadThreading = threads;
        }
        if let Some(ping_url) = runtime_cfg.pingURL.as_deref()
            && !ping_url.is_empty()
        {
            self.PingAddress = ping_url.to_string();
        }
        if let Some(duration) = runtime_cfg.duration
            && duration != 0
        {
            self.DownloadDuration = duration;
        }
        if !runtime_cfg.speedFiles.is_empty() && self.DownloadURL == "DYNAMIC:ALL" {
            use rand::seq::SliceRandom;
            if let Some(picked) = runtime_cfg.speedFiles.choose(&mut rand::thread_rng()) {
                self.DownloadURL = picked.clone();
            }
        }
        if let Some(stun_url) = runtime_cfg.stunURL.as_deref()
            && !stun_url.is_empty()
        {
            self.STUNURL = stun_url.to_string();
        }
        self.apply_mihomo_dns_inject(Some(runtime_cfg), dns_cfg, hosts_cfg);
    }

    /// Adjusts the serialized fields for the selected API version.
    pub fn patch_version(&mut self) {
        self.patch = match self.ApiVersion {
            0 | 1 => VersionPatch::V1,
            2 => VersionPatch::V2,
            _ => VersionPatch::Unpatched,
        };
    }

    /// Validates field ranges and applies API version restrictions.
    pub fn check(&mut self) -> Result<(), crate::Error> {
        if self.DownloadDuration < 1 || self.DownloadDuration > 120 {
            return Err(crate::Error::Config(
                "DownloadDuration should be between 1 and 120".to_string(),
            ));
        }
        if self.DownloadThreading < 1 || self.DownloadThreading > 256 {
            return Err(crate::Error::Config(
                "DownloadThreading should be between 1 and 256".to_string(),
            ));
        }
        if self.UploadDuration < 1 || self.UploadDuration > 120 {
            return Err(crate::Error::Config(
                "UploadDuration should be between 1 and 120".to_string(),
            ));
        }
        if self.UploadThreading < 1 || self.UploadThreading > 64 {
            return Err(crate::Error::Config(
                "UploadThreading should be between 1 and 64".to_string(),
            ));
        }
        if self.PingAverageOver < 1 || self.PingAverageOver > 999 {
            return Err(crate::Error::Config(
                "PingAverageOver should be between 1 and 999".to_string(),
            ));
        }
        if self.TaskRetry < 0 || self.TaskRetry > 10 {
            return Err(crate::Error::Config("TaskRetry should be between 0 and 10".to_string()));
        }
        if self.TaskTimeout < 1000 || self.TaskTimeout > 300000 {
            return Err(crate::Error::Config(
                "TaskTimeout should be between 1000 and 300000".to_string(),
            ));
        }
        if self.DownloadURL == "DYNAMIC:ALL" && self.ApiVersion == 2 {
            return Err(crate::Error::Config(
                "Dynamic download URL is not supported in Miaospeed API v2(AirportR/miaospeed)".to_string(),
            ));
        }
        self.patch_version();
        Ok(())
    }

    pub fn to_wire_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("STUNURL".to_string(), Value::String(self.STUNURL.clone()));
        obj.insert("DownloadURL".to_string(), Value::String(self.DownloadURL.clone()));
        obj.insert("DownloadDuration".to_string(), json!(self.DownloadDuration));
        obj.insert("DownloadThreading".to_string(), json!(self.DownloadThreading));
        obj.insert("PingAverageOver".to_string(), json!(self.PingAverageOver));
        obj.insert("PingAddress".to_string(), Value::String(self.PingAddress.clone()));
        obj.insert("TaskRetry".to_string(), json!(self.TaskRetry));
        obj.insert("DNSServers".to_string(), Value::Array(self.DNSServers.clone()));
        obj.insert("TaskTimeout".to_string(), json!(self.TaskTimeout));
        obj.insert(
            "Scripts".to_string(),
            Value::Array(self.Scripts.iter().map(Script::to_wire_value).collect()),
        );
        if self.patch != VersionPatch::V1 {
            obj.insert("ApiVersion".to_string(), json!(self.ApiVersion));
        }
        if self.patch == VersionPatch::Unpatched {
            obj.insert("UploadURL".to_string(), Value::String(self.UploadURL.clone()));
            obj.insert("UploadDuration".to_string(), json!(self.UploadDuration));
            obj.insert("UploadThreading".to_string(), json!(self.UploadThreading));
        }
        Value::Object(obj)
    }
}

/// Per-task overrides for backend request settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlaveRuntimeOption {
    pub pingURL: Option<String>,
    pub speedFiles: Vec<String>,
    pub speedThreads: Option<i64>,
    pub stunURL: Option<String>,
    pub duration: Option<i64>,
    pub enableDNSInject: Option<bool>,
}

/// Basic metadata for a backend request.
#[derive(Debug, Clone, PartialEq)]
pub struct SlaveRequestBasics {
    pub ID: String,
    pub Slave: String,
    pub SlaveName: String,
    pub Invoker: String,
    pub Version: String,
}

impl SlaveRequestBasics {
    /// Creates sample request metadata.
    pub fn example_default() -> Self {
        Self {
            ID: "114514".to_string(),
            Slave: "114514miaospeed".to_string(),
            SlaveName: "slave1".to_string(),
            Invoker: "114514".to_string(),
            Version: "1.0".to_string(),
        }
    }

    pub fn from_obj(value: &Value) -> Self {
        let mut b = Self {
            ID: String::new(),
            Slave: String::new(),
            SlaveName: String::new(),
            Invoker: String::new(),
            Version: String::new(),
        };
        if let Some(obj) = obj_of(value) {
            if let Some(v) = wire_str(obj, "ID") {
                b.ID = v;
            }
            if let Some(v) = wire_str(obj, "Slave") {
                b.Slave = v;
            }
            if let Some(v) = wire_str(obj, "SlaveName") {
                b.SlaveName = v;
            }
            if let Some(v) = wire_str(obj, "Invoker") {
                b.Invoker = v;
            }
            if let Some(v) = wire_str(obj, "Version") {
                b.Version = v;
            }
        }
        b
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "ID": self.ID,
            "Slave": self.Slave,
            "SlaveName": self.SlaveName,
            "Invoker": self.Invoker,
            "Version": self.Version,
        })
    }
}

/// One test in the backend measurement matrix.
#[derive(Debug, Clone, PartialEq)]
pub struct SlaveRequestMatrixEntry {
    pub Type: SlaveRequestMatrixType,
    /// 配合 Script.ID 使用，设置为一致即可。
    pub Params: String,
}

impl Default for SlaveRequestMatrixEntry {
    fn default() -> Self {
        Self {
            Type: SlaveRequestMatrixType::Invalid,
            Params: String::new(),
        }
    }
}

impl SlaveRequestMatrixEntry {
    pub fn from_obj(value: &Value) -> Self {
        let mut e = Self::default();
        let Some(obj) = obj_of(value) else {
            return e;
        };
        if let Some(raw) = obj.get("Type")
            && let Some(text) = raw.as_str()
        {
            e.Type = SlaveRequestMatrixType::from_wire(text);
        }
        if let Some(v) = wire_str(obj, "Params") {
            e.Params = v;
        }
        e
    }

    /// Creates a ping measurement entry.
    pub fn ping() -> Self {
        Self {
            Type: SlaveRequestMatrixType::TestPingRtt,
            Params: String::new(),
        }
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Type": self.Type.as_str(),
            "Params": self.Params,
        })
    }
}

/// Options for running the requested measurements.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SlaveRequestOptions {
    pub Filter: String,
    pub Matrices: Vec<SlaveRequestMatrixEntry>,
}

impl SlaveRequestOptions {
    pub fn from_obj(value: &Value) -> Self {
        let mut o = Self::default();
        let Some(obj) = obj_of(value) else {
            return o;
        };
        if let Some(raw) = obj.get("Matrices")
            && let Some(list) = raw.as_array()
        {
            o.Matrices = list.iter().map(SlaveRequestMatrixEntry::from_obj).collect();
        }
        if let Some(v) = wire_str(obj, "Filter") {
            o.Filter = v;
        }
        o
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Filter": self.Filter,
            "Matrices": self.Matrices.iter().map(|m| m.to_wire_value()).collect::<Vec<_>>(),
        })
    }
}

/// Node entry sent to the backend.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SlaveRequestNode {
    pub Name: String,
    pub Payload: String,
}

impl SlaveRequestNode {
    pub fn from_obj(value: &Value) -> Self {
        let mut n = Self::default();
        if let Some(obj) = obj_of(value) {
            if let Some(v) = wire_str(obj, "Name") {
                n.Name = v;
            }
            if let Some(v) = wire_str(obj, "Payload") {
                n.Payload = v;
            }
        }
        n
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Name": self.Name,
            "Payload": self.Payload,
        })
    }
}

/// Earliest API version supporting extra request fields.
pub const EXTRA_MIN_API_VERSION: i64 = 4;

/// Sorts nested object keys for deterministic request signing.
pub fn canonical_extra(extra: &Value) -> Value {
    match extra {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                if let Some(value) = map.get(key) {
                    sorted.insert(key.clone(), canonical_extra(value));
                }
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_extra).collect()),
        other => other.clone(),
    }
}

/// Checks whether the extra request data is empty.
fn extra_is_empty(extra: &Value) -> bool {
    match extra {
        Value::Null => true,
        Value::Bool(v) => !v,
        Value::Number(n) => n.as_f64().is_some_and(|f| f == 0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
    }
}

/// Complete measurement request for a backend.
#[derive(Debug, Clone, PartialEq)]
pub struct SlaveRequest {
    pub Basics: SlaveRequestBasics,
    pub Options: SlaveRequestOptions,
    pub Configs: SlaveRequestConfigs,
    pub Vendor: VendorType,
    pub Nodes: Vec<SlaveRequestNode>,
    /// Additional fields for backends that support them.
    pub Extra: Value,
    pub RandomSequence: String,
    pub Challenge: String,
}

impl Default for SlaveRequest {
    fn default() -> Self {
        Self {
            Basics: SlaveRequestBasics::example_default(),
            Options: SlaveRequestOptions::default(),
            Configs: SlaveRequestConfigs::default(),
            Vendor: VendorType::Clash,
            Nodes: Vec::new(),
            Extra: Value::Object(Map::new()),
            RandomSequence: String::new(),
            Challenge: String::new(),
        }
    }
}

impl SlaveRequest {
    /// Applies extra fields to the request when supported.
    pub fn apply_extra(&mut self, extra: Option<&Value>) {
        let Some(extra) = extra.filter(|v| !extra_is_empty(v)) else {
            self.Extra = Value::Object(Map::new());
            return;
        };
        let version = self.Configs.ApiVersion;
        if version < 3 {
            // 旧后端只认旧签名布局，不能带 Extra。
            self.Extra = Value::Object(Map::new());
            return;
        }
        self.Extra = canonical_extra(extra);
        self.Configs.ApiVersion = version.max(EXTRA_MIN_API_VERSION);
    }

    pub fn from_obj(value: &Value) -> Self {
        let mut r = Self::default();
        let Some(obj) = obj_of(value) else {
            return r;
        };
        if let Some(raw) = obj.get("Vendor") {
            // 字符串走枚举（未知 → Invalid）；非字符串类型不兼容，保持默认。
            if let Some(text) = raw.as_str() {
                r.Vendor = VendorType::from_wire(text);
            }
        }
        if let Some(raw) = obj.get("Nodes")
            && let Some(list) = raw.as_array()
        {
            r.Nodes = list.iter().map(SlaveRequestNode::from_obj).collect();
        }
        if let Some(raw) = obj.get("Basics")
            && raw.is_object()
        {
            r.Basics = SlaveRequestBasics::from_obj(raw);
        }
        if let Some(raw) = obj.get("Options")
            && raw.is_object()
        {
            r.Options = SlaveRequestOptions::from_obj(raw);
        }
        if let Some(raw) = obj.get("Configs")
            && raw.is_object()
        {
            r.Configs = SlaveRequestConfigs::from_obj(raw);
        }
        if let Some(raw) = obj.get("Extra") {
            r.Extra = raw.clone();
        }
        if let Some(v) = wire_str(obj, "RandomSequence") {
            r.RandomSequence = v;
        }
        if let Some(v) = wire_str(obj, "Challenge") {
            r.Challenge = v;
        }
        r
    }

    /// Builds the request's wire representation.
    pub fn to_wire_value(&self) -> Value {
        self.wire_value(true)
    }

    /// Omits extra fields when the backend API version does not support them.
    pub fn payload_wire_value(&self) -> Value {
        self.wire_value(self.Configs.ApiVersion >= EXTRA_MIN_API_VERSION)
    }

    fn wire_value(&self, include_extra: bool) -> Value {
        let mut obj = Map::new();
        obj.insert("Basics".to_string(), self.Basics.to_wire_value());
        obj.insert("Options".to_string(), self.Options.to_wire_value());
        obj.insert("Configs".to_string(), self.Configs.to_wire_value());
        obj.insert("Vendor".to_string(), Value::String(self.Vendor.as_str().to_string()));
        obj.insert(
            "Nodes".to_string(),
            Value::Array(self.Nodes.iter().map(|n| n.to_wire_value()).collect()),
        );
        if include_extra {
            obj.insert("Extra".to_string(), self.Extra.clone());
        }
        obj.insert("RandomSequence".to_string(), Value::String(self.RandomSequence.clone()));
        obj.insert("Challenge".to_string(), Value::String(self.Challenge.clone()));
        Value::Object(obj)
    }

    /// Encodes the request as JSON.
    pub fn to_json(&self) -> String {
        let s = serde_json::to_string(&self.payload_wire_value()).unwrap_or_default();
        s.replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
    }

    /// Returns a signed request.
    pub fn signed(&self, token: &str, build_token: &str) -> Self {
        let mut signed = self.clone();
        signed.RandomSequence = "random".to_string();
        let mut challenge_source = signed.clone();
        challenge_source.Challenge = String::new();
        challenge_source.Vendor = VendorType::Empty;
        signed.Challenge = hash_ms(build_token, token, &challenge_source.to_json());
        signed
    }
}

// ---------------------------------------------------------------------------
// 响应侧类型
// ---------------------------------------------------------------------------

/// Proxy details reported by the backend.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProxyInfo {
    pub Name: Option<String>,
    pub Address: Option<String>,
    pub Type: Option<String>,
}

impl ProxyInfo {
    pub fn from_obj(value: &Value) -> Self {
        let mut p = Self::default();
        if let Some(obj) = obj_of(value) {
            p.Name = wire_str(obj, "Name");
            p.Address = wire_str(obj, "Address");
            p.Type = wire_str(obj, "Type");
        }
        p
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Name": self.Name,
            "Address": self.Address,
            "Type": self.Type,
        })
    }
}

/// Measurement data returned for a matrix entry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MatrixResponse {
    pub Type: Option<SlaveRequestMatrixType>,
    pub Payload: Option<String>,
}

impl MatrixResponse {
    pub fn from_obj(value: &Value) -> Self {
        let mut m = Self::default();
        let Some(obj) = obj_of(value) else {
            return m;
        };
        if let Some(raw) = obj.get("Type")
            && let Some(text) = raw.as_str()
        {
            m.Type = Some(SlaveRequestMatrixType::from_wire(text));
        }
        m.Payload = wire_str(obj, "Payload");
        m
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Type": self.Type.map(|t| t.as_str()),
            "Payload": self.Payload,
        })
    }
}

/// Node slot in the backend result table.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SlaveEntrySlot {
    pub Grouping: String,
    pub ProxyInfo: ProxyInfo,
    pub InvokeDuration: i64,
    pub Matrices: Vec<MatrixResponse>,
}

impl SlaveEntrySlot {
    pub fn from_obj(value: &Value) -> Self {
        let mut s = Self::default();
        let Some(obj) = obj_of(value) else {
            return s;
        };
        if let Some(raw) = obj.get("Matrices")
            && let Some(list) = raw.as_array()
        {
            s.Matrices = list.iter().map(MatrixResponse::from_obj).collect();
        }
        if let Some(v) = wire_str(obj, "Grouping") {
            s.Grouping = v;
        }
        if let Some(raw) = obj.get("ProxyInfo")
            && raw.is_object()
        {
            s.ProxyInfo = ProxyInfo::from_obj(raw);
        }
        if let Some(v) = wire_i64(obj, "InvokeDuration") {
            s.InvokeDuration = v;
        }
        s
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Grouping": self.Grouping,
            "ProxyInfo": self.ProxyInfo.to_wire_value(),
            "InvokeDuration": self.InvokeDuration,
            "Matrices": self.Matrices.iter().map(|m| m.to_wire_value()).collect::<Vec<_>>(),
        })
    }
}

/// Task information returned by a backend.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SlaveTask {
    pub Request: SlaveRequest,
    pub Results: Vec<SlaveEntrySlot>,
}

impl SlaveTask {
    pub fn from_obj(value: &Value) -> Self {
        let mut t = Self::default();
        let Some(obj) = obj_of(value) else {
            return t;
        };
        if let Some(raw) = obj.get("Results")
            && let Some(list) = raw.as_array()
        {
            t.Results = list.iter().map(SlaveEntrySlot::from_obj).collect();
        }
        if let Some(raw) = obj.get("Request")
            && raw.is_object()
        {
            t.Request = SlaveRequest::from_obj(raw);
        }
        t
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Request": self.Request.to_wire_value(),
            "Results": self.Results.iter().map(|r| r.to_wire_value()).collect::<Vec<_>>(),
        })
    }
}

/// Progress update for a running task.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SlaveProgress {
    pub Index: i64,
    pub Record: SlaveEntrySlot,
    pub Queuing: i64,
}

impl SlaveProgress {
    pub fn from_obj(value: &Value) -> Self {
        let mut p = Self::default();
        let Some(obj) = obj_of(value) else {
            return p;
        };
        if let Some(v) = wire_i64(obj, "Index") {
            p.Index = v;
        }
        if let Some(raw) = obj.get("Record")
            && raw.is_object()
        {
            p.Record = SlaveEntrySlot::from_obj(raw);
        }
        if let Some(v) = wire_i64(obj, "Queuing") {
            p.Queuing = v;
        }
        p
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Index": self.Index,
            "Record": self.Record.to_wire_value(),
            "Queuing": self.Queuing,
        })
    }
}

/// Response from a Miaospeed backend.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SlaveResponse {
    pub ID: String,
    pub MiaoSpeedVersion: String,
    pub Error: String,
    pub Result: SlaveTask,
    pub Progress: SlaveProgress,
}

impl SlaveResponse {
    pub fn from_obj(value: &Value) -> Self {
        let mut r = Self::default();
        let Some(obj) = obj_of(value) else {
            return r;
        };
        if let Some(v) = wire_str(obj, "ID") {
            r.ID = v;
        }
        if let Some(v) = wire_str(obj, "MiaoSpeedVersion") {
            r.MiaoSpeedVersion = v;
        }
        if let Some(v) = wire_str(obj, "Error") {
            r.Error = v;
        }
        if let Some(raw) = obj.get("Result")
            && raw.is_object()
        {
            r.Result = SlaveTask::from_obj(raw);
        }
        if let Some(raw) = obj.get("Progress")
            && raw.is_object()
        {
            r.Progress = SlaveProgress::from_obj(raw);
        }
        r
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "ID": self.ID,
            "MiaoSpeedVersion": self.MiaoSpeedVersion,
            "Error": self.Error,
            "Result": self.Result.to_wire_value(),
            "Progress": self.Progress.to_wire_value(),
        })
    }
}

/// Backend configuration carried in a Miaospeed link.
#[derive(Debug, Clone, PartialEq)]
pub struct MiaoSpeedSchemeData {
    pub Token: String,
    pub Binder: String,
    pub WhiteList: Vec<Value>,
    pub AllowIPs: Vec<Value>,
    pub SpeedLimit: i64,
    pub TaskLimit: i64,
    pub PauseSecond: i64,
    pub ConnTaskTreading: i64,
    pub MiaoKoSignedTLS: bool,
    pub NoSpeedFlag: bool,
    pub EnableUploadSpeedFlag: bool,
    pub EnableIPv6: bool,
    pub MaxmindDB: String,
    pub Path: String,
}

impl Default for MiaoSpeedSchemeData {
    fn default() -> Self {
        Self {
            Token: String::new(),
            Binder: String::new(),
            WhiteList: Vec::new(),
            AllowIPs: Vec::new(),
            SpeedLimit: 0,
            TaskLimit: 1000,
            PauseSecond: 0,
            ConnTaskTreading: 64,
            MiaoKoSignedTLS: true,
            NoSpeedFlag: false,
            EnableUploadSpeedFlag: false,
            EnableIPv6: true,
            MaxmindDB: String::new(),
            Path: String::new(),
        }
    }
}

impl MiaoSpeedSchemeData {
    pub fn from_obj(value: &Value) -> Self {
        let mut d = Self::default();
        let Some(obj) = obj_of(value) else {
            return d;
        };
        if let Some(v) = wire_str(obj, "Token") {
            d.Token = v;
        }
        if let Some(v) = wire_str(obj, "Binder") {
            d.Binder = v;
        }
        if let Some(raw) = obj.get("WhiteList")
            && let Some(list) = raw.as_array()
        {
            d.WhiteList = list.clone();
        }
        if let Some(raw) = obj.get("AllowIPs")
            && let Some(list) = raw.as_array()
        {
            d.AllowIPs = list.clone();
        }
        if let Some(v) = wire_i64(obj, "SpeedLimit") {
            d.SpeedLimit = v;
        }
        if let Some(v) = wire_i64(obj, "TaskLimit") {
            d.TaskLimit = v;
        }
        if let Some(v) = wire_i64(obj, "PauseSecond") {
            d.PauseSecond = v;
        }
        if let Some(v) = wire_i64(obj, "ConnTaskTreading") {
            d.ConnTaskTreading = v;
        }
        if let Some(v) = wire_bool(obj, "MiaoKoSignedTLS") {
            d.MiaoKoSignedTLS = v;
        }
        if let Some(v) = wire_bool(obj, "NoSpeedFlag") {
            d.NoSpeedFlag = v;
        }
        if let Some(v) = wire_bool(obj, "EnableUploadSpeedFlag") {
            d.EnableUploadSpeedFlag = v;
        }
        if let Some(v) = wire_bool(obj, "EnableIPv6") {
            d.EnableIPv6 = v;
        }
        if let Some(v) = wire_str(obj, "MaxmindDB") {
            d.MaxmindDB = v;
        }
        if let Some(v) = wire_str(obj, "Path") {
            d.Path = v;
        }
        d
    }

    pub fn to_wire_value(&self) -> Value {
        json!({
            "Token": self.Token,
            "Binder": self.Binder,
            "WhiteList": self.WhiteList,
            "AllowIPs": self.AllowIPs,
            "SpeedLimit": self.SpeedLimit,
            "TaskLimit": self.TaskLimit,
            "PauseSecond": self.PauseSecond,
            "ConnTaskTreading": self.ConnTaskTreading,
            "MiaoKoSignedTLS": self.MiaoKoSignedTLS,
            "NoSpeedFlag": self.NoSpeedFlag,
            "EnableUploadSpeedFlag": self.EnableUploadSpeedFlag,
            "EnableIPv6": self.EnableIPv6,
            "MaxmindDB": self.MaxmindDB,
            "Path": self.Path,
        })
    }
}

/// Applies Mihomo DNS settings to backend requests.
#[derive(Debug, Clone)]
pub struct MihomoDnsInjector {
    dns_config: Option<Value>,
    hosts_config: Option<Value>,
}

impl MihomoDnsInjector {
    pub const SERVER_PREFIX: &'static str = "mihomo://";
    pub const TOKEN_MAX_LENGTH: usize = 16 * 1024;

    pub fn new(dns_config: Option<&Value>, hosts_config: Option<&Value>) -> Self {
        Self {
            dns_config: dns_config.cloned(),
            hosts_config: hosts_config.cloned(),
        }
    }

    fn is_non_empty_mapping(value: Option<&Value>) -> bool {
        value.is_some_and(|v| v.as_object().is_some_and(|o| !o.is_empty()))
    }

    /// Applies the configured DNS options.
    pub fn apply(&self, servers: &[Value], enabled: bool) -> Vec<String> {
        let normalized = Self::normalize_servers(servers);
        if !enabled || !Self::is_non_empty_mapping(self.dns_config.as_ref()) {
            return self.prepend_once(normalized, "");
        }
        match self.encode_token() {
            Ok(token) => self.prepend_once(normalized, &token),
            Err(_) => {
                // Keep the deduplicated DNS servers when token encoding fails.
                self.prepend_once(normalized, "")
            }
        }
    }

    /// Encodes a DNS configuration token.
    pub fn encode_token(&self) -> Result<String, crate::Error> {
        use base64::Engine as _;
        if !Self::is_non_empty_mapping(self.dns_config.as_ref()) {
            return Err(crate::Error::Config(
                "mihomo dns config must be a non-empty dict when runtime.enableDNSInject=true".to_string(),
            ));
        }
        let mut payload = Map::new();
        payload.insert("dns".to_string(), self.dns_config.clone().unwrap_or_default());
        if Self::is_non_empty_mapping(self.hosts_config.as_ref()) {
            payload.insert("hosts".to_string(), self.hosts_config.clone().unwrap_or_default());
        }
        let yaml_text = serde_yaml::to_string(&Value::Object(payload))
            .map_err(|e| crate::Error::Config(format!("mihomo dns yaml dump failed: {e}")))?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(yaml_text.as_bytes());
        let token = format!("{}{}", Self::SERVER_PREFIX, encoded);
        if token.len() > Self::TOKEN_MAX_LENGTH {
            return Err(crate::Error::Config(format!(
                "mihomo dns token is too large ({} bytes), max={} bytes",
                token.len(),
                Self::TOKEN_MAX_LENGTH
            )));
        }
        Ok(token)
    }

    /// Checks whether a value is a DNS configuration token.
    pub fn is_token(server: &Value) -> bool {
        server
            .as_str()
            .is_some_and(|s| s.trim().to_lowercase().starts_with(Self::SERVER_PREFIX))
    }

    fn normalize_servers(servers: &[Value]) -> Vec<String> {
        servers
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    }

    fn prepend_once(&self, servers: Vec<String>, preferred_server: &str) -> Vec<String> {
        let preferred_server = preferred_server.trim();
        let mut result: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        if !preferred_server.is_empty() {
            result.push(preferred_server.to_string());
            seen.insert(preferred_server.to_string());
        }
        for server in servers {
            if seen.contains(&server) {
                continue;
            }
            seen.insert(server.clone());
            result.push(server);
        }
        result
    }
}

/// Resolves backend settings for a measurement request.
pub fn build_request_configs(
    slave: &MiaoSpeedSlave,
    runtime: Option<&SlaveRuntimeOption>,
    dns_cfg: Option<&Value>,
    hosts_cfg: Option<&Value>,
) -> Result<SlaveRequestConfigs, crate::Error> {
    let mut configs = SlaveRequestConfigs::from_option(&slave.option);
    configs.merge_runtime(runtime, dns_cfg, hosts_cfg);
    configs.check()?;
    Ok(configs)
}
