//! Builds Telegram controls for active connection tests.

use crate::query::{Api, InlineButton};

use super::progress::ProgressLang;

/// Node limit for realtime rendering.
pub const REALTIME_LIMIT: usize = 40;

/// Builds controls to enable live rendering or stop the test.
pub fn conntest_ikm(lang: &dyn ProgressLang) -> Vec<Vec<InlineButton>> {
    vec![
        vec![InlineButton::localized(&lang.get("realtime"), Api::SPEED_REALTIME)],
        vec![InlineButton::localized(&lang.get("task_stop_1"), Api::SPEED_STOP)],
    ]
}

/// Builds controls to disable live rendering or stop the test.
pub fn conntest_ikm2(lang: &dyn ProgressLang) -> Vec<Vec<InlineButton>> {
    vec![
        vec![InlineButton::localized(&lang.get("realtime2"), Api::SPEED_REALTIME2)],
        vec![InlineButton::localized(&lang.get("task_stop_1"), Api::SPEED_STOP)],
    ]
}

/// Builds a keyboard with only the stop button.
pub fn stop_ikm(lang: &dyn ProgressLang) -> Vec<Vec<InlineButton>> {
    vec![vec![InlineButton::localized(&lang.get("task_stop_1"), Api::SPEED_STOP)]]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Fixed progress labels for keyboard tests.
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

    /// Checks the controls shown before live rendering starts.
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

    /// Checks the controls shown during live rendering.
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

    /// Checks the stop-only keyboard.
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
