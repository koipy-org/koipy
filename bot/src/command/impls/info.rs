//! 信息类指令：`/system` `/about` `/license` `/log` `/panel` `/demo`。
//!
//! 对应 Python `info.py` / `about.py` / `license.py` / `logs.py` / `demo.py`。

use std::path::Path;

use super::{getargs, lang_text, lang_text_or, truncate_chars};
use crate::command::{Action, Format, MessageContext};
use crate::state::AppState;

/// 原版 `bot/impl/command/info.py::THIRD_PARTY_LICENSES_PATH` 的相对位置。
const THIRD_PARTY_LICENSES: (&str, &str) = ("resources", "THIRD-PARTY-LICENSES.md");

/// Telegram 单条消息的长度上限（4096 字符）减去排版余量。
const REPLY_TEXT_LIMIT: usize = 3900;

/// `/system` —— 原版 `show_info`：该指令已弃用，提示改用 `/panel`。
pub fn system(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    vec![Action::plain(lang_text(state, "deprecated1"))]
}

/// `/about` —— 回复第三方许可证文件（Markdown 格式）。
///
/// 文件缺失时回复 `about_no_license_file`；读取失败时原版以空内容继续（复刻）。
pub fn about(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let path = match state.data_dir() {
        Some(dir) => dir.join(THIRD_PARTY_LICENSES.0).join(THIRD_PARTY_LICENSES.1),
        None => return vec![Action::plain(lang_text(state, "about_no_license_file"))],
    };
    if !path.exists() {
        return vec![Action::plain(lang_text(state, "about_no_license_file"))];
    }
    let data = std::fs::read_to_string(&path).unwrap_or_default();
    let title = lang_text(state, "about_title");
    let copyright = lang_text(state, "about_copyright");
    let body = truncate_chars(&format!("{title}{copyright}{data}"), REPLY_TEXT_LIMIT);
    vec![Action::Reply {
        text: body,
        format: Format::Markdown,
    }]
}

/// `/panel` —— 控制面板：`panel` 文案 + 系统与版本信息。
///
/// 按钮对照原版 `panel.py`：第一行 license 说明，第二行配置浏览页。
pub fn panel(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    use crate::query::{Api, InlineButton, build_from_api};
    let text = format!("{}\n\n{}", lang_text(state, "panel"), info_text(state));
    let license_btn = InlineButton::localized(
        &lang_text(state, "license_about"),
        build_from_api(Api::LICENSE_ABOUT, &[]),
    );
    // 原版是 Api.cfg_page + "1"（传统拼接），行为一致
    let cfg_btn = InlineButton::localized(&lang_text(state, "panel_section1"), format!("{}1", Api::CFG_PAGE));
    vec![Action::keyboard(text, vec![vec![license_btn], vec![cfg_btn]])]
}

/// `info.py::info()`：sysinfo + botinfo。
fn info_text(state: &AppState) -> String {
    format!("{}\n{}", sysinfo(state), botinfo(state))
}

/// `info.py::botinfo()`：版本、提交哈希、编译时间。
///
/// commit / 编译时间来自构建期注入的环境变量（`KOIPY_COMMIT` / `KOIPY_BUILD_TIME`），
/// 由 xtask 在打包时设置；本地调试时回退 `unknown`（与原版 git 读取失败时的回退一致）。
pub(crate) fn botinfo(state: &AppState) -> String {
    let commit = option_env!("KOIPY_COMMIT").unwrap_or("unknown");
    let build_time = option_env!("KOIPY_BUILD_TIME").unwrap_or("unknown");
    format!(
        "{}: `{}`\n{}: `{commit}`\n{}: `{build_time}`\n",
        lang_text_or(state, "bot_version", "Bot版本"),
        koipy_core::VERSION,
        lang_text(state, "commit"),
        lang_text(state, "build_time"),
    )
}

/// `info.py::sysinfo()`：系统名称/版本/时间/运行时/内存。
///
/// 与原版差异：原版读 Python 版本并用 ctypes/procfs 取内存；Rust 侧报告
/// 平台与架构，内存仅在 Linux（/proc/meminfo）可读，其余平台为 `N/A`。
fn sysinfo(state: &AppState) -> String {
    let system_name = system_name();
    let system_version = std::env::consts::ARCH.to_string();
    let current_time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let (used_mem, total_mem) = memory_info_mb();

    format!(
        "{}: `{system_name}` \n{}: `{system_version}` \n{}: `{current_time}` \n{}: `koipy-rust {}` \n{}: `{}`\n",
        lang_text(state, "sysn"),
        lang_text(state, "sysv"),
        lang_text(state, "syst"),
        lang_text(state, "pyv"),
        koipy_core::VERSION,
        lang_text(state, "mem"),
        match (used_mem, total_mem) {
            (Some(used), Some(total)) if total > 0 => {
                format!("{used}MB/{total}MB ({}%)", used * 100 / total)
            }
            _ => "N/A".to_string(),
        },
    )
}

/// 平台名，对齐 `platform.system()` 的大小写风格。
fn system_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "linux" => "Linux",
        "macos" => "Darwin",
        other => Box::leak(other.to_owned().into_boxed_str()),
    }
}

/// 内存使用（MB）：仅 Linux 有可靠来源，其余平台返回 `(None, None)`。
fn memory_info_mb() -> (Option<u64>, Option<u64>) {
    if std::env::consts::OS != "linux" {
        return (None, None);
    }
    let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
        return (None, None);
    };
    let mut total = None;
    let mut available = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = rest.split_whitespace().next().and_then(|v| v.parse::<u64>().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            available = rest.split_whitespace().next().and_then(|v| v.parse::<u64>().ok());
        }
    }
    let total = total.map(|kb| kb / 1024);
    let used = match (total, available) {
        (Some(total), Some(available)) => Some(total.saturating_sub(available / 1024)),
        (total, _) => total,
    };
    (used, total)
}

/// `/license` —— 解析并展示许可证信息。
///
/// SEC-02（license 校验本体）尚未移植，无法解析许可证码；这里保留输入判定，
/// 对「像许可证码」的输入按原版失败路径回复 `license_parse_invalid`，
/// 其余情况明确提示未接入。
pub fn license(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let args = getargs(&ctx.text, ' ');
    if args.len() > 1 {
        let code = ctx.text.trim_start().strip_prefix(args[0].as_str()).unwrap_or("");
        if is_license_code(code.trim()) {
            // TODO(SEC-02): 移植 load_license 后按原版 format_license_info 展示。
            let invalid = lang_text(state, "license_parse_invalid");
            return vec![Action::plain(format!(
                "{invalid}\n\nError: license parsing is not integrated yet (SEC-02)"
            ))];
        }
    }
    // 无码输入时原版会展示本 bot 自身的 LICENSE —— 依赖未移植的 license 全局对象。
    vec![Action::plain(
        "⚠️ license 解析尚未接入（SEC-02），暂时无法展示许可证信息".to_string(),
    )]
}

/// `license.py::is_license_code`：形如 `base64.base64` 的许可证码。
pub(crate) fn is_license_code(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    static PATTERN: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
    let pattern = PATTERN.get_or_init(|| regex::Regex::new(r"^[A-Za-z0-9+/=_-]+\.[A-Za-z0-9+/=_-]+$").ok());
    pattern.as_ref().is_some_and(|re| re.is_match(text))
}

/// `/log` `/logs` —— 输出最新日志文件的最后 n 行。
///
/// 对照原版 `logs.py::export_logs`：以 document（文件）发送；
/// 带 n 参数时取最后 n 行并附 caption，10 秒后自动删除
/// （原版 info.py 对 /log 的 document 也是 10 秒删除，复刻）。
pub fn log(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let Some(dir) = state.data_dir().map(|d| d.join("logs")) else {
        return vec![];
    };
    let Some(latest) = get_latest_log(&dir) else {
        // 原版：异常只记日志，不回复。
        return vec![];
    };

    let args = getargs(&ctx.text, ' ');
    let n = args.get(1).and_then(|s| s.parse::<usize>().ok()).filter(|n| *n > 0);
    match n {
        Some(n) => {
            let caption = format!("{}{}{}", lang_text(state, "log_1"), n, lang_text(state, "log_2"));
            let content = last_lines(&latest, n);
            vec![Action::SendDocument {
                source: crate::command::DocumentSource::Bytes {
                    data: content.into_bytes(),
                    name: format!("logs-{n}.txt"),
                },
                caption: Some(caption),
                delete_after_secs: Some(10),
            }]
        }
        None => vec![Action::SendDocument {
            source: crate::command::DocumentSource::Path(latest.display().to_string()),
            caption: None,
            delete_after_secs: None,
        }],
    }
}

/// `logs.py::get_latest_log`：按修改时间取最新的日志文件。
fn get_latest_log(dir: &Path) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((modified, e.path()))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.into_iter().next().map(|(_, path)| path)
}

/// `logs.py::get_last_line`：取文件最后 n 行（保留换行）。
fn last_lines(path: &Path, n: usize) -> String {
    let Ok(content) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

/// `/demo` —— 展示样例。
///
/// 对应原版 `demo.py::demo`：回 `demo1` 文案 + 两行按钮
/// （「生成示例图」→ `/api/demo/image`，「配色站」→ 外部链接）。
pub fn demo(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    use crate::query::{Api, InlineButton};
    let image_btn = InlineButton::localized(&lang_text(state, "demo2"), Api::DEMO_IMAGE);
    let color_btn = InlineButton {
        text: koipy_core::localization::loc_button(&lang_text(state, "demo4"), &[]).0,
        callback_data: String::new(),
        url: Some("https://color.on-fleek.app".to_string()),
    };
    vec![Action::ReplyKeyboard {
        text: lang_text(state, "demo1"),
        format: Format::Plain,
        buttons: vec![vec![image_btn], vec![color_btn]],
    }]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::super::parse_url_simple;
    use super::*;
    use crate::command::ChatKind;
    use crate::state::builtin_language;
    use koipy_core::config::KoiConfig;

    fn ctx(text: &str) -> MessageContext {
        MessageContext {
            chat_id: 1,
            sender_id: Some(2),
            sender_username: None,
            message_id: 3,
            text: text.to_string(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    fn state() -> AppState {
        AppState::new(KoiConfig::default(), builtin_language())
    }

    fn only_text(actions: Vec<Action>) -> String {
        match actions.into_iter().next() {
            Some(Action::Reply { text, .. })
            | Some(Action::ReplyEphemeral { text, .. })
            | Some(Action::ReplyKeyboard { text, .. }) => text,
            _ => panic!("必须产出一条回复"),
        }
    }

    #[test]
    fn system_replies_deprecated_notice() {
        let body = only_text(system(&ctx("/system"), &state()));
        assert!(body.contains("已弃用"), "实际: {body}");
        assert!(body.contains("/panel"), "实际: {body}");
    }

    #[test]
    fn about_replies_missing_file_notice() {
        let body = only_text(about(&ctx("/about"), &state()));
        assert!(body.contains("未找到许可文件"), "实际: {body}");
    }

    #[test]
    fn about_reads_license_file_from_data_dir() {
        let dir = std::env::temp_dir().join(format!("koipy_about_test_{}", std::process::id()));
        let resources = dir.join("resources");
        std::fs::create_dir_all(&resources).expect("建目录失败");
        std::fs::write(resources.join("THIRD-PARTY-LICENSES.md"), "# test license body").expect("写文件失败");

        let st = state();
        st.set_data_dir(dir.clone());
        let body = only_text(about(&ctx("/about"), &st));
        assert!(body.contains("免费软件"), "应包含 about_title: {body}");
        assert!(body.contains("test license body"), "实际: {body}");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn panel_contains_system_and_bot_info() {
        let body = only_text(panel(&ctx("/panel"), &state()));
        assert!(body.contains("控制面板"), "应包含 panel 文案: {body}");
        assert!(body.contains(env!("CARGO_PKG_VERSION")));
        assert!(body.contains("提交哈希"), "应包含 commit 行: {body}");
    }

    #[test]
    fn license_reports_not_integrated_without_code() {
        let body = only_text(license(&ctx("/license"), &state()));
        assert!(body.contains("SEC-02"), "实际: {body}");
    }

    #[test]
    fn license_replies_invalid_for_code_like_input() {
        let body = only_text(license(&ctx("/license AbC123.xYz_-9"), &state()));
        assert!(body.contains("无效"), "应走 license_parse_invalid 路径: {body}");
    }

    #[test]
    fn license_ignores_plain_text() {
        // 不像许可证码的参数：原版静默忽略，但当前必须提示未接入
        let body = only_text(license(&ctx("/license hello world"), &state()));
        assert!(body.contains("SEC-02"), "实际: {body}");
    }

    #[test]
    fn is_license_code_matches_original_pattern() {
        assert!(is_license_code("AbC123.xYz_-9"));
        assert!(is_license_code("  AbC123.xYz_-9  "));
        assert!(!is_license_code("no-dot"));
        assert!(!is_license_code("a.b.c"));
        assert!(!is_license_code(""));
    }

    #[test]
    fn log_picks_latest_file_and_last_lines() {
        let dir = std::env::temp_dir().join(format!("koipy_log_test_{}", std::process::id()));
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).expect("建目录失败");
        let old = logs.join("old.log");
        let new = logs.join("new.log");
        std::fs::write(&old, "a1\na2\n").expect("写文件失败");
        std::fs::write(&new, "b1\nb2\nb3\n").expect("写文件失败");
        // 保证修改时间可区分
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
        let file = std::fs::File::options().append(true).open(&old).expect("打开失败");
        file.set_modified(past).expect("set_mtime 失败");

        let st = state();
        st.set_data_dir(dir.clone());
        // TG-04/05：`/log N` 以文档形式发送（内存字节 + caption + 10 秒自删）
        let (name, data, caption) = match log(&ctx("/log 2"), &st).into_iter().next() {
            Some(Action::SendDocument {
                source: crate::command::DocumentSource::Bytes { data, name },
                caption: Some(caption),
                delete_after_secs: Some(10),
            }) => (name, data, caption),
            other => panic!("应产出文档动作，实际 {other:?}"),
        };
        assert_eq!(name, "logs-2.txt");
        assert!(caption.contains("已输出日志文件的最后2行"), "实际: {caption}");
        let body = String::from_utf8(data).expect("非 UTF-8");
        assert!(body.contains("b2"), "应包含最后两行: {body}");
        assert!(body.contains("b3"), "实际: {body}");
        assert!(!body.contains("a1"), "不应包含旧文件内容: {body}");

        // 无参数：整个文件（Path 来源，无 caption）
        match log(&ctx("/logs"), &st).into_iter().next() {
            Some(Action::SendDocument {
                source: crate::command::DocumentSource::Path(path),
                caption: None,
                delete_after_secs: None,
            }) => assert!(path.ends_with("new.log"), "应指向最新日志: {path}"),
            other => panic!("应产出 Path 文档，实际 {other:?}"),
        }

        // 非数字参数：原版回退到整个文件
        match log(&ctx("/log abc"), &st).into_iter().next() {
            Some(Action::SendDocument {
                source: crate::command::DocumentSource::Path(_),
                ..
            }) => {}
            other => panic!("非数字参数应回退 Path 文档，实际 {other:?}"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn log_is_silent_when_logs_dir_missing() {
        let st = state();
        st.set_data_dir(std::env::temp_dir().join(format!("koipy_log_missing_{}", std::process::id())));
        assert!(log(&ctx("/log"), &st).is_empty());
    }

    #[test]
    fn parse_url_simple_extracts_first_url() {
        assert_eq!(
            parse_url_simple("测试 https://a.b/c/sub?x=1 后缀"),
            Some("https://a.b/c/sub?x=1".to_string())
        );
        assert_eq!(parse_url_simple("没有链接"), None);
        assert_eq!(parse_url_simple(""), None);
    }

    #[test]
    fn demo_replies_text_with_buttons() {
        let actions = demo(&ctx("/demo"), &state());
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            Action::ReplyKeyboard { text, buttons, .. } => {
                assert!(text.contains("demo"), "应包含 demo1 文案: {text}");
                // 两行：生成示例图（callback）/ 配色站（url）。
                assert_eq!(buttons.len(), 2);
                assert_eq!(buttons[0][0].callback_data, crate::query::Api::DEMO_IMAGE);
                assert!(buttons[1][0].url.is_some(), "第二行应是外部链接");
            }
            other => panic!("应回带键盘的文本，实际 {other:?}"),
        }
    }
}
