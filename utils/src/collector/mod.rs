//! Fetches subscriptions, blocklists, and network measurements.

pub mod blacklist;
pub mod download;
pub mod netmetrics;
pub mod sub;

pub use blacklist::{BlackList, BlacklistCollector, sub_domain_black_list, sub_url_black_list};
pub use download::Download;
pub use netmetrics::{classify_status, finalize_metrics, measure_network_metrics};
pub use sub::{SubCollector, SubConfigResult};

use crate::VERSION;

/// Returns the default user agent for downloads.
pub fn default_ua() -> String {
    format!("koipy/{VERSION} curl/7.81.0")
}

/// Failure encountered while collecting remote data.
#[derive(Debug, thiserror::Error)]
pub enum CollectorError {
    #[error("HTTP request failed: {0}")]
    Http(String),

    #[error("invalid subscription header: {0}")]
    Header(String),

    #[error("invalid URL: {0}")]
    InvalidUrl(String),

    #[error("download failed: {0}")]
    Download(String),
}

pub type CollectorResult<T> = std::result::Result<T, CollectorError>;
