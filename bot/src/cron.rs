//! Drains scheduled message queues and expires idle handlers.

use std::sync::Arc;

use futures_util::future::BoxFuture;

use crate::queue::message::{MessageDeleteQueue, MessageEditQueue};
use crate::queue::ws_message::{ImageSendItem, WsMessageItem, WsMessageQueue};
use crate::queue::{Clock, CronCounters, MIN_EDIT_INTERVAL, MessageOps, group_rate_limit_ok};

/// Processes pending message edits.
pub async fn cron_edit_message(
    queue: &MessageEditQueue,
    ops: &mut dyn MessageOps,
    clock: &dyn Clock,
    counters: &CronCounters,
) {
    let now = clock.now_secs();
    for edit in queue.take_batch() {
        if edit.chat_id == 0 || edit.msg_id == 0 {
            continue;
        }
        if !edit.terminal {
            let Some(date) = ops.message_date(edit.chat_id, edit.msg_id).await else {
                continue;
            };
            if date + edit.seconds as i64 >= now {
                queue.defer(edit);
                continue;
            }
        }
        if queue.must_wait(edit.chat_id, edit.msg_id) {
            queue.defer(edit);
            continue;
        }
        let cooldown_key = format!("{}:{}", edit.chat_id, edit.msg_id);
        let on_cooldown = counters
            .message_edit_cooldown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cooldown_key)
            .is_some_and(|last| now - *last < MIN_EDIT_INTERVAL);
        if (!edit.terminal && on_cooldown) || !group_rate_limit_ok(counters, edit.chat_id, now) {
            queue.defer(edit);
            continue;
        }
        let Some(_in_flight) = queue.begin_edit(&edit) else {
            continue;
        };
        match ops
            .edit_message_text(edit.chat_id, edit.msg_id, &edit.text, edit.reply_markup.as_deref())
            .await
        {
            Ok(()) => {
                counters
                    .message_edit_cooldown
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(cooldown_key, clock.now_secs());
            }
            Err(crate::error::Error::TelegramWait { kind, seconds }) => {
                queue.retry_at(edit.chat_id, edit.msg_id, kind, seconds);
                queue.defer(edit);
            }
            Err(error) if edit.terminal => {
                tracing::warn!(%error, chat_id = edit.chat_id, msg_id = edit.msg_id, "Terminal edit failed");
            }
            Err(_) => {}
        }
    }
}

/// Deletes messages whose scheduled time has arrived.
pub async fn cron_delete_message(queue: &MessageDeleteQueue, ops: &mut dyn MessageOps, clock: &dyn Clock) {
    let now = clock.now_secs();
    for request in queue.take_batch() {
        let Some(date) = ops.message_date(request.chat_id, request.msg_id).await else {
            continue;
        };
        if date + (request.seconds as i64) < now {
            let _ = ops
                .delete_message(request.chat_id, request.msg_id, request.revoke)
                .await;
        } else {
            queue.put(request.chat_id, request.msg_id, request.seconds, request.revoke);
        }
    }
}

/// Coalesces pending updates per message and retries edits after cooldown.
pub async fn cron_ws_message(
    queue: &WsMessageQueue,
    ops: &mut dyn MessageOps,
    clock: &dyn Clock,
    counters: &CronCounters,
) {
    let now = clock.now_secs();

    // Keep the latest edit for each message in first-seen order.
    let mut unique: Vec<WsMessageItem> = Vec::new();
    let mut seen: Vec<(i64, i32)> = Vec::new();
    for item in queue.drain() {
        let key = (item.chat_id, item.msg_id);
        if let Some(pos) = seen.iter().position(|k| *k == key) {
            unique[pos] = item;
        } else {
            seen.push(key);
            unique.push(item);
        }
    }

    for item in unique {
        // 编辑冷却检查（同消息 2 秒内已编辑过 → 放回）
        let cooldown_key = format!("{}:{}", item.chat_id, item.msg_id);
        let on_cooldown = counters
            .message_edit_cooldown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cooldown_key)
            .map(|last| now - *last < MIN_EDIT_INTERVAL)
            .unwrap_or(false);
        if on_cooldown {
            queue.requeue(item);
            continue;
        }

        let Some(date) = ops.message_date(item.chat_id, item.msg_id).await else {
            continue;
        };
        // 未到 delay 时间：放回
        if date + item.delay >= now {
            queue.requeue(item);
            continue;
        }
        // 群组频率限制：放回
        if !group_rate_limit_ok(counters, item.chat_id, now) {
            queue.requeue(item);
            continue;
        }

        if ops
            .edit_message_text(item.chat_id, item.msg_id, &item.text, item.reply_markup.as_deref())
            .await
            .is_ok()
        {
            counters
                .message_edit_cooldown
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(cooldown_key, now);
        }
    }
}

/// Maximum number of images processed per batch.
pub const IMAGE_BATCH_SIZE: usize = 3;

/// Delivers a batch of queued images.
pub async fn cron_image_send(
    sender: &mut dyn ImageSender,
    queue: &crate::queue::ws_message::ImageSendQueue,
    clock: &dyn Clock,
) {
    if queue.is_empty() {
        return;
    }
    let _now = clock.now_secs();
    for _ in 0..IMAGE_BATCH_SIZE {
        let Some(item) = queue.pop() else { break };
        send_image(sender, &item).await;
    }
}

/// 图片实际发送抽象（grammers 实现见 `telegram::ops`；离线可 mock）。
pub trait ImageSender: Send {
    /// Sends a photo or document and reports delivery errors.
    fn send<'a>(&'a mut self, item: &'a ImageSendItem) -> BoxFuture<'a, Result<(), crate::error::Error>>;
}

async fn send_image(sender: &mut dyn ImageSender, item: &ImageSendItem) {
    if let Err(err) = sender.send(item).await {
        tracing::warn!(error = %err, chat_id = item.chat_id, "发送图片失败");
    }
}

/// Expires inactive message handlers.
pub fn cron_handler_expiry(queue: &crate::queue::HandlerExpiryQueue, clock: &dyn Clock) -> Vec<String> {
    let now = clock.now_secs();
    let entries = queue.drain();
    let mut expired = Vec::new();
    let mut pending = Vec::new();
    for entry in entries {
        if crate::queue::handler::is_expired(&entry, now) {
            expired.push(entry.handle);
        } else {
            pending.push(entry);
        }
    }
    for entry in pending {
        queue.put(entry.handle, entry.group, entry.seconds, entry.submitted_at);
    }
    expired
}

/// 共享 cron 状态（队列 + 计数器），由 telegram 层持有并驱动。
#[derive(Debug, Default)]
pub struct CronHub {
    pub delete_queue: MessageDeleteQueue,
    pub edit_queue: MessageEditQueue,
    pub ws_queue: WsMessageQueue,
    pub counters: CronCounters,
    /// 图片/文档发送队列（任务结果图、`/checkslaves` 报告图）。
    pub image_queue: std::sync::Arc<crate::queue::ws_message::ImageSendQueue>,
}

/// 驱动所有与消息生命周期相关的 cron 周期（不含图片发送，
/// 图片发送需要额外的 `ImageSender`，见 `telegram::ops::run_crons`）。
pub async fn tick(hub: &CronHub, ops: &mut (dyn MessageOps + Send), clock: &(dyn Clock + Send)) {
    cron_edit_message(&hub.edit_queue, ops, clock, &hub.counters).await;
    cron_delete_message(&hub.delete_queue, ops, clock).await;
    cron_ws_message(&hub.ws_queue, ops, clock, &hub.counters).await;
}

/// 共享句柄别名。
pub type SharedCronHub = Arc<CronHub>;

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::error::Error;
    use crate::queue::ws_message::{ImageData, ImageSendPriority};
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct FakeClock {
        now: i64,
    }
    impl Clock for FakeClock {
        fn now_secs(&self) -> i64 {
            self.now
        }
    }

    /// 消息时间表：缺省键 = 消息不存在（message_date 返回 None）。
    type DateTable = HashMap<(i64, i32), i64>;

    #[derive(Default)]
    struct FakeOps {
        dates: Mutex<DateTable>,
        edits: Mutex<Vec<(i64, i32, String)>>,
        deletes: Mutex<Vec<(i64, i32, bool)>>,
    }

    impl FakeOps {
        fn with_dates(pairs: &[(i64, i32, i64)]) -> Self {
            let mut dates = DateTable::new();
            for (c, m, d) in pairs {
                dates.insert((*c, *m), *d);
            }
            Self {
                dates: Mutex::new(dates),
                ..Default::default()
            }
        }
    }

    impl MessageOps for FakeOps {
        fn message_date<'a>(&'a mut self, chat_id: i64, msg_id: i32) -> BoxFuture<'a, Option<i64>> {
            Box::pin(async move { self.dates.lock().unwrap().get(&(chat_id, msg_id)).copied() })
        }
        fn edit_message_text<'a>(
            &'a mut self,
            chat_id: i64,
            msg_id: i32,
            text: &'a str,
            _reply_markup: Option<&'a [Vec<crate::query::InlineButton>]>,
        ) -> BoxFuture<'a, Result<(), Error>> {
            Box::pin(async move {
                self.edits.lock().unwrap().push((chat_id, msg_id, text.to_string()));
                Ok(())
            })
        }
        fn delete_message<'a>(
            &'a mut self,
            chat_id: i64,
            msg_id: i32,
            revoke: bool,
        ) -> BoxFuture<'a, Result<(), Error>> {
            Box::pin(async move {
                self.deletes.lock().unwrap().push((chat_id, msg_id, revoke));
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn edit_delay_requeues_until_due() {
        let queue = MessageEditQueue::new();
        // 消息 100 秒发出，延迟 10 秒 → 111 秒后才可编辑
        queue.put(1, 5, "v1", 10, None);
        let mut ops = FakeOps::with_dates(&[(1, 5, 100)]);
        let clock = FakeClock { now: 105 };
        let counters = CronCounters::new();

        cron_edit_message(&queue, &mut ops, &clock, &counters).await;
        assert!(ops.edits.lock().unwrap().is_empty(), "未到 delay 时间不应编辑");
        assert_eq!(queue.len(), 1, "应放回队列");

        let clock = FakeClock { now: 111 };
        cron_edit_message(&queue, &mut ops, &clock, &counters).await;
        assert_eq!(*ops.edits.lock().unwrap(), vec![(1, 5, "v1".to_string())]);
        assert!(queue.is_empty());
    }

    #[tokio::test]
    async fn edit_skips_zero_ids() {
        let queue = MessageEditQueue::new();
        queue.put(0, 0, "bad", 0, None);
        let mut ops = FakeOps::default();
        let clock = FakeClock { now: 10 };
        let counters = CronCounters::new();
        cron_edit_message(&queue, &mut ops, &clock, &counters).await;
        assert!(ops.edits.lock().unwrap().is_empty());
        assert!(queue.is_empty(), "缺失 id 的请求直接丢弃");
    }

    #[tokio::test]
    async fn edit_rate_limited_requeues() {
        let queue = MessageEditQueue::new();
        queue.put(7, 5, "v", 0, None);
        let mut ops = FakeOps::with_dates(&[(7, 5, 0)]);
        let clock = FakeClock { now: 1000 };
        let counters = CronCounters::new();
        // 预置该群已达 20 条/分钟上限
        counters.group_message_counter.lock().unwrap().insert(
            7,
            crate::queue::GroupCounter {
                count: 20,
                window_start: 1000,
            },
        );

        cron_edit_message(&queue, &mut ops, &clock, &counters).await;
        assert!(ops.edits.lock().unwrap().is_empty(), "触发频率限制不应编辑");
        assert_eq!(queue.len(), 1, "应放回队列");
    }

    #[tokio::test]
    async fn delete_only_after_expiry() {
        let queue = MessageDeleteQueue::new();
        queue.put(1, 10, 10, false);
        queue.put(1, 20, 20, false);
        let mut ops = FakeOps::with_dates(&[(1, 10, 100), (1, 20, 100)]);
        let clock = FakeClock { now: 111 };

        cron_delete_message(&queue, &mut ops, &clock).await;
        assert_eq!(*ops.deletes.lock().unwrap(), vec![(1, 10, false)], "10 秒已到应删除");
        assert_eq!(queue.len(), 1, "20 秒未到应放回");
    }

    #[tokio::test]
    async fn ws_dedup_keeps_last_value_first_position() {
        let queue = WsMessageQueue::new(100);
        queue.put_ws_message(1, 7, "v1", 0, None, 1);
        queue.put_ws_message(1, 8, "other", 0, None, 2);
        queue.put_ws_message(1, 7, "v2", 0, None, 3);
        let mut ops = FakeOps::with_dates(&[(1, 7, 0), (1, 8, 0)]);
        let clock = FakeClock { now: 10 };
        let counters = CronCounters::new();

        cron_ws_message(&queue, &mut ops, &clock, &counters).await;
        let edits = ops.edits.lock().unwrap();
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0], (1, 7, "v2".to_string()), "去重后保留最后值、首次位置");
        assert_eq!(edits[1], (1, 8, "other".to_string()));
    }

    #[tokio::test]
    async fn ws_cooldown_requeues_recent_edit() {
        let queue = WsMessageQueue::new(100);
        queue.put_ws_message(1, 7, "v1", 0, None, 1);
        let mut ops = FakeOps::with_dates(&[(1, 7, 0)]);
        let counters = CronCounters::new();

        let clock = FakeClock { now: 10 };
        cron_ws_message(&queue, &mut ops, &clock, &counters).await;
        assert_eq!(ops.edits.lock().unwrap().len(), 1);

        // 同一秒内再次编辑同一条消息 → 触发 2 秒冷却放回
        queue.put_ws_message(1, 7, "v2", 0, None, 2);
        cron_ws_message(&queue, &mut ops, &clock, &counters).await;
        assert_eq!(ops.edits.lock().unwrap().len(), 1, "冷却期内不应再编辑");
        assert_eq!(queue.len(), 1, "冷却项应放回");

        // 冷却过期后可编辑
        let clock = FakeClock { now: 13 };
        cron_ws_message(&queue, &mut ops, &clock, &counters).await;
        let edits = ops.edits.lock().unwrap();
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[1].2, "v2");
    }

    struct FakeSender {
        sent: Mutex<Vec<i64>>,
    }
    impl ImageSender for FakeSender {
        fn send<'a>(&'a mut self, item: &'a ImageSendItem) -> BoxFuture<'a, Result<(), Error>> {
            Box::pin(async move {
                self.sent.lock().unwrap().push(item.chat_id);
                Ok(())
            })
        }
    }

    fn image_item(chat_id: i64, priority: ImageSendPriority) -> ImageSendItem {
        ImageSendItem {
            chat_id,
            image_data: ImageData::Bytes(vec![]),
            caption: String::new(),
            reply_to_msg_id: 0,
            image_name: None,
            force_document: false,
            protect_content: false,
            priority,
            timestamp: 1,
            message_thread_id: None,
        }
    }

    #[tokio::test]
    async fn image_send_batches_of_three() {
        let queue = crate::queue::ws_message::ImageSendQueue::new();
        for chat in 1..=5 {
            queue.put_nowait(image_item(chat, ImageSendPriority::Normal));
        }
        let mut sender = FakeSender {
            sent: Mutex::new(Vec::new()),
        };
        let clock = FakeClock { now: 10 };

        cron_image_send(&mut sender, &queue, &clock).await;
        assert_eq!(sender.sent.lock().unwrap().len(), 3, "每周期最多 3 张");
        assert_eq!(queue.qsize(), 2);
    }

    #[test]
    fn handler_expiry_splits_expired_and_pending() {
        let queue = crate::queue::HandlerExpiryQueue::new();
        queue.put("h_pending", 3, 10, 100);
        queue.put("h_expired", 3, 5, 100);
        let clock = FakeClock { now: 106 };

        let expired = cron_handler_expiry(&queue, &clock);
        assert_eq!(expired, vec!["h_expired".to_string()]);
        assert_eq!(queue.len(), 1, "未到期条目应放回");
    }

    #[tokio::test]
    async fn tick_drives_all_queues() {
        let hub = CronHub::default();
        hub.edit_queue.put(1, 1, "e", 0, None);
        hub.delete_queue.put(1, 2, 0, false);
        hub.ws_queue.put_ws_message(1, 3, "w", 0, None, 0);
        let mut ops = FakeOps::with_dates(&[(1, 1, 0), (1, 2, 0), (1, 3, 0)]);
        let clock = FakeClock { now: 100 };

        tick(&hub, &mut ops, &clock).await;
        assert_eq!(ops.edits.lock().unwrap().len() + ops.deletes.lock().unwrap().len(), 3);
    }
}
