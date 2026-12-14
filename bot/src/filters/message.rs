//! Filters messages, group invitations, and keyboard interactions.

use serde_yaml::Value;

use crate::command::MessageContext;

/// Checks an exact message length or a range when no exact length is set.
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

/// Reply shown when a user cannot operate a keyboard.
pub const CALLBACK_DENY_TEXT: &str = "不要乱动别人的操作哟👻";

/// Checks whether the actor may use the inline keyboard.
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

/// Checks whether a group can invoke the command.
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

/// Determines whether the bot should leave a newly joined group.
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
        // An exact length overrides both range limits.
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
        assert!(!group_filter_allows(&group, &["invite"], -100123, None, 2026, 2026));
        assert!(!group_filter_allows(&group, &[], -100123, Some("invite"), 2026, 2026));
    }

    #[test]
    fn anti_group_respects_raw_admin_membership() {
        let admin = ints(&[42]);
        assert!(anti_group_should_leave(true, 7, &admin));
        assert!(!anti_group_should_leave(true, 42, &admin));
        assert!(!anti_group_should_leave(false, 7, &admin));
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
