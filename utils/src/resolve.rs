//! Provides the bundled GeoIP script.

use crate::config::model::DEFAULT_GEOIP_PATH;
use crate::safe::{gen_xor_key, xor_text};

/// Decodes the GeoIP script or returns an empty string on failure.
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
