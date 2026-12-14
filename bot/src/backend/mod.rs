//! Combines task results and topology data across backends.

pub mod geo;
pub mod merge;

pub use super::miaospeed::progress::{
    BackendScheduler, ParallelScheduler, PipelineScheduler, SequentialScheduler, SpeedTestGate, create_scheduler,
};
pub use merge::{BackendResultMerger, merge_geo_results};
