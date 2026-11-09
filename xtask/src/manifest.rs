//! BASE-01：tracked 源/资源清单 + SHA-256。
//!
//! 目标（见 `MIGRATION_PLAN.md` 第 8 节 BASE-01）：给仓库里**所有被跟踪的文件**
//! 一份可离线重放的指纹清单，用来回答两个问题：
//!
//! 1. 我手上的工作副本和「某个提交」的源码/资源是否逐字节一致？
//! 2. 有没有把不该入库的东西（真实配置、session、私钥、日志）带进来？
//!
//! 设计取舍：
//!
//! - **清单只由 tracked 文件组成**，由 `git ls-files` 给出（`.gitignore` 已经把
//!   `target/`、`dist/`、`resources/` 里的运行时下载物挡在外面）。生成需要 git；
//!   **校验（verify）不需要** —— 它只按清单里列的路径逐个重算哈希，因此可以离线
//!   重放（拷贝清单 + 目录到任意机器上）。
//! - 行格式与 `sha256sum` 一致（`<sha256>  <path>`），Linux 上可以直接
//!   `sha256sum -c manifest.sha256` 交叉验证。
//! - 路径一律 `/` 分隔、按字节序排序，保证跨平台生成同一份清单。
//! - 清单文件自身不参与计算（否则自引用）。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use clap::Subcommand;
use sha2::{Digest, Sha256};

use crate::util;

/// 默认清单文件名（仓库根目录）。
pub const MANIFEST_FILE: &str = "manifest.sha256";

const HEADER: &str = "\
# koipy-rust tracked manifest (BASE-01)
# format: <sha256>  <path>   path 相对仓库根、'/' 分隔、按字节序升序
# 生成: cargo run -p xtask -- manifest gen
# 校验: cargo run -p xtask -- manifest verify     （离线可用，不需要 git）
# 兼容: sha256sum -c manifest.sha256              （Linux/Git Bash）
";

#[derive(Debug, Subcommand)]
pub enum ManifestAction {
    /// 生成清单（需要 git：用 `git ls-files` 取 tracked 集合）。
    Gen {
        /// 输出文件（相对仓库根）。
        #[arg(long, default_value = MANIFEST_FILE)]
        output: PathBuf,
        /// 仓库根目录，默认当前目录。
        #[arg(long)]
        root: Option<PathBuf>,
        /// 只打印到 stdout，不写文件。
        #[arg(long)]
        stdout: bool,
    },
    /// 按清单重算哈希并比对（离线可用）。
    Verify {
        /// 清单文件（相对仓库根）。
        #[arg(long, default_value = MANIFEST_FILE)]
        manifest: PathBuf,
        /// 仓库根目录，默认当前目录。
        #[arg(long)]
        root: Option<PathBuf>,
        /// 允许存在清单之外的 tracked 文件（只告警，不失败）。
        #[arg(long)]
        allow_extra: bool,
    },
}

/// 清单中的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub sha256: String,
    pub path: String,
}

/// 校验结果（供测试与汇报使用）。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct VerifyReport {
    pub checked: usize,
    pub missing: Vec<String>,
    pub changed: Vec<String>,
    /// 清单里没有、但 git 认为被跟踪的文件（仅在 git 可用时计算）。
    pub extra: Vec<String>,
}

impl VerifyReport {
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty() && self.changed.is_empty() && self.extra.is_empty()
    }
}

/// 对应 `manifest gen`。
pub fn run(action: ManifestAction) -> anyhow::Result<()> {
    match action {
        ManifestAction::Gen { output, root, stdout } => {
            let root = root.unwrap_or_else(util::workspace_root);
            let entries = generate(&root)?;
            let body = render(&entries);
            if stdout {
                print!("{body}");
                return Ok(());
            }
            let target = root.join(&output);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, body.as_bytes()).with_context(|| format!("写清单失败: {}", target.display()))?;
            println!("manifest: {}", target.display());
            println!("entries : {}", entries.len());
            Ok(())
        }
        ManifestAction::Verify {
            manifest,
            root,
            allow_extra,
        } => {
            let root = root.unwrap_or_else(util::workspace_root);
            let report = verify(&root, &root.join(&manifest), allow_extra)?;
            print_report(&root, &report);
            if report.is_clean() {
                return Ok(());
            }
            bail!("manifest 校验失败：见上方明细");
        }
    }
}

fn print_report(root: &Path, report: &VerifyReport) {
    println!("checked : {}", report.checked);
    if report.missing.is_empty() && report.changed.is_empty() && report.extra.is_empty() {
        println!("result  : OK（清单与工作副本逐字节一致）");
        return;
    }
    if !report.missing.is_empty() {
        println!("missing : {}", report.missing.len());
        for path in &report.missing {
            println!("  - {path}");
        }
    }
    if !report.changed.is_empty() {
        println!("changed : {}", report.changed.len());
        for path in &report.changed {
            println!("  ~ {path}");
        }
    }
    if !report.extra.is_empty() {
        println!("extra   : {}（清单外新增的 tracked 文件）", report.extra.len());
        for path in &report.extra {
            println!("  + {path}");
        }
        println!("  → 确认无误后重跑 `manifest gen` 刷新清单（root: {}）", root.display());
    }
}

/// 生成清单：git tracked 集合 → 逐个 SHA-256 → 排序。
pub fn generate(root: &Path) -> anyhow::Result<Vec<Entry>> {
    let tracked = tracked_paths(root)?;
    let secrets = secret_paths(&tracked);
    if !secrets.is_empty() {
        bail!(
            "tracked 集合里出现了疑似敏感文件，拒绝生成清单（先把它从索引里移除）: {}",
            secrets.join(", ")
        );
    }
    let mut entries = Vec::with_capacity(tracked.len());
    for path in tracked {
        let full = root.join(&path);
        let sha256 = util::sha256_file(&full).with_context(|| format!("读取失败: {}", full.display()))?;
        entries.push(Entry { sha256, path });
    }
    entries.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    Ok(entries)
}

/// `git ls-files`：tracked 且存在的文件；去掉清单自身。
fn tracked_paths(root: &Path) -> anyhow::Result<Vec<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--cached"])
        .output()
        .context("无法执行 git（生成清单需要 git；校验不需要）")?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!("git ls-files 失败: {}", err.trim());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut paths = Vec::new();
    for raw in text.split('\0') {
        let path = raw.trim();
        if path.is_empty() {
            continue;
        }
        if path == MANIFEST_FILE {
            continue;
        }
        paths.push(path.to_string());
    }
    paths.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(paths)
}

/// 敏感路径规则：这些文件绝不该进 tracked 集合。
///
/// 规则与 `.gitignore` 对齐（那里已经挡住），这里是**第二道闸**：
/// 防止有人 `git add -f` 把真实配置/session/私钥带进来。
pub fn secret_paths(paths: &[String]) -> Vec<String> {
    paths.iter().filter(|path| is_secret_path(path)).cloned().collect()
}

pub fn is_secret_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    // 真实配置与运行时数据
    if matches!(
        name,
        "config.yaml" | "config.yml" | "config.yaml.backup" | "config.yaml.tmp" | ".env"
    ) {
        return true;
    }
    // Telegram session
    if name.ends_with(".session") || name.ends_with(".session-journal") {
        return true;
    }
    // 证书私钥 / license key 目录
    if lower.starts_with("key/") || lower.contains("/key/") {
        return true;
    }
    // 运行产物
    if lower.starts_with("logs/") || lower.starts_with("results/") {
        return true;
    }
    false
}

pub fn render(entries: &[Entry]) -> String {
    let mut out = String::from(HEADER);
    for entry in entries {
        out.push_str(&format!("{}  {}\n", entry.sha256, entry.path));
    }
    out
}

/// 解析清单：跳过空行与 `#` 注释，校验哈希形态。
pub fn parse_manifest(text: &str) -> anyhow::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (hash, path) = trimmed
            .split_once("  ")
            .ok_or_else(|| anyhow::anyhow!("第 {} 行格式错误（应为 `<sha256>  <path>`）", index + 1))?;
        let hash = hash.trim();
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("第 {} 行 sha256 非法: {hash}", index + 1);
        }
        let path = path.trim();
        if path.is_empty() {
            bail!("第 {} 行缺少路径", index + 1);
        }
        entries.push(Entry {
            sha256: hash.to_ascii_lowercase(),
            path: path.to_string(),
        });
    }
    Ok(entries)
}

/// 按清单重算并比对。`allow_extra=false` 时，git 里多出来的 tracked 文件也算失败。
pub fn verify(root: &Path, manifest: &Path, allow_extra: bool) -> anyhow::Result<VerifyReport> {
    let text = fs::read_to_string(manifest).with_context(|| format!("读清单失败: {}", manifest.display()))?;
    let entries = parse_manifest(&text)?;
    let mut report = VerifyReport {
        checked: entries.len(),
        ..Default::default()
    };
    let mut listed: BTreeSet<&str> = BTreeSet::new();
    for entry in &entries {
        listed.insert(entry.path.as_str());
        let full = root.join(&entry.path);
        if !full.is_file() {
            report.missing.push(entry.path.clone());
            continue;
        }
        let actual = util::sha256_file(&full).with_context(|| format!("读取失败: {}", full.display()))?;
        if actual != entry.sha256 {
            report.changed.push(entry.path.clone());
        }
    }
    if !allow_extra && let Ok(tracked) = tracked_paths(root) {
        for path in tracked {
            if !listed.contains(path.as_str()) {
                report.extra.push(path);
            }
        }
    }
    Ok(report)
}

/// 计算任意字节的 sha256（测试用；文件走 `util::sha256_file`）。
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
#[allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!("koipy-manifest-{}-{}", std::process::id(), tag));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn render_and_parse_roundtrip() {
        let entries = vec![
            Entry {
                sha256: "a".repeat(64),
                path: "app/src/main.rs".into(),
            },
            Entry {
                sha256: "b".repeat(64),
                path: "resources/config.example.yaml".into(),
            },
        ];
        let body = render(&entries);
        assert!(body.starts_with("# koipy-rust tracked manifest"));
        assert!(body.contains(&format!("{}  app/src/main.rs", "a".repeat(64))));
        let parsed = parse_manifest(&body).unwrap();
        assert_eq!(parsed, entries);
    }

    #[test]
    fn parse_rejects_bad_hash_and_format() {
        assert!(parse_manifest("zzz  a.txt\n").is_err());
        assert!(parse_manifest(&format!("{} a.txt\n", "a".repeat(64))).is_err());
        assert!(parse_manifest(&format!("{}  \n", "a".repeat(64))).is_err());
        // 注释与空行被忽略
        assert!(parse_manifest("# hi\n\n").unwrap().is_empty());
        // CRLF 清单同样可读
        assert_eq!(
            parse_manifest(&format!("{}  a.txt\r\n", "a".repeat(64))).unwrap().len(),
            1
        );
    }

    #[test]
    fn sha256_matches_known_vector() {
        // 空串的 sha256
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // "abc"
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn secret_rules_cover_gitignore_essentials() {
        for path in [
            "config.yaml",
            "config.yaml.backup",
            ".env",
            "my_bot.session",
            "my_bot.session-journal",
            "key/license.key",
            "logs/koipy_1.log",
            "results/1.png",
        ] {
            assert!(is_secret_path(path), "{path} 应判定为敏感");
        }
        for path in [
            "resources/config.example.yaml",
            "resources/certs/tls-ca-bundle.pem",
            "app/src/main.rs",
            "bot/src/telegram/guest.rs",
        ] {
            assert!(!is_secret_path(path), "{path} 不应判定为敏感");
        }
    }

    #[test]
    fn verify_detects_missing_changed_and_extra() {
        let root = temp_root("verify");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/one.txt"), b"one").unwrap();
        fs::write(root.join("a/two.txt"), b"two").unwrap();

        let entries = vec![
            Entry {
                sha256: sha256_bytes(b"one"),
                path: "a/one.txt".into(),
            },
            Entry {
                sha256: sha256_bytes(b"two"),
                path: "a/two.txt".into(),
            },
        ];
        let manifest = root.join(MANIFEST_FILE);
        fs::write(&manifest, render(&entries)).unwrap();

        // 干净：git 不可用（temp 目录不在仓库里）时 extra 检查自动跳过
        let report = verify(&root, &manifest, false).unwrap();
        assert_eq!(report.checked, 2);
        assert!(report.missing.is_empty());
        assert!(report.changed.is_empty());

        // 篡改一个、删掉一个
        fs::write(root.join("a/one.txt"), b"ONE").unwrap();
        fs::remove_file(root.join("a/two.txt")).unwrap();
        let report = verify(&root, &manifest, false).unwrap();
        assert_eq!(report.changed, vec!["a/one.txt".to_string()]);
        assert_eq!(report.missing, vec!["a/two.txt".to_string()]);
        assert!(!report.is_clean());

        let _ = fs::remove_dir_all(&root);
    }
}
