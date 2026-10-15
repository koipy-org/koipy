//! 其余过滤器纯函数，对应 `filters.py` 的 `length_filter` / `self_filter` /
//! `group_filter` / `callback_master`，以及 `impl/command/leave.py` 的防拉群判定。
//!
//! 只移植可以独立成立的判定逻辑；涉及 Telegram 交互的部分（回复、退群、
//! callback answer）由调用方执行，owner 解析依赖任务会话库的部分留给 TG-04。

use serde_yaml::Value;

use crate::command::MessageContext;

/// 消息长度过滤器，对应 `length_filter`。
///
/// `-1` 表示未设置；`length`（精确长度）指定时 `min`/`max` 不生效。
/// 原版在 `min_length > max_length` 时抛 `ValueError`，这里在构造时返回错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LengthFilter {
    length: i64,
    min_length: i64,
    max_length: i64,
}

impl LengthFilter {
    pub fn new(length: i64, min_length: i64, max_length: i64) -> Result<Self, crate::Error> {
        if length == -1 && min_length != -1 && max_length != -1 && min_length > max_length {
            return Err(crate::Error::Init(format!(
                "min_length ({min_length}) cannot be greater than max_length ({max_length})"
            )));
        }
        Ok(Self {
            length,
            min_length,
            max_length,
        })
    }

    pub fn matches(&self, text_length: usize) -> bool {
        let len = text_length as i64;
        if self.length != -1 {
            return len == self.length;
        }
        if self.min_length != -1 && len < self.min_length {
            return false;
        }
        if self.max_length != -1 && len > self.max_length {
            return false;
        }
        true
    }
}

/// `self_filter`：消息是否来自 bot 自己。
pub fn is_self(ctx: &MessageContext, bot_id: i64) -> bool {
    ctx.sender_id == Some(bot_id)
}

/// 原版 `callback_master` 拒绝操作时的 alert 文案。
pub const CALLBACK_DENY_TEXT: &str = "不要乱动别人的操作哟👻";

/// 内联键盘操作权限（对应 `callback_master`）。
///
/// `strict` 由调用方在创建时合并 `CONFIG.bot.strictMode`（原版
/// `strict = strict or CONFIG.bot.strictMode`）。master 名单 =
/// （非严格模式时的 user_list）+ admin + 消息所有者（owner 解析由调用方完成，
/// 原版走 `TASK_SESSION_REPO`，属于 TG-04）。
pub fn callback_master_allows(
    user_list: &[Value],
    strict: bool,
    admin: &[Value],
    owner_id: Option<i64>,
    actor_id: Option<i64>,
    username: Option<&str>,
) -> bool {
    let mut master: Vec<Value> = Vec::new();
    if !user_list.is_empty() && !strict {
        master.extend_from_slice(user_list);
    }
    master.extend_from_slice(admin);
    if let Some(owner) = owner_id {
        master.push(Value::Number(owner.into()));
    }
    crate::filters::is_actor_in(&master, actor_id, username)
}

/// 群组白名单过滤器（对应 `group_filter`，用于 invite 群组覆写）。
///
/// 原版条件（按序）：
/// 1. `msg.external_reply` 为空 —— 本函数不判定，调用侧自行排除（Rust 侧
///    `MessageContext` 尚无该字段）；
/// 2. `chat_id < 0`（群组/频道）；
/// 3. `msg.date.year == now().year` —— 原版用**消息日期的年份**与当前年份比较，
///    跨年的群白名单消息会被静默忽略，属原版怪癖，照搬；
/// 4. `chat_id in group_id`（原始 int 相等，数字字符串不命中）；
/// 5. 有 cmd 白名单时 `msg.command[0] in cmd`；无白名单时**返回 False**
///    （原版 `if flt.cmd: ... return False`）。
pub fn group_filter_allows(
    invite_group: &[Value],
    cmd_whitelist: &[&str],
    chat_id: i64,
    command_name: Option<&str>,
    message_year: i32,
    current_year: i32,
) -> bool {
    if chat_id >= 0 || message_year != current_year {
        return false;
    }
    let chat = Value::Number(chat_id.into());
    if !invite_group.contains(&chat) {
        return false;
    }
    match command_name {
        Some(name) => !cmd_whitelist.is_empty() && cmd_whitelist.contains(&name),
        None => false,
    }
}

/// 防拉群判定（对应 `leave.py::join_chat_notify`）：
/// bot 被拉进群时，`antiGroup` 开启且**拉人者不在 admin 原始列表里**则应退群。
///
/// 注意原版用的是 `ID not in CONFIG.admin` 的**原始相等**（int 对 int），
/// 不走 `_split_actor_config` 的数字字符串兼容 —— 配置里写 `"123"` 挡不住
/// ID 为 123 的拉人者，属原版怪癖，照搬。
pub fn anti_group_should_leave(anti_group: bool, added_by: i64, admin: &[Value]) -> bool {
    if !anti_group {
        return false;
    }
    !admin.contains(&Value::Number(added_by.into()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn ints(list: &[i64]) -> Vec<Value> {
        list.iter().map(|v| Value::Number((*v).into())).collect()
    }

    #[test]
    fn length_filter_exact_overrides_range() {
        let f = LengthFilter::new(5, -1, -1).unwrap_or_else(|e| panic!("{e}"));
        assert!(f.matches(5));
        assert!(!f.matches(6));
    }

    #[test]
    fn length_filter_range() {
        let f = LengthFilter::new(-1, 2, 4).unwrap_or_else(|e| panic!("{e}"));
        assert!(!f.matches(1));
        assert!(f.matches(2) && f.matches(4));
        assert!(!f.matches(5));
    }

    #[test]
    fn length_filter_unbounded_sides() {
        let f = LengthFilter::new(-1, 2, -1).unwrap_or_else(|e| panic!("{e}"));
        assert!(!f.matches(1));
        assert!(f.matches(1000));
        let f = LengthFilter::new(-1, -1, 3).unwrap_or_else(|e| panic!("{e}"));
        assert!(f.matches(0));
        assert!(!f.matches(4));
    }

    #[test]
    fn length_filter_rejects_inverted_range() {
        assert!(LengthFilter::new(-1, 5, 2).is_err());
        // 指定精确长度时不校验 min/max（原版只在 length == -1 时检查）
        assert!(LengthFilter::new(1, 5, 2).is_ok());
    }

    #[test]
    fn group_filter_conditions() {
        let group = ints(&[-100123]);
        // 群组 + 当年 + 在名单 + 命中白名单命令
        assert!(group_filter_allows(
            &group,
            &["invite"],
            -100123,
            Some("invite"),
            2026,
            2026
        ));
        // 私聊不命中
        assert!(!group_filter_allows(
            &group,
            &["invite"],
            123,
            Some("invite"),
            2026,
            2026
        ));
        // 不在名单
        assert!(!group_filter_allows(
            &group,
            &["invite"],
            -100456,
            Some("invite"),
            2026,
            2026
        ));
        // 跨年怪癖
        assert!(!group_filter_allows(
            &group,
            &["invite"],
            -100123,
            Some("invite"),
            2025,
            2026
        ));
        // 命令不在白名单
        assert!(!group_filter_allows(
            &group,
            &["invite"],
            -100123,
            Some("test"),
            2026,
            2026
        ));
        // 无命令（原版 msg.command[0] 会抛异常，等价 False）
        assert!(!group_filter_allows(&group, &["invite"], -100123, None, 2026, 2026));
        // 空白名单（原版 if flt.cmd 不成立 → return False）
        assert!(!group_filter_allows(&group, &[], -100123, Some("invite"), 2026, 2026));
    }

    #[test]
    fn anti_group_respects_raw_admin_membership() {
        let admin = ints(&[42]);
        assert!(anti_group_should_leave(true, 7, &admin));
        assert!(!anti_group_should_leave(true, 42, &admin));
        assert!(!anti_group_should_leave(false, 7, &admin));
        // 原版怪癖：数字字符串形式的 admin 不挡 int 拉人者
        let str_admin = vec![Value::String("42".to_string())];
        assert!(anti_group_should_leave(true, 42, &str_admin));
    }

    #[test]
    fn callback_master_logic() {
        let user = ints(&[100]);
        let admin = ints(&[1]);
        // 非严格：user_list + admin + owner
        assert!(callback_master_allows(&user, false, &admin, Some(7), Some(100), None));
        assert!(callback_master_allows(&user, false, &admin, Some(7), Some(1), None));
        assert!(callback_master_allows(&user, false, &admin, Some(7), Some(7), None));
        assert!(!callback_master_allows(&user, false, &admin, Some(7), Some(999), None));
        // 严格：user_list 失效，只剩 admin + owner
        assert!(!callback_master_allows(&user, true, &admin, Some(7), Some(100), None));
        assert!(callback_master_allows(&user, true, &admin, Some(7), Some(7), None));
        // user_list 为空且非严格：只剩 admin（原版 if flt.user_list and not flt.strict）
        assert!(!callback_master_allows(&[], false, &admin, None, Some(100), None));
    }

    #[test]
    fn is_self_matches_sender() {
        let ctx = MessageContext {
            chat_id: 1,
            sender_id: Some(99),
            sender_username: None,
            message_id: 2,
            text: String::new(),
            chat_kind: crate::command::ChatKind::Group,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        };
        assert!(is_self(&ctx, 99));
        assert!(!is_self(&ctx, 100));
        let no_sender = MessageContext { sender_id: None, ..ctx };
        assert!(!is_self(&no_sender, 99));
    }
}
