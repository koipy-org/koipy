//! miaospeed 签名，对应 `utils/helper.py::hash_ms` 与
//! `bot/miaospeed/request.py::sign_request` / `DEFAULT_BUILD_TOKEN`。

use base64::Engine as _;
use sha2::{Digest, Sha512};

use super::types::SlaveRequest;

/// 对应 `bot/miaospeed/request.py::DEFAULT_BUILD_TOKEN`。
pub const DEFAULT_BUILD_TOKEN: &str = "MIAOKO4|580JxAo049R|GEnERAl|1X571R930|T0kEN";

/// 对应 `utils/helper.py::hash_ms`。
///
/// 流程：sha512(request) 作为初始状态；依次对 `[token] + buildtoken.split('|')`
/// 做链式再哈希（每轮把「token + 当前摘要」喂进当前状态的副本）；空 token 用
/// `"SOME_TOKEN"` 占位。输出是 URL-safe base64（带 padding）。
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

/// 对应 `sign_request`：返回签名后的副本，不动调用方的请求。
///
/// `RandomSequence` 固定写 `"random"`；Challenge 是对
/// `Challenge=""`、`Vendor=""` 的完整请求 JSON 做 `hash_ms`。
pub fn sign_request(request: &SlaveRequest, token: &str, build_token: &str) -> SlaveRequest {
    request.signed(token, build_token)
}
