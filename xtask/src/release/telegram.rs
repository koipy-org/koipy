//! Publishes release documents followed by a linked announcement.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use reqwest::blocking::{Client, RequestBuilder, multipart};
use serde_json::{Value, json};

const REPO: &str = "https://github.com/koipy-org/koipy";

pub(super) struct Announcement<'a> {
    chat: &'a str,
    version: &'a str,
    body: String,
    english: String,
    files: Vec<Archive<'a>>,
}

struct Archive<'a> {
    path: &'a Path,
    name: &'a str,
    note: &'static str,
    size: u64,
}

fn changelog(path: &Path, version: &str) -> Result<String> {
    let contents = fs::read_to_string(path).with_context(|| format!("Cannot read {}", path.display()))?;
    let (header, body) = contents.split_once('\n').context("Empty changelog")?;
    let tag = format!("v{version}");
    ensure!(
        header.split_whitespace().any(|s| s == tag || s == version),
        "{} does not match {tag}",
        path.display()
    );
    ensure!(!body.trim().is_empty(), "No release notes in {}", path.display());
    Ok(body.trim().to_owned())
}

fn sections(body: &str) -> String {
    let mut result = String::new();
    let mut fenced = false;
    let mut headings = false;
    for line in body.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if !fenced && line.trim_start().starts_with('#') {
            headings = true;
            if !result.is_empty() && !result.ends_with("\n\n") {
                result.push('\n');
            }
            result.push_str(line.trim());
            result.push_str("\n\n");
        } else if fenced || !line.trim().is_empty() || !result.ends_with("\n\n") {
            result.push_str(line);
            result.push('\n');
        }
    }
    if headings || body.contains("```") {
        return result.trim().to_owned();
    }
    let marker = regex::Regex::new(r"^(?:[-*•]\s+|\d+[.、)）]\s*)").ok();
    let mut list = String::from("## 更新日志\n");
    for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let item = marker
            .as_ref()
            .and_then(|re| re.find(line))
            .map_or(line, |m| &line[m.end()..]);
        list.push_str("\n- ");
        list.push_str(item);
    }
    list
}

fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut n = bytes as f64 / 1024.0;
    for unit in ["KB", "MB"] {
        if n < 1024.0 {
            return format!("{n:.1} {unit}");
        }
        n /= 1024.0;
    }
    format!("{n:.1} GB")
}

impl<'a> Announcement<'a> {
    pub(super) fn load(chat: &'a str, version: &'a str, path: &Path, uploads: &'a [(String, PathBuf)]) -> Result<Self> {
        let body = changelog(path, version)?;
        let en = path.with_extension("en.md");
        let english = if en.try_exists()? {
            changelog(&en, version)?
        } else {
            String::new()
        };
        let mut files = Vec::new();
        for (target, path) in uploads {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .context("Invalid archive filename")?;
            let size = fs::metadata(path)?.len();
            ensure!(size > 0, "Empty archive: {name}");
            let note = match target.as_str() {
                "x86_64-unknown-linux-musl" => "Linux x86_64 · 服务器 / 容器",
                "aarch64-unknown-linux-musl" => "Linux arm64 · ARM 服务器",
                "x86_64-pc-windows-msvc" => "Windows x86_64 · 桌面",
                "x86_64-apple-darwin" => "macOS Intel",
                "aarch64-apple-darwin" => "macOS Apple Silicon",
                _ => anyhow::bail!("Unknown platform: {target}"),
            };
            files.push(Archive { path, name, note, size });
        }
        ensure!(!files.is_empty(), "No archives for v{version}");
        Ok(Self {
            chat,
            version,
            body,
            english,
            files,
        })
    }

    fn downloads(&self, ids: &[i64], rich: bool) -> String {
        let mut out = String::new();
        for (i, file) in self.files.iter().enumerate() {
            let name = file.name;
            let url = match (self.chat.strip_prefix('@'), ids.get(i)) {
                (Some(user), Some(id)) => format!("https://t.me/{user}/{id}"),
                _ => format!("{REPO}/releases/download/v{}/{name}", self.version),
            };
            let label = if rich {
                format!("[{name}]({url})")
            } else {
                format!("{name}\n{url}")
            };
            out.push_str(&format!("\n- {label} · {}\n  - {}", size(file.size), file.note));
        }
        out
    }

    pub(super) fn markdown(&self, ids: &[i64]) -> String {
        let mut out = format!("# 🔔 Koipy v{}\n\n\\#release\n\n{}", self.version, sections(&self.body));
        if !self.english.is_empty() {
            out.push_str(&format!(
                "\n\n<details><summary>English</summary>\n\n{}\n\n</details>",
                self.english
            ));
        }
        out.push_str("\n\n---\n\n## 下载\n");
        out.push_str(&self.downloads(ids, true));
        out
    }

    fn plain_text(&self, ids: &[i64]) -> String {
        let title = format!("🔔Koipy v{} 发布包\n\n⬆️更新日志:\n\n", self.version);
        let downloads = format!("\n\n下载\n{}", self.downloads(ids, false));
        let mut available = 4096usize.saturating_sub(title.encode_utf16().count() + downloads.encode_utf16().count());
        let body: String = self
            .body
            .chars()
            .take_while(|c| {
                if c.len_utf16() > available {
                    return false;
                }
                available -= c.len_utf16();
                true
            })
            .collect();
        format!("{title}{body}{downloads}")
    }

    fn reply(&self, ids: &[i64]) -> Value {
        json!({"chat_id": self.chat, "reply_parameters":{"message_id": ids.last()},
        "reply_markup": {"inline_keyboard": [
            [{"text":"GitHub Release", "url":format!("{REPO}/releases/tag/v{}",self.version)}],
            [{"text":"问题反馈", "url":format!("{REPO}/issues")}, {"text":"源码", "url":REPO}]
        ]}})
    }

    pub(super) fn send(&self, client: &Client, token: &str) -> Result<()> {
        let post = |method: &str| client.post(format!("https://api.telegram.org/bot{token}/{method}"));
        let mut form = multipart::Form::new().text("chat_id", self.chat.to_owned());
        let mut media = Vec::new();
        let single = self.files.len() == 1;
        for (i, file) in self.files.iter().enumerate() {
            let key = if single {
                "document".to_owned()
            } else {
                format!("archive{i}")
            };
            let part = multipart::Part::reader_with_length(fs::File::open(file.path)?, file.size)
                .file_name(file.name.to_owned())
                .mime_str("application/octet-stream")?;
            media.push(json!({"type":"document", "media":format!("attach://{key}"), "caption":file.name}));
            form = form.part(key, part);
        }
        let upload = if single {
            post("sendDocument").multipart(form.text("caption", self.files[0].name.to_owned()))
        } else {
            post("sendMediaGroup").multipart(form.text("media", serde_json::to_string(&media)?))
        };
        let response = request(upload)?;
        let ids = message_ids(&response, self.files.len())?;
        println!("Uploaded release documents: {ids:?}");
        let mut payload = self.reply(&ids);
        payload["rich_message"] = json!({"markdown":self.markdown(&ids)});
        let mut sent = request(post("sendRichMessage").json(&payload))?;
        if matches!(sent["error_code"].as_i64(), Some(400 | 404)) {
            eprintln!("Rich announcement rejected, retrying as plain text.");
            let mut plain = self.reply(&ids);
            plain["text"] = json!(self.plain_text(&ids));
            plain["link_preview_options"] = json!({"is_disabled":true});
            sent = request(post("sendMessage").json(&plain))?;
        }
        let id = message_ids(&sent, 1)?;
        println!("Posted release announcement: {id:?}");
        Ok(())
    }
}

fn request(request: RequestBuilder) -> Result<Value> {
    let response = request.send().map_err(reqwest::Error::without_url)?;
    Ok(response.json::<Value>().map_err(reqwest::Error::without_url)?)
}

fn message_ids(response: &Value, expected: usize) -> Result<Vec<i64>> {
    ensure!(
        response["ok"] == true,
        "Telegram rejected request: {} ({})",
        response["description"],
        response["error_code"]
    );
    let result = &response["result"];
    let messages = result.as_array().map_or(std::slice::from_ref(result), Vec::as_slice);
    ensure!(messages.len() == expected, "Incomplete Telegram album");
    messages
        .iter()
        .map(|m| {
            m["message_id"]
                .as_i64()
                .filter(|id| *id > 0)
                .context("Missing Telegram message ID")
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sample() -> Announcement<'static> {
        Announcement {
            chat: "@sample",
            version: "3.0.1",
            body: "### Linux\n* First\n### Windows\n* Second".into(),
            english: "Changes".into(),
            files: vec![Archive {
                path: Path::new("app.zip"),
                name: "app.zip",
                note: "Windows",
                size: 1536,
            }],
        }
    }

    #[test]
    fn announcement_replies_to_last_document_and_links_each_file() {
        let msg = sample();
        let body = msg.markdown(&[42]);
        assert!(body.contains("* First\n\n### Windows\n\n* Second"));
        assert!(body.contains("<details><summary>English</summary>"));
        assert!(body.contains("[app.zip](https://t.me/sample/42) · 1.5 KB"));
        let reply = msg.reply(&[42, 43]);
        assert_eq!(reply["reply_parameters"]["message_id"], 43);
        assert_eq!(
            reply["reply_markup"]["inline_keyboard"][0][0]["url"],
            format!("{REPO}/releases/tag/v3.0.1")
        );
    }

    #[test]
    fn plain_fallback_preserves_downloads_for_long_notes() {
        let mut msg = sample();
        msg.chat = "-100123";
        msg.body = "🎉".repeat(5000);
        let plain = msg.plain_text(&[42]);
        assert!(plain.encode_utf16().count() <= 4096);
        assert!(plain.contains("/releases/download/v3.0.1/app.zip"));
        assert!(!plain.contains("t.me/"));
    }

    #[test]
    fn reject_failed_or_incomplete_uploads_before_replying() {
        let album = json!({"ok":true,"result":[{"message_id":41},{"message_id":42}]});
        assert_eq!(message_ids(&album, 2).unwrap(), [41, 42]);
        assert!(message_ids(&album, 3).is_err());
        assert!(message_ids(&json!({"ok":false,"error_code":403}), 1).is_err());
        assert_eq!(
            message_ids(&json!({"ok":true,"result":{"message_id":5}}), 1).unwrap(),
            [5]
        );
    }

    #[test]
    fn normalize_legacy_notes_and_keep_code_blocks() {
        assert_eq!(
            sections("1. One\n2、Two\n* Three"),
            "## 更新日志\n\n- One\n- Two\n- Three"
        );
        assert_eq!(sections("```\n# sample\n```"), "```\n# sample\n```");
    }
}
