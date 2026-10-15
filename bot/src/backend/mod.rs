//! MS-04：多后端编排（对应 Python `bot/backend.py` 门面 + `bot/miaospeed/`
//! 中的调度/合并/geo 聚类）。
//!
//! - [`schedulers`]  pipeline / sequential / parallel 与 speed gate
//!   （`bot/miaospeed/progress.py::create_scheduler`，经重导出对齐
//!   `bot/backend.py::SpeedTestGate`）。
//! - [`merge`]       多后端结果合并（`BackendResultMerger`）。
//! - [`geo`]         geo 聚类（`ResultCleaner.cleaning_geo[_multi]`）。

pub mod geo;
pub mod merge;

pub use super::miaospeed::progress::{
    BackendScheduler, ParallelScheduler, PipelineScheduler, SequentialScheduler, SpeedTestGate, create_scheduler,
};
pub use merge::{BackendResultMerger, merge_geo_results};
