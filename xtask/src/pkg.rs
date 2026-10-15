//! 构建元数据与本地打包（原版无对应脚本，为 PKG-01 的合理增强）。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcCommand;

use sha2::{Digest, Sha256};

use crate::util;

pub fn info() -> anyhow::Result<()> {
    println!("version    = {}", env!("CARGO_PKG_VERSION"));
    println!("target     = {}", std::env::consts::ARCH);
    println!(
        "profile    = {}",
        if cfg!(debug_assertions) { "debug" } else { "release" }
    );
    Ok(())
}

pub fn release_pack(output_dir: &Path, no_build: bool) -> anyhow::Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let platform = util::platform_name()?;
    let arch = util::arch_name()?;
    let tag = format!("koipy-{platform}-{arch}-v{version}");
    let exe_name = if platform == "windows" { "koipy.exe" } else { "koipy" };

    let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or_else(|| anyhow::anyhow!("无法定位 workspace 根目录"))?
        .to_path_buf();
    let binary = project_root.join("target/release").join(exe_name);

    // 构建期注入：与 CI 一致，供 bot crate 的 option_env! 读取。
    if !no_build {
        let build_time = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let commit = std::env::var("KOIPY_COMMIT").unwrap_or_else(|_| util::git_commit());
        println!("> cargo build --release -p koipy (KOIPY_COMMIT={commit})");
        let status = ProcCommand::new("cargo")
            .args(["build", "--release", "-p", "koipy"])
            .current_dir(&project_root)
            .env("KOIPY_COMMIT", commit)
            .env("KOIPY_BUILD_TIME", build_time)
            .status()?;
        if !status.success() {
            anyhow::bail!("cargo build --release 失败");
        }
    } else if !binary.exists() {
        anyhow::bail!("--no-build 但找不到 {}", binary.display());
    }

    // 组装：二进制 + resources/（布局同原版 Nuitka --include-data-dir）。
    fs::create_dir_all(output_dir)?;
    let stage = output_dir.join(&tag);
    if stage.exists() {
        fs::remove_dir_all(&stage)?;
    }
    fs::create_dir_all(&stage)?;
    fs::copy(&binary, stage.join(exe_name))?;
    // `resources/emoji`（约 30 MB）不进产物：首次启动由 `ensure_twemoji` 按需下载。
    util::copy_dir_excluding(&project_root.join("resources"), &stage.join("resources"), &["emoji"])?;

    // 归档：Windows 用 zip（bsdtar -a），其余 tar.gz。
    let archive = if platform == "windows" {
        let file = format!("{tag}.zip");
        run_tar(output_dir, &["-a", "-cf", &file, &tag])?;
        file
    } else {
        let file = format!("{tag}.tar.gz");
        run_tar(output_dir, &["-czf", &file, &tag])?;
        file
    };

    // 校验和。
    let archive_path = output_dir.join(&archive);
    let hash = sha256_file(&archive_path)?;
    let sum_file = output_dir.join(format!("{archive}.sha256"));
    fs::write(&sum_file, format!("{hash}  {archive}\n"))?;

    println!("打包完成:");
    println!("  归档   : {}", archive_path.display());
    println!("  校验和 : {}", sum_file.display());
    println!("  sha256 : {hash}");
    Ok(())
}

fn run_tar(cwd: &Path, args: &[&str]) -> anyhow::Result<()> {
    let status = ProcCommand::new("tar")
        .args(args)
        .current_dir(cwd)
        .status()
        .map_err(|err| anyhow::anyhow!("无法启动 tar（Windows 10+ 自带 bsdtar）: {err}"))?;
    if !status.success() {
        anyhow::bail!("tar {args:?} 失败");
    }
    Ok(())
}

fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}
