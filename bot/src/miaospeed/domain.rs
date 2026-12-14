//! Defines backend execution inputs, events, and outcomes.

use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::miaospeed::SlaveRequest;

use super::task_types::TaskResult;

/// Failure reported during a backend run.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("{0}")]
    Configuration(String),
    #[error("{0}")]
    Connection(String),
    #[error("{0}")]
    Stalled(String),
    #[error("{0}")]
    Protocol(String),
    #[error("{0}")]
    Remote(String),
    #[error("cancelled")]
    Cancelled,
}

/// Identifies a backend within a task run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendRunMetadata {
    pub index: usize,
    pub total: usize,
}

impl Default for BackendRunMetadata {
    fn default() -> Self {
        Self { index: 0, total: 1 }
    }
}

/// Inputs needed to run a task on one backend.
#[derive(Debug, Clone)]
pub struct BackendRunSpec {
    pub slave: MiaoSpeedSlave,
    pub request: SlaveRequest,
    /// 参考节点（订阅清洗后的节点字典），保持行序用于结果合并。
    pub nodes: Vec<serde_json::Value>,
    pub metadata: BackendRunMetadata,
}

/// Execution context for a single backend run.
#[derive(Debug, Clone)]
pub struct BackendExecution {
    pub slave: MiaoSpeedSlave,
    pub result: TaskResult,
    /// Builds the request configuration for this backend.
    pub request_config: serde_json::Value,
}

/// Identifies the connection associated with this task.
pub fn connection_key(task_id: &str, bot_msg_chat_id: i64, bot_msg_id: i64) -> String {
    if !task_id.is_empty() {
        return task_id.to_string();
    }
    format!("{bot_msg_chat_id}:{bot_msg_id}")
}

/// Event received from a backend connection.
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingMessage {
    Text(String),
    Binary,
    Closed,
    /// Indicates that the task was cancelled.
    Cancelled,
    Other,
}
