//! Builds a release binary and optionally compresses a copy with UPX.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

pub fn run() -> Result<()> {
    println!("🔨 Building release binary...");
    let output = Command::new("cargo")
        .args(["build", "--release"])
        .output()
        .context("运行 cargo build 失败")?;
    if !output.status.success() {
        bail!("构建失败:\n{}", String::from_utf8_lossy(&output.stderr));
    }
    println!("✅ Build successful");

    let target_dir = PathBuf::from("target/release");
    let exe_name = if cfg!(windows) { "koipy.exe" } else { "koipy" };
    let exe_path = target_dir.join(exe_name);
    if !exe_path.exists() {
        bail!("找不到可执行文件: {}", exe_path.display());
    }

    let original_size = fs::metadata(&exe_path).map(|m| m.len()).unwrap_or(0);
    println!("📦 Original size: {:.2} MB", original_size as f64 / 1024.0 / 1024.0);
    compress_with_upx(&exe_path, &target_dir)
}

fn compress_with_upx(exe_path: &Path, target_dir: &Path) -> Result<()> {
    let upx_paths = if cfg!(windows) {
        vec!["upx.exe", "C:\\Program Files\\upx\\upx.exe"]
    } else {
        vec!["upx"]
    };
    let Some(upx_path) = upx_paths.into_iter().find(|p| which_command(p).is_ok()) else {
        println!("⚠️  UPX not found, skipping compression");
        println!("   Install from: https://upx.github.io/");
        return Ok(());
    };

    println!("🗜️  Compressing with UPX ({upx_path})...");
    let exe_name = exe_path
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("koipy"))
        .to_string_lossy()
        .into_owned();
    let compressed_name = if cfg!(windows) {
        format!("{}-compressed.exe", exe_name.trim_end_matches(".exe"))
    } else {
        format!("{exe_name}-compressed")
    };
    let compressed_path = target_dir.join(compressed_name);

    let output = Command::new(upx_path)
        .args([
            "--best",
            "--lzma",
            &exe_path.to_string_lossy(),
            "-o",
            &compressed_path.to_string_lossy(),
        ])
        .output()
        .context("运行 UPX 失败")?;
    if !output.status.success() {
        println!("⚠️  UPX compression failed:");
        println!("{}", String::from_utf8_lossy(&output.stderr));
        return Ok(());
    }

    let compressed_size = fs::metadata(&compressed_path).map(|m| m.len()).unwrap_or(0);
    let original_size = fs::metadata(exe_path).map(|m| m.len()).unwrap_or(0);
    let ratio = if original_size == 0 {
        0.0
    } else {
        compressed_size as f64 / original_size as f64 * 100.0
    };
    let saved = (original_size as f64 - compressed_size as f64) / 1024.0 / 1024.0;

    println!("✅ Compression successful!");
    println!("   Original:  {:.2} MB", original_size as f64 / 1024.0 / 1024.0);
    println!("   Compressed: {:.2} MB", compressed_size as f64 / 1024.0 / 1024.0);
    println!("   Ratio: {ratio:.1}%");
    println!("   Saved: {saved:.2} MB");
    println!("\n   📍 Output: {}", compressed_path.display());
    Ok(())
}

fn which_command(cmd: &str) -> Result<()> {
    Command::new(cmd)
        .arg("--version")
        .output()
        .map(|_| ())
        .map_err(anyhow::Error::from)
}
