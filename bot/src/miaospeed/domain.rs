//! 对应 Python `bot/miaospeed/domain.py`：后端执行共享的领域类型与错误。

use koipy_core::config::model::MiaoSpeedSlave;
use koipy_core::miaospeed::SlaveRequest;

use super::task_types::TaskResult;

/// 对应 `BackendError` 家族。`Display` 输出与原版 `str(error)` 一致。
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

/// 对应 `BackendRunMetadata`：调度元数据，不进 `Task.addons`。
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

/// 对应 `BackendRunSpec`：对一个后端执行一次任务所需的全部数据。
#[derive(Debug, Clone)]
pub struct BackendRunSpec {
    pub slave: MiaoSpeedSlave,
    pub request: SlaveRequest,
    /// 参考节点（订阅清洗后的节点字典），保持行序用于结果合并。
    pub nodes: Vec<serde_json::Value>,
    pub metadata: BackendRunMetadata,
}

/// 对应 `BackendExecution`：一次后端执行的结果与其来源配置。
#[derive(Debug, Clone)]
pub struct BackendExecution {
    pub slave: MiaoSpeedSlave,
    pub result: TaskResult,
    /// 原版存 `SlaveRequestConfigs`，这里保留 wire 形态即可。
    pub request_config: serde_json::Value,
}

/// 对应 `connection_key`：任务连接的注册键。
pub fn connection_key(task_id: &str, bot_msg_chat_id: i64, bot_msg_id: i64) -> String {
    if !task_id.is_empty() {
        return task_id.to_string();
    }
    format!("{bot_msg_chat_id}:{bot_msg_id}")
}

/// `ws.receive` 的分类结果（对应 WSMsgType 判定）。
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingMessage {
    Text(String),
    Binary,
    Closed,
    /// 用户点了「🛑中止测试」（取消令牌触发）。
    ///
    /// 与 [`Self::Closed`] 分开，是因为两者的**收尾动作不同**：用户取消时必须
    /// 先发 WebSocket Close(GOING_AWAY) 帧（对应原版 `ws.close(code=GOING_AWAY)`），
    /// 后端收到才会立刻丢弃任务；对端自己断开时则无需再发。
    Cancelled,
    Other,
}
