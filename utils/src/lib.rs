#![forbid(unsafe_code)]
// 测试代码里用 `panic!` 表达断言失败是合理的，生产代码仍然禁止。
#![cfg_attr(test, allow(clippy::panic, clippy::unwrap_used, clippy::expect_used))]

pub mod cleaner;
pub mod collector;
pub mod config;
pub mod error;
pub mod export;
pub mod localization;
pub mod logo;
pub mod miaospeed;
pub mod parser;
pub mod resolve;
pub mod safe;
pub mod subconvet;
pub mod tls;
pub mod types;

pub use error::{Error, Result};

/// 与 Python 版 `utils/__init__.py` 对齐的版本号来源。
/// 迁移后以 workspace 的 package version 作为唯一来源。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
