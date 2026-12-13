//! miaospeed 传输层，对应 Python `utils/transport.py`（WS/TLS/mWSS/mTLS/
//! 代理连接工厂）与 `utils/config.py` 的 SSL 上下文、`utils/helper.py` 的
//! `is_local_address`。
//!
//! TLS 选型：`tokio-tungstenite` + `rustls`。理由：workspace 里 reqwest 0.13
//! 已使用 rustls 栈（hyper-rustls / rustls 0.23），复用同一实现，不引入
//! native-tls；rustls 支持 mTLS 客户端证书、自定义根、关闭校验与关闭主机名
//! 校验，能覆盖原版 ssl 上下文的全部语义。

use std::path::PathBuf;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, SignatureVerificationAlgorithm, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio_tungstenite::WebSocketStream;

use crate::config::model::MiaoSpeedSlave;
use crate::error::{Error, Result};

/// 对应 `utils/config.py::DEFAULT_UA`（版本号以 workspace 单一来源为准）。
pub fn default_user_agent() -> String {
    format!("koipy/{} curl/7.81.0", crate::VERSION)
}

/// 对应 `utils/config.py::DEFAULT_TLS_CA_DATA`：`SSL_CERT_FILE` 覆盖，
/// 否则 `<cwd>/resources/certs/tls-ca-bundle.pem`（原版是 import 时的 cwd）。
pub fn default_tls_ca_data() -> PathBuf {
    if let Some(p) = std::env::var_os("SSL_CERT_FILE") {
        return PathBuf::from(p);
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("resources/certs/tls-ca-bundle.pem")
}

/// 对应 `utils/config.py::KOIPY_CA_DATA`（koipy 开发 CA，公开证书）。
pub const KOIPY_CA_DATA: &str = "-----BEGIN CERTIFICATE-----
MIIFDTCCAvWgAwIBAgIQTQUdP931iZNOaufiA2pXsDANBgkqhkiG9w0BAQsFADAf
MR0wGwYDVQQDDBRLb2lweSBEZXZlbG9wbWVudCBDQTAeFw0yNjA4MDMxNjIyNDla
Fw0zNjA4MDMxNjI3NDlaMB8xHTAbBgNVBAMMFEtvaXB5IERldmVsb3BtZW50IENB
MIICIjANBgkqhkiG9w0BAQEFAAOCAg8AMIICCgKCAgEAyXpuA/S91/0iBYzQIf2U
UGrXo0ZWwLAO4+HcOXc+6vSxNmipQQB0zo5awN4l1IchTSVldrF/7OUGm43HEdVV
Yo4k+8TO3u3OmD6qZG0VfRn1U+azjqXnb7DzscpdhJUfjGpBXsWDWJNmczLBzLWV
/zv3L78IXvn9xwKv5bJy5Nw9m8HukeH90STaft9vg2D+ceo0xeb28cEkS+2b2hSk
8tXvmWrUBfGUvDp4zD4Q4YjsBq9bO2Mh3Hgu/PyWUGh3dI5WQeB78Rl7TqyD+qai
IeX7MKjJ4b7q/XWsSCY/F/T5ITvCWaGFqugXX7EqrcdXPIZAXWcY8+sh2f0slV7+
GV/xzz9qXDE7I3hngnHN1cgnnNMdJ56Se/hAagCl5yvM/PYRMK/srAVJ4pqVMCFw
63dOWERKTSqTUxFvy2rjn6t6q5rqtYtIIuHwYJFIcNvUMER9Ufo/2Ho/8S0X/Kpq
olQsop+ax16yD+6vwEwXELBTrb4UuMs2wIy2aUV1NiApeYJ2BR1DEQaMB4rlJ+Gq
2Vty72nZS/r2yYfh9/LV+ntwHXAcvGBHdJmF2tLN1FqjqI64CR9wB6tsRFTbpNqG
PbZg17ou0m394t7JNGjxvyEnADgeo1vrzXdbh29XkmbWeI2w687bLLktj8e1Evs6
gCEuGx1EuXKH3ob/O84u6ukCAwEAAaNFMEMwDgYDVR0PAQH/BAQDAgGGMBIGA1Ud
EwEB/wQIMAYBAf8CAQAwHQYDVR0OBBYEFFgovbyHOlU2+A4vsHcxqnUF3XSFMA0G
CSqGSIb3DQEBCwUAA4ICAQAq4/wlWJVIFRJbsedjVshrob/ZGKBRdLLlbouQhUEs
sSleNBC/+1JyO9mHBxA5DntDDyLYZdBNzQBa/7idFd8KPCfj93r0CLfsm6MJYB21
fzSF/P6/5BairrygIon/99CvyjWkKNJDgJesMPAtSdAV2+LMbwQg5bOXORgKlhY3
YOZ2dmV6ajrEGrrQXQd1QuiHy9WJXmFwOM3rIXyYpvUKeIGiTLjfiKMN37k483Ex
w5+8h7fgm4pAt1qxK+bRkzaKsUMBUq5ZrU8s5EqsslV24kCyks2j+TTDu3GPj9Z1
wPCt3d38zqUe54L3aG1KNqnK6aPFfiG0nm6lnxoTKEybxrfR9wRD38HDW+ufDtLp
MVwpgEL1jhvhcHU/YKpx1xIjXjUjj8qfcIn2Jci7VGml4muKiuX9xk7JG/N/UlpA
ECpr9/3tHonYSL6Tw6WiVzVroEYIBs5mLVIzX7s2VBGMEcTIm6nr32tc6WxSiglj
GM05tfrEfmf5mitNQ55lPGqk3HFkFFs4lfaqyGZa0KEOA7Qdrt09VA/DdeonCs4+
IUhfMyJf45uugmsUrKWolp71y1xV/xxsemw/NIZHza2qsqyyyg3GwLiPN5nADh86
LE++0v1PwcIK0oM+ZO2yCp3Oba7OSywglHwT1ktp1yNrqusrSnjaBUEKgaTvoIH7
6Q==
-----END CERTIFICATE-----
";

/// 对应 `utils/helper.py::is_local_address`：地址是否只可能从本机 /
/// 本机所在网络到达。私有网段清单与 CPython 3.11 `ipaddress` 模块对齐。
pub fn is_local_address(host: &str) -> bool {
    let name = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_lowercase();
    if name.is_empty() {
        return false;
    }
    if name == "localhost" || name.ends_with(".localhost") {
        return true;
    }
    let Ok(address) = name.parse::<std::net::IpAddr>() else {
        return false;
    };
    is_private_or_local(&address)
}

fn ipv4_in(private: &[(&str, u8)], ip: std::net::Ipv4Addr) -> bool {
    private
        .iter()
        .any(|(net, prefix)| match net.parse::<std::net::Ipv4Addr>() {
            Ok(base) => {
                let base_u32 = u32::from(base);
                let mask = if *prefix == 0 { 0 } else { u32::MAX << (32 - *prefix) };
                u32::from(ip) & mask == base_u32 & mask
            }
            Err(_) => false,
        })
}

fn ipv6_in(private: &[(&str, u8)], ip: std::net::Ipv6Addr) -> bool {
    private
        .iter()
        .any(|(net, prefix)| match net.parse::<std::net::Ipv6Addr>() {
            Ok(base) => {
                let base_u128 = u128::from(base);
                let mask = if *prefix == 0 { 0 } else { u128::MAX << (128 - *prefix) };
                u128::from(ip) & mask == base_u128 & mask
            }
            Err(_) => false,
        })
}

/// CPython 3.11 `IPv4Address._private_networks`。
const V4_PRIVATE: &[(&str, u8)] = &[
    ("0.0.0.0", 8),
    ("10.0.0.0", 8),
    ("127.0.0.0", 8),
    ("169.254.0.0", 16),
    ("172.16.0.0", 12),
    ("192.0.0.0", 24),
    ("192.0.0.170", 31),
    ("192.0.2.0", 24),
    ("192.168.0.0", 16),
    ("198.18.0.0", 15),
    ("198.51.100.0", 24),
    ("203.0.113.0", 24),
    ("240.0.0.0", 4),
    ("255.255.255.255", 32),
];

/// CPython 3.11 `IPv6Address._private_networks`。
const V6_PRIVATE: &[(&str, u8)] = &[
    ("::1", 128),
    ("::", 128),
    ("::ffff:0:0", 96),
    ("64:ff9b:1::", 48),
    ("100::", 64),
    ("2001::", 23),
    ("2001:db8::", 32),
    ("2002::", 16),
    ("3fff::", 20),
    ("fc00::", 7),
    ("fe80::", 10),
];

fn is_private_or_local(address: &std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || ipv4_in(V4_PRIVATE, *v4),
        std::net::IpAddr::V6(v6) => {
            // Python 对 IPv4-mapped 地址委托给内嵌 IPv4 的判定。
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return mapped.is_loopback() || ipv4_in(V4_PRIVATE, mapped);
            }
            v6.is_loopback() || ipv6_in(V6_PRIVATE, *v6)
        }
    }
}

// ---------------------------------------------------------------------------
// Endpoint
// ---------------------------------------------------------------------------

/// 对应 `MiaoSpeedEndpoint`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiaoSpeedEndpoint {
    pub host: String,
    pub port: i64,
    pub path: String,
}

impl MiaoSpeedEndpoint {
    pub fn from_slave(slave: &MiaoSpeedSlave) -> Result<Self> {
        // Python: slave.address or ""
        Self::from_address(slave.address.as_deref(), slave.path.as_deref())
    }

    pub fn from_address(address: Option<&str>, path: Option<&str>) -> Result<Self> {
        let address_display = address.unwrap_or("None");
        let raw_address = address.unwrap_or("").trim();
        if raw_address.is_empty() {
            return Err(Error::Transport("can not parse address: empty address".to_string()));
        }
        if raw_address.contains("://") {
            return Err(Error::Transport(
                "address must be host:port; use tls/mtls fields to choose websocket transport".to_string(),
            ));
        }

        let (host, port_text) = Self::split_host_port(raw_address, address_display)?;
        let port_text = port_text.trim();
        let port_text = port_text.strip_prefix('+').unwrap_or(port_text);
        // Python int() 允许两侧空白与 +/-；这里对齐常见形态。
        let Ok(port) = port_text.parse::<i64>() else {
            return Err(Error::Transport(format!("can not parse address: {address_display}")));
        };
        if host.is_empty() {
            return Err(Error::Transport(format!("can not parse address: {address_display}")));
        }
        Ok(Self {
            host: host.to_string(),
            port,
            path: Self::normalize_path(path),
        })
    }

    fn split_host_port<'a>(address: &'a str, address_display: &str) -> Result<(&'a str, &'a str)> {
        if let Some(rest) = address.strip_prefix('[') {
            let Some(close_index) = rest.find(']') else {
                return Err(Error::Transport(format!("can not parse address: {address_display}")));
            };
            let after = &rest[close_index + 1..];
            let Some(port_text) = after.strip_prefix(':') else {
                return Err(Error::Transport(format!("can not parse address: {address_display}")));
            };
            return Ok((&rest[..close_index], port_text));
        }

        // 对应 rpartition(":")：按最后一个冒号切。
        match address.rfind(':') {
            Some(idx) => Ok((&address[..idx], &address[idx + 1..])),
            None => Err(Error::Transport(format!("can not parse address: {address_display}"))),
        }
    }

    /// 对应 `normalize_path`：空值回落 `/`，且保证前缀 `/`。
    pub fn normalize_path(path: Option<&str>) -> String {
        let normalized = path.unwrap_or("/");
        let normalized = if normalized.is_empty() { "/" } else { normalized };
        let normalized = normalized.trim();
        let normalized = if normalized.is_empty() { "/" } else { normalized };
        format!("/{}", normalized.strip_prefix('/').unwrap_or(normalized))
    }

    /// 对应 `url_host`：裸 IPv6 加方括号。
    pub fn url_host(&self) -> String {
        if self.host.contains(':') && !(self.host.starts_with('[') && self.host.ends_with(']')) {
            return format!("[{}]", self.host);
        }
        self.host.clone()
    }

    pub fn ws_url(&self, scheme: &str) -> String {
        format!("{}://{}:{}{}", scheme, self.url_host(), self.port, self.path)
    }
}

// ---------------------------------------------------------------------------
// TLS 配置
// ---------------------------------------------------------------------------

/// 对应 `MiaoSpeedTLSConfig`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MiaoSpeedTlsConfig {
    pub tls: bool,
    pub mtls: bool,
    pub skip_cert_verify: bool,
    pub client_cert_file: String,
    pub client_key_file: String,
    pub ca_cert_file: String,
}

impl MiaoSpeedTlsConfig {
    pub fn from_slave(slave: &MiaoSpeedSlave) -> Self {
        Self {
            tls: slave.tls,
            mtls: slave.mtls,
            skip_cert_verify: slave.skipCertVerify,
            client_cert_file: slave.clientCertFile.trim().to_string(),
            client_key_file: slave.clientKeyFile.trim().to_string(),
            ca_cert_file: slave.caCertFile.trim().to_string(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.mtls && !self.tls {
            return Err(Error::Transport("mtls requires tls=true".to_string()));
        }
        if !self.tls {
            return Ok(());
        }
        if self.mtls {
            Self::resolve_file(&self.client_cert_file, "clientCertFile", true)?;
            Self::resolve_file(&self.client_key_file, "clientKeyFile", false)?;
        }
        Self::resolve_file(&self.ca_cert_file, "caCertFile", false)?;
        Ok(())
    }

    /// 对应 `resolve_file`：~ 展开、相对路径落到工作目录、必须存在。
    pub fn resolve_file(path: &str, field_name: &str, required: bool) -> Result<Option<PathBuf>> {
        if path.is_empty() {
            if required {
                return Err(Error::Transport(format!("mtls requires {field_name}")));
            }
            return Ok(None);
        }
        let expanded = expand_user(path);
        let resolved = if expanded.is_absolute() {
            expanded
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(expanded)
        };
        if !resolved.is_file() {
            return Err(Error::Transport(format!(
                "{field_name} not found: {}",
                resolved.display()
            )));
        }
        Ok(Some(resolved))
    }
}

/// 最小 ~ 展开（std 没有内建）。
fn expand_user(path: &str) -> PathBuf {
    if path == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    } else if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(path)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

// ---------------------------------------------------------------------------
// SSL 参数（对应 SslParam = SSLContext | bool）
// ---------------------------------------------------------------------------

/// rustls 侧需要的完整 TLS 设置，对应 Python 构造好的 `ssl.SSLContext`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SslContextSpec {
    /// Python `check_hostname`。
    pub check_hostname: bool,
    /// Python `verify_mode = CERT_NONE`。
    pub verify_disabled: bool,
    /// 基础上下文回落到 `PROTOCOL_TLS_CLIENT`（bundle 缺失）时加载系统根。
    pub use_system_roots: bool,
    /// `load_verify_locations(cafile=...)`：bundle 文件与自定义 CA。
    pub ca_files: Vec<PathBuf>,
    pub client_cert_file: Option<PathBuf>,
    pub client_key_file: Option<PathBuf>,
}

/// 对应 `SslParam = Union[ssl.SSLContext, bool]`。`Off` 同时覆盖「plain ws」
/// 与「wss 且不校验证书」（由 ws_scheme 区分）—— 与 aiohttp `ssl=False` 语义
/// 完全一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SslParam {
    Off,
    Context(SslContextSpec),
}

/// 对应 `MiaoSpeedSSLContextFactory`。
#[derive(Debug)]
pub struct MiaoSpeedSslContextFactory<'a> {
    pub tls_config: &'a MiaoSpeedTlsConfig,
    pub host: &'a str,
}

impl MiaoSpeedSslContextFactory<'_> {
    pub fn scheme(&self) -> &'static str {
        if self.tls_config.tls { "wss" } else { "ws" }
    }

    /// 对应 `create_ssl_param`。
    pub fn create_ssl_param(&self) -> Result<SslParam> {
        let cfg = self.tls_config;
        cfg.validate()?;
        if !cfg.tls {
            return Ok(SslParam::Off);
        }
        if cfg.skip_cert_verify && !cfg.mtls {
            return Ok(SslParam::Off);
        }

        let local = is_local_address(self.host);
        if !cfg.mtls && cfg.ca_cert_file.is_empty() {
            // 复用预生成的上下文：bundle 存在时以 bundle 为根（无系统根），
            // 否则回落 PROTOCOL_TLS_CLIENT（系统根）+ 内置开发 CA。
            let bundle = default_tls_ca_data();
            let bundle_exists = bundle.is_file();
            let mut ca_files = Vec::new();
            if bundle_exists {
                ca_files.push(bundle);
            }
            return Ok(SslParam::Context(SslContextSpec {
                check_hostname: !local,
                verify_disabled: false,
                use_system_roots: !bundle_exists,
                ca_files,
                client_cert_file: None,
                client_key_file: None,
            }));
        }

        // 新建上下文：bundle/系统根 + 开发 CA + 自定义 CA + mTLS。
        let bundle = default_tls_ca_data();
        let bundle_exists = bundle.is_file();
        let mut ca_files = Vec::new();
        if bundle_exists {
            ca_files.push(bundle);
        }
        if let Some(ca) = MiaoSpeedTlsConfig::resolve_file(&cfg.ca_cert_file, "caCertFile", false)? {
            ca_files.push(ca);
        }

        let mut client_cert_file = None;
        let mut client_key_file = None;
        if cfg.mtls {
            client_cert_file = MiaoSpeedTlsConfig::resolve_file(&cfg.client_cert_file, "clientCertFile", true)?;
            client_key_file = MiaoSpeedTlsConfig::resolve_file(&cfg.client_key_file, "clientKeyFile", false)?;
        }

        Ok(SslParam::Context(SslContextSpec {
            check_hostname: !local && !cfg.skip_cert_verify,
            verify_disabled: cfg.skip_cert_verify,
            use_system_roots: !bundle_exists,
            ca_files,
            client_cert_file,
            client_key_file,
        }))
    }
}

// ---------------------------------------------------------------------------
// rustls 连接配置
// ---------------------------------------------------------------------------

fn add_pem_certs(store: &mut RootCertStore, reader: &mut dyn std::io::BufRead) -> Result<()> {
    for cert in rustls_pemfile::certs(reader) {
        let cert = cert.map_err(|e| Error::Transport(format!("bad certificate PEM: {e}")))?;
        store
            .add(cert)
            .map_err(|e| Error::Transport(format!("add root cert failed: {e}")))?;
    }
    Ok(())
}

fn load_root_store(spec: &SslContextSpec) -> Result<RootCertStore> {
    let mut store = if spec.use_system_roots {
        crate::tls::native_roots_without_blocked_ca()
    } else {
        RootCertStore::empty()
    };
    // 内置开发 CA 总是加载（对应 create_miaospeed_ssl_context 的
    // load_verify_locations(cadata=KOIPY_CA_DATA)）。
    add_pem_certs(&mut store, &mut std::io::BufReader::new(KOIPY_CA_DATA.as_bytes()))?;
    for ca_file in &spec.ca_files {
        let file = std::fs::File::open(ca_file).map_err(|e| Error::Io {
            path: ca_file.clone(),
            source: e,
        })?;
        add_pem_certs(&mut store, &mut std::io::BufReader::new(file))?;
    }
    Ok(store)
}

fn load_client_identity(spec: &SslContextSpec) -> Result<Vec<CertificateDer<'static>>> {
    let Some(cert_file) = &spec.client_cert_file else {
        return Ok(Vec::new());
    };
    let file = std::fs::File::open(cert_file).map_err(|e| Error::Io {
        path: cert_file.clone(),
        source: e,
    })?;
    let mut certs = Vec::new();
    for cert in rustls_pemfile::certs(&mut std::io::BufReader::new(file)) {
        let cert = cert.map_err(|e| Error::Transport(format!("bad client certificate: {e}")))?;
        certs.push(cert);
    }
    Ok(certs)
}

fn load_client_key(spec: &SslContextSpec) -> Result<Option<PrivateKeyDer<'static>>> {
    let Some(key_file) = &spec.client_key_file else {
        return Ok(None);
    };
    let file = std::fs::File::open(key_file).map_err(|e| Error::Io {
        path: key_file.clone(),
        source: e,
    })?;
    let key = rustls_pemfile::private_key(&mut std::io::BufReader::new(file))
        .map_err(|e| Error::Transport(format!("bad client key: {e}")))?
        .ok_or_else(|| Error::Transport(format!("no private key found in {}", key_file.display())))?;
    Ok(Some(key))
}

fn signature_schemes() -> Vec<SignatureScheme> {
    rustls::crypto::aws_lc_rs::default_provider()
        .signature_verification_algorithms
        .supported_schemes()
}

/// 完全不校验证书，对应 `verify_mode = CERT_NONE`。
#[derive(Debug)]
struct NoVerifyVerifier;

impl ServerCertVerifier for NoVerifyVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        signature_schemes()
    }
}

/// 校验证书链但不校验主机名，对应 `check_hostname = False` 且仍验证证书。
#[derive(Debug)]
struct NoHostnameVerifier {
    roots: Arc<RootCertStore>,
}

impl ServerCertVerifier for NoHostnameVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if crate::tls::is_blocked_ca(end_entity) || intermediates.iter().any(crate::tls::is_blocked_ca) {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        let parsed = rustls::server::ParsedCertificate::try_from(end_entity)
            .map_err(|_| rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        let algs = flat_verify_algorithms(&signature_algorithms());
        rustls::client::verify_server_cert_signed_by_trust_anchor(&parsed, &self.roots, intermediates, now, &algs)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &signature_algorithms())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &signature_algorithms())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        signature_schemes()
    }
}

fn signature_algorithms() -> Arc<rustls::crypto::WebPkiSupportedAlgorithms> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms)
}

fn flat_verify_algorithms(
    algs: &rustls::crypto::WebPkiSupportedAlgorithms,
) -> Vec<&'static dyn SignatureVerificationAlgorithm> {
    algs.all.to_vec()
}

/// 从 `SslContextSpec` 构建 rustls 客户端配置（对应 Python 的 SSLContext）。
pub fn build_client_config(spec: &SslContextSpec) -> Result<ClientConfig> {
    let roots = load_root_store(spec)?;
    let builder = ClientConfig::builder();

    let want_client = if spec.verify_disabled {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerifyVerifier))
    } else if !spec.check_hostname {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoHostnameVerifier { roots: Arc::new(roots) }))
    } else {
        let verifier = crate::tls::BlockedCaVerifier::new(Arc::new(roots))
            .map_err(|e| Error::Transport(format!("tls verifier setup failed: {e}")))?;
        builder.dangerous().with_custom_certificate_verifier(verifier)
    };

    // mTLS：Python 的 load_cert_chain 在任何 verify 模式下都生效。
    let certs = load_client_identity(spec)?;
    if certs.is_empty() {
        return Ok(want_client.with_no_client_auth());
    }
    // 原版允许只给 certfile（私钥内嵌在证书文件里）；rustls 需要显式 key。
    let key = load_client_key(spec)?
        .ok_or_else(|| Error::Transport("mtls requires a separate clientKeyFile for rustls".to_string()))?;
    want_client
        .with_client_auth_cert(certs, key)
        .map_err(|e| Error::Transport(format!("client auth setup failed: {e}")))
}

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

/// 对应 `MiaoSpeedWSTransport`。
#[derive(Debug, Clone)]
pub struct MiaoSpeedWsTransport {
    pub endpoint: MiaoSpeedEndpoint,
    pub tls_config: MiaoSpeedTlsConfig,
    pub ws_scheme: String,
    pub ssl_param: SslParam,
}

impl MiaoSpeedWsTransport {
    pub fn from_slave(slave: &MiaoSpeedSlave) -> Result<Self> {
        let endpoint = MiaoSpeedEndpoint::from_slave(slave)?;
        let tls_config = MiaoSpeedTlsConfig::from_slave(slave);
        let factory = MiaoSpeedSslContextFactory {
            tls_config: &tls_config,
            host: &endpoint.host,
        };
        let ws_scheme = factory.scheme().to_string();
        let ssl_param = factory.create_ssl_param()?;
        Ok(Self {
            endpoint,
            tls_config,
            ws_scheme,
            ssl_param,
        })
    }

    pub fn host(&self) -> String {
        self.endpoint.url_host()
    }

    pub fn port(&self) -> i64 {
        self.endpoint.port
    }

    pub fn path(&self) -> &str {
        &self.endpoint.path
    }

    pub fn url(&self) -> String {
        self.endpoint.ws_url(&self.ws_scheme)
    }
}

/// 对应 `MiaoSpeedReverseTransport`：任务由后端拨入的连接承载。
#[derive(Debug, Clone)]
pub struct MiaoSpeedReverseTransport {
    pub slave_id: String,
    reverse_tls: bool,
    pub ssl_param: SslParam,
    pub ws_scheme: String,
}

impl MiaoSpeedReverseTransport {
    pub fn from_slave(slave: &MiaoSpeedSlave) -> Self {
        let reverse_tls = slave.reverseTLS;
        Self {
            slave_id: slave.transport_key(),
            reverse_tls,
            ssl_param: SslParam::Off,
            ws_scheme: if reverse_tls { "wss" } else { "ws" }.to_string(),
        }
    }

    /// 反向模式下 TLS 描述的是 koipy 侧监听器，只影响 scheme 类逻辑。
    pub fn tls_config(&self) -> MiaoSpeedTlsConfig {
        MiaoSpeedTlsConfig {
            tls: self.reverse_tls,
            mtls: false,
            skip_cert_verify: false,
            ..Default::default()
        }
    }

    pub fn host(&self) -> &'static str {
        "reverse"
    }

    pub fn port(&self) -> i64 {
        0
    }

    pub fn path(&self) -> &'static str {
        "/"
    }

    pub fn url(&self) -> String {
        format!("{}://{} (reverse)", self.ws_scheme, self.slave_id)
    }
}

/// 对应 `MiaoSpeedTransport` Protocol 的两种实现。
#[derive(Debug, Clone)]
pub enum MiaoSpeedTransport {
    Ws(Box<MiaoSpeedWsTransport>),
    Reverse(Box<MiaoSpeedReverseTransport>),
}

impl MiaoSpeedTransport {
    pub fn is_reverse(&self) -> bool {
        matches!(self, MiaoSpeedTransport::Reverse(_))
    }

    pub fn ws_scheme(&self) -> &str {
        match self {
            MiaoSpeedTransport::Ws(t) => &t.ws_scheme,
            MiaoSpeedTransport::Reverse(t) => &t.ws_scheme,
        }
    }

    pub fn ssl_param(&self) -> &SslParam {
        match self {
            MiaoSpeedTransport::Ws(t) => &t.ssl_param,
            MiaoSpeedTransport::Reverse(t) => &t.ssl_param,
        }
    }

    pub fn host(&self) -> String {
        match self {
            MiaoSpeedTransport::Ws(t) => t.host(),
            MiaoSpeedTransport::Reverse(t) => t.host().to_string(),
        }
    }

    pub fn port(&self) -> i64 {
        match self {
            MiaoSpeedTransport::Ws(t) => t.port(),
            MiaoSpeedTransport::Reverse(t) => t.port(),
        }
    }

    pub fn path(&self) -> String {
        match self {
            MiaoSpeedTransport::Ws(t) => t.path().to_string(),
            MiaoSpeedTransport::Reverse(t) => t.path().to_string(),
        }
    }

    pub fn url(&self) -> String {
        match self {
            MiaoSpeedTransport::Ws(t) => t.url(),
            MiaoSpeedTransport::Reverse(t) => t.url(),
        }
    }

    /// 对应 `connect`：拨出连接（反向传输走反向池借一条后端拨入的连接）。
    ///
    /// 返回 [`TaskSocket`]：反向连接由池管理（借/还），不能像拨出连接那样直接
    /// 关掉，所以两种形态要一起封装。
    pub async fn open(&self, headers: &[(String, String)]) -> Result<TaskSocket> {
        match self {
            MiaoSpeedTransport::Ws(t) => {
                // 从配置获取 HTTP 代理
                let proxy = std::env::var("KOIPY_HTTP_PROXY").ok();
                let url = t.url();
                let socket = tokio::time::timeout(
                    std::time::Duration::from_secs(30),
                    dial_ws(&url, &t.ssl_param, headers, proxy.as_deref()),
                )
                .await
                .map_err(|_| Error::Transport("WebSocket connection timed out after 30 seconds".into()))??;
                Ok(TaskSocket::Dialed(Box::new(socket)))
            }
            MiaoSpeedTransport::Reverse(t) => {
                let lease = crate::miaospeed::reverse_pool::global_pool()
                    .acquire(&t.slave_id, crate::miaospeed::reverse_pool::ACQUIRE_TIMEOUT)
                    .await
                    .map_err(|e| Error::Transport(e.to_string()))?;
                Ok(TaskSocket::Reverse(Box::new(lease)))
            }
        }
    }
}

/// 任务看到的一帧（拨出连接与反向连接统一口径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketFrame {
    Text(String),
    Binary,
    /// 连接关闭（对端关闭 / 传输层报错）。
    ///
    /// 原版 `_receive_result` 收到 CLOSED/ERROR 帧时抛 `BackendConnectionError(ws_conn_err6)`。
    Closed,
    /// 读窗口内一帧都没等到（空闲保护超时）。
    ///
    /// 原版是 `asyncio.TimeoutError` → `ws_conn_err4 + port`，与「断开」是两条不同文案，
    /// 所以这里必须和 [`SocketFrame::Closed`] 分开，不能合并。
    Timeout,
    /// 用户点了中止。
    Cancelled,
}

/// 一次任务用的连接：要么是本侧拨出的 WebSocket，要么是从反向池借来的一条。
///
/// 生命周期语义差别很大，所以必须封装：
/// - 拨出连接跑完要发 1001 GOING_AWAY 关闭帧；
/// - 反向连接跑完是**归还**（`release`），关掉会让后端重拨。
pub enum TaskSocket {
    /// 本侧拨出的连接（`WebSocketStream` 体积较大，装箱避免枚举整体变胖）。
    Dialed(Box<WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>>),
    Reverse(Box<crate::miaospeed::reverse_pool::SessionLease>),
}

impl std::fmt::Debug for TaskSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TaskSocket::Dialed(_) => f.write_str("TaskSocket::Dialed"),
            TaskSocket::Reverse(lease) => f.debug_tuple("TaskSocket::Reverse").field(lease).finish(),
        }
    }
}

impl TaskSocket {
    pub fn is_reverse(&self) -> bool {
        matches!(self, TaskSocket::Reverse(_))
    }

    pub async fn send_text(&mut self, text: String) -> Result<()> {
        match self {
            TaskSocket::Dialed(ws) => {
                use futures_util::SinkExt;
                ws.send(tokio_tungstenite::tungstenite::Message::text(text))
                    .await
                    .map_err(|e| Error::Transport(format!("send request failed: {e}")))
            }
            TaskSocket::Reverse(lease) => lease.session().send_str(text).await.map_err(Error::Transport),
        }
    }

    /// 读下一帧。`timeout` 为 `None` 表示不设总时限（反向连接仍有自己的读窗口）。
    pub async fn recv(
        &mut self,
        timeout: Option<std::time::Duration>,
        cancel: Option<&mut tokio::sync::mpsc::UnboundedReceiver<()>>,
    ) -> SocketFrame {
        match self {
            TaskSocket::Dialed(ws) => {
                use futures_util::StreamExt;
                let next = async {
                    match ws.next().await {
                        Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => {
                            SocketFrame::Text(text.to_string())
                        }
                        Some(Ok(tokio_tungstenite::tungstenite::Message::Binary(_))) => SocketFrame::Binary,
                        Some(Ok(_)) => SocketFrame::Binary,
                        Some(Err(_)) | None => SocketFrame::Closed,
                    }
                };
                let read = async {
                    match timeout {
                        Some(limit) => tokio::time::timeout(limit, next).await.unwrap_or(SocketFrame::Timeout),
                        None => next.await,
                    }
                };
                match cancel {
                    Some(rx) => tokio::select! {
                        frame = read => frame,
                        _ = rx.recv() => SocketFrame::Cancelled,
                    },
                    None => read.await,
                }
            }
            TaskSocket::Reverse(lease) => {
                let session = lease.session();
                // `Session::receive(Some(_))` 把「超时」和「通道关闭」都压成 None，
                // 这里要区分两者（对应原版 TimeoutError 与 CLOSED 帧两条错误文案），
                // 所以自己套一层 timeout。
                let next = async {
                    match session.receive(None).await {
                        Some(crate::miaospeed::reverse_pool::SessionFrame::Text(text)) => SocketFrame::Text(text),
                        Some(crate::miaospeed::reverse_pool::SessionFrame::Binary) => SocketFrame::Binary,
                        Some(crate::miaospeed::reverse_pool::SessionFrame::Closed) | None => SocketFrame::Closed,
                    }
                };
                let read = async {
                    match timeout {
                        Some(limit) => tokio::time::timeout(limit, next).await.unwrap_or(SocketFrame::Timeout),
                        None => next.await,
                    }
                };
                match cancel {
                    Some(rx) => tokio::select! {
                        frame = read => frame,
                        _ = rx.recv() => SocketFrame::Cancelled,
                    },
                    None => read.await,
                }
            }
        }
    }

    /// 正常收尾：拨出连接发 1001 关闭帧，反向连接归还给池。
    pub async fn finish_clean(self) {
        match self {
            TaskSocket::Dialed(ws) => {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), close_dialed(*ws)).await;
            }
            TaskSocket::Reverse(mut lease) => lease.release(),
        }
    }

    /// 异常收尾（取消 / 协议错误）：拨出连接也发 GOING_AWAY，反向连接直接关闭
    /// 且不归还 —— 后端可能还在跑这个被放弃的请求，它的迟到帧会被当成下一个
    /// 任务的应答。
    pub async fn abort(self) {
        match self {
            TaskSocket::Dialed(ws) => {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), close_dialed(*ws)).await;
            }
            TaskSocket::Reverse(mut lease) => {
                lease
                    .close(tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away)
                    .await;
            }
        }
    }
}

/// 拨出连接的收尾：显式发 1001 GOING_AWAY。
///
/// 直接 `close()` 发的是**不带状态码**的关闭帧，Go 后端（gorilla/websocket）
/// 会记成 `close 1005 (no status)`；原版这里是 1001 + 原因文本。
async fn close_dialed(mut ws: WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>) {
    use futures_util::SinkExt;
    let frame = tokio_tungstenite::tungstenite::protocol::CloseFrame {
        code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away,
        reason: "(EOF)The connection is closed by the peer.".into(),
    };
    if ws
        .send(tokio_tungstenite::tungstenite::Message::Close(Some(frame)))
        .await
        .is_ok()
    {
        let _ = ws.close(None).await;
    }
}

/// 对应 `create_miaospeed_transport`：唯一决定「拨出」还是「反向」的地方。
pub fn create_miaospeed_transport(slave: &MiaoSpeedSlave) -> Result<MiaoSpeedTransport> {
    if slave.is_reverse() {
        Ok(MiaoSpeedTransport::Reverse(Box::new(
            MiaoSpeedReverseTransport::from_slave(slave),
        )))
    } else {
        Ok(MiaoSpeedTransport::Ws(Box::new(MiaoSpeedWsTransport::from_slave(
            slave,
        )?)))
    }
}

async fn http_connect_tunnel(
    proxy_addr: &str,
    target_host: &str,
    target_port: u16,
    auth: Option<(&str, &str)>,
) -> Result<tokio::net::TcpStream> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(proxy_addr)
        .await
        .map_err(|e| Error::Transport(format!("proxy connect failed: {}", e)))?;

    let mut request = format!(
        "CONNECT {}:{} HTTP/1.1\r\nHost: {}:{}\r\nConnection: keep-alive\r\n",
        target_host, target_port, target_host, target_port
    );

    if let Some((username, password)) = auth {
        let auth_str = format!("{}:{}", username, password);
        let encoded = base64_encode(&auth_str);
        request.push_str(&format!("Proxy-Authorization: Basic {}\r\n", encoded));
    }

    request.push_str("\r\n");

    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| Error::Transport(format!("send CONNECT failed: {}", e)))?;
    stream
        .flush()
        .await
        .map_err(|e| Error::Transport(format!("flush failed: {}", e)))?;

    let mut buf = vec![0u8; 1024];
    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| Error::Transport(format!("read response failed: {}", e)))?;

    if n == 0 {
        return Err(Error::Transport("proxy closed connection".to_string()));
    }

    let response = String::from_utf8_lossy(&buf[..n]);
    let status_line = response.lines().next().unwrap_or("");

    if !status_line.contains("200") && !status_line.contains("201") {
        return Err(Error::Transport(format!("proxy rejected: {}", status_line)));
    }

    if !response.contains("\r\n\r\n") {
        let mut temp_buf = [0u8; 512];
        loop {
            let n = stream
                .read(&mut temp_buf)
                .await
                .map_err(|e| Error::Transport(format!("read headers failed: {}", e)))?;
            if n == 0 {
                break;
            }
            if String::from_utf8_lossy(&temp_buf[..n]).contains("\r\n\r\n") {
                break;
            }
        }
    }

    Ok(stream)
}

/// Base64 编码（用于代理认证）
fn base64_encode(input: &str) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = input.as_bytes();
    let mut output = String::new();

    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);

        let c0 = (b0 >> 2) & 0x3f;
        let c1 = ((b0 & 0x03) << 4) | ((b1 >> 4) & 0x0f);
        let c2 = ((b1 & 0x0f) << 2) | ((b2 >> 6) & 0x03);
        let c3 = b2 & 0x3f;

        output.push(ALPHABET[c0 as usize] as char);
        output.push(ALPHABET[c1 as usize] as char);

        if chunk.len() > 1 {
            output.push(ALPHABET[c2 as usize] as char);
        } else {
            output.push('=');
        }

        if chunk.len() > 2 {
            output.push(ALPHABET[c3 as usize] as char);
        } else {
            output.push('=');
        }
    }

    output
}

async fn dial_ws(
    url: &str,
    ssl_param: &SslParam,
    headers: &[(String, String)],
    proxy_url: Option<&str>,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    // 如果需要通过代理连接，先建立隧道
    if let Some(proxy) = proxy_url {
        // 解析 URL 获取目标主机和端口
        let parsed = url::Url::parse(url).map_err(|e| Error::Transport(format!("invalid ws url: {}", e)))?;
        let target_host = parsed
            .host_str()
            .ok_or_else(|| Error::Transport("missing host in ws url".to_string()))?;
        let target_port = parsed
            .port()
            .unwrap_or(if url.starts_with("wss://") { 443 } else { 80 });

        // 解析代理 URL 获取代理地址和认证信息
        let proxy_parsed = url::Url::parse(proxy).map_err(|e| Error::Transport(format!("invalid proxy url: {}", e)))?;
        let proxy_host = proxy_parsed
            .host_str()
            .ok_or_else(|| Error::Transport("missing host in proxy url".to_string()))?;
        let proxy_port = proxy_parsed
            .port()
            .ok_or_else(|| Error::Transport("missing port in proxy url".to_string()))?;
        let proxy_addr = format!("{}:{}", proxy_host, proxy_port);

        let auth = if proxy_parsed.username().is_empty() {
            None
        } else {
            Some((proxy_parsed.username(), proxy_parsed.password().unwrap_or("")))
        };

        // 建立 HTTP CONNECT 隧道
        let _tcp_stream = http_connect_tunnel(&proxy_addr, target_host, target_port, auth).await?;

        // 注：隧道已建立但后续 tungstenite 使用 URL 直接连接，隧道对应的流在此处被丢弃
        // TODO: 改进为直接使用建立的 TCP 流做 WebSocket 握手（目前通过 URL 重新连接）
        let mut request = url
            .into_client_request()
            .map_err(|e| Error::Transport(format!("invalid ws request: {e}")))?;
        for (name, value) in headers {
            let header_name = tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes())
                .map_err(|e| Error::Transport(format!("invalid header name: {e}")))?;
            let header_value = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(value)
                .map_err(|e| Error::Transport(format!("invalid header value: {e}")))?;
            request.headers_mut().insert(header_name, header_value);
        }

        let connector = match (url.starts_with("wss://"), ssl_param) {
            (false, _) => None,
            (true, SslParam::Off) => {
                let config = build_client_config(&SslContextSpec {
                    verify_disabled: true,
                    ..Default::default()
                })?;
                Some(tokio_tungstenite::Connector::Rustls(Arc::new(config)))
            }
            (true, SslParam::Context(spec)) => {
                let config = build_client_config(spec)?;
                Some(tokio_tungstenite::Connector::Rustls(Arc::new(config)))
            }
        };

        // 使用已建立的 TCP 流进行 WebSocket 连接
        let (stream, _response) = tokio_tungstenite::connect_async_tls_with_config(request, None, false, connector)
            .await
            .map_err(|e| Error::Transport(format!("ws connect failed: {e}")))?;
        Ok(stream)
    } else {
        // 无代理，直接连接
        let mut request = url
            .into_client_request()
            .map_err(|e| Error::Transport(format!("invalid ws request: {e}")))?;
        for (name, value) in headers {
            let header_name = tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes())
                .map_err(|e| Error::Transport(format!("invalid header name: {e}")))?;
            let header_value = tokio_tungstenite::tungstenite::http::HeaderValue::from_str(value)
                .map_err(|e| Error::Transport(format!("invalid header value: {e}")))?;
            request.headers_mut().insert(header_name, header_value);
        }

        let connector = match (url.starts_with("wss://"), ssl_param) {
            (false, _) => None,
            (true, SslParam::Off) => {
                let config = build_client_config(&SslContextSpec {
                    verify_disabled: true,
                    ..Default::default()
                })?;
                Some(tokio_tungstenite::Connector::Rustls(Arc::new(config)))
            }
            (true, SslParam::Context(spec)) => {
                let config = build_client_config(spec)?;
                Some(tokio_tungstenite::Connector::Rustls(Arc::new(config)))
            }
        };

        let (stream, _response) = tokio_tungstenite::connect_async_tls_with_config(request, None, false, connector)
            .await
            .map_err(|e| Error::Transport(format!("ws connect failed: {e}")))?;
        Ok(stream)
    }
}
