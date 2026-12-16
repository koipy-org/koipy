//! Generates release notes and publishes Telegram announcements.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcCommand;

use clap::Subcommand;

use crate::util;

mod telegram;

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
    /// Upload the release archives and reply with a Telegram announcement.
    Announce {
        /// 目标频道（@频道名 或数字 id）。
        #[arg(long, allow_negative_numbers = true)]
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

            let version = version.trim_start_matches('v');
            crate::version::validate_version(version)?;
            let uploads = versioned_artifacts(&artifacts_dir, Some(version))?;
            let announcement = telegram::Announcement::load(&chat, version, &changelog_path, &uploads)?;
            if !yes {
                println!("[dry-run] {chat}\n{}", announcement.markdown(&[]));
                println!("[dry-run] Pass --yes to upload the files and post the announcement.");
                return Ok(());
            }
            let token = token
                .or_else(|| std::env::var("TELEGRAM_BOT_TOKEN").ok())
                .filter(|t| !t.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("Missing TELEGRAM_BOT_TOKEN or --token"))?;
            let client = util::http_client(proxy.as_deref(), Some(300))?;
            announcement.send(&client, token.trim())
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

/// Finds the expected release artifacts in the archive directory.
pub fn collect_artifacts(artifacts_dir: &Path) -> anyhow::Result<Vec<(String, PathBuf)>> {
    versioned_artifacts(artifacts_dir, None)
}

fn versioned_artifacts(artifacts_dir: &Path, version: Option<&str>) -> anyhow::Result<Vec<(String, PathBuf)>> {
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
                if let Some(v) = version
                    && stem != format!("koipy-v{v}-{target}")
                    && stem != format!("{legacy}-v{v}")
                {
                    continue;
                }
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

#[cfg(test)]
#[allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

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
        let release = versioned_artifacts(&dir, Some("3.0.0")).unwrap();
        assert_eq!(release.len(), 1);
        assert_eq!(release[0].1, linux);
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
