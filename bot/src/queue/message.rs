//! Queues scheduled Telegram message operations.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use koipy_core::types::cache::LastUpdatedOrderedMap;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::error::TelegramWaitKind;
use crate::query::InlineButton;

/// Request to delete a message after a delay.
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
    pub(crate) terminal: bool,
}

const MESSAGE_QUEUE_LIMIT: usize = 1000;
const MESSAGE_BATCH_SIZE: usize = 50;

#[derive(Debug)]
struct PendingMessages<T> {
    entries: VecDeque<((i64, i32), T)>,
    dropped: usize,
}

impl<T> Default for PendingMessages<T> {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            dropped: 0,
        }
    }
}

impl<T> PendingMessages<T> {
    fn insert(&mut self, key: (i64, i32), value: T, merge: impl FnOnce(&mut T, T)) {
        if let Some((_, existing)) = self.entries.iter_mut().find(|(id, _)| *id == key) {
            merge(existing, value);
        } else if self.entries.len() < MESSAGE_QUEUE_LIMIT {
            self.entries.push_back((key, value));
        } else {
            self.dropped += 1;
        }
    }

    fn take(&mut self, limit: usize) -> Vec<T> {
        let count = self.entries.len().min(limit);
        self.entries.drain(..count).map(|(_, entry)| entry).collect()
    }

    fn stats(&self) -> (usize, usize) {
        (self.entries.len(), self.dropped)
    }
}

#[derive(Debug, Default)]
pub struct MessageDeleteQueue {
    inner: Mutex<PendingMessages<DeleteRequest>>,
}

impl MessageDeleteQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(&self, chat_id: i64, msg_id: i32, seconds: u64, revoke: bool) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).insert(
            (chat_id, msg_id),
            DeleteRequest {
                chat_id,
                msg_id,
                seconds,
                revoke,
            },
            |existing, request| {
                existing.seconds = existing.seconds.min(request.seconds);
                existing.revoke |= request.revoke;
            },
        );
    }

    pub(crate) fn take_batch(&self) -> Vec<DeleteRequest> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(MESSAGE_BATCH_SIZE)
    }

    pub fn drain(&self) -> Vec<DeleteRequest> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).take(usize::MAX)
    }

    pub fn stats(&self) -> (usize, usize) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).stats()
    }

    pub fn len(&self) -> usize {
        self.stats().0
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Default)]
pub struct MessageEditQueue {
    inner: Mutex<EditQueueState>,
}

type MessageKey = (i64, i32);

#[derive(Debug)]
struct EditQueueState {
    pending: PendingMessages<EditRequest>,
    finished: LastUpdatedOrderedMap<MessageKey, ()>,
    in_flight: HashMap<MessageKey, watch::Receiver<()>>,
    retry_after: LastUpdatedOrderedMap<MessageKey, Instant>,
    slow_until: LastUpdatedOrderedMap<i64, Instant>,
}

impl Default for EditQueueState {
    fn default() -> Self {
        Self {
            pending: PendingMessages::default(),
            finished: LastUpdatedOrderedMap::new(MESSAGE_QUEUE_LIMIT),
            in_flight: HashMap::new(),
            retry_after: LastUpdatedOrderedMap::new(MESSAGE_QUEUE_LIMIT),
            slow_until: LastUpdatedOrderedMap::new(MESSAGE_QUEUE_LIMIT),
        }
    }
}

impl EditQueueState {
    fn is_waiting(&self, key: MessageKey, now: Instant) -> bool {
        self.retry_after.get(&key).is_some_and(|until| *until > now)
            || self.slow_until.get(&key.0).is_some_and(|until| *until > now)
    }
}

pub(crate) struct InFlightEdit<'a> {
    queue: &'a MessageEditQueue,
    key: MessageKey,
    _completion: watch::Sender<()>,
}

impl Drop for InFlightEdit<'_> {
    fn drop(&mut self) {
        self.queue.lock().in_flight.remove(&self.key);
    }
}

impl MessageEditQueue {
    fn lock(&self) -> std::sync::MutexGuard<'_, EditQueueState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(
        &self,
        chat_id: i64,
        msg_id: i32,
        text: impl Into<String>,
        seconds: u64,
        ikm: Option<Vec<Vec<InlineButton>>>,
    ) {
        let key = (chat_id, msg_id);
        let mut state = self.lock();
        if state.finished.contains_key(&key) {
            return;
        }
        state.pending.insert(
            key,
            EditRequest {
                chat_id,
                msg_id,
                text: text.into(),
                seconds,
                reply_markup: ikm,
                terminal: false,
            },
            |existing, request| *existing = request,
        );
    }

    pub(crate) fn defer(&self, request: EditRequest) {
        let key = (request.chat_id, request.msg_id);
        let mut state = self.lock();
        if request.terminal || !state.finished.contains_key(&key) {
            state.pending.insert(key, request, |_, _| {});
        }
    }

    pub(crate) fn retry_at(&self, chat_id: i64, msg_id: i32, kind: TelegramWaitKind, seconds: u32) {
        let until = Instant::now() + Duration::from_secs(u64::from(seconds));
        let mut state = self.lock();
        match kind {
            TelegramWaitKind::Flood => extend_wait(&mut state.retry_after, (chat_id, msg_id), until),
            TelegramWaitKind::SlowMode => extend_wait(&mut state.slow_until, chat_id, until),
        }
    }

    pub(crate) fn must_wait(&self, chat_id: i64, msg_id: i32) -> bool {
        self.lock().is_waiting((chat_id, msg_id), Instant::now())
    }

    pub(crate) fn put_terminal(&self, chat_id: i64, msg_id: i32, text: &str) -> bool {
        let key = (chat_id, msg_id);
        let mut state = self.lock();
        state.finished.insert(key, ());
        if state.pending.entries.len() == MESSAGE_QUEUE_LIMIT
            && !state.pending.entries.iter().any(|(id, _)| *id == key)
            && let Some(index) = state.pending.entries.iter().position(|(_, edit)| !edit.terminal)
        {
            state.pending.entries.remove(index);
            state.pending.dropped += 1;
        }
        let dropped = state.pending.dropped;
        state.pending.insert(
            key,
            EditRequest {
                chat_id,
                msg_id,
                text: text.to_owned(),
                seconds: 0,
                reply_markup: None,
                terminal: true,
            },
            |existing, terminal| *existing = terminal,
        );
        state.pending.dropped == dropped
    }

    pub(crate) fn begin_edit(&self, request: &EditRequest) -> Option<InFlightEdit<'_>> {
        let key = (request.chat_id, request.msg_id);
        let mut state = self.lock();
        if (!request.terminal && state.finished.contains_key(&key))
            || state.pending.entries.iter().any(|(id, _)| *id == key)
            || state.in_flight.contains_key(&key)
        {
            return None;
        }
        let (completion, receiver) = watch::channel(());
        state.in_flight.insert(key, receiver);
        Some(InFlightEdit {
            queue: self,
            key,
            _completion: completion,
        })
    }

    pub(crate) fn in_flight_count(&self) -> usize {
        self.lock().in_flight.len()
    }

    /// Only the first caller may publish a final response.
    pub(crate) async fn finish_message(&self, chat_id: i64, msg_id: i32) -> bool {
        let key = (chat_id, msg_id);
        let active = {
            let mut state = self.lock();
            if state.finished.contains_key(&key) {
                return false;
            }
            state.finished.insert(key, ());
            state.pending.entries.retain(|(id, edit)| *id != key || edit.terminal);
            state.in_flight.get(&key).cloned()
        };
        if let Some(mut active) = active {
            let _ = active.changed().await;
        }
        true
    }

    pub(crate) fn take_batch(&self) -> Vec<EditRequest> {
        let now = Instant::now();
        let mut state = self.lock();
        let mut batch = Vec::new();
        for terminal in [true, false] {
            let mut index = 0;
            while index < state.pending.entries.len() && batch.len() < MESSAGE_BATCH_SIZE {
                let (key, edit) = &state.pending.entries[index];
                if edit.terminal == terminal && !state.in_flight.contains_key(key) && !state.is_waiting(*key, now) {
                    if let Some((_, edit)) = state.pending.entries.remove(index) {
                        batch.push(edit);
                    }
                } else {
                    index += 1;
                }
            }
        }
        batch
    }

    pub fn drain(&self) -> Vec<EditRequest> {
        self.lock().pending.take(usize::MAX)
    }

    pub fn stats(&self) -> (usize, usize) {
        self.lock().pending.stats()
    }

    pub fn len(&self) -> usize {
        self.stats().0
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn extend_wait<K: Eq>(waits: &mut LastUpdatedOrderedMap<K, Instant>, key: K, until: Instant) {
    if waits.get(&key).is_none_or(|current| *current < until) {
        waits.insert(key, until);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[tokio::test]
    async fn finish_blocks_in_flight_edits_and_rejects_stale_batch_items() {
        let queue = MessageEditQueue::new();
        queue.put(1, 7, "in flight", 0, None);
        let edit = queue.take_batch().pop().unwrap();
        queue.put(1, 7, "stale batch", 0, None);
        let stale = queue.take_batch().pop().unwrap();
        let active = queue.begin_edit(&edit).unwrap();

        let mut finish = Box::pin(queue.finish_message(1, 7));
        assert!(futures_util::poll!(&mut finish).is_pending());
        queue.put(1, 7, "late progress", 0, None);
        assert!(queue.begin_edit(&stale).is_none());
        queue.defer(stale);
        assert!(queue.is_empty());

        drop(active);
        assert!(finish.await);
        assert!(!queue.finish_message(1, 7).await);
        queue.put(2, 7, "different chat", 0, None);
        assert_eq!(queue.len(), 1);
    }

    #[tokio::test]
    async fn terminal_replacement_preserves_retry_and_slow_mode_is_chat_scoped() {
        let queue = MessageEditQueue::new();
        queue.put(1, 7, "progress", 0, None);
        let progress = queue.take_batch().pop().unwrap();
        queue.finish_message(1, 7).await;
        assert!(queue.put_terminal(1, 7, "result"));
        queue.retry_at(1, 7, TelegramWaitKind::Flood, 60);
        queue.defer(progress);
        queue.put(1, 8, "same chat", 0, None);
        assert_eq!(queue.take_batch()[0].msg_id, 8);

        queue.retry_at(1, 7, TelegramWaitKind::SlowMode, 60);
        queue.put(1, 8, "same chat", 0, None);
        queue.put(2, 7, "other chat", 0, None);
        let batch = queue.take_batch();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].chat_id, 2);
        let pending = queue.drain();
        assert!(pending[0].terminal);
        assert_eq!(pending[0].text, "result");
    }

    #[test]
    fn overloaded_edit_queue_keeps_the_latest_update_for_existing_messages() {
        let queue = MessageEditQueue::new();
        for id in 0..MESSAGE_QUEUE_LIMIT as i32 {
            queue.put(1, id, "old", 0, None);
        }
        queue.put(1, 1, "latest", 0, None);
        queue.put(2, 1, "overflow", 0, None);
        assert_eq!(queue.stats(), (MESSAGE_QUEUE_LIMIT, 1));
        let batch = queue.take_batch();
        assert_eq!(batch.len(), MESSAGE_BATCH_SIZE);
        assert_eq!(batch[1].text, "latest");
        queue.put(1, 1, "newer", 0, None);
        for item in batch.into_iter().filter(|item| item.msg_id == 1) {
            queue.defer(item);
        }
        assert!(queue.drain().iter().any(|item| item.text == "newer"));
    }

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
