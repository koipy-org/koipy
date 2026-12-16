//! Tracks live rendering preferences for task messages.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::miaospeed::progress::ProgressLang;
use crate::miaospeed::ui::{conntest_ikm, conntest_ikm2};
use crate::query::{Api, InlineButton, strip_scheme};

/// 目标键盘：`Realtime` = `CONNTESTIKM2`（按钮文案 realtime2 / 回调 normal），
/// `Normal` = `CONNTESTIKM`（文案 realtime / 回调 realtime）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealtimeKeyboard {
    Normal,
    Realtime,
}

/// Determines the requested live rendering state.
pub fn realtime_toggle_target(first_button_data: &str) -> RealtimeKeyboard {
    if strip_scheme(first_button_data) == Api::SPEED_REALTIME {
        RealtimeKeyboard::Realtime
    } else {
        RealtimeKeyboard::Normal
    }
}

/// Stores live rendering preferences by chat and message ID.
fn realtime_states() -> &'static Mutex<HashMap<(i64, i64), bool>> {
    static STATES: OnceLock<Mutex<HashMap<(i64, i64), bool>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 记录某条任务消息的实时渲染开关状态。
pub fn set_realtime_enabled(chat_id: i64, message_id: i64, enabled: bool) {
    let mut guard = realtime_states().lock().unwrap_or_else(|e| e.into_inner());
    guard.insert((chat_id, message_id), enabled);
}

/// 读取某条任务消息的实时渲染开关状态（默认关闭）。
pub fn realtime_enabled(chat_id: i64, message_id: i64) -> bool {
    enabled_or(chat_id, message_id, false)
}

pub(crate) fn enabled_or(chat_id: i64, message_id: i64, default: bool) -> bool {
    let guard = realtime_states().lock().unwrap_or_else(|e| e.into_inner());
    guard.get(&(chat_id, message_id)).copied().unwrap_or(default)
}

/// 任务结束时清理状态（`delete_task_messages` 调用）。
pub fn clear_realtime_state(chat_id: i64, message_id: i64) {
    let mut guard = realtime_states().lock().unwrap_or_else(|e| e.into_inner());
    guard.remove(&(chat_id, message_id));
}

/// Builds controls for the active rendering mode.
pub fn realtime_keyboard(mode: RealtimeKeyboard, lang: &dyn ProgressLang) -> Vec<Vec<InlineButton>> {
    match mode {
        RealtimeKeyboard::Realtime => conntest_ikm2(lang),
        RealtimeKeyboard::Normal => conntest_ikm(lang),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn toggle_from_realtime_shows_realtime2_keyboard() {
        // 点击「实时渲染」(speed_realtime) → 换成 CONNTESTIKM2（首按钮 speed_realtime2）。
        assert_eq!(realtime_toggle_target(Api::SPEED_REALTIME), RealtimeKeyboard::Realtime);
    }

    #[test]
    fn toggle_from_normal_shows_realtime_keyboard() {
        assert_eq!(realtime_toggle_target(Api::SPEED_REALTIME2), RealtimeKeyboard::Normal);
    }

    #[test]
    fn scheme_prefix_is_stripped() {
        assert_eq!(
            realtime_toggle_target("koipy:/api/speed?action=realtime"),
            RealtimeKeyboard::Realtime
        );
    }

    #[test]
    fn realtime_state_roundtrip() {
        assert!(!realtime_enabled(1, 2), "默认关闭");
        set_realtime_enabled(1, 2, true);
        assert!(realtime_enabled(1, 2));
        clear_realtime_state(1, 2);
        assert!(!realtime_enabled(1, 2), "清理后回到关闭");
    }

    #[test]
    fn keyboard_mode_selects_matching_first_button() {
        struct Fixed;
        impl ProgressLang for Fixed {
            fn get(&self, key: &str) -> String {
                match key {
                    "realtime" => "R1".to_string(),
                    "realtime2" => "R2".to_string(),
                    "task_stop_1" => "STOP".to_string(),
                    _ => String::new(),
                }
            }
        }
        let realtime = realtime_keyboard(RealtimeKeyboard::Realtime, &Fixed);
        assert_eq!(realtime[0][0].callback_data, Api::SPEED_REALTIME2);
        let normal = realtime_keyboard(RealtimeKeyboard::Normal, &Fixed);
        assert_eq!(normal[0][0].callback_data, Api::SPEED_REALTIME);
    }
}
