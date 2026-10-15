//! 对应 Python 的 `utils/resolve.py`。

use crate::config::model::DEFAULT_GEOIP_PATH;
use crate::safe::{gen_xor_key, xor_text};

/// 解出内置混淆的 GeoIP 脚本文本；任何失败按原版返回空串。
pub fn resolve_geoip_script(path: &str) -> String {
    match std::fs::read(path) {
        Ok(ct) if !ct.is_empty() => {
            let k3 = gen_xor_key();
            let plain = xor_text(&ct, &k3);
            String::from_utf8(plain).unwrap_or_default()
        }
        Ok(_) => String::new(),
        Err(_) => {
            if path == DEFAULT_GEOIP_PATH {
                tracing::warn!("GeoIP script not found at {} ,Please download it .", path);
            }
            String::new()
        }
    }
}
