//! WebSocket 消息编辑队列与图片发送队列
//! （对应 Python `bot/queue/ws_message.py`）。

use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};
use std::sync::Mutex;

use crate::query::InlineButton;

/// WS 消息编辑队列容量（原版 `WSMessageQueue(max_size=1000)`）。
pub const WS_QUEUE_MAX_SIZE: usize = 1000;
/// 图片发送队列容量（原版 `ImageSendQueue(max_size=500)`）。
pub const IMAGE_QUEUE_MAX_SIZE: usize = 500;

/// WS 消息队列项。
#[derive(Debug, Clone, PartialEq)]
pub struct WsMessageItem {
    pub chat_id: i64,
    pub msg_id: i32,
    pub text: String,
    /// 延迟秒数（基于消息自身时间的 delay 机制）。
    pub delay: i64,
    pub reply_markup: Option<Vec<Vec<InlineButton>>>,
    /// 入队时间（Unix 秒）。
    pub timestamp: i64,
}

/// WebSocket 消息队列：集中处理编辑操作，避免并发编辑冲突。
#[derive(Debug)]
pub struct WsMessageQueue {
    inner: Mutex<VecDeque<WsMessageItem>>,
    max_size: usize,
}

impl Default for WsMessageQueue {
    fn default() -> Self {
        Self::new(WS_QUEUE_MAX_SIZE)
    }
}

impl WsMessageQueue {
    pub fn new(max_size: usize) -> Self {
        Self {
            inner: Mutex::new(VecDeque::new()),
            max_size,
        }
    }

    /// 添加消息编辑任务；满了告警并丢弃（原版 `put_ws_message`）。
    pub fn put(&self, item: WsMessageItem) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= self.max_size {
            tracing::warn!(msg_id = item.msg_id, "WSMessageQueue is full, dropping message");
            return;
        }
        guard.push_back(item);
    }

    pub fn put_ws_message(
        &self,
        chat_id: i64,
        msg_id: i32,
        text: impl Into<String>,
        delay: i64,
        reply_markup: Option<Vec<Vec<InlineButton>>>,
        now: i64,
    ) {
        self.put(WsMessageItem {
            chat_id,
            msg_id,
            text: text.into(),
            delay,
            reply_markup,
            timestamp: now,
        });
    }

    pub fn drain(&self) -> Vec<WsMessageItem> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain(..).collect()
    }

    /// 冷却后放回（cron 逻辑）。
    pub fn requeue(&self, item: WsMessageItem) {
        self.put(item);
    }

    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 图片发送优先级（原版 `ImageSendPriority`：数值越小越优先）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImageSendPriority {
    Urgent = 0,
    High = 1,
    #[default]
    Normal = 2,
    Low = 3,
}

/// 图片发送队列项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSendItem {
    pub chat_id: i64,
    pub image_data: ImageData,
    pub caption: String,
    pub reply_to_msg_id: i32,
    pub image_name: Option<String>,
    pub force_document: bool,
    pub protect_content: bool,
    pub priority: ImageSendPriority,
    pub timestamp: i64,
    pub message_thread_id: Option<i32>,
}

/// 图片数据来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageData {
    /// 文件路径。
    Path(String),
    /// 内存字节。
    Bytes(Vec<u8>),
}

/// BinaryHeap 用的小顶比较（优先级 → 时间戳）。
#[derive(Debug, PartialEq, Eq)]
struct HeapEntry(ImageSendItem);

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap 是大顶堆：反转让优先级低数值/早时间戳先出。
        other
            .0
            .priority
            .cmp(&self.0.priority)
            .then_with(|| other.0.timestamp.cmp(&self.0.timestamp))
    }
}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// 图片发送队列：优先队列机制，高优先级先发（原版 `ImageSendQueue`）。
#[derive(Debug, Default)]
pub struct ImageSendQueue {
    heap: Mutex<BinaryHeap<HeapEntry>>,
}

impl ImageSendQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// 非阻塞添加；满了告警并丢弃。
    pub fn put_nowait(&self, item: ImageSendItem) {
        let mut heap = self.heap.lock().unwrap_or_else(|e| e.into_inner());
        if heap.len() >= IMAGE_QUEUE_MAX_SIZE {
            tracing::warn!(name = ?item.image_name, "ImageSendQueue is full, dropping image");
            return;
        }
        heap.push(HeapEntry(item));
    }

    /// 便捷方法（原版 `put_image`）。
    #[allow(clippy::too_many_arguments)]
    pub fn put_image(
        &self,
        chat_id: i64,
        image_data: ImageData,
        caption: impl Into<String>,
        reply_to_msg_id: i32,
        image_name: Option<String>,
        force_document: bool,
        protect_content: bool,
        priority: ImageSendPriority,
        message_thread_id: Option<i32>,
        now: i64,
    ) {
        self.put_nowait(ImageSendItem {
            chat_id,
            image_data,
            caption: caption.into(),
            reply_to_msg_id,
            image_name,
            force_document,
            protect_content,
            priority,
            timestamp: now,
            message_thread_id,
        });
    }

    /// 取优先级最高的项。
    pub fn pop(&self) -> Option<ImageSendItem> {
        let mut heap = self.heap.lock().unwrap_or_else(|e| e.into_inner());
        heap.pop().map(|e| e.0)
    }

    pub fn qsize(&self) -> usize {
        self.heap.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.qsize() == 0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn item(priority: ImageSendPriority, timestamp: i64, name: &str) -> ImageSendItem {
        ImageSendItem {
            chat_id: 1,
            image_data: ImageData::Bytes(vec![]),
            caption: String::new(),
            reply_to_msg_id: 0,
            image_name: Some(name.to_string()),
            force_document: false,
            protect_content: false,
            priority,
            timestamp,
            message_thread_id: None,
        }
    }

    #[test]
    fn ws_queue_bounded_drops_on_full() {
        let q = WsMessageQueue::new(2);
        for i in 0..5 {
            q.put_ws_message(1, i, "t", 0, None, i as i64);
        }
        assert_eq!(q.len(), 2, "满员后丢弃新项");
    }

    #[test]
    fn image_queue_prioritizes() {
        let q = ImageSendQueue::new();
        q.put_nowait(item(ImageSendPriority::Low, 100, "low"));
        q.put_nowait(item(ImageSendPriority::Urgent, 200, "urgent"));
        q.put_nowait(item(ImageSendPriority::Normal, 50, "normal1"));
        q.put_nowait(item(ImageSendPriority::Normal, 40, "normal2"));

        assert_eq!(q.pop().and_then(|i| i.image_name), Some("urgent".to_string()));
        // 同优先级按时间戳 FIFO
        assert_eq!(q.pop().and_then(|i| i.image_name), Some("normal2".to_string()));
        assert_eq!(q.pop().and_then(|i| i.image_name), Some("normal1".to_string()));
        assert_eq!(q.pop().and_then(|i| i.image_name), Some("low".to_string()));
    }

    #[test]
    fn ws_queue_dedup_inputs_are_drainable() {
        // 原版的去重发生在 cron（同 (chat, msg) 只留最后一次）；
        // 队列本身保持 FIFO，drain 返回全部。
        let q = WsMessageQueue::new(100);
        q.put_ws_message(1, 7, "v1", 0, None, 1);
        q.put_ws_message(1, 7, "v2", 0, None, 2);
        let items = q.drain();
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].text, "v2");
    }
}
