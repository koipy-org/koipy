//! 版本管理：单一来源 = workspace Cargo.toml 的 `[workspace.package].version`。
//!
//! 替代原版 `utils/tools/get_koipy_version.py`（从 `utils.__version__` 剥离后缀写 version.txt）
//! 与 `patch.py` 的版本注入。有意偏离：不再维护 version.txt / pyproject 双源，
//! 「改版本」就是改 workspace Cargo.toml。

use clap::Subcommand;
use std::fs;

#[derive(Debug, Subcommand)]
pub enum VersionAction {
    /// 打印当前版本（workspace 单一来源 + 剥离预发布后缀的发布版本号）。
    Show,
    /// 把新版本写入 workspace Cargo.toml。
    Bump {
        /// 新版本号，形如 2.0.3 或 2.0.3-rc.1。
        new: String,
        /// 只打印将要做的修改，不写盘。
        #[arg(long)]
        dry_run: bool,
    },
}

pub fn run(action: Option<VersionAction>) -> anyhow::Result<()> {
    let root = crate::util::workspace_root();
    let manifest_path = root.join("Cargo.toml");
    let manifest = fs::read_to_string(&manifest_path)?;
    match action {
        None | Some(VersionAction::Show) => {
            let current = workspace_version(&manifest)
                .ok_or_else(|| anyhow::anyhow!("{} 中未找到 [workspace.package].version", manifest_path.display()))?;
            println!("workspace   : {current}");
            println!("release     : {}", strip_pre_release(&current));
            Ok(())
        }
        Some(VersionAction::Bump { new, dry_run }) => {
            validate_version(&new)?;
            let old = workspace_version(&manifest)
                .ok_or_else(|| anyhow::anyhow!("{} 中未找到 [workspace.package].version", manifest_path.display()))?;
            if dry_run {
                println!("[dry-run] {old} -> {new}");
                return Ok(());
            }
            let updated = bump_workspace_version(&manifest, &new)?;
            fs::write(&manifest_path, updated)?;
            println!("{}: {old} -> {new}", manifest_path.display());
            Ok(())
        }
    }
}

/// 剥离预发布后缀：`2.0.2-dev` -> `2.0.2`（对齐原版 `__version__.split("-")[0]`）。
pub fn strip_pre_release(v: &str) -> &str {
    v.split('-').next().unwrap_or(v)
}

/// 校验 `X.Y.Z` 或 `X.Y.Z-<预发布>` 形态。
pub fn validate_version(v: &str) -> anyhow::Result<()> {
    let re = regex::Regex::new(r"^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$")?;
    if re.is_match(v) {
        Ok(())
    } else {
        anyhow::bail!("非法版本号: {v}（期望 X.Y.Z 或 X.Y.Z-后缀）")
    }
}

/// 从 Cargo.toml 文本中读取 `[workspace.package]` 段的 version。
pub fn workspace_version(manifest: &str) -> Option<String> {
    let mut in_section = false;
    for line in manifest.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == "[workspace.package]";
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(value) = rest.strip_prefix('=') {
                let value = value.trim().trim_matches('"');
                return Some(value.to_string());
            }
        }
    }
    None
}

/// 在 `[workspace.package]` 段内把 `version = "..."` 行替换为 new。
/// 段外（如各 crate 的 `version.workspace = true`）不受影响；保留原文换行形态。
pub fn bump_workspace_version(manifest: &str, new: &str) -> anyhow::Result<String> {
    let mut in_section = false;
    let mut replaced = false;
    let mut out = String::with_capacity(manifest.len() + 32);
    for line in manifest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\n', '\r']);
        if trimmed.starts_with('[') {
            in_section = trimmed == "[workspace.package]";
        }
        if in_section && !replaced && trimmed.starts_with("version") {
            let mut iter = trimmed.splitn(2, '=');
            let key = iter.next().unwrap_or("").trim();
            if key == "version" {
                let line_ending = if line.ends_with("\r\n") {
                    "\r\n"
                } else if line.ends_with('\n') {
                    "\n"
                } else {
                    ""
                };
                out.push_str(&format!("version = \"{new}\"{line_ending}"));
                replaced = true;
                continue;
            }
        }
        out.push_str(line);
    }
    if !replaced {
        anyhow::bail!("未在 [workspace.package] 段找到 version 行");
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const SAMPLE: &str = "[workspace]\nmembers = [\"app\"]\n\n[workspace.package]\nversion = \"2.0.2\"\nedition = \"2024\"\n\n[workspace.dependencies]\nserde = \"1\"\n\n[package]\nname = \"x\"\nversion.workspace = true\n";

    #[test]
    fn strip_pre_release_matches_python_split() {
        assert_eq!(strip_pre_release("2.0.2-dev"), "2.0.2");
        assert_eq!(strip_pre_release("2.0.1"), "2.0.1");
        assert_eq!(strip_pre_release("1.2.3-rc.1-x"), "1.2.3");
    }

    #[test]
    fn validate_version_accepts_and_rejects() {
        assert!(validate_version("2.0.3").is_ok());
        assert!(validate_version("2.0.3-rc.1").is_ok());
        assert!(validate_version("v2.0.3").is_err());
        assert!(validate_version("2.0").is_err());
        assert!(validate_version("").is_err());
    }

    #[test]
    fn bump_replaces_only_workspace_package_version() {
        let out = bump_workspace_version(SAMPLE, "2.1.0").unwrap();
        assert!(out.contains("version = \"2.1.0\""));
        assert!(!out.contains("version = \"2.0.2\""));
        // 段外的 version.workspace = true 不受影响
        assert!(out.contains("version.workspace = true"));
        assert!(out.contains("serde = \"1\""));
        // 只改一处
        assert_eq!(out.matches("version = \"").count(), 1);
    }

    #[test]
    fn bump_errors_when_section_missing() {
        assert!(bump_workspace_version("[package]\nname = \"x\"\n", "1.0.0").is_err());
    }

    #[test]
    fn bump_preserves_no_trailing_newline_shape() {
        let src = "[workspace.package]\nversion = \"1.0.0\"";
        let out = bump_workspace_version(src, "1.1.0").unwrap();
        assert_eq!(out, "[workspace.package]\nversion = \"1.1.0\"");
    }

    #[test]
    fn workspace_version_reads_current_value() {
        assert_eq!(workspace_version(SAMPLE).as_deref(), Some("2.0.2"));
    }

    #[test]
    fn workspace_version_none_when_missing() {
        assert!(workspace_version("[package]\nversion = \"1.0.0\"\n").is_none());
    }
}
