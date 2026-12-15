//! Defines configuration sections and their validation and export rules.

use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};

/// 生成配置结构体：字段 + `Default` 一次写完，避免同样的字段清单写两遍。
macro_rules! cfg_struct {
    (
        $(#[$meta:meta])*
        pub struct $name:ident {
            $(
                $(#[$fmeta:meta])*
                $field:ident : $ty:ty = $default:expr
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Serialize, Deserialize)]
        #[serde(default)]
        #[allow(non_snake_case)]
        pub struct $name {
            $(
                $(#[$fmeta])*
                pub $field: $ty,
            )*
        }

        impl Default for $name {
            fn default() -> Self {
                Self {
                    $( $field: $default, )*
                }
            }
        }
    };
}

pub const DEFAULT_SPEEDFILE: &str =
    "https://dl.google.com/dl/android/studio/install/3.4.1.0/android-studio-ide-183.5522156-windows.exe";
pub const DEFAULT_UPLOAD_SPEEDFILE: &str = "https://speed.cloudflare.com/__up";
pub const DEFAULT_PING_ADDRESS: &str = "https://cp.cloudflare.com/generate_204";
pub const DEFAULT_FONT_PATH: &str = "./resources/alibaba-Regular.otf";
pub const DEFAULT_GEOIP_PATH: &str = "resources/scripts/geo/geoip.js";

cfg_struct! {
    pub struct CoreCfg {
        vendor: Option<String> = None,
        path: Option<String> = None,
    }
}

cfg_struct! {
    pub struct ClashCfg {
        vendor: Option<String> = Some("clash".to_string()),
        path: Option<String> = None,
        branch: Option<String> = Some("origin".to_string()),
    }
}

cfg_struct! {
    pub struct MihomoCfg {
        vendor: Option<String> = Some("clash".to_string()),
        path: Option<String> = None,
        branch: Option<String> = Some("meta".to_string()),
    }
}

cfg_struct! {
    pub struct FullTCoreCfg {
        vendor: Option<String> = Some("fulltcore".to_string()),
        path: Option<String> = None,
        buildtoken: Option<String> = Some(
            "c7004ded9db897e538405c67e50e0ef0c3dbad717e67a92d02f6ebcfd1022a5ad1d2c4419541f538ff623051759ec000d2f426e03f9709a6608570c5b9141a6b".to_string()
        ),
    }
}

cfg_struct! {
    pub struct SubConverterTemplateCfg {
        backend: String = String::new(),
    }
}

cfg_struct! {
    pub struct SubConverterCfg {
        enable: bool = false,
        mode: String = "builtin".to_string(),
        template: SubConverterTemplateCfg = SubConverterTemplateCfg::default(),
        /// Default settings serialized as an empty mapping when unset.
        defaults: Value = Value::Mapping(Mapping::new()),
    }
}

impl SubConverterCfg {
    /// Checks whether the built-in converter is selected.
    pub fn islocal(&self) -> bool {
        self.mode.to_lowercase() == "builtin"
    }
}

cfg_struct! {
    pub struct AgeCfg {
        enable: bool = false,
        secretKey: String = String::new(),
        publicKey: String = String::new(),
        publicKeyHeader: String = "X-Age-Public-Key".to_string(),
    }
}

impl AgeCfg {
    /// Trims surrounding whitespace from the age secret key.
    pub fn effective_secret_key(&self) -> String {
        self.secretKey.trim().to_string()
    }
}

cfg_struct! {
    pub struct SubscriptionCfg {
        age: AgeCfg = AgeCfg::default(),
    }
}

cfg_struct! {
    pub struct Command {
        name: String = String::new(),
        title: String = String::new(),
        pin: bool = false,
        rule: Option<String> = None,
        text: String = String::new(),
        enable: bool = true,
        attachToInvite: bool = true,
    }
}

cfg_struct! {
    pub struct BotCfg {
        api_id: Option<i64> = None,
        api_hash: Option<String> = None,
        bot_token: Option<String> = None,
        proxy: Option<String> = None,
        cacheTime: i64 = 60,
        echoLimit: f64 = 0.8,
        ipv6: bool = false,
        antiGroup: bool = false,
        strictMode: bool = false,
        bypassMode: bool = false,
        autoResetCommands: bool = false,
        parseMode: Option<String> = None,
        inviteGroup: Vec<Value> = Vec::new(),
        inviteBlacklistURL: Option<Vec<Value>> = None,
        inviteBlacklistDomain: Option<Vec<Value>> = None,
        commands: Vec<Command> = Vec::new(),
    }
}

cfg_struct! {
    pub struct RuntimeCfg {
        pingURL: Option<String> = Some("https://www.gstatic.com/generate_204".to_string()),
        speedFiles: Option<Vec<String>> = Some(vec![DEFAULT_SPEEDFILE.to_string()]),
        speedNodes: Option<i64> = Some(300),
        speedThreads: Option<i64> = Some(4),
        ipstack: Option<bool> = Some(true),
        duration: Option<i64> = Some(10),
        entrance: Option<bool> = Some(true),
        includeFilter: Option<String> = Some(String::new()),
        excludeFilter: Option<String> = Some(String::new()),
        sort: Option<String> = Some(SORT_ORIGIN.to_string()),
        output: Option<String> = None,
        realtime: Option<bool> = None,
        disableSubCvt: Option<bool> = Some(false),
        protectContent: Option<bool> = Some(false),
        enableDNSInject: Option<bool> = Some(false),
    }
}

impl RuntimeCfg {
    /// Formats runtime settings while masking the requested fields.
    pub fn to_display(&self, masked: &[&str]) -> String {
        let mut lines = Vec::new();
        let mut add = |name: &str, value: Option<String>| {
            if let Some(value) = value {
                let text = if masked.contains(&name) {
                    "***".to_string()
                } else {
                    value
                };
                lines.push(format!("\r{name}={text}"));
            }
        };
        add("pingURL", self.pingURL.clone());
        add("speedFiles", self.speedFiles.as_ref().map(|v| py_str_list(v)));
        add("speedNodes", self.speedNodes.map(|v| v.to_string()));
        add("speedThreads", self.speedThreads.map(|v| v.to_string()));
        add("ipstack", self.ipstack.map(py_bool));
        add("duration", self.duration.map(|v| v.to_string()));
        add("entrance", self.entrance.map(py_bool));
        add("includeFilter", self.includeFilter.clone());
        add("excludeFilter", self.excludeFilter.clone());
        add("sort", self.sort.clone());
        add("output", self.output.clone());
        add("realtime", self.realtime.map(py_bool));
        add("disableSubCvt", self.disableSubCvt.map(py_bool));
        add("protectContent", self.protectContent.map(py_bool));
        add("enableDNSInject", self.enableDNSInject.map(py_bool));
        format!("RuntimeCFG({})", lines.join("\n"))
    }

    /// Creates an empty set of runtime overrides for a rule.
    pub fn null() -> Self {
        Self {
            pingURL: None,
            speedFiles: None,
            speedNodes: None,
            speedThreads: None,
            ipstack: None,
            duration: None,
            entrance: None,
            includeFilter: None,
            excludeFilter: None,
            sort: None,
            output: None,
            realtime: None,
            disableSubCvt: None,
            protectContent: None,
            enableDNSInject: None,
        }
    }
}

pub const SORT_ORIGIN: &str = "订阅原序";
pub const SORT_HTTP: &str = "HTTP升序";
pub const SORT_HTTP_R: &str = "HTTP降序";
pub const SORT_AVERAGE_SPEED: &str = "平均速度升序";
pub const SORT_AVERAGE_SPEED_R: &str = "平均速度降序";
pub const SORT_MAX_SPEED: &str = "最大速度升序";
pub const SORT_MAX_SPEED_R: &str = "最大速度降序";
pub const SORT_RTT: &str = "RTT升序";
pub const SORT_RTT_R: &str = "RTT降序";

/// Resolves a sort order alias.
pub fn sort_alias(raw: &str) -> Option<&'static str> {
    Some(match raw {
        "订阅原序" => SORT_ORIGIN,
        "HTTP升序" => SORT_HTTP,
        "HTTP降序" => SORT_HTTP_R,
        "平均速度升序" => SORT_AVERAGE_SPEED,
        "平均速度降序" => SORT_AVERAGE_SPEED_R,
        "最大速度升序" => SORT_MAX_SPEED,
        "最大速度降序" => SORT_MAX_SPEED_R,
        "RTT升序" => SORT_RTT,
        "RTT降序" => SORT_RTT_R,
        "origin" | "o" => SORT_ORIGIN,
        "rh" | "rhttp" => SORT_HTTP_R,
        "h" | "http" => SORT_HTTP,
        "as" | "aspeed" => SORT_AVERAGE_SPEED,
        "ras" | "arspeed" | "raspeed" => SORT_AVERAGE_SPEED_R,
        "ms" | "mspeed" => SORT_MAX_SPEED,
        "rms" | "rmspeed" | "mrspeed" => SORT_MAX_SPEED_R,
        "rtt" => SORT_RTT,
        "rrtt" => SORT_RTT_R,
        _ => return None,
    })
}

pub const SPEED_FORMAT_BYTE_BINARY: &str = "byte/binary";
pub const SPEED_FORMAT_BYTE_DECIMAL: &str = "byte/decimal";
pub const SPEED_FORMAT_BIT_BINARY: &str = "bit/binary";
pub const SPEED_FORMAT_BIT_DECIMAL: &str = "bit/decimal";

/// Parses the speed display format.
pub fn speed_format_from_str(raw: &str) -> &'static str {
    match raw {
        SPEED_FORMAT_BYTE_BINARY => SPEED_FORMAT_BYTE_BINARY,
        SPEED_FORMAT_BIT_BINARY => SPEED_FORMAT_BIT_BINARY,
        SPEED_FORMAT_BIT_DECIMAL => SPEED_FORMAT_BIT_DECIMAL,
        _ => SPEED_FORMAT_BYTE_DECIMAL,
    }
}

/// Deserializes a color label.
fn de_color_label<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match Value::deserialize(deserializer)? {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::Bool(true) => 1.0,
        Value::Bool(false) => 0.0,
        _ => 0.0,
    })
}

/// Deserializes the opacity of a color.
fn de_color_alpha<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match Value::deserialize(deserializer)? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(255),
        Value::Bool(true) => 1,
        Value::Bool(false) => 0,
        _ => 255,
    })
}

cfg_struct! {
    pub struct Color {
        #[serde(deserialize_with = "de_color_label")]
        label: f64 = 0.0,
        name: String = String::new(),
        value: String = "#ffffff".to_string(),
        #[serde(deserialize_with = "de_color_alpha")]
        alpha: i64 = 255,
        end_color: String = "#ffffff".to_string(),
    }
}

cfg_struct! {
    pub struct BackGroundColor {
        script: Color = Color::default(),
        inbound: Color = Color::default(),
        outbound: Color = Color::default(),
        speed: Color = Color::default(),
        speedTitle: Color = Color { value: "#EAEAEA".to_string(), ..Color::default() },
        scriptTitle: Color = Color { value: "#EAEAEA".to_string(), ..Color::default() },
        topoTitle: Color = Color { value: "#EAEAEA".to_string(), ..Color::default() },
    }
}

cfg_struct! {
    pub struct ColorCfg {
        speed: Vec<Color> = Vec::new(),
        delay: Vec<Color> = Vec::new(),
        outColor: Vec<Color> = Vec::new(),
        yes: Color = Color { value: "#bee47e".to_string(), end_color: "#bee47e".to_string(), ..Color::default() },
        no: Color = Color { value: "#ee6b73".to_string(), end_color: "#ee6b73".to_string(), ..Color::default() },
        na: Color = Color { value: "#8d8b8e".to_string(), end_color: "#8d8b8e".to_string(), ..Color::default() },
        wait: Color = Color { value: "#dcc7e1".to_string(), end_color: "#dcc7e1".to_string(), ..Color::default() },
        ipriskLow: Color = Color::default(),
        ipriskMedium: Color = Color::default(),
        // Only the warning level overrides the default risk color.
        ipriskHigh: Color = Color::default(),
        ipriskVeryHigh: Color = Color::default(),
        warn: Color = Color { value: "#fcc43c".to_string(), end_color: "#fcc43c".to_string(), ..Color::default() },
        background: BackGroundColor = BackGroundColor::default(),
        xline: Color = Color { value: "#E1E1E1".to_string(), ..Color::default() },
        yline: Color = Color { value: "#EAEAEA".to_string(), ..Color::default() },
        font: Color = Color { value: "#000000".to_string(), ..Color::default() },
    }
}

cfg_struct! {
    pub struct WmCfg {
        enable: bool = false,
        text: String = "只是一个水印".to_string(),
        color: Color = Color { value: "#000000".to_string(), alpha: 16, ..Color::default() },
        alpha: i64 = 16,
        size: i64 = 64,
        angle: f64 = -16.0,
        row_spacing: i64 = 1,
        start_y: i64 = 0,
        shadow: bool = false,
        trace: bool = false,
    }
}

cfg_struct! {
    pub struct EmojiCfg {
        enable: bool = true,
        source: String = "TwemojiLocalSource".to_string(),
    }
}

cfg_struct! {
    pub struct Pixel {
        width: i64 = 2500,
        height: i64 = 3500,
    }
}

impl Pixel {
    /// Parses a width and height threshold or keeps the defaults on invalid input.
    pub fn from_threshold(raw: &str) -> Self {
        let mut pixel = Self::default();
        let Some((w, h)) = raw.split_once('x') else {
            return pixel;
        };
        if let Ok(width) = w.trim().parse::<i64>()
            && width > 0
        {
            pixel.width = width;
        }
        if let Ok(height) = h.trim().parse::<i64>()
            && height > 0
        {
            pixel.height = height;
        }
        pixel
    }
}

cfg_struct! {
    pub struct ImageCfg {
        title: String = "Koipy".to_string(),
        logo: bool = true,
        speedFormat: String = SPEED_FORMAT_BYTE_DECIMAL.to_string(),
        pixelThreshold: String = "2500x3500".to_string(),
        font: String = DEFAULT_FONT_PATH.to_string(),
        emoji: EmojiCfg = EmojiCfg::default(),
        speedEndColorSwitch: bool = false,
        endColorsSwitch: bool = false,
        compress: bool = false,
        invert: bool = false,
        save: bool = true,
        cornerRadius: u32 = 24,
        /// Enable Rust render memory sampling and peak tracking.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        memoryMonitor: bool = false,
        showUnsafeTips: bool = true,
        color: Option<ColorCfg> = Some(ColorCfg::default()),
        watermark: WmCfg = WmCfg::default(),
    }
}

cfg_struct! {
    #[derive(PartialEq)]
    pub struct SlaveOption {
        downloadDuration: i64 = 8,
        downloadThreading: i64 = 4,
        pingAverageOver: i64 = 5,
        taskRetry: i64 = 3,
        downloadURL: String = DEFAULT_SPEEDFILE.to_string(),
        pingAddress: String = DEFAULT_PING_ADDRESS.to_string(),
        stunURL: String = "udp://stunserver2025.stunprotocol.org:3478".to_string(),
        taskTimeout: i64 = 5000,
        dnsServer: Vec<String> = Vec::new(),
        apiVersion: i64 = 1,
        uploadURL: String = DEFAULT_UPLOAD_SPEEDFILE.to_string(),
        uploadDuration: i64 = 8,
        uploadThreading: i64 = 4,
    }
}

cfg_struct! {
    #[derive(PartialEq)]
    pub struct MiaoSpeedSlave {
        id: Option<String> = None,
        comment: String = String::new(),
        hidden: bool = false,
        token: Option<String> = None,
        r#type: Option<String> = Some("miaospeed".to_string()),
        address: Option<String> = None,
        proxy: Option<String> = None,
        skipCertVerify: bool = true,
        tls: bool = true,
        mtls: bool = false,
        clientCertFile: String = String::new(),
        clientKeyFile: String = String::new(),
        caCertFile: String = String::new(),
        invoker: Option<String> = None,
        buildtoken: Option<String> = None,
        path: Option<String> = None,
        reverse: bool = false,
        reverseListen: String = String::new(),
        reverseTLS: bool = false,
        reverseCertFile: String = String::new(),
        reverseKeyFile: String = String::new(),
        option: SlaveOption = SlaveOption::default(),
    }
}

cfg_struct! {
    pub struct AiohttpWsSlave {
        id: Option<String> = None,
        comment: String = String::new(),
        hidden: bool = false,
        token: Option<String> = None,
        r#type: Option<String> = Some("websocket".to_string()),
        address: Option<String> = None,
        proxy: Option<String> = None,
        path: String = "/".to_string(),
        /// Backend options exported as an empty object.
        option: Value = Value::Mapping(Mapping::new()),
    }
}

impl MiaoSpeedSlave {
    /// Checks whether the backend uses a reverse connection.
    pub fn is_reverse(&self) -> bool {
        self.reverse
    }

    /// Returns the key identifying this backend's transport.
    pub fn transport_key(&self) -> String {
        self.id
            .clone()
            .or_else(|| Some(self.comment.clone()))
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    /// Checks whether the backend needs a transport security warning.
    pub fn is_unsafe(&self) -> bool {
        if self.is_reverse() {
            return !self.reverseTLS;
        }
        let address = self.address.clone().unwrap_or_default();
        if address.contains("127.0.0.1") || address.contains("localhost") {
            return false;
        }
        !self.tls || self.skipCertVerify
    }

    /// Checks that the required connection settings are present.
    pub fn ready(&self) -> bool {
        if self.is_reverse() {
            return !self.transport_key().is_empty() && self.token.as_deref().is_some_and(|t| !t.is_empty());
        }
        !(self.id.is_none() || self.r#type.is_none() || self.address.is_none() || self.token.is_none())
    }
}

cfg_struct! {
    pub struct HealtCheckCfg {
        numSamples: i64 = 10,
        concurrency: i64 = 16,
        sampleInterval: i64 = 100,
        connectTimeout: i64 = 3000,
        pingTimeout: i64 = 10000,
        pingRetries: i64 = 1,
        maxConsecutiveFailures: i64 = 3,
        cacheTime: i64 = 60,
        failureThreshold: i64 = 2,
        showStatusStyle: String = "default".to_string(),
        autoHideOnFailure: bool = false,
    }
}

cfg_struct! {
    pub struct SlaveConfig {
        healthCheck: HealtCheckCfg = HealtCheckCfg::default(),
        showID: bool = true,
        slaves: Option<Vec<Value>> = None,
        speedScheduling: String = "pipeline".to_string(),
        geoClustering: bool = true,
    }
}

/// Backend settings parsed according to the transport type.
#[derive(Debug, Clone)]
pub enum ParsedSlave {
    MiaoSpeed(Box<MiaoSpeedSlave>),
    AiohttpWs(Box<AiohttpWsSlave>),
}

impl SlaveConfig {
    /// Returns the configured backends in parsed form.
    pub fn parsed_slaves(&self) -> Vec<ParsedSlave> {
        let mut merged: Vec<Value> = Vec::new();
        if let Some(raw) = &self.slaves {
            merge_slave_entries(&mut merged, raw);
        }
        merged.iter().filter_map(parse_slave).collect()
    }
}

/// Parses a backend entry according to its type.
fn parse_slave(item: &Value) -> Option<ParsedSlave> {
    let map = item.as_mapping()?;
    let slave_type = map
        .get(Value::String("type".to_string()))
        .and_then(Value::as_str)
        .unwrap_or("");
    match slave_type {
        "miaospeed" => serde_yaml::from_value::<MiaoSpeedSlave>(item.clone())
            .ok()
            .map(|s| ParsedSlave::MiaoSpeed(Box::new(s))),
        "fulltclash" => serde_yaml::from_value::<AiohttpWsSlave>(item.clone())
            .ok()
            .map(|mut s| {
                s.option = Value::Mapping(Mapping::new());
                ParsedSlave::AiohttpWs(Box::new(s))
            }),
        _ => None,
    }
}

/// Merges known backend entries by ID and type with incoming fields taking precedence.
fn merge_slave_entries(existing: &mut Vec<Value>, incoming: &[Value]) {
    for item in incoming {
        let Some(item_map) = item.as_mapping() else {
            continue;
        };
        let slave_type = item_map
            .get(Value::String("type".to_string()))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !matches!(slave_type, "miaospeed" | "fulltclash") {
            continue;
        }
        let slave_id = item_map
            .get(Value::String("id".to_string()))
            .cloned()
            .unwrap_or(Value::Null);
        let position = existing.iter().position(|candidate| {
            candidate.as_mapping().is_some_and(|candidate_map| {
                let candidate_id = candidate_map
                    .get(Value::String("id".to_string()))
                    .cloned()
                    .unwrap_or(Value::Null);
                let candidate_type = candidate_map
                    .get(Value::String("type".to_string()))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                candidate_id == slave_id && candidate_type == slave_type
            })
        });
        match position {
            Some(index) => merge_patch(&mut existing[index], item),
            None => existing.push(item.clone()),
        }
    }
}

pub const SCRIPT_TYPE_CPYTHON: &str = "cpython";
pub const SCRIPT_TYPE_GOJAJS: &str = "gojajs";
pub const SCRIPT_TYPE_GOFUNC: &str = "gofunc";

cfg_struct! {
    #[derive(PartialEq)]
    pub struct Script {
        r#type: String = SCRIPT_TYPE_GOJAJS.to_string(),
        name: String = String::new(),
        rank: i64 = 0,
        content: String = String::new(),
    }
}

cfg_struct! {
    pub struct ScriptCfg {
        scripts: Vec<Script> = Vec::new(),
    }
}

cfg_struct! {
    pub struct Rule {
        name: Option<String> = None,
        url: Option<String> = None,
        script: Vec<String> = Vec::new(),
        slaveid: Vec<String> = Vec::new(),
        runtime: Option<Value> = None,
        owner: Option<i64> = None,
    }
}

cfg_struct! {
    pub struct TranslationCfg {
        lang: String = "zh_CN".to_string(),
        resources: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new(),
    }
}

cfg_struct! {
    pub struct NetworkCfg {
        socks5Proxy: Option<String> = None,
        httpProxy: Option<String> = None,
        userAgent: Option<String> = None,
    }
}

cfg_struct! {
    pub struct WebApiCfg {
        enable: bool = false,
        address: String = "127.0.0.1:8899".to_string(),
        password: String = String::new(),
        tls: bool = false,
        tlsCertFile: String = String::new(),
        tlsKeyFile: String = String::new(),
        allowOrigins: Vec<String> = vec![
            "http://127.0.0.1:8899".to_string(),
            "http://localhost:8899".to_string(),
            "https://127.0.0.1:8899".to_string(),
            "https://localhost:8899".to_string(),
        ],
    }
}

cfg_struct! {
    pub struct CallbackCfg {
        onPreSend: String = String::new(),
        onMessage: String = String::new(),
        onResult: String = String::new(),
    }
}

cfg_struct! {
    pub struct UserbotCfg {
        enable: bool = false,
        uid: Option<i64> = None,
        whitelist: Vec<i64> = Vec::new(),
    }
}

pub const LOG_DISABLE: &str = "DISABLE";
pub const LOG_DEBUG: &str = "DEBUG";
pub const LOG_INFO: &str = "INFO";
pub const LOG_WARNING: &str = "WARNING";
pub const LOG_ERROR: &str = "ERROR";
pub const LOG_CRITICAL: &str = "CRITICAL";

pub const LOG_LEVELS: [&str; 6] = [LOG_DISABLE, LOG_DEBUG, LOG_INFO, LOG_WARNING, LOG_ERROR, LOG_CRITICAL];

/// Checks whether a log level is recognized.
pub fn is_valid_log_level(level: &str) -> bool {
    LOG_LEVELS.contains(&level)
}

/// Returns the numeric severity for a log level.
pub fn log_level_no(level: &str) -> Option<f64> {
    Some(match level {
        LOG_DISABLE => f64::INFINITY,
        LOG_DEBUG => 10.0,
        LOG_INFO => 20.0,
        LOG_WARNING => 30.0,
        LOG_ERROR => 40.0,
        LOG_CRITICAL => 50.0,
        _ => return None,
    })
}

cfg_struct! {
    pub struct KoiConfig {
        license: String = String::new(),
        admin: Vec<Value> = Vec::new(),
        user: Vec<Value> = Vec::new(),
        network: NetworkCfg = NetworkCfg::default(),
        webapi: WebApiCfg = WebApiCfg::default(),
        bot: BotCfg = BotCfg::default(),
        subscription: SubscriptionCfg = SubscriptionCfg::default(),
        subconverter: SubConverterCfg = SubConverterCfg::default(),
        runtime: RuntimeCfg = RuntimeCfg::default(),
        slaveConfig: SlaveConfig = SlaveConfig::default(),
        translation: TranslationCfg = TranslationCfg::default(),
        /// Settings for configured test scripts.
        scriptConfig: Option<ScriptCfg> = Some(ScriptCfg::default()),
        image: ImageCfg = ImageCfg::default(),
        rules: Vec<Rule> = Vec::new(),
        log_level: String = LOG_INFO.to_string(),
        callbacks: CallbackCfg = CallbackCfg::default(),
        /// Raw settings retained for configuration edits.
        #[serde(skip)]
        raw_config: Option<Mapping> = None,
    }
}

/// Returns the numeric administrator IDs.
pub fn admin_ids(values: &[Value]) -> Vec<String> {
    values
        .iter()
        .filter_map(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .collect()
}

/// Formats a YAML value's type for error messages.
fn python_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                "int"
            } else {
                "float"
            }
        }
        Value::String(_) => "str",
        Value::Sequence(_) => "list",
        Value::Mapping(_) => "dict",
        Value::Tagged(_) => "tagged",
    }
}

impl KoiConfig {
    /// Parses bot configuration from YAML text.
    pub fn from_yaml_str(text: &str) -> crate::Result<Self> {
        Self::from_yaml_str_named(text, "<memory>")
    }

    /// Parses a named YAML source and includes the error location and snippet on failure.
    pub fn from_yaml_str_named(text: &str, source: &str) -> crate::Result<Self> {
        let raw: Value = serde_yaml::from_str(text)
            .map_err(|err| crate::Error::ConfigParse(yaml_parse_error(&err, source, text)))?;
        Self::from_raw_value(raw)
    }

    /// 从已解析的 YAML 值加载。
    pub fn from_raw_value(raw: Value) -> crate::Result<Self> {
        // Leave existing settings untouched for an empty document.
        if raw.is_null() {
            return Ok(Self::default());
        }
        let Value::Mapping(raw_map) = &raw else {
            return Err(crate::Error::Config(format!(
                "配置文件格式错误 (<memory>): 配置根节点必须是键值映射，实际类型为 {}",
                python_type_name(&raw)
            )));
        };
        // Preserve the original mapping before renaming its keys.
        let raw_map = raw_map.clone();

        let mut normalized = rename_to_internal_deep(&raw);
        if let Value::Mapping(map) = &mut normalized {
            // 顶层 webapp → webapi 别名
            if !map.contains_key(Value::String("webapi".to_string()))
                && let Some(legacy) = map.get(Value::String("webapp".to_string())).cloned()
            {
                map.insert(Value::String("webapi".to_string()), legacy);
            }
        }

        let mut config: Self = serde_yaml::from_value(normalized.clone())?;
        let h = &config.slaveConfig.healthCheck;
        for (field, value, min, max) in [
            ("numSamples", h.numSamples, 1, 1000),
            ("concurrency", h.concurrency, 1, 128),
            ("sampleInterval", h.sampleInterval, 0, 60000),
            ("connectTimeout", h.connectTimeout, 1, 300000),
            ("pingTimeout", h.pingTimeout, 1, 300000),
            ("pingRetries", h.pingRetries, 0, 5),
            ("maxConsecutiveFailures", h.maxConsecutiveFailures, 1, 1000),
            ("cacheTime", h.cacheTime, 0, 86400),
            ("failureThreshold", h.failureThreshold, 1, 1000),
        ] {
            if !(min..=max).contains(&value) {
                return Err(crate::Error::Config(format!(
                    "slaveConfig.healthCheck.{field}: {min}..{max}"
                )));
            }
        }
        config.post_load(&normalized);
        config.raw_config = Some(raw_map);
        Ok(config)
    }

    /// Returns the raw configuration mapping.
    pub fn raw_config(&self) -> Option<&Mapping> {
        self.raw_config.as_ref()
    }

    /// 当前生效的脚本列表。`safe_copy()` 会把 `scriptConfig` 整体置空，
    /// 所以这里用切片返回，调用方不必处理 `Option`。
    pub fn scripts(&self) -> &[Script] {
        self.scriptConfig.as_ref().map_or(&[], |cfg| cfg.scripts.as_slice())
    }

    /// Normalizes and validates settings after loading.
    fn post_load(&mut self, normalized: &Value) {
        self.bot.echoLimit = self.bot.echoLimit.clamp(f64::MIN, f64::MAX);

        // Keep only speed test URLs starting with `http`.
        if let Some(files) = &mut self.runtime.speedFiles {
            files.retain(|f| f.starts_with("http"));
        }

        // Preserve configuration order among scripts of equal rank.
        if let Some(scripts) = &mut self.scriptConfig {
            scripts.scripts.sort_by_key(|s| s.rank);
        }

        // Remove empty scripts and duplicate backend IDs before applying runtime overrides.
        if let Value::Mapping(root) = normalized
            && let Some(Value::Sequence(rules)) = root.get(Value::String("rules".to_string()))
        {
            for (idx, rule_raw) in rules.iter().enumerate() {
                let Some(rule) = self.rules.get_mut(idx) else {
                    break;
                };
                rule.script.retain(|s| !s.is_empty());
                let mut seen = std::collections::BTreeSet::new();
                rule.slaveid.retain(|id| seen.insert(id.clone()));
                if let Value::Mapping(map) = rule_raw
                    && let Some(Value::Mapping(rt)) = map.get(Value::String("runtime".to_string()))
                {
                    rule.runtime = Some(merge_runtime(rt));
                }
            }
        }

        // Normalize older Web API field names.
        self.webapi.apply_legacy_keys(normalized);

        // Try the alternate font extension when the configured file is missing.
        self.image.apply_font_fallback(normalized);
    }

    /// Exports the configuration as a structured value.
    pub fn to_dict_value(&self, retain_raw: bool) -> crate::Result<Value> {
        let mut value = serde_yaml::to_value(self)?;
        let Value::Mapping(map) = &mut value else {
            return Ok(value);
        };

        if self.slaveConfig.slaves.is_some()
            && let Some(Value::Mapping(slave_config)) = map.get_mut(Value::String("slaveConfig".to_string()))
        {
            let mut parsed = Vec::new();
            for slave in self.slaveConfig.parsed_slaves() {
                parsed.push(slave_to_value(&slave)?);
            }
            slave_config.insert(Value::String("slaves".to_string()), Value::Sequence(parsed));
        }

        if retain_raw && let Some(raw) = &self.raw_config {
            for (key, raw_value) in raw {
                if map.get(key.clone()).is_none() {
                    map.insert(key.clone(), raw_value.clone());
                }
            }
        }

        Ok(value)
    }

    /// Serializes the configuration as YAML.
    pub fn to_yaml_string(&self) -> crate::Result<String> {
        self.to_yaml_string_with(true, true)
    }

    /// Serializes configuration with the supplied export options.
    pub fn to_yaml_string_with(&self, retain_raw: bool, remove_none: bool) -> crate::Result<String> {
        let mut value = rename_to_yaml(&self.to_dict_value(retain_raw)?);
        if remove_none {
            value = remove_none_values(&value);
        }
        serde_yaml::to_string(&value).map_err(crate::Error::from)
    }

    /// 导出为紧凑 JSON（`ensure_ascii` + `separators=(',',':')`）。
    pub fn to_json_string(&self) -> crate::Result<String> {
        self.to_json_string_with(true, true)
    }

    /// `to_json` 的完整形态，规则与 [`Self::to_yaml_string_with`] 相同。
    pub fn to_json_string_with(&self, retain_raw: bool, remove_none: bool) -> crate::Result<String> {
        let mut value = rename_to_yaml(&self.to_dict_value(retain_raw)?);
        if remove_none {
            value = remove_none_values(&value);
        }
        Ok(to_compact_json(&value)?)
    }

    /// Applies a partial update to the current configuration.
    pub fn apply_patch(&mut self, patch: &Value) -> crate::Result<()> {
        let mut normalized = rename_to_internal_deep(patch);
        if let Value::Mapping(map) = &mut normalized
            && !map.contains_key(Value::String("webapi".to_string()))
            && let Some(legacy) = map.get(Value::String("webapp".to_string())).cloned()
        {
            map.insert(Value::String("webapi".to_string()), legacy);
        }

        let mut base = self.to_dict_value(false)?;
        merge_patch(&mut base, &normalized);

        let mut next = Self::from_raw_value(base)?;
        next.raw_config = next.to_dict_value(false)?.as_mapping().cloned();
        *self = next;
        Ok(())
    }

    /// Redacts sensitive settings for API and callback use while retaining the license.
    pub fn safe_copy(&self) -> Self {
        let mut copy = self.clone();
        copy.bot.bot_token = Some("***".to_string());
        copy.bot.api_id = Some(0);
        copy.bot.api_hash = Some("***".to_string());
        copy.subscription.age.secretKey = "***".to_string();
        copy.rules.clear();
        copy.scriptConfig = None;
        copy.slaveConfig.slaves = None;
        copy.image.color = None;
        copy
    }

    /// 同目录临时文件 + fsync + 原子 rename；失败不截断原配置（P0 §2.1）。
    pub fn save(&self, path: impl AsRef<std::path::Path>) -> crate::Result<()> {
        use std::io::Write as _;

        let path = path.as_ref();
        let text = self.to_yaml_string()?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "config.yaml".to_string());
        let tmp = parent.join(format!(".{name}.tmp-{}", std::process::id()));

        let result = (|| -> crate::Result<()> {
            let mut file = std::fs::File::create(&tmp).map_err(|e| crate::Error::io(&tmp, e))?;
            file.write_all(text.as_bytes()).map_err(|e| crate::Error::io(&tmp, e))?;
            file.flush().map_err(|e| crate::Error::io(&tmp, e))?;
            file.sync_all().map_err(|e| crate::Error::io(&tmp, e))?;
            drop(file);
            if path.exists() {
                let backup = format!("{}.backup", path.display());
                std::fs::copy(path, &backup).map_err(|e| crate::Error::io(&backup, e))?;
            }
            std::fs::rename(&tmp, path).map_err(|e| crate::Error::io(path, e))
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }
}

/// Formats a boolean as `True` or `False`.
fn py_bool(value: bool) -> String {
    if value { "True" } else { "False" }.to_string()
}

/// Formats a string list for diagnostic messages.
fn py_str_list(values: &[String]) -> String {
    let items: Vec<String> = values.iter().map(|v| py_repr_str(v)).collect();
    format!("[{}]", items.join(", "))
}

/// Quotes and escapes a string for diagnostic messages.
fn py_repr_str(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\");
    if escaped.contains('\'') && !escaped.contains('"') {
        format!("\"{}\"", escaped.replace('"', "\\\""))
    } else {
        format!("'{}'", escaped.replace('\'', "\\'"))
    }
}

/// Builds a configuration error with YAML source context.
fn yaml_parse_error(err: &serde_yaml::Error, source: &str, content: &str) -> crate::error::ConfigParseError {
    let full = err.to_string();
    let message = full.split(" at line ").next().unwrap_or(&full).to_string();
    let (line, column, snippet) = match err.location() {
        Some(loc) => {
            let line = loc.line();
            let column = loc.column();
            (
                Some(line),
                Some(column),
                Some(yaml_snippet(
                    content,
                    line.saturating_sub(1),
                    column.saturating_sub(1),
                    1,
                )),
            )
        }
        None => (None, None, None),
    };
    crate::error::ConfigParseError {
        message,
        source: source.to_string(),
        line,
        column,
        snippet,
    }
}

/// Extracts the YAML lines surrounding a parse error.
fn yaml_snippet(content: &str, line: usize, column: usize, radius: usize) -> String {
    let mut lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        lines.push("");
    }
    let line_index = line.min(lines.len() - 1);
    let start = line_index.saturating_sub(radius);
    let end = (line_index + radius + 1).min(lines.len());
    let width = end.to_string().len();
    let mut out = Vec::new();
    for (index, content_line) in lines.iter().enumerate().take(end).skip(start) {
        let marker = if index == line_index { ">" } else { " " };
        out.push(format!(
            "{marker} {:>width$} | {content_line}",
            index + 1,
            width = width
        ));
        if index == line_index {
            out.push(format!("  {} | {}^", " ".repeat(width), " ".repeat(column)));
        }
    }
    out.join("\n")
}

/// 把 `slaves` 里的解析结果序列化成导出用的值。
fn slave_to_value(slave: &ParsedSlave) -> crate::Result<Value> {
    Ok(match slave {
        ParsedSlave::MiaoSpeed(s) => serde_yaml::to_value(s.as_ref())?,
        ParsedSlave::AiohttpWs(s) => serde_yaml::to_value(s.as_ref())?,
    })
}

/// `apply_patch` 的深度合并：映射逐层合并、序列整体替换。
fn merge_patch(base: &mut Value, patch: &Value) {
    let (Value::Mapping(base_map), Value::Mapping(patch_map)) = (&mut *base, patch) else {
        *base = patch.clone();
        return;
    };
    for (key, patch_value) in patch_map {
        if key.as_str() == Some("slaveConfig") {
            merge_slave_config(base_map, patch_value);
        } else {
            merge_entry(base_map, key, patch_value);
        }
    }
}

/// 合并单个键；映射递归、其它类型直接覆盖。
fn merge_entry(base_map: &mut Mapping, key: &Value, patch_value: &Value) {
    if let Value::String(name) = key
        && matches!(name.as_str(), "allowOrigins" | "dnsServer")
        && matches!(patch_value, Value::Sequence(seq) if seq.is_empty())
    {
        return;
    }
    match base_map.get_mut(key.clone()) {
        Some(existing) => merge_patch(existing, patch_value),
        None => {
            base_map.insert(key.clone(), patch_value.clone());
        }
    }
}

/// `slaveConfig` 的合并：`slaves` 走 [`merge_slaves`]，其余键走 [`merge_entry`]。
fn merge_slave_config(base_map: &mut Mapping, patch_value: &Value) {
    let key = Value::String("slaveConfig".to_string());
    let Some(slave_patch) = patch_value.as_mapping() else {
        base_map.insert(key, patch_value.clone());
        return;
    };
    if base_map.get(key.clone()).is_none() {
        base_map.insert(key.clone(), Value::Mapping(Mapping::new()));
    }
    let Some(slave_base) = base_map.get_mut(key).and_then(Value::as_mapping_mut) else {
        return;
    };
    for (k, v) in slave_patch {
        if k.as_str() == Some("slaves") {
            merge_slaves(slave_base, v);
        } else {
            merge_entry(slave_base, k, v);
        }
    }
}

/// `apply_patch` 里的 `slaves` 合并：复用 [`merge_slave_entries`]。
fn merge_slaves(slave_base: &mut Mapping, patch_value: &Value) {
    let key = Value::String("slaves".to_string());
    let Value::Sequence(incoming) = patch_value else {
        return;
    };
    if slave_base.get(key.clone()).is_none() {
        slave_base.insert(key.clone(), Value::Sequence(Vec::new()));
    }
    let Some(Value::Sequence(existing)) = slave_base.get_mut(key) else {
        return;
    };
    merge_slave_entries(existing, incoming);
}

/// 构造 rule 级 runtime：从全 None 起步，只覆盖映射里出现的键。
fn merge_runtime(map: &serde_yaml::Mapping) -> Value {
    let base = serde_yaml::to_value(RuntimeCfg::null()).unwrap_or(Value::Null);
    let mut merged = match base {
        Value::Mapping(m) => m,
        _ => serde_yaml::Mapping::new(),
    };
    for (k, v) in map {
        merged.insert(k.clone(), v.clone());
    }
    Value::Mapping(merged)
}

impl ImageCfg {
    /// Selects a fallback font when the configured font is unavailable.
    fn apply_font_fallback(&mut self, normalized: &Value) {
        let Some(raw) = normalized
            .as_mapping()
            .and_then(|root| root.get(Value::String("image".to_string())))
            .and_then(Value::as_mapping)
            .and_then(|image| image.get(Value::String("font".to_string())))
            .and_then(Value::as_str)
        else {
            return;
        };

        let path = std::path::Path::new(raw);
        if path.exists() {
            self.font = raw.to_string();
            return;
        }

        let alternative = match path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("ttf") => path.with_extension("otf"),
            Some("otf") => path.with_extension("ttf"),
            _ => {
                self.font = DEFAULT_FONT_PATH.to_string();
                return;
            }
        };
        self.font = if alternative.exists() {
            absolute_posix(&alternative)
        } else {
            DEFAULT_FONT_PATH.to_string()
        };
    }
}

/// Converts a path to an absolute path with forward slashes.
fn absolute_posix(path: &std::path::Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .replace('\\', "/")
}

impl WebApiCfg {
    /// Normalizes older Web API settings to the current field names.
    fn apply_legacy_keys(&mut self, normalized: &Value) {
        let Some(map) = normalized
            .as_mapping()
            .and_then(|root| root.get(Value::String("webapi".to_string())))
            .and_then(Value::as_mapping)
        else {
            return;
        };
        let get = |key: &str| map.get(Value::String(key.to_string()));

        let old_host = get("host");
        let old_port = get("port");
        if old_host.is_some() || old_port.is_some() {
            let host = old_host
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .unwrap_or("127.0.0.1");
            let mut port: i64 = 8899;
            match old_port {
                Some(Value::Number(n)) => {
                    if let Some(p) = n.as_i64() {
                        port = p;
                    }
                }
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.chars().all(|c| c.is_ascii_digit())
                        && let Ok(p) = trimmed.parse::<i64>()
                    {
                        port = p;
                    }
                }
                _ => {}
            }
            if port <= 0 {
                port = 8899;
            }
            self.address = format!("{host}:{port}");
        }

        if let Some(token) = get("authToken").and_then(Value::as_str)
            && !token.is_empty()
        {
            self.password = token.to_string();
        }
        if get("tls").is_none()
            && let Some(tls) = get("https").and_then(Value::as_bool)
        {
            self.tls = tls;
        }
        if get("tlsCertFile").is_none()
            && let Some(cert) = get("certFile").and_then(Value::as_str)
            && !cert.is_empty()
        {
            self.tlsCertFile = cert.to_string();
        }
        if get("tlsKeyFile").is_none()
            && let Some(key) = get("keyFile").and_then(Value::as_str)
            && !key.is_empty()
        {
            self.tlsKeyFile = key.to_string();
        }

        if self.address.trim().is_empty() {
            self.address = "127.0.0.1:8899".to_string();
        }
        self.address = self.address.trim().to_string();
        self.tlsCertFile = self.tlsCertFile.trim().to_string();
        self.tlsKeyFile = self.tlsKeyFile.trim().to_string();
    }
}

use crate::config::rename::{remove_none_values, rename_to_internal_deep, rename_to_yaml, to_compact_json};

#[test]
fn health_check_limits_and_corner_defaults() {
    assert_eq!(KoiConfig::default().image.cornerRadius, 24);
    for field in [
        "concurrency: 0",
        "pingRetries: 6",
        "cacheTime: -1",
        "failureThreshold: 0",
    ] {
        assert!(KoiConfig::from_yaml_str(&format!("slaveConfig:\n  healthCheck:\n    {field}")).is_err());
    }
    let cfg = KoiConfig::from_yaml_str("image: {cornerRadius: 0}\nslaveConfig: {healthCheck: {cacheTime: 0}}")
        .expect("zero disables both settings");
    assert_eq!(cfg.image.cornerRadius, 0);
    assert_eq!(cfg.slaveConfig.healthCheck.cacheTime, 0);
}
