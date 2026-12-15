//! Generates release notes and publishes Telegram announcements.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcCommand;

use clap::Subcommand;

use crate::util;

/// Expected release artifacts for supported platforms.
pub const RELEASE_ARTIFACTS: &[(&str, &str)] = &[
    ("x86_64-unknown-linux-musl", "koipy-linux-amd64"),
    ("x86_64-pc-windows-msvc", "koipy-windows-amd64"),
    ("x86_64-apple-darwin", "koipy-darwin-amd64"),
    ("aarch64-apple-darwin", "koipy-darwin-arm64"),
    ("aarch64-unknown-linux-musl", "koipy-linux-arm64"),
];

#[derive(Debug, Subcommand)]
pub enum ReleaseAction {
    /// 向 Telegram 频道发送发布播报（changelog 消息 + 逐个上传归档 + 置顶最后一条）。
    Announce {
        /// 目标频道（@频道名 或数字 id）。
        #[arg(long)]
        chat: String,
        /// CHANGELOG.md 路径。
        #[arg(long, default_value = "CHANGELOG.md")]
        changelog: PathBuf,
        /// 归档所在目录（release-pack 的输出）。
        #[arg(long, default_value = "dist")]
        artifacts_dir: PathBuf,
        /// 归档版本号（默认取 workspace 版本剥离后缀）。
        #[arg(long)]
        version: Option<String>,
        /// Bot token（缺省读环境变量 TELEGRAM_BOT_TOKEN）。
        #[arg(long)]
        token: Option<String>,
        /// 代理，例如 socks5://127.0.0.1:1080。
        #[arg(long)]
        proxy: Option<String>,
        /// 实际发送（缺省 dry-run，只打印计划）。
        #[arg(long)]
        yes: bool,
    },
    /// 列出最近两个标签之间的提交。
    Notes {
        /// 仓库路径，默认当前目录。
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
}

pub fn run(action: ReleaseAction) -> anyhow::Result<()> {
    match action {
        ReleaseAction::Announce {
            chat,
            changelog,
            artifacts_dir,
            version,
            token,
            proxy,
            yes,
        } => {
            let base = util::workspace_root();
            let changelog_path = if changelog.is_absolute() {
                changelog
            } else {
                base.join(&changelog)
            };
            let artifacts_dir = if artifacts_dir.is_absolute() {
                artifacts_dir
            } else {
                base.join(&artifacts_dir)
            };
            let version = match &version {
                Some(v) => v.clone(),
                None => crate::version::strip_pre_release(env!("CARGO_PKG_VERSION")).to_string(),
            };

            let changelog_text = fs::read_to_string(&changelog_path)
                .map_err(|e| anyhow::anyhow!("无法读取 {}: {e}", changelog_path.display()))?;
            let message = build_changelog_message(&version, &changelog_text);
            let uploads = collect_artifacts(&artifacts_dir)?;

            if !yes {
                println!("[dry-run] 目标频道 : {chat}");
                println!("[dry-run] 版本    : v{version}");
                println!("[dry-run] 播报文本:\n---\n{message}\n---");
                println!("[dry-run] 上传归档:");
                for (target, path) in &uploads {
                    println!(
                        "  {target}: {} ({} bytes)",
                        path.display(),
                        fs::metadata(path).map(|m| m.len()).unwrap_or(0)
                    );
                }
                let missing: Vec<_> = RELEASE_ARTIFACTS
                    .iter()
                    .map(|(triple, _)| triple)
                    .filter(|t| !uploads.iter().any(|(target, _)| target == *t))
                    .collect();
                if !missing.is_empty() {
                    let names: Vec<String> = missing.into_iter().map(|t| (*t).to_string()).collect();
                    println!("[dry-run] 缺失（将跳过）: {}", names.join(", "));
                }
                println!("[dry-run] 发送后将置顶最后一条归档消息。");
                println!("确认无误后加 --yes 执行。");
                return Ok(());
            }

            let token = match &token {
                Some(t) => t.clone(),
                None => std::env::var("TELEGRAM_BOT_TOKEN")
                    .map_err(|_| anyhow::anyhow!("缺少 bot token：--token 或环境变量 TELEGRAM_BOT_TOKEN"))?,
            };
            send_announcement(&token, proxy.as_deref(), &chat, &message, &uploads)?;
            Ok(())
        }
        ReleaseAction::Notes { repo } => {
            let commits = get_commits_between_last_two_tags(&repo)?;
            if commits.is_empty() {
                println!("（最近两个 tag 之间没有 commit）");
            }
            for c in &commits {
                println!("{c}");
            }
            Ok(())
        }
    }
}

/// Formats the changelog for a Telegram announcement.
pub fn build_changelog_message(version: &str, changelog_text: &str) -> String {
    let rest = match changelog_text.split_once('\n') {
        Some((_, rest)) => rest.to_string(),
        None => String::new(),
    };
    format!("🔔Koipy v{version} 发布包\n⬆️更新日志: \n\n{rest}")
}

/// Finds the expected release artifacts in the archive directory.
pub fn collect_artifacts(artifacts_dir: &Path) -> anyhow::Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    for &(target, legacy) in RELEASE_ARTIFACTS {
        let suffix = format!("-{target}");
        let prefix = format!("{legacy}-v");
        let mut found = None;
        if let Ok(entries) = fs::read_dir(artifacts_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                let Some(stem) = name.strip_suffix(".zip").or_else(|| name.strip_suffix(".tar.gz")) else {
                    continue;
                };
                if stem.starts_with("koipy-") && stem.ends_with(&suffix) {
                    found = Some(entry.path());
                    break;
                }
                if stem.starts_with(&prefix) {
                    found = Some(entry.path());
                }
            }
        }
        if let Some(path) = found {
            out.push((target.to_string(), path));
        }
    }
    Ok(out)
}

/// 最近两个 tag（按创建日期倒序）之间的 commit 行。
pub fn get_commits_between_last_two_tags(repo: &Path) -> anyhow::Result<Vec<String>> {
    let tags = run_git(repo, &["tag", "--sort=-creatordate"])?;
    let tag_list = parse_nonempty_lines(&tags);
    if tag_list.len() < 2 {
        anyhow::bail!("仓库中至少需要两个tag才能比较");
    }
    let range = format!("{}..{}", tag_list[1], tag_list[0]);
    let log = run_git(repo, &["log", "--pretty=format:%h - %an, %ar : %s", &range])?;
    Ok(parse_nonempty_lines(&log))
}

fn run_git(repo: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = ProcCommand::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .map_err(|e| anyhow::anyhow!("无法运行 git: {e}"))?;
    if !out.status.success() {
        anyhow::bail!(
            "git {} 失败: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn parse_nonempty_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

fn send_announcement(
    token: &str,
    proxy: Option<&str>,
    chat: &str,
    message: &str,
    uploads: &[(String, PathBuf)],
) -> anyhow::Result<()> {
    let client = util::http_client(proxy, Some(120))?;
    let api = |method: &str| format!("https://api.telegram.org/bot{token}/{method}");

    let resp: serde_json::Value = client
        .post(api("sendMessage"))
        .json(&serde_json::json!({ "chat_id": chat, "text": message }))
        .send()?
        .error_for_status()?
        .json()?;
    if resp["ok"].as_bool() != Some(true) {
        anyhow::bail!("sendMessage 失败: {resp}");
    }
    let message_id = resp["result"]["message_id"].as_i64().unwrap_or(0);
    println!("[announce] 播报已发送 message_id={message_id}");

    let mut last_message_id = message_id;
    for (target, path) in uploads {
        let file = fs::File::open(path)?;
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| target.clone());
        let part = reqwest::blocking::multipart::Part::reader(file)
            .file_name(file_name)
            .mime_str("application/octet-stream")?;
        let form = reqwest::blocking::multipart::Form::new()
            .text("chat_id", chat.to_string())
            .text("caption", target.clone())
            .part("document", part);
        let resp: serde_json::Value = client
            .post(api("sendDocument"))
            .multipart(form)
            .send()?
            .error_for_status()?
            .json()?;
        if resp["ok"].as_bool() != Some(true) {
            anyhow::bail!("sendDocument({target}) 失败: {resp}");
        }
        if let Some(id) = resp["result"]["message_id"].as_i64() {
            last_message_id = id;
        }
        println!("[announce] 已上传 {target}: {}", path.display());
    }

    let resp: serde_json::Value = client
        .post(api("pinChatMessage"))
        .json(&serde_json::json!({
            "chat_id": chat,
            "message_id": last_message_id,
            "disable_notification": true,
        }))
        .send()?
        .error_for_status()?
        .json()?;
    if resp["ok"].as_bool() != Some(true) {
        anyhow::bail!("pinChatMessage 失败: {resp}");
    }
    println!("[announce] 已置顶 message_id={last_message_id}");
    Ok(())
}

#[cfg(test)]
#[allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn changelog_message_matches_python_join() {
        let changelog = "## v2.0.2\n- fix a\n- fix b\n";
        let msg = build_changelog_message("2.0.2", changelog);
        assert_eq!(msg, "🔔Koipy v2.0.2 发布包\n⬆️更新日志: \n\n- fix a\n- fix b\n");
    }

    #[test]
    fn changelog_message_single_line() {
        let msg = build_changelog_message("1.0.0", "## v1.0.0");
        assert_eq!(msg, "🔔Koipy v1.0.0 发布包\n⬆️更新日志: \n\n");
    }

    #[test]
    fn changelog_message_empty_input() {
        let msg = build_changelog_message("1.0.0", "");
        assert_eq!(msg, "🔔Koipy v1.0.0 发布包\n⬆️更新日志: \n\n");
    }

    #[test]
    fn parse_nonempty_lines_drops_blank() {
        assert_eq!(
            parse_nonempty_lines("a\n\n b \n"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert!(parse_nonempty_lines("").is_empty());
    }

    #[test]
    fn collect_artifacts_matches_naming() {
        let dir = std::env::temp_dir().join(format!(
            "koipy_rel_{}_{}",
            std::process::id(),
            chrono::Utc::now().timestamp_millis()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("koipy-linux-amd64-v2.0.2.tar.gz"), b"x").unwrap();
        let linux = dir.join("koipy-v3.0.0-x86_64-unknown-linux-musl.tar.gz");
        fs::write(&linux, b"x").unwrap();
        fs::write(dir.join("koipy-preview-42-1-abcdef12-x86_64-pc-windows-msvc.zip"), b"x").unwrap();
        fs::write(dir.join("koipy-v3.0.0-aarch64-unknown-linux-musl.tar.gz.sha256"), b"x").unwrap();
        fs::write(dir.join("koipy-darwin-amd64-v2.0.2.zip"), b"x").unwrap();
        fs::write(dir.join("unrelated.zip"), b"x").unwrap();
        let got = collect_artifacts(&dir).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].1, linux);
        let targets: Vec<&str> = got.iter().map(|(t, _)| t.as_str()).collect();
        assert!(targets.contains(&"x86_64-unknown-linux-musl"));
        assert!(targets.contains(&"x86_64-pc-windows-msvc"));
        assert!(targets.contains(&"x86_64-apple-darwin"));
        assert!(!targets.contains(&"aarch64-unknown-linux-musl"));
    }
}
