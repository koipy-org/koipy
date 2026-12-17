//! Opens and manages direct and reverse Miaospeed connections.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rand::Rng;
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, SignatureVerificationAlgorithm, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio_tungstenite::WebSocketStream;

use crate::config::model::MiaoSpeedSlave;
use crate::error::{Error, Result};

/// Returns the user agent for backend requests.
pub fn default_user_agent() -> String {
    format!("koipy/{} curl/7.81.0", crate::VERSION)
}

/// Uses `SSL_CERT_FILE` when set or the bundled CA file otherwise.
pub fn default_tls_ca_data() -> PathBuf {
    if let Some(p) = std::env::var_os("SSL_CERT_FILE") {
        return PathBuf::from(p);
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("resources/certs/tls-ca-bundle.pem")
}

/// Bundled certificate authority data.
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

/// Checks whether an address identifies a local endpoint.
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

/// IPv4 ranges classified as private.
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

/// IPv6 ranges classified as private.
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

/// Address and connection settings for a Miaospeed endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MiaoSpeedEndpoint {
    pub host: String,
    pub port: i64,
    pub path: String,
}

impl MiaoSpeedEndpoint {
    pub fn from_slave(slave: &MiaoSpeedSlave) -> Result<Self> {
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

        match address.rfind(':') {
            Some(idx) => Ok((&address[..idx], &address[idx + 1..])),
            None => Err(Error::Transport(format!("can not parse address: {address_display}"))),
        }
    }

    /// Normalizes the WebSocket request path.
    pub fn normalize_path(path: Option<&str>) -> String {
        let normalized = path.unwrap_or("/");
        let normalized = if normalized.is_empty() { "/" } else { normalized };
        let normalized = normalized.trim();
        let normalized = if normalized.is_empty() { "/" } else { normalized };
        format!("/{}", normalized.strip_prefix('/').unwrap_or(normalized))
    }

    /// Formats a host for use in a URL.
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

/// TLS settings for a Miaospeed connection.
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

    /// Resolves a TLS resource file path.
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

/// Parameters for building a TLS client context.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SslContextSpec {
    /// Indicates whether to check the server hostname.
    pub check_hostname: bool,
    /// Indicates whether certificate verification is disabled.
    pub verify_disabled: bool,
    /// 基础上下文回落到 `PROTOCOL_TLS_CLIENT`（bundle 缺失）时加载系统根。
    pub use_system_roots: bool,
    /// `load_verify_locations(cafile=...)`：bundle 文件与自定义 CA。
    pub ca_files: Vec<PathBuf>,
    pub client_cert_file: Option<PathBuf>,
    pub client_key_file: Option<PathBuf>,
}

/// TLS parameters for a backend connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SslParam {
    Off,
    Context(SslContextSpec),
}

/// Builds TLS settings for Miaospeed transports.
#[derive(Debug)]
pub struct MiaoSpeedSslContextFactory<'a> {
    pub tls_config: &'a MiaoSpeedTlsConfig,
    pub host: &'a str,
}

impl MiaoSpeedSslContextFactory<'_> {
    pub fn scheme(&self) -> &'static str {
        if self.tls_config.tls { "wss" } else { "ws" }
    }

    /// Resolves TLS parameters for an endpoint.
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

/// Certificate verifier for connections with verification disabled.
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

/// Certificate verifier for connections without hostname checks.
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

/// Builds the TLS client configuration for a backend.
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

    let certs = load_client_identity(spec)?;
    if certs.is_empty() {
        return Ok(want_client.with_no_client_auth());
    }
    // Read the private key from the certificate file when no key path is set.
    let key = load_client_key(spec)?
        .ok_or_else(|| Error::Transport("mtls requires a separate clientKeyFile for rustls".to_string()))?;
    want_client
        .with_client_auth_cert(certs, key)
        .map_err(|e| Error::Transport(format!("client auth setup failed: {e}")))
}

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

/// Direct WebSocket transport for Miaospeed requests.
#[derive(Clone)]
pub struct MiaoSpeedWsTransport {
    proxy: Option<String>,
    pub endpoint: MiaoSpeedEndpoint,
    pub tls_config: MiaoSpeedTlsConfig,
    pub ws_scheme: String,
    pub ssl_param: SslParam,
}

impl std::fmt::Debug for MiaoSpeedWsTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MiaoSpeedWsTransport")
            .field("scheme", &self.ws_scheme)
            .field("port", &self.endpoint.port)
            .field("proxy_enabled", &self.proxy.is_some())
            .finish_non_exhaustive()
    }
}

impl MiaoSpeedWsTransport {
    pub fn from_slave(slave: &MiaoSpeedSlave) -> Result<Self> {
        let proxy = slave
            .proxy
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .or_else(|| std::env::var("KOIPY_HTTP_PROXY").ok().filter(|v| !v.trim().is_empty()));
        let endpoint = MiaoSpeedEndpoint::from_slave(slave)?;
        let tls_config = MiaoSpeedTlsConfig::from_slave(slave);
        let factory = MiaoSpeedSslContextFactory {
            tls_config: &tls_config,
            host: &endpoint.host,
        };
        let ws_scheme = factory.scheme().to_string();
        let ssl_param = factory.create_ssl_param()?;
        Ok(Self {
            proxy,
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

/// Transport backed by a pooled reverse connection.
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

/// Connection interface shared by direct and reverse transports.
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

    /// Opens a connection to the configured endpoint.
    pub async fn open(&self, headers: &[(String, String)]) -> Result<TaskSocket> {
        match self {
            Self::Ws(t) => t.dial(headers, Duration::from_secs(15), true).await,
            Self::Reverse(_) => {
                self.open_with_timeout(headers, super::reverse_pool::ACQUIRE_TIMEOUT)
                    .await
            }
        }
    }

    pub async fn open_with_timeout(
        &self,
        headers: &[(String, String)],
        timeout: std::time::Duration,
    ) -> Result<TaskSocket> {
        match self {
            MiaoSpeedTransport::Ws(t) => t.dial(headers, timeout, false).await,
            MiaoSpeedTransport::Reverse(t) => {
                let lease = crate::miaospeed::reverse_pool::global_pool()
                    .acquire(&t.slave_id, timeout)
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
    /// Indicates that the connection has closed.
    Closed,
    /// Indicates that the operation exceeded its deadline.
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
                // Apply the timeout separately to distinguish a deadline from a closed channel.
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
                close_dialed(*ws).await;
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
                close_dialed(*ws).await;
            }
            TaskSocket::Reverse(mut lease) => {
                lease
                    .close(tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away)
                    .await;
            }
        }
    }
}

/// Closes an outgoing connection.
async fn close_dialed(mut ws: WebSocketStream<MaybeTlsStream<TcpStream>>) {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

    let close = async {
        ws.close(Some(CloseFrame {
            code: CloseCode::Away,
            reason: "(EOF)The connection is closed by the peer.".into(),
        }))
        .await?;
        while let Some(frame) = ws.next().await {
            if matches!(frame?, Message::Close(_)) {
                break;
            }
        }
        Ok::<_, WsError>(())
    };
    match tokio::time::timeout(Duration::from_secs(2), close).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::debug!(%error, "Backend WebSocket close failed"),
        Err(_) => tracing::debug!("Backend WebSocket close timed out"),
    }
}

/// Chooses the transport for the configured backend.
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

struct DialFailure {
    error: Error,
    transient: bool,
}

impl From<Error> for DialFailure {
    fn from(error: Error) -> Self {
        Self {
            error,
            transient: false,
        }
    }
}

struct DialAttempt {
    deadline: Instant,
    timeout: Duration,
    number: u8,
}

impl DialAttempt {
    async fn stage<T, E: Into<WsError>>(
        &self,
        stage: &'static str,
        operation: impl Future<Output = std::result::Result<T, E>>,
    ) -> std::result::Result<T, DialFailure> {
        use std::io::ErrorKind;
        let start = Instant::now();
        let result = tokio::time::timeout_at(self.deadline, operation).await;
        tracing::debug!(
            stage,
            attempt = self.number,
            elapsed_ms = start.elapsed().as_millis(),
            success = matches!(&result, Ok(Ok(_))),
            "Backend connection stage finished"
        );
        match result {
            Ok(Ok(value)) => Ok(value),
            Err(_) => Err(DialFailure {
                error: Error::Transport(format!(
                    "{stage} timed out after {:?} (total connection budget)",
                    self.timeout
                )),
                transient: true,
            }),
            Ok(Err(err)) => {
                let err = err.into();
                let transient = match &err {
                    WsError::Io(e) => matches!(
                        e.kind(),
                        ErrorKind::TimedOut
                            | ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionAborted
                            | ErrorKind::BrokenPipe
                            | ErrorKind::UnexpectedEof
                    ),
                    WsError::Protocol(tokio_tungstenite::tungstenite::error::ProtocolError::HandshakeIncomplete) => {
                        true
                    }
                    _ => false,
                };
                Err(DialFailure {
                    error: Error::Transport(format!("{stage} failed: {err}")),
                    transient,
                })
            }
        }
    }
}

impl MiaoSpeedWsTransport {
    async fn dial(&self, headers: &[(String, String)], timeout: Duration, retry: bool) -> Result<TaskSocket> {
        let mut number = 1;
        loop {
            let attempt = DialAttempt {
                deadline: Instant::now() + timeout,
                timeout,
                number,
            };
            match self.dial_once(headers, &attempt).await {
                Ok(socket) => return Ok(socket),
                Err(failure) if retry && number == 1 && failure.transient => {
                    let delay_ms = rand::thread_rng().gen_range(300..=800);
                    tracing::warn!(error = %failure.error, port = self.port(), delay_ms, "Retrying backend connection");
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    number += 1;
                }
                Err(failure) => return Err(failure.error),
            }
        }
    }

    async fn dial_once(
        &self,
        headers: &[(String, String)],
        attempt: &DialAttempt,
    ) -> std::result::Result<TaskSocket, DialFailure> {
        use tokio_tungstenite::tungstenite::{
            client::IntoClientRequest,
            http::{HeaderName, HeaderValue},
        };

        let mut request = self
            .url()
            .into_client_request()
            .map_err(|e| Error::Transport(format!("invalid ws request: {e}")))?;
        for (name, value) in headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|e| Error::Transport(format!("invalid header name: {e}")))?;
            let value =
                HeaderValue::from_str(value).map_err(|e| Error::Transport(format!("invalid header value: {e}")))?;
            request.headers_mut().insert(name, value);
        }
        let port = u16::try_from(self.port())
            .ok()
            .filter(|p| *p != 0)
            .ok_or_else(|| Error::Transport("invalid backend port".into()))?;
        let proxy = self
            .proxy
            .as_deref()
            .map(|raw| {
                url::Url::parse(raw.trim())
                    .ok()
                    .filter(|url| url.scheme() == "http" && url.host().is_some())
                    .ok_or_else(|| Error::Transport("invalid HTTP proxy URL".into()))
            })
            .transpose()?;
        let (host, dial_port) = match &proxy {
            Some(url) => (
                url.host_str().unwrap_or_default().trim_matches(['[', ']']),
                url.port().unwrap_or(80),
            ),
            None => (self.endpoint.host.as_str(), port),
        };
        let addresses = attempt
            .stage("DNS lookup", tokio::net::lookup_host((host, dial_port)))
            .await?
            .collect::<Vec<_>>();
        tracing::debug!(
            attempt = attempt.number,
            port = dial_port,
            proxy = proxy.is_some(),
            ipv4 = addresses.iter().filter(|addr| addr.is_ipv4()).count(),
            ipv6 = addresses.iter().filter(|addr| addr.is_ipv6()).count(),
            "Connecting to backend endpoint"
        );
        let mut tcp = attempt
            .stage("TCP connect", TcpStream::connect(addresses.as_slice()))
            .await?;
        if let Ok(peer) = tcp.peer_addr() {
            tracing::debug!(
                ipv4 = peer.is_ipv4(),
                port = peer.port(),
                proxy = proxy.is_some(),
                attempt = attempt.number,
                "Connected to backend endpoint"
            );
        }
        if let Some(proxy) = proxy {
            let target = format!("{}:{port}", self.host());
            attempt
                .stage("HTTP CONNECT", http_connect_tunnel(&mut tcp, &target, &proxy))
                .await?;
        }
        let stream = if self.ws_scheme == "wss" {
            let config = match &self.ssl_param {
                SslParam::Off => build_client_config(&SslContextSpec {
                    verify_disabled: true,
                    ..Default::default()
                })?,
                SslParam::Context(spec) => build_client_config(spec)?,
            };
            let name = ServerName::try_from(self.endpoint.host.clone())
                .map_err(|_| Error::Transport("invalid TLS server name".into()))?;
            let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
            MaybeTlsStream::Rustls(attempt.stage("TLS handshake", connector.connect(name, tcp)).await?)
        } else {
            MaybeTlsStream::Plain(tcp)
        };
        let (socket, _) = attempt
            .stage("WebSocket handshake", tokio_tungstenite::client_async(request, stream))
            .await?;
        Ok(TaskSocket::Dialed(Box::new(socket)))
    }
}

async fn http_connect_tunnel(stream: &mut TcpStream, target: &str, proxy: &url::Url) -> std::io::Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use percent_encoding::percent_decode_str;
    use std::io::{Error, ErrorKind};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if !proxy.username().is_empty() {
        let credentials = format!("{}:{}", proxy.username(), proxy.password().unwrap_or_default());
        let encoded = STANDARD.encode(percent_decode_str(&credentials).collect::<Vec<_>>());
        request.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    let mut buf = [0; 1024];
    while !response.ends_with(b"\r\n\r\n") {
        if response.len() >= 16384 {
            return Err(Error::new(ErrorKind::InvalidData, "proxy headers too large"));
        }
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            return Err(Error::new(ErrorKind::UnexpectedEof, "proxy closed connection"));
        }
        response.extend_from_slice(&buf[..n]);
    }
    let response = String::from_utf8_lossy(&response);
    let mut fields = response.lines().next().unwrap_or_default().split_ascii_whitespace();
    if !matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err(Error::new(ErrorKind::InvalidData, "invalid proxy response"));
    }
    match fields.next().and_then(|s| s.parse::<u16>().ok()) {
        Some(200..=299) => Ok(()),
        Some(status) => Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("proxy returned HTTP {status}"),
        )),
        None => Err(Error::new(ErrorKind::InvalidData, "invalid proxy status")),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn retries_a_stalled_upgrade_once_before_sending() {
        use futures_util::StreamExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let transport = MiaoSpeedWsTransport::from_slave(&MiaoSpeedSlave {
            address: Some(listener.local_addr().unwrap().to_string()),
            tls: false,
            ..Default::default()
        })
        .unwrap();
        let server = tokio::spawn(async move {
            let (_stalled, _) = listener.accept().await.unwrap();
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            assert_eq!(ws.next().await.unwrap().unwrap(), Message::text("request"));
            assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
        });
        let mut socket = transport.dial(&[], Duration::from_millis(300), true).await.unwrap();
        socket.send_text("request".into()).await.unwrap();
        socket.finish_clean().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn identifies_stalled_tls_and_websocket_handshakes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        for (tls, stage) in [(true, "TLS handshake"), (false, "WebSocket handshake")] {
            let transport = create_miaospeed_transport(&MiaoSpeedSlave {
                address: Some(listener.local_addr().unwrap().to_string()),
                tls,
                skipCertVerify: true,
                ..Default::default()
            })
            .unwrap();
            let error = transport
                .open_with_timeout(&[], Duration::from_millis(250))
                .await
                .unwrap_err();
            assert!(error.to_string().contains(&format!("{stage} timed out")), "{error}");
        }
    }

    #[tokio::test]
    async fn rejected_upgrade_does_not_retry() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let transport = create_miaospeed_transport(&MiaoSpeedSlave {
            address: Some(listener.local_addr().unwrap().to_string()),
            tls: false,
            ..Default::default()
        })
        .unwrap();
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            stream
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        };
        let (_, result) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(server, transport.open(&[]))
        })
        .await
        .unwrap();
        assert!(result.unwrap_err().to_string().contains("403"));
    }

    #[tokio::test]
    async fn websocket_uses_the_authenticated_connect_tunnel() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let transport = create_miaospeed_transport(&MiaoSpeedSlave {
            address: Some("backend.invalid:443".into()),
            proxy: Some(format!("http://user:pass@{}", proxy.local_addr().unwrap())),
            tls: false,
            ..Default::default()
        })
        .unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = proxy.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.starts_with("CONNECT backend.invalid:443 HTTP/1.1\r\n"));
            assert!(request.contains("Proxy-Authorization: Basic dXNlcjpwYXNz\r\n"));
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r").await.unwrap();
            tokio::task::yield_now().await;
            stream.write_all(b"\n").await.unwrap();
            tokio_tungstenite::accept_async(stream).await.unwrap();
        });
        let _socket = transport.open_with_timeout(&[], Duration::from_secs(2)).await.unwrap();
        server.await.unwrap();
    }
}
