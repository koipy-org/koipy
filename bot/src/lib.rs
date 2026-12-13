#![forbid(unsafe_code)]

pub mod backend;
pub mod background;
pub mod background_tasks;
pub mod cache;
pub mod cache_invite;
pub mod callbacks;
pub mod command;
pub mod cron;
pub mod demo;
pub mod error;
pub mod filters;
pub mod miaospeed;
pub mod ops;
pub mod perf;
pub mod query;
pub mod queue;
pub mod state;
pub mod telegram;
pub mod text_utils;
pub mod webapi;

pub use error::{Error, Result};
pub use state::{AppState, builtin_language, load_language};
