//! 对应 Python `bot/impl/query/realtime.py`：实时渲染开关的键盘切换决策。
//!
//! 原版 `change_realtime` 读 `botmsg.reply_markup.inline_keyboard[0][0].callback_data`：
//! 当前首个按钮是 `Api.speed_realtime` 就换成 `CONNTESTIKM2`，否则换回 `CONNTESTIKM`。
//! grammers 0.10 未暴露「读取已有按钮」的接口，但「被点按钮的 callback_data == 当前
//! 首个按钮的 callback_data」在两种键盘下都成立，故直接以点击数据判定，行为等价。
//!
//! 鉴权（`call.from_user.id in CONFIG.user`）与 I/O 留在 telegram 层。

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

/// 对应 `change_realtime` 的判定：当前首个按钮回调是 realtime → 切到 realtime2 键盘。
///
/// `first_button_data` 是当前消息首个按钮的 callback_data（此处传入被点按钮的数据）。
pub fn realtime_toggle_target(first_button_data: &str) -> RealtimeKeyboard {
    if strip_scheme(first_button_data) == Api::SPEED_REALTIME {
        RealtimeKeyboard::Realtime
    } else {
        RealtimeKeyboard::Normal
    }
}

/// 按目标键盘构建按钮矩阵（对应原版 `edit_reply_markup(CONNTESTIKM/2)`）。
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
