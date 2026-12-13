//! 信息类指令：`/system` `/about` `/license` `/log` `/panel` `/demo`。
//!
//! 对应 Python `info.py` / `about.py` / `license.py` / `logs.py` / `demo.py`。

use std::path::{Path, PathBuf};

use super::{getargs, lang_text, lang_text_or};
use crate::command::{Action, Format, MessageContext};
use crate::state::AppState;

/// 随发布包附带的第三方许可证清单（沿用原版路径，内容已换成 Rust 依赖）。
const LICENSE_FILE: &str = "THIRD-PARTY-LICENSES.md";

/// 上游 koipy（Python 原版）仓库。koipy-rust 目前**闭源**，这不是 Rust 版源码地址。
const UPSTREAM_REPO: &str = "https://github.com/koipy-org/koipy";

/// 项目文档站。
const DOCS: &str = "https://doc.koipy.dev";

/// 语言包缺 `about_title` 时的兜底。
const ABOUT_TITLE_FALLBACK: &str = "⚖️ koipy-rust 目前为闭源软件；本页仅列出第三方依赖的许可信息 ⚖️";

/// 内嵌进折叠块的清单长度上限（字符）。rich message 的 markdown 长度上限未公开，
/// 保守留余量，避免清单文件变大后把整条消息撑到发送失败。
const EMBED_LIMIT: usize = 2400;

/// rich markdown 里的依赖摘要。版本不写死：以 `Cargo.lock` 为准，避免升级依赖后过期。
const RUST_LICENSE_SUMMARY_MD: &str = "\
- `tokio` · MIT — 异步运行时
- `grammers-client` · MIT OR Apache-2.0 — Telegram MTProto 客户端
- `serde` / `serde_json` / `serde_yaml` / `chrono` / `clap` · MIT OR Apache-2.0
- `reqwest` / `hyper` / `tokio-tungstenite` / `rustls` · MIT / Apache-2.0 / ISC — 网络与 TLS
- `image` / `ab_glyph` · MIT OR Apache-2.0 / Apache-2.0 — 结果图绘制
- `x25519-dalek` / `chacha20poly1305` · BSD-3-Clause / Apache-2.0 — 协议加密";

const RUST_CREDITS_MD: &str = "\
- 上游 [koipy](https://github.com/koipy-org/koipy)（Python 原版）与 [fulltclash](https://github.com/airportr/fulltclash)
- miaospeed 测速后端；订阅转换逻辑移植自原版（原版对接 [Sub-Store](https://github.com/sub-store-org/Sub-Store) / [subconverter](https://github.com/tindy2013/subconverter)）
- [阿里巴巴普惠体](https://www.alibabafonts.com/)（字体）、[Twemoji](https://github.com/twitter/twemoji)（emoji）、节点协议图标";

/// `/system` —— 原版 `show_info`：该指令已弃用，提示改用 `/panel`。
pub fn system(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    vec![Action::plain(lang_text(state, "deprecated1"))]
}

/// `/about` —— Rust 版的「关于此 bot」页，以 Telegram rich message 发送。
///
/// 与原版 **有意不同**（见 `docs/compat/known-issues.md` AD-006）：原版把
/// `about_title + about_copyright + THIRD-PARTY-LICENSES.md` 拼成一条 3900 字符内的
/// MARKDOWN 文本，而那份清单列的是 Python 依赖（aiohttp / Pillow / kurigram / Nuitka…），
/// 对 Rust 版是错的。这里只发**一条** rich message：项目简介 + 版本/构建表格 +
/// Rust 依赖许可摘要 + 致谢 + English 折叠块，并把 `THIRD-PARTY-LICENSES.md`
/// 的**内容**内嵌进第二个 `<details>` 折叠块（速查文档 §2：折叠块内可再放块级内容）。
///
/// 注：这里内嵌的是文件**内容**，不是文件对象。TL 层 `inputRichMessageMarkdown` 虽然还有
/// `files: Vector<InputRichFile>`，但需要先 `messages.uploadMedia` 拿到 `InputDocument`、
/// 再用 `tg://document?id=` 引用，且本仓库 layer 227 的 `PageBlock` 没有文档块类型
/// （Bot API 10.3 才有 `RichBlockDocument`），引用语法也未经实机验证，故不接该通道。
///
/// 项目当前闭源，页面与清单只说明第三方依赖许可，不代表本项目开源。
/// rich message 发送失败时由 telegram 层用 `about_fallback` 回退普通文本。
pub fn about(_ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let license = embedded_license(state);
    vec![Action::rich(
        about_markdown(state, license.as_deref()),
        about_fallback(state, license.is_some()),
        about_buttons(),
    )]
}

/// 读取清单文件，供折叠块内嵌；文件缺失/为空/读取失败时返回 `None`。
fn embedded_license(state: &AppState) -> Option<String> {
    let path = license_file(state)?;
    // Windows 检出的资源文件是 CRLF；`\r` 混进 rich markdown 会干扰块解析，统一成 `\n`。
    let text = std::fs::read_to_string(path).ok()?.replace("\r\n", "\n");
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() <= EMBED_LIMIT {
        return Some(trimmed.to_string());
    }
    let cut: String = trimmed.chars().take(EMBED_LIMIT).collect();
    Some(format!(
        "{cut}\n\n…（清单过长已截断，完整内容见资源文件 `{}`）",
        LICENSE_FILE
    ))
}

/// 定位随包附带的许可证清单。`resources_dir()` 在生产路径未注入，
/// 因此回退到 `data_dir()/resources`（与原版 `HOME_DIR/resources` 一致）。
fn license_file(state: &AppState) -> Option<PathBuf> {
    let base = state
        .resources_dir()
        .or_else(|| state.data_dir().map(|dir| dir.join("resources")))?;
    let direct = base.join(LICENSE_FILE);
    if direct.exists() {
        return Some(direct);
    }
    // `--resources-dir` 也可能指向「包含 resources/ 的父目录」。
    let nested = base.join("resources").join(LICENSE_FILE);
    nested.exists().then_some(nested)
}

/// rich markdown 正文。注意几条实测语法坑（见 Telegram-RichMessage-语法速查）：
/// 标题前后各留空行（紧贴列表会被吞）、段落内换行会被软合并、
/// 折叠块内容前后留空行、行首 `#` 一律是标题。
fn about_markdown(state: &AppState, embedded: Option<&str>) -> String {
    let notice = match embedded {
        Some(_) => String::new(),
        None => format!("> {}\n", lang_text(state, "about_no_license_file")),
    };
    let embedded_block = match embedded {
        Some(text) => {
            format!("\n<details><summary>📜 第三方依赖许可证清单（点开查看）</summary>\n\n{text}\n\n</details>\n")
        }
        None => String::new(),
    };
    format!(
        r#"# ℹ️ koipy-rust

Telegram 节点测速机器人 [koipy]({upstream}) 的 Rust 实现。

## 运行信息

| 项目 | 值 |
| :-- | :-- |
{info_rows}

---

## 许可说明

{intro}

主要 Rust 依赖：

{licenses}

{notice}
## 致谢

{credits}

<details><summary>English</summary>

This bot is the Rust implementation of koipy. koipy-rust is currently closed source; the text above lists third-party Rust crate licenses only.

</details>
{embedded_block}"#,
        upstream = UPSTREAM_REPO,
        info_rows = about_info_rows(state),
        intro = lang_text_or(state, "about_title", ABOUT_TITLE_FALLBACK),
        licenses = RUST_LICENSE_SUMMARY_MD,
        credits = RUST_CREDITS_MD,
        notice = notice,
        embedded_block = embedded_block,
    )
}

/// 版本信息表格的行（`| 标签 | 值 |`），标签走语言包以保留双语。
fn about_info_rows(state: &AppState) -> String {
    let commit = option_env!("KOIPY_COMMIT").unwrap_or("unknown");
    let build_time = option_env!("KOIPY_BUILD_TIME").unwrap_or("unknown");
    format!(
        "| {} | `{}` |\n| {} | `{commit}` |\n| {} | `{build_time}` |\n| 运行平台 | `{} / {}` |\n| Telegram 客户端 | `grammers 0.10`（MTProto） |",
        lang_text_or(state, "bot_version", "Bot版本"),
        koipy_core::VERSION,
        lang_text_or(state, "commit", "提交哈希"),
        lang_text_or(state, "build_time", "编译时间"),
        system_name(),
        std::env::consts::ARCH,
    )
}

/// rich message 不可用时发的纯文本（不含任何 rich 标记）。
fn about_fallback(state: &AppState, has_license_file: bool) -> String {
    let commit = option_env!("KOIPY_COMMIT").unwrap_or("unknown");
    let build_time = option_env!("KOIPY_BUILD_TIME").unwrap_or("unknown");
    let notice = if has_license_file {
        String::new()
    } else {
        format!("\n{}\n", lang_text(state, "about_no_license_file"))
    };
    format!(
        "ℹ️ 关于 koipy-rust\n\nkoipy 的 Rust 实现，目前为闭源软件，未发布源码。\n\n{}\n\n版本: {}\n提交: {commit}\n构建时间: {build_time}\n运行平台: {} / {}\n\n第三方依赖许可证清单见资源文件 THIRD-PARTY-LICENSES.md。\n项目文档: {}\n{}",
        lang_text_or(state, "about_title", ABOUT_TITLE_FALLBACK),
        koipy_core::VERSION,
        system_name(),
        std::env::consts::ARCH,
        DOCS,
        notice,
    )
}

/// rich message 底部的普通 inline 键盘（速查文档 §1：效果与 BlockButtons 等价）。
///
/// Rust 版闭源，所以第一个按钮指向文档站而不是源码；「问题反馈」仍指向上游
/// koipy（Python 原版）仓库的 issues，目前没有 Rust 版独立的 issue 跟踪。
fn about_buttons() -> Vec<Vec<crate::query::InlineButton>> {
    use crate::query::InlineButton;
    vec![vec![
        InlineButton {
            text: "文档".to_string(),
            callback_data: String::new(),
            url: Some(DOCS.to_string()),
        },
        InlineButton {
            text: "问题反馈".to_string(),
            callback_data: String::new(),
            url: Some(format!("{UPSTREAM_REPO}/issues")),
        },
    ]]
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
    let usage = crate::ops::ProcessUsage::sample();
    let format_memory = |value: Option<u64>| {
        value.map_or_else(
            || "—".to_owned(),
            |bytes| format!("{:.1} MiB", bytes as f64 / 1_048_576.0),
        )
    };
    let cpu = usage
        .cpu_time
        .map_or_else(|| "—".to_owned(), |cpu| format!("{:.2} s", cpu.as_secs_f64()));
    let memory_key = lang_text_or(state, "panel_process_memory", "Process memory");
    let peak_key = if cfg!(target_os = "linux") {
        "panel_process_peak"
    } else {
        "panel_process_sampled_peak"
    };
    let peak_label = lang_text_or(state, peak_key, "Peak process memory");
    let cpu_key = lang_text_or(state, "panel_process_cpu", "Process CPU time");
    let tests_key = lang_text_or(state, "panel_active_tests", "Active tests");
    let chat_key = lang_text_or(state, "panel_active_chat", "Chat");
    let guest_key = lang_text_or(state, "panel_active_guest", "Guest");
    let backend_key = lang_text_or(state, "panel_active_backends", "Active backend runs");
    format!(
        "{}\n{memory_key}: `{}`\n{peak_label}: `{}`\n{cpu_key}: `{cpu}`\n{tests_key}: `{}` ({chat_key}: `{}`, {guest_key}: `{}`)\n{backend_key}: `{}`\n\n{}",
        sysinfo(state),
        format_memory(usage.rss),
        format_memory(usage.peak_rss),
        usage.chat + usage.guest,
        usage.chat,
        usage.guest,
        usage.backend,
        botinfo(state),
    )
}

/// `info.py::botinfo()`：版本、提交哈希、编译时间。
///
/// `KOIPY_COMMIT` / `KOIPY_BUILD_TIME` 由 `bot/build.rs` 用 `cargo:rustc-env` 在编译期注入：
/// CI / xtask / Docker 已注入时原样沿用，否则本地读 `git rev-parse HEAD` + 当前 UTC 时间；
/// git 不可用才回退 `unknown`（对齐原版 `get_git_commit()`）。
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
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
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
    fn about_replies_rich_message_with_rust_content() {
        let actions = about(&ctx("/about"), &state());
        let Action::ReplyRich {
            markdown,
            fallback,
            buttons,
        } = &actions[0]
        else {
            panic!("应产出 rich message，实际 {actions:?}");
        };
        // 块级语法：标题 / 表格 / 分隔线 / 列表 / 折叠块都在。
        assert!(markdown.starts_with("# ℹ️ koipy-rust\n\n"), "实际: {markdown}");
        assert!(markdown.contains("| 项目 | 值 |"));
        assert!(markdown.contains("\n---\n"));
        assert!(markdown.contains("- `tokio`"));
        assert!(markdown.contains("<details><summary>English</summary>"));
        assert!(markdown.contains(koipy_core::VERSION));
        assert!(markdown.contains("## 许可说明"));
        assert!(markdown.contains("闭源"), "闭源状态下不能声称开源或免费使用");
        assert!(markdown.contains("未找到许可文件"), "无 data_dir 时页面应提示清单缺失");
        // Python 版清单与「已开源/免费使用」这类错误措辞都不该留下。
        for stale in [
            "aiohttp",
            "Pillow",
            "kurigram",
            "Nuitka",
            "bun",
            "koipy.gitbook.io",
            "免费软件",
            "免费使用",
            "以 MIT 许可发布",
            "Released under the MIT license",
            "源码:",
        ] {
            assert!(!markdown.contains(stale), "不应再出现旧内容 {stale}");
        }
        // 兜底是纯文本，不能带 rich 方言标记。
        assert!(fallback.contains("koipy-rust"));
        assert!(fallback.contains(DOCS));
        assert!(!fallback.contains('#'), "fallback 不应含标题标记: {fallback}");
        assert!(!fallback.contains("<details>"));
        assert_eq!(buttons.len(), 1);
        assert_eq!(buttons[0].len(), 2);
        assert_eq!(buttons[0][0].text, "文档");
        assert_eq!(buttons[0][0].url.as_deref(), Some(DOCS));
        assert_eq!(actions.len(), 1, "清单内嵌后只发一条 rich message");
    }

    #[test]
    fn about_embeds_license_file_content_when_present() {
        let dir = std::env::temp_dir().join(format!("koipy_about_test_{}", std::process::id()));
        let resources = dir.join("resources");
        std::fs::create_dir_all(&resources).expect("建目录失败");
        std::fs::write(
            resources.join("THIRD-PARTY-LICENSES.md"),
            "# Rust deps\n\n- `tokio` · MIT\n",
        )
        .expect("写文件失败");

        let st = state();
        st.set_data_dir(dir.clone());
        let actions = about(&ctx("/about"), &st);
        assert_eq!(actions.len(), 1, "清单应内嵌，不再单独发 document");
        let Action::ReplyRich { markdown, .. } = &actions[0] else {
            panic!("应产出 rich message，实际 {actions:?}");
        };
        assert!(!markdown.contains("未找到许可文件"), "有文件时不该提示缺失");
        assert!(markdown.contains("<details><summary>📜 第三方依赖许可证清单"));
        assert!(markdown.contains("# Rust deps"), "文件内容应内嵌进折叠块");
        assert!(markdown.contains("- `tokio` · MIT"));
        assert_eq!(markdown.matches("</details>").count(), 2, "English + 清单两个折叠块");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn about_rich_markdown_follows_block_syntax_rules() {
        let md = about_markdown(&state(), None);
        // 速查文档 §5.2：标题紧贴列表会被吞，前后必须各留一个空行。
        for heading in ["## 运行信息", "## 许可说明", "## 致谢"] {
            let at = md.find(heading).unwrap_or_else(|| panic!("缺标题 {heading}"));
            assert!(md[..at].ends_with("\n\n"), "{heading} 前需空行");
            assert!(md[at + heading.len()..].starts_with("\n\n"), "{heading} 后需空行");
        }
        assert!(md.contains("| 项目 | 值 |\n| :-- | :-- |\n"));
        assert!(md.contains("\n> "), "文件缺失提示应走引用块");
        assert_eq!(md.matches("</details>").count(), 1);

        let with_file = about_markdown(&state(), Some("# 清单\n\n- `tokio` · MIT"));
        assert!(!with_file.contains("未找到许可文件"));
        assert!(with_file.contains("<details><summary>📜 第三方依赖许可证清单"));
        assert!(with_file.contains("</details>\n\n<details>"), "两个折叠块之间要留空行");
        assert_eq!(with_file.matches("</details>").count(), 2);
    }

    #[test]
    fn about_truncates_embedded_license_when_too_long() {
        let dir = std::env::temp_dir().join(format!("koipy_about_long_{}", std::process::id()));
        let resources = dir.join("resources");
        std::fs::create_dir_all(&resources).expect("建目录失败");
        std::fs::write(resources.join("THIRD-PARTY-LICENSES.md"), "x".repeat(EMBED_LIMIT + 500)).expect("写文件失败");

        let st = state();
        st.set_data_dir(dir.clone());
        let embedded = embedded_license(&st).expect("应读到清单");
        assert!(
            embedded.chars().count() <= EMBED_LIMIT + 60,
            "实际长度: {}",
            embedded.chars().count()
        );
        assert!(embedded.contains("清单过长已截断"));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// 真实清单内嵌后仍要装得进单条消息。rich message 的 markdown 长度上限未公开，
    /// 这里按普通 TG 消息的 4096 字符保守守着，防止以后清单变长把整条消息撑炸。
    #[test]
    fn about_with_real_license_fits_one_message() {
        let license = include_str!("../../../../resources/THIRD-PARTY-LICENSES.md");
        let md = about_markdown(&state(), Some(license));
        let len = md.chars().count();
        assert!(len < 4096, "实际长度: {len} 字符");
        assert!(md.contains("闭源软件"), "真实清单应带闭源声明");
        assert!(md.contains("`tokio` 1.53.2"));
        assert_eq!(md.matches("</details>").count(), 2);
    }

    #[test]
    fn panel_contains_system_and_bot_info() {
        let body = only_text(panel(&ctx("/panel"), &state()));
        assert!(body.contains("控制面板"), "应包含 panel 文案: {body}");
        assert!(body.contains(env!("CARGO_PKG_VERSION")));
        assert!(body.contains("提交哈希"), "应包含 commit 行: {body}");
    }

    /// 回归：普通 `cargo build` / `cargo test` 也必须拿到构建元数据，不能一直是 unknown。
    #[test]
    fn build_metadata_is_injected_without_external_env() {
        let commit = option_env!("KOIPY_COMMIT").unwrap_or("unknown");
        let build_time = option_env!("KOIPY_BUILD_TIME").unwrap_or("unknown");
        let body = botinfo(&state());
        assert!(body.contains(commit) && body.contains(build_time), "实际: {body}");

        // 有 .git 时 build.rs 必须给出真实值；源码 tarball（无 .git）不强制。
        let git_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.git");
        if git_dir.exists() {
            assert_ne!(commit, "unknown", "build.rs 未注入提交哈希");
            assert_ne!(build_time, "unknown", "build.rs 未注入编译时间");
            assert!(commit.len() >= 7, "提交哈希异常: {commit}");
            assert!(
                build_time.ends_with('Z') && build_time.contains('T'),
                "时间格式应为 UTC ISO: {build_time}"
            );
        }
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
