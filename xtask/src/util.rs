//! Provides platform names, Git metadata, file operations, and downloads for build tasks.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcCommand;

use sha2::{Digest, Sha256};

/// Returns the platform and architecture names used in release artifacts.
pub fn platform_name() -> anyhow::Result<&'static str> {
    match std::env::consts::OS {
        "windows" => Ok("windows"),
        "linux" => Ok("linux"),
        "macos" => Ok("darwin"),
        other => anyhow::bail!("不支持的平台: {other}"),
    }
}

pub fn arch_name() -> anyhow::Result<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("amd64"),
        "aarch64" => Ok("arm64"),
        other => anyhow::bail!("不支持的架构: {other}"),
    }
}

pub fn git_commit() -> String {
    // Use a fallback when Git metadata is unavailable.
    let output = ProcCommand::new("git").args(["rev-parse", "HEAD"]).output();
    match output {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        _ => "unknown".to_string(),
    }
}

pub fn copy_dir(src: &Path, dst: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// 递归复制目录，但跳过 `src` **顶层**的指定条目。
///
/// 打包用：`resources/emoji`（约 30 MB）不进产物，首次启动由
/// `koipy_core::export::emoji::ensure_twemoji` 按需下载。
pub fn copy_dir_excluding(src: &Path, dst: &Path, exclude_top: &[&str]) -> anyhow::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if exclude_top.iter().any(|excluded| name.to_string_lossy() == *excluded) {
            continue;
        }
        let ty = entry.file_type()?;
        let target = dst.join(&name);
        if ty.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

pub fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// workspace 根目录：优先当前工作目录下的 Cargo.toml，回退到编译期位置。
pub fn workspace_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    if cwd.join("Cargo.toml").is_file() {
        return cwd;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or(cwd)
}

/// 构建阻塞式 HTTP 客户端；proxy 形如 socks5://host:port 或 http://host:port。
pub fn http_client(proxy: Option<&str>, timeout_secs: Option<u64>) -> anyhow::Result<reqwest::blocking::Client> {
    let mut builder = reqwest::blocking::Client::builder();
    if let Some(p) = proxy
        && !p.is_empty()
    {
        builder = builder.proxy(reqwest::Proxy::all(p)?);
    }
    if let Some(t) = timeout_secs {
        builder = builder.timeout(std::time::Duration::from_secs(t));
    } else {
        // 大文件下载不能设总超时，但连接要有兜底。
        builder = builder.connect_timeout(std::time::Duration::from_secs(30));
    }
    Ok(builder.build()?)
}

/// 流式下载到文件，限制最大体积，防止意外拉下超大内容。
pub fn download_to_file(
    client: &reqwest::blocking::Client,
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> anyhow::Result<u64> {
    use std::io::{Read, Write};
    let mut resp = client.get(url).send()?.error_for_status()?;
    let total = resp.content_length().unwrap_or(0);
    if total > max_bytes {
        anyhow::bail!("下载体积超限: {total} > {max_bytes} ({url})");
    }
    let mut file = fs::File::create(dest)?;
    let mut buf = [0u8; 64 * 1024];
    let mut written: u64 = 0;
    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > max_bytes {
            let _ = fs::remove_file(dest);
            anyhow::bail!("下载体积超限: >{max_bytes} ({url})");
        }
        file.write_all(&buf[..n])?;
    }
    Ok(written)
}
