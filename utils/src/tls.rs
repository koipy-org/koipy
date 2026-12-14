//! Provides shared TLS settings for network clients.

use std::sync::{Arc, OnceLock};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme,
};

/// 需要拒绝的 CA 品牌标识（按 ASCII 大小写不敏感匹配）。
const BLOCKED_CA_MARKERS: [&[u8]; 2] = [b"emsign", b"emudhra"];

fn contains_ascii_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// 证书是否属于 eMudhra / emSign 体系（subject 或 issuer 命中品牌串）。
pub fn is_blocked_ca(cert: &CertificateDer<'_>) -> bool {
    let der = cert.as_ref();
    BLOCKED_CA_MARKERS
        .iter()
        .any(|marker| contains_ascii_ignore_case(der, marker))
}

/// 加载系统根证书，并剔除 eMudhra / emSign 的根。
pub fn native_roots_without_blocked_ca() -> RootCertStore {
    let mut store = RootCertStore::empty();
    let loaded = rustls_native_certs::load_native_certs();
    for cert in loaded.certs {
        if is_blocked_ca(&cert) {
            tracing::warn!("ignoring untrusted CA root (eMudhra/emSign)");
            continue;
        }
        if let Err(e) = store.add(cert) {
            tracing::debug!("skip unusable system root: {e}");
        }
    }
    store
}

/// 在默认链验证之外，额外拒绝任何带 eMudhra / emSign 中间 CA 的链。
#[derive(Debug)]
pub struct BlockedCaVerifier {
    inner: Arc<WebPkiServerVerifier>,
}

impl BlockedCaVerifier {
    pub fn new(roots: Arc<RootCertStore>) -> Result<Arc<Self>, TlsError> {
        let inner = WebPkiServerVerifier::builder(roots)
            .build()
            .map_err(|e| TlsError::General(format!("build webpki verifier failed: {e}")))?;
        Ok(Arc::new(Self { inner }))
    }
}

impl ServerCertVerifier for BlockedCaVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if is_blocked_ca(end_entity) || intermediates.iter().any(is_blocked_ca) {
            return Err(TlsError::InvalidCertificate(CertificateError::UnknownIssuer));
        }
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

static REQWEST_TLS_CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();

/// 供 reqwest 使用的 rustls 配置：剔除屏蔽 CA 的系统根 + 链级拦截 + HTTP/2 ALPN。
///
/// reqwest 默认走 `rustls-platform-verifier`，无法从中删除根证书，只能用
/// `ClientBuilder::tls_backend_preconfigured` 整体替换 TLS 后端。替换后 reqwest
/// 不再补 ALPN，必须在这里显式声明，否则协商不到 h2。
pub fn reqwest_tls_config() -> Arc<ClientConfig> {
    REQWEST_TLS_CONFIG
        .get_or_init(|| {
            let roots = native_roots_without_blocked_ca();
            let mut config = match BlockedCaVerifier::new(Arc::new(roots.clone())) {
                Ok(verifier) => ClientConfig::builder()
                    .dangerous()
                    .with_custom_certificate_verifier(verifier)
                    .with_no_client_auth(),
                Err(e) => {
                    tracing::error!("blocked-CA verifier unavailable, falling back to filtered roots only: {e}");
                    ClientConfig::builder()
                        .with_root_certificates(roots)
                        .with_no_client_auth()
                }
            };
            config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
            Arc::new(config)
        })
        .clone()
}
