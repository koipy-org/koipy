//! miaospeed 安装器与版本探测。
//!
//! 原版 `utils/tools/miaospeed_installer.py` 是空 stub（`install_miaospeed(): pass`），
//! 没有可对齐的行为基线；这里是增强实现（需在报告中注明）：
//! - 下载 miaospeed 发布二进制到 resources/（默认 GitHub latest，--url 可覆盖）
//! - 目标已存在时默认拒绝覆盖（--force 才覆盖）
//! - 默认 dry-run，--yes 才真正下载/写盘
//! - `probe` 子命令运行 `miaospeed -v` 并解析版本号

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcCommand;

use clap::Subcommand;

use crate::util;

/// TODO(upstream): 确认 AirportR/miaospeed 的 release 资产命名是否为 miaospeed-{os}-{arch}。
pub const MIAOSPEED_RELEASE_URL: &str = "https://github.com/AirportR/miaospeed/releases/latest/download/{}";

pub const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Subcommand)]
pub enum MiaospeedAction {
    /// 下载 miaospeed 二进制（默认 dry-run，--yes 执行）。
    Install {
        /// 安装目录，默认 resources。
        #[arg(long, default_value = "resources")]
        bin_dir: PathBuf,
        /// 直接指定下载 URL（跳过默认的 GitHub latest 拼装）。
        #[arg(long)]
        url: Option<String>,
        /// 下载代理，例如 socks5://127.0.0.1:1080。
        #[arg(long)]
        proxy: Option<String>,
        /// 目标已存在时仍覆盖。
        #[arg(long)]
        force: bool,
        /// 真正执行（缺省只打印计划）。
        #[arg(long)]
        yes: bool,
    },
    /// 运行 miaospeed -v 探测版本。
    Probe {
        /// miaospeed 二进制路径。
        #[arg(long, default_value = "resources")]
        bin_dir: PathBuf,
    },
}

pub fn run(action: MiaospeedAction) -> anyhow::Result<()> {
    match action {
        MiaospeedAction::Install {
            bin_dir,
            url,
            proxy,
            force,
            yes,
        } => {
            let base = util::workspace_root();
            let bin_dir = resolve_dir(&bin_dir, &base);
            let binary_name = default_binary_name(util::platform_name()?)?;
            let dest = bin_dir.join(&binary_name);

            let url = match &url {
                Some(u) => u.clone(),
                None => MIAOSPEED_RELEASE_URL.replace("{}", &binary_name),
            };

            if dest.exists() && !force && yes {
                anyhow::bail!("目标已存在: {}（--force 覆盖）", dest.display());
            }

            if !yes {
                println!("[dry-run] 将下载: {url}");
                println!("[dry-run] 目标    : {}", dest.display());
                println!("[dry-run] 已存在  : {}", dest.exists());
                println!("[dry-run] 代理    : {}", proxy.as_deref().unwrap_or("(无)"));
                println!("确认无误后加 --yes 执行。");
                return Ok(());
            }

            fs::create_dir_all(&bin_dir)?;
            println!("[miaospeed] downloading: {url}");
            let client = util::http_client(proxy.as_deref(), None)?;
            let tmp = bin_dir.join(format!("{binary_name}.download"));
            util::download_to_file(&client, &url, &tmp, MAX_DOWNLOAD_BYTES)?;

            // zip 归档则解包取首个可执行；否则视为裸二进制。
            let final_dest = if is_zip(&tmp)? {
                crate::substore::extract_zip(&tmp, &bin_dir)?;
                let _ = fs::remove_file(&tmp);
                find_extracted_binary(&bin_dir, &binary_name)
                    .ok_or_else(|| anyhow::anyhow!("解压完成但未找到 {binary_name}"))?
            } else {
                fs::rename(&tmp, &dest)?;
                dest
            };
            ensure_executable(&final_dest)?;
            println!("[miaospeed] installed: {}", final_dest.display());
            if let Ok(v) = probe_version(&final_dest) {
                println!("[miaospeed] version: {v}");
            }
            Ok(())
        }
        MiaospeedAction::Probe { bin_dir } => {
            let base = util::workspace_root();
            let bin_dir = resolve_dir(&bin_dir, &base);
            let binary = find_existing_binary(&bin_dir, util::platform_name()?)
                .ok_or_else(|| anyhow::anyhow!("未在 {} 找到 miaospeed 二进制", bin_dir.display()))?;
            let version = probe_version(&binary)?;
            println!("{}: {version}", binary.display());
            Ok(())
        }
    }
}

fn resolve_dir(dir: &Path, base: &Path) -> PathBuf {
    if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        base.join(dir)
    }
}

/// 按平台拼默认二进制名：miaospeed-{os}-{arch}[.exe]。
pub fn default_binary_name(platform: &str) -> anyhow::Result<String> {
    let arch = util::arch_name()?;
    let name = format!("miaospeed-{}-{}", platform_for_asset(platform)?, arch);
    Ok(if platform == "windows" {
        format!("{name}.exe")
    } else {
        name
    })
}

/// 资产命名里 darwin 也可能出现；与 util::platform_name 对齐后在此集中映射。
fn platform_for_asset(platform: &str) -> anyhow::Result<&str> {
    match platform {
        "windows" | "linux" | "darwin" => Ok(platform),
        other => anyhow::bail!("不支持的平台: {other}"),
    }
}

/// 从 `miaospeed -v` 的输出中提取第一个版本号 token。
pub fn parse_version_output(output: &str) -> Option<String> {
    let re = regex::Regex::new(r"v?(\d+\.\d+(?:\.\d+)?(?:[-+][0-9A-Za-z.-]+)?)").ok()?;
    re.captures(output)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub fn probe_version(binary: &Path) -> anyhow::Result<String> {
    let output = ProcCommand::new(binary)
        .arg("-v")
        .output()
        .map_err(|e| anyhow::anyhow!("无法运行 {}: {e}", binary.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    parse_version_output(&text)
        .or_else(|| {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .ok_or_else(|| anyhow::anyhow!("无法从输出解析版本号"))
}

fn find_existing_binary(bin_dir: &Path, platform: &str) -> Option<PathBuf> {
    let name = default_binary_name(platform).ok()?;
    let plain = bin_dir.join("miaospeed");
    let named = bin_dir.join(&name);
    [named, plain].into_iter().find(|p| p.is_file())
}

fn find_extracted_binary(bin_dir: &Path, binary_name: &str) -> Option<PathBuf> {
    let named = bin_dir.join(binary_name);
    let plain = bin_dir.join("miaospeed");
    [named, plain].into_iter().find(|p| p.is_file())
}

fn is_zip(path: &Path) -> anyhow::Result<bool> {
    let mut header = [0u8; 2];
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let n = file.read(&mut header)?;
    Ok(n == 2 && &header == b"PK")
}

fn ensure_executable(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perm = fs::metadata(path)?.permissions();
        perm.set_mode(perm.mode() | 0o111);
        fs::set_permissions(path, perm)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn default_binary_name_per_platform() {
        assert_eq!(default_binary_name("windows").unwrap(), "miaospeed-windows-amd64.exe");
        assert_eq!(default_binary_name("linux").unwrap(), "miaospeed-linux-amd64");
        assert_eq!(default_binary_name("darwin").unwrap(), "miaospeed-darwin-amd64");
        assert!(default_binary_name("freebsd").is_err());
    }

    #[test]
    fn parse_version_output_variants() {
        assert_eq!(parse_version_output("miaospeed v1.14.2"), Some("1.14.2".into()));
        assert_eq!(parse_version_output("1.2.3"), Some("1.2.3".into()));
        assert_eq!(parse_version_output("v2.0.0-rc.1 build 42"), Some("2.0.0-rc.1".into()));
        assert_eq!(parse_version_output("build 10"), None);
        assert_eq!(parse_version_output(""), None);
        assert_eq!(parse_version_output("no version here"), None);
    }

    #[test]
    fn default_url_template_applied() {
        let name = default_binary_name("linux").unwrap();
        assert_eq!(
            MIAOSPEED_RELEASE_URL.replace("{}", &name),
            "https://github.com/AirportR/miaospeed/releases/latest/download/miaospeed-linux-amd64"
        );
    }
}
