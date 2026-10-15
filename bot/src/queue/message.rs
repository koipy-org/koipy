//! 消息删除/编辑队列（对应 Python `bot/queue/message.py`）。
//!
//! 原版用 `asyncio.Queue` + cron 轮询 get_nowait；这里用 `Mutex<VecDeque>`
//! 提供同样的 try-push/try-drain 语义（不等待、满了告警丢弃由上层负责）。

use std::collections::VecDeque;
use std::sync::Mutex;

use crate::query::InlineButton;

/// 删除请求：`(chat_id, msg_id, seconds, revoke)`。
///
/// `seconds` 是「消息发出多少秒后删除」（cron 以消息自身时间为基准判断）；
/// `revoke` 对应原版 `revoke=True`（grammers 的 delete 总是双向删除，
/// 该位仅保留语义标注）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteRequest {
    pub chat_id: i64,
    pub msg_id: i32,
    pub seconds: u64,
    #[allow(dead_code)]
    pub revoke: bool,
}

/// 编辑请求：`(chat_id, msg_id, text, seconds, reply_markup)`。
#[derive(Debug, Clone, PartialEq)]
pub struct EditRequest {
    pub chat_id: i64,
    pub msg_id: i32,
    pub text: String,
    pub seconds: u64,
    pub reply_markup: Option<Vec<Vec<InlineButton>>>,
}

/// 消息删除队列，用来与计划任务配合。
#[derive(Debug, Default)]
pub struct MessageDeleteQueue {
    inner: Mutex<VecDeque<DeleteRequest>>,
}

impl MessageDeleteQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// 快速推入删除队列（原版 `put(msg, second=10, revoke=False)`）。
    pub fn put(&self, chat_id: i64, msg_id: i32, seconds: u64, revoke: bool) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_back(DeleteRequest {
            chat_id,
            msg_id,
            seconds,
            revoke,
        });
    }

    /// 取出全部待处理项（原版 cron 的 get_nowait 循环）。
    pub fn drain(&self) -> Vec<DeleteRequest> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain(..).collect()
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 消息编辑队列。
#[derive(Debug, Default)]
pub struct MessageEditQueue {
    inner: Mutex<VecDeque<EditRequest>>,
}

impl MessageEditQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// 原版 `put_by_message(msg, text, second=10, ikm=None)`。
    pub fn put(
        &self,
        chat_id: i64,
        msg_id: i32,
        text: impl Into<String>,
        seconds: u64,
        ikm: Option<Vec<Vec<InlineButton>>>,
    ) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.push_back(EditRequest {
            chat_id,
            msg_id,
            text: text.into(),
            seconds,
            reply_markup: ikm,
        });
    }

    pub fn drain(&self) -> Vec<EditRequest> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain(..).collect()
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn delete_queue_roundtrip() {
        let q = MessageDeleteQueue::new();
        q.put(1, 2, 10, false);
        q.put(3, 4, 20, true);
        assert_eq!(q.len(), 2);
        let items = q.drain();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].seconds, 10);
        assert!(items[1].revoke);
        assert!(q.is_empty());
    }

    #[test]
    fn edit_queue_carries_markup() {
        let q = MessageEditQueue::new();
        q.put(1, 2, "文本", 2, None);
        let items = q.drain();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "文本");
        assert!(items[0].reply_markup.is_none());
    }
}
