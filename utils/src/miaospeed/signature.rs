//! Computes Miaospeed request digests and signatures.

use base64::Engine as _;
use sha2::{Digest, Sha512};

use super::types::SlaveRequest;

/// Default build token for request signing.
pub const DEFAULT_BUILD_TOKEN: &str = "MIAOKO4|580JxAo049R|GEnERAl|1X571R930|T0kEN";

/// Computes the digest used by the Miaospeed protocol.
pub fn hash_ms(buildtoken: &str, token: &str, request: &str) -> String {
    let mut tokens: Vec<&str> = vec![token];
    tokens.extend(buildtoken.trim().split('|'));

    let mut hasher = Sha512::new();
    hasher.update(request.as_bytes());

    for t in tokens {
        let t = if t.is_empty() { "SOME_TOKEN" } else { t };
        // hashlib 的 digest() 不会终结状态，所以先取当前摘要再继续喂。
        let current_digest = hasher.clone().finalize();
        let mut copy = hasher.clone();
        copy.update(t.as_bytes());
        copy.update(current_digest);
        hasher = copy;
    }

    base64::engine::general_purpose::URL_SAFE.encode(hasher.finalize())
}

/// Generates the signature for a backend request.
pub fn sign_request(request: &SlaveRequest, token: &str, build_token: &str) -> SlaveRequest {
    request.signed(token, build_token)
}
