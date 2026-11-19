//! Telegram 消息操作的 grammers 实现（TG-05 消息生命周期接线）。
//!
//! [`TelegramOps`] 实现 [`crate::queue::MessageOps`]（cron 消费循环用）、
//! [`crate::cron::ImageSender`]（图片队列）并提供文档发送（`/log`）。
//!
//! peer 解析：grammers 0.10 的 `PeerRef` 是 ocap 引用，无法凭裸 chat_id 构造出
//! 带 access_hash 的可信引用。这里维护一个进程级共享的「见过的 chat → PeerRef」
//! 缓存（更新循环登记，所有异步链路共用），cron 的编辑/删除全部命中缓存；
//! 缓存未命中时回退到 ambient authority（access_hash=0，bot 对已见过 peer 可用）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use grammers_client::Client;
use grammers_client::message::{Button, InputMessage, ReplyMarkup};
use grammers_client::session::types::{PeerId, PeerKind, PeerRef};
use grammers_client::tl;
use tokio::task::JoinHandle;

use crate::cron::{self};
use crate::error::{Error, Result};
use crate::queue::MessageOps;
use crate::queue::SystemClock;

/// cron 周期（原版由 pyrogram dispatcher 约每秒触发一次）。
const CRON_INTERVAL: Duration = Duration::from_secs(1);

/// grammers 消息操作实现。
#[derive(Clone)]
#[allow(missing_debug_implementations)]
pub struct TelegramOps {
    client: Client,
    peers: Arc<Mutex<HashMap<i64, PeerRef>>>,
    /// 对应原版全局 `app.parse_mode`：编辑消息与 caption 也要按它解析
    /// （进度条里的 `` `N` ``、`` [`==`] `` 就是靠这一步变成等宽的）。
    parse_mode: super::ParseMode,
}

/// 进程内共享 peer 缓存，避免异步任务新建实例后退化为 `access_hash=0`。
fn shared_peers() -> &'static Arc<Mutex<HashMap<i64, PeerRef>>> {
    static PEERS: OnceLock<Arc<Mutex<HashMap<i64, PeerRef>>>> = OnceLock::new();
    PEERS.get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
}

impl TelegramOps {
    pub fn new(client: Client, parse_mode: super::ParseMode) -> Self {
        Self {
            client,
            peers: Arc::clone(shared_peers()),
            parse_mode,
        }
    }

    /// 从一条真实消息登记 chat → PeerRef（cron 后续按 chat_id 直接使用）。
    pub async fn learn_peer(&self, message: &grammers_client::message::Message) {
        if let Ok(Some(chat)) = message.peer_ref().await {
            let chat_id = message.peer_id().bot_api_dialog_id_unchecked();
            self.peers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(chat_id, chat);
        }
    }

    async fn peer(&self, chat_id: i64) -> Result<PeerRef> {
        if let Some(peer) = self.peers.lock().unwrap_or_else(|e| e.into_inner()).get(&chat_id) {
            return Ok(*peer);
        }
        // 回退：ambient authority 构造（见模块文档的局限说明）。
        let Some(peer_id) = PeerId::from_bot_api_dialog_id(chat_id) else {
            return Err(Error::SignIn(format!("无效的 Bot API dialog id: {chat_id}")));
        };
        let peer = match peer_id.kind() {
            PeerKind::User => tl::types::InputPeerUser {
                user_id: chat_id,
                access_hash: 0,
            }
            .into(),
            PeerKind::Chat => tl::types::InputPeerChat { chat_id: -chat_id }.into(),
            PeerKind::Channel => tl::types::InputPeerChannel {
                channel_id: -(chat_id + 1_000_000_000_000),
                access_hash: 0,
            }
            .into(),
        };
        Ok(peer)
    }

    /// 发一条文本（可带内联键盘、可指定回复目标），返回新消息 id。
    ///
    /// 对应原版 `message.reply(text, reply_markup=...)`；邀请流程里由异步任务调用，
    /// 此时手里只有 `chat_id` 没有 `Message`。
    pub async fn send_text(
        &self,
        chat_id: i64,
        text: &str,
        buttons: Option<&[Vec<crate::query::InlineButton>]>,
        reply_to: Option<i32>,
    ) -> Result<i32> {
        let peer = self.peer(chat_id).await?;
        let (body, entities) = super::parse_plain(text, self.parse_mode);
        let mut input = InputMessage::new().text(body).fmt_entities(entities);
        if let Some(id) = reply_to
            && id > 0
        {
            input = input.reply_to(Some(id));
        }
        if let Some(buttons) = buttons {
            input = input.reply_markup(markup_from_buttons(buttons));
        }
        let sent = self.client.send_message(peer, input).await.map_err(Error::from)?;
        Ok(sent.id())
    }

    /// 退出群组/频道（对应原版 `client.leave_chat(chat_id)`）。
    ///
    /// grammers 的 `Client::delete_dialog` 内部按 peer 类型分派
    /// `channels.LeaveChannel` / `messages.DeleteChatUser`，与 pyrogram 语义一致。
    pub async fn leave_chat(&self, chat_id: i64) -> Result<()> {
        let peer = self.peer(chat_id).await?;
        self.client
            .delete_dialog(peer)
            .await
            .map_err(|e| Error::SignIn(format!("退出群组失败: {e}")))
    }

    /// 「正在上传照片/文件」提示（对应原版 `app.send_chat_action(chat_id, ChatAction.X)`）。
    ///
    /// 原版在**发送图片/文件之前**会先发一个 chat action，让客户端顶部显示
    /// 「正在上传照片…/正在发送文件…」，避免上传大图时看起来像卡住。三处调用点：
    /// - `check.py::send_photo`（先判 `requires_document` 再选 action）
    /// - `check.py::check_json`（JSON 永远走 document）
    /// - `cron/cron_queue.py::cron_image_send`（按 `force_document` 选 action）
    ///
    /// TL 层面就是 `messages.SetTyping`（只影响 UI，不产生消息，失败也无害）；
    /// 与原版一致：**错误只记日志、不向上传播**，绝不能因为这条提示失败就中断发送。
    pub async fn send_chat_action(&self, chat_id: i64, document: bool) -> Result<()> {
        let peer = self.peer(chat_id).await?;
        let action = if document {
            tl::enums::SendMessageAction::SendMessageUploadDocumentAction(tl::types::SendMessageUploadDocumentAction {
                progress: 0,
            })
        } else {
            tl::enums::SendMessageAction::SendMessageUploadPhotoAction(tl::types::SendMessageUploadPhotoAction {
                progress: 0,
            })
        };
        match self
            .client
            .invoke(&tl::functions::messages::SetTyping {
                peer: peer.into(),
                top_msg_id: None,
                action,
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => {
                // 原版此处同样吞掉异常（`send_chat_action` 不在 try 的关键路径上）。
                tracing::debug!(error = %error, chat_id, "发送 chat action 失败（已忽略）");
                Ok(())
            }
        }
    }

    /// 就地替换消息的图片（对应原版 `bot_message.edit_media(InputMediaPhoto(...))`）。
    ///
    /// 用于实时渲染：消息 id 不变，因此不需要重绑会话或迁移连接键。
    pub async fn edit_photo(&self, chat_id: i64, msg_id: i32, data: Vec<u8>, name: &str, caption: &str) -> Result<()> {
        let peer = self.peer(chat_id).await?;
        let uploaded = self
            .client
            .upload_stream(&mut data.as_slice(), data.len(), name.to_string())
            .await
            .map_err(|e| Error::SignIn(format!("实时图上传失败: {e}")))?;
        let input = with_caption(InputMessage::new().photo(uploaded), Some(caption), self.parse_mode);
        self.client.edit_message(peer, msg_id, input).await.map_err(Error::from)
    }

    /// 发送图片或图片文件，并回复到指定消息（原版 `check.py::check_photo` 的发送段）。
    ///
    /// `force_document` 为真走 `send_document`（`InputMessage::document`），
    /// 否则走 `send_photo`（`InputMessage::photo`）；两条路都先发对应的 chat action。
    /// 返回 `(chat_id, message_id)`。
    pub async fn send_media(
        &self,
        chat_id: i64,
        reply_to: i32,
        data: &[u8],
        name: &str,
        caption: Option<&str>,
        force_document: bool,
    ) -> Result<(i64, i32)> {
        let peer = self.peer(chat_id).await?;
        self.send_chat_action(chat_id, force_document).await?;
        let mut cursor = data;
        let uploaded = self
            .client
            .upload_stream(&mut cursor, data.len(), name.to_string())
            .await
            .map_err(|e| Error::SignIn(format!("图片上传失败: {e}")))?;
        let base = if force_document {
            InputMessage::new().document(uploaded)
        } else {
            InputMessage::new().photo(uploaded)
        };
        let mut input = with_caption(base, caption, self.parse_mode);
        if reply_to > 0 {
            input = input.reply_to(Some(reply_to));
        }
        let sent = self.client.send_message(peer, input).await.map_err(Error::from)?;
        Ok((sent.peer_id().bot_api_dialog_id_unchecked(), sent.id()))
    }

    /// 用 grammers 发送文档（对应原版 `message.reply_document`）。
    pub async fn send_document(
        &self,
        chat_id: i64,
        source: &crate::command::DocumentSource,
        caption: Option<&str>,
    ) -> Result<(i64, i32)> {
        let peer = self.peer(chat_id).await?;
        let input = match source {
            crate::command::DocumentSource::Path(path) => {
                let uploaded = self
                    .client
                    .upload_file(path)
                    .await
                    .map_err(|e| Error::SignIn(format!("日志文件上传失败: {e}")))?;
                with_caption(InputMessage::new().document(uploaded), caption, self.parse_mode)
            }
            crate::command::DocumentSource::Bytes { data, name } => {
                let uploaded = self
                    .client
                    .upload_stream(&mut data.as_slice(), data.len(), name.clone())
                    .await
                    .map_err(|e| Error::SignIn(format!("日志内容上传失败: {e}")))?;
                with_caption(InputMessage::new().document(uploaded), caption, self.parse_mode)
            }
        };
        let sent = self.client.send_message(peer, input).await.map_err(Error::from)?;
        let chat_id = sent.peer_id().bot_api_dialog_id_unchecked();
        Ok((chat_id, sent.id()))
    }
}

/// caption 同样按 `app.parse_mode` 解析（原版 `caption` 也走 `Parser.parse`）。
fn with_caption(input: InputMessage, caption: Option<&str>, mode: super::ParseMode) -> InputMessage {
    match caption {
        Some(cap) => {
            let (plain, entities) = super::parse_plain(cap, mode);
            input.text(plain).fmt_entities(entities)
        }
        None => input,
    }
}

impl MessageOps for TelegramOps {
    fn message_date<'a>(&'a mut self, chat_id: i64, msg_id: i32) -> BoxFuture<'a, Option<i64>> {
        Box::pin(async move {
            let peer = self.peer(chat_id).await.ok()?;
            let messages = self.client.get_messages_by_id(peer, &[msg_id]).await.ok()?;
            let message = messages.into_iter().flatten().next()?;
            // jiff Timestamp 转秒数
            Some(message.date().as_second() as i64)
        })
    }

    fn edit_message_text<'a>(
        &'a mut self,
        chat_id: i64,
        msg_id: i32,
        text: &'a str,
        reply_markup: Option<&'a [Vec<crate::query::InlineButton>]>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let peer = self.peer(chat_id).await?;
            // 原版 `bot_msg.edit_text(...)` 同样走 `app.parse_mode`（默认 MARKDOWN）。
            let (plain, entities) = super::parse_plain(text, self.parse_mode);
            let mut input = InputMessage::new().text(plain).fmt_entities(entities);
            if let Some(buttons) = reply_markup {
                input = input.reply_markup(markup_from_buttons(buttons));
            }
            self.client.edit_message(peer, msg_id, input).await.map_err(Error::from)
        })
    }

    /// 复刻 pyrogram `Client.delete_messages` 的 peer 分支：
    /// 频道/超级群组 → `channels.DeleteMessages`（**一律 revoke**）；
    /// 其它 → `messages.DeleteMessages { revoke }`，`revoke=false` 只删自己这侧。
    fn delete_message<'a>(&'a mut self, chat_id: i64, msg_id: i32, revoke: bool) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let peer = self.peer(chat_id).await?;
            use grammers_client::tl;
            if peer.id.kind() == grammers_client::session::types::PeerKind::Channel {
                self.client
                    .invoke(&tl::functions::channels::DeleteMessages {
                        channel: peer.into(),
                        id: vec![msg_id],
                    })
                    .await
                    .map_err(Error::from)?;
            } else {
                self.client
                    .invoke(&tl::functions::messages::DeleteMessages {
                        id: vec![msg_id],
                        revoke,
                    })
                    .await
                    .map_err(Error::from)?;
            }
            Ok(())
        })
    }
}

impl cron::ImageSender for TelegramOps {
    fn send<'a>(&'a mut self, item: &'a crate::queue::ImageSendItem) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            // 原版 `cron_queue.py::cron_image_send`：先按 `force_document` 发 chat action，
            // 再真正上传（上传大图会持续几秒，没有这个提示客户端看起来像卡住）。
            self.send_chat_action(item.chat_id, item.force_document).await?;
            let peer = self.peer(item.chat_id).await?;
            let (caption_text, caption_entities) = super::parse_plain(&item.caption, self.parse_mode);
            let mut input = InputMessage::new().text(caption_text).fmt_entities(caption_entities);
            if item.reply_to_msg_id > 0 {
                input = input.reply_to(Some(item.reply_to_msg_id));
            }
            let uploaded = match &item.image_data {
                crate::queue::ImageData::Path(path) => self
                    .client
                    .upload_file(path)
                    .await
                    .map_err(|e| Error::SignIn(format!("图片上传失败: {e}")))?,
                crate::queue::ImageData::Bytes(bytes) => {
                    let name = item.image_name.clone().unwrap_or_else(|| "image.png".to_string());
                    self.client
                        .upload_stream(&mut bytes.as_slice(), bytes.len(), name)
                        .await
                        .map_err(|e| Error::SignIn(format!("图片上传失败: {e}")))?
                }
            };
            if item.force_document {
                input = input.document(uploaded);
            } else {
                input = input.photo(uploaded);
            }
            self.client.send_message(peer, input).await.map_err(Error::from)?;
            Ok(())
        })
    }
}

/// 把 [`crate::query::InlineButton`] 矩阵转换成 grammers 的 ReplyMarkup。
pub fn markup_from_buttons(buttons: &[Vec<crate::query::InlineButton>]) -> ReplyMarkup {
    let rows: Vec<Vec<Button>> = buttons
        .iter()
        .map(|row| {
            row.iter()
                .map(|b| match &b.url {
                    // 原版 `IKB(text, url=...)`：URL 按钮不带 callback_data。
                    Some(url) => Button::url(&b.text, url.clone()),
                    None => Button::data(&b.text, b.callback_data.as_bytes().to_vec()),
                })
                .collect()
        })
        .collect();
    ReplyMarkup::from_buttons(&rows)
}

/// 启动后台 cron 循环：每 [`CRON_INTERVAL`] 驱动一次队列消费。
///
/// 直接复用调用方的 [`TelegramOps`]，保证 peer 缓存共享。
pub fn spawn_cron_loop(ops: TelegramOps, state: std::sync::Arc<crate::state::AppState>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ops = ops;
        let clock = SystemClock;
        let mut interval = tokio::time::interval(CRON_INTERVAL);
        loop {
            interval.tick().await;
            let hub = state.cron_hub();
            cron::tick(&hub, &mut ops, &clock).await;
            cron::cron_image_send(&mut ops, &hub.image_queue, &clock).await;
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use grammers_client::session::types::PeerAuth;

    #[test]
    fn peer_cache_is_shared_across_instances() {
        let first = shared_peers();
        let second = shared_peers();
        assert!(Arc::ptr_eq(first, second));

        let chat_id = -1_004_242_424_242_i64;
        let peer = PeerRef {
            id: PeerId::from_bot_api_dialog_id(chat_id).unwrap(),
            auth: PeerAuth::default(),
        };
        first
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(chat_id, peer);
        assert_eq!(
            second
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&chat_id),
            Some(&peer)
        );
        first
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&chat_id);
    }
}
