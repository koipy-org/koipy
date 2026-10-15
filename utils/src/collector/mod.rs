//! 订阅拉取 / 黑名单 / 下载 / 网络测量，对应 Python `utils/collector.py` 与
//! `utils/blacklist.py`（SUB-01）。
//!
//! 说明：
//! - HTTP 客户端用 `reqwest`（rustls TLS），原版是 aiohttp。
//! - `utils/cache.py` 在原仓库并不存在（HANDOFF.md 笔误），没有对应物。
//! - `utils/progress.py::DownloadProgressBar` 属于 Telegram 展示层，未随本模块移植。

pub mod blacklist;
pub mod download;
pub mod netmetrics;
pub mod sub;

pub use blacklist::{BlackList, BlacklistCollector, sub_domain_black_list, sub_url_black_list};
pub use download::Download;
pub use netmetrics::{classify_status, finalize_metrics, measure_network_metrics};
pub use sub::{SubCollector, SubConfigResult};

use crate::VERSION;

/// 对应 `utils/config.py::DEFAULT_UA`。
///
/// 原版是 `f"koipy/{__version__} curl/7.81.0"`，`__version__` 取自原仓库
/// `utils/config.py`；Rust 侧以 workspace 版本为唯一来源（HANDOFF 约定）。
pub fn default_ua() -> String {
    format!("koipy/{VERSION} curl/7.81.0")
}

/// 本模块的领域错误。对应原版抛出的 `KoiError` 分支与 HTTP 层异常。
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
