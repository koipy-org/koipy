//! 对应 Python `bot/miaospeed/ui.py`：MiaoSpeed 任务呈现用的 Telegram 内联键盘
//! 与实时渲染额度。
//!
//! 原版在模块导入期用 `lang` 构建三份 `InlineKeyboardMarkup` 常量；Rust 侧语言包
//! 是运行期快照（`AppState::language`），故改为「按语言包即时构建」的纯函数。
//! 可见文本经 [`InlineButton::localized`] 剥离颜色标记，等价原版
//! `LocalizedInlineKeyboardButton`（去掉 `{c:xxx}` 与 `{}`）。
//!
//! 原版的 `REALTIME_EXECUTER`（ThreadPoolExecutor）在 Rust 侧无对应物：绘图/进度
//! 走 tokio 运行时，无需线程池常量。

use crate::query::{Api, InlineButton};

use super::progress::ProgressLang;

/// 对应 `REALTIME_LIMIT`：实时渲染的节点数基础额度（多后端时按后端数均分）。
pub const REALTIME_LIMIT: usize = 40;

/// 对应 `CONNTESTIKM`：未开启实时渲染时的「实时渲染 / 停止测试」键盘。
///
/// 首个按钮回调是 `Api::SPEED_REALTIME`，点击后切到 [`conntest_ikm2`]。
pub fn conntest_ikm(lang: &dyn ProgressLang) -> Vec<Vec<InlineButton>> {
    vec![
        vec![InlineButton::localized(&lang.get("realtime"), Api::SPEED_REALTIME)],
        vec![InlineButton::localized(&lang.get("task_stop_1"), Api::SPEED_STOP)],
    ]
}

/// 对应 `CONNTESTIKM2`：已开启实时渲染时的键盘。
///
/// 首个按钮回调是 `Api::SPEED_REALTIME2`，点击后切回 [`conntest_ikm`]。
pub fn conntest_ikm2(lang: &dyn ProgressLang) -> Vec<Vec<InlineButton>> {
    vec![
        vec![InlineButton::localized(&lang.get("realtime2"), Api::SPEED_REALTIME2)],
        vec![InlineButton::localized(&lang.get("task_stop_1"), Api::SPEED_STOP)],
    ]
}

/// 对应 `STOP_IKM`：仅「停止测试」的键盘（测速任务进行中显示）。
pub fn stop_ikm(lang: &dyn ProgressLang) -> Vec<Vec<InlineButton>> {
    vec![vec![InlineButton::localized(&lang.get("task_stop_1"), Api::SPEED_STOP)]]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// 与 Python oracle 一致的语言片段（含颜色标记，由 localized 剥离）。
    struct Fixed;

    impl ProgressLang for Fixed {
        fn get(&self, key: &str) -> String {
            match key {
                "realtime" => "{c:danger}❌实时渲染{}".to_string(),
                "realtime2" => "{c:success}✔️实时渲染{}".to_string(),
                "task_stop_1" => "{c:danger}🛑中止测试{}".to_string(),
                _ => String::new(),
            }
        }
    }

    fn flatten(board: &[Vec<InlineButton>]) -> Vec<(String, String)> {
        board
            .iter()
            .flatten()
            .map(|b| (b.text.clone(), b.callback_data.clone()))
            .collect()
    }

    /// Python `bot/miaospeed/ui.py` 实测：CONNTESTIKM 两行。
    #[test]
    fn conntest_ikm_matches_python() {
        assert_eq!(
            flatten(&conntest_ikm(&Fixed)),
            vec![
                ("❌实时渲染".to_string(), Api::SPEED_REALTIME.to_string()),
                ("🛑中止测试".to_string(), Api::SPEED_STOP.to_string()),
            ]
        );
    }

    /// Python 实测：CONNTESTIKM2 首按钮回调是 normal（realtime2 文案）。
    #[test]
    fn conntest_ikm2_matches_python() {
        assert_eq!(
            flatten(&conntest_ikm2(&Fixed)),
            vec![
                ("✔️实时渲染".to_string(), Api::SPEED_REALTIME2.to_string()),
                ("🛑中止测试".to_string(), Api::SPEED_STOP.to_string()),
            ]
        );
    }

    /// Python 实测：STOP_IKM 单行单按钮。
    #[test]
    fn stop_ikm_matches_python() {
        assert_eq!(
            flatten(&stop_ikm(&Fixed)),
            vec![("🛑中止测试".to_string(), Api::SPEED_STOP.to_string())]
        );
    }

    #[test]
    fn realtime_limit_is_40() {
        assert_eq!(REALTIME_LIMIT, 40);
    }
}
