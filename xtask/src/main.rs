use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() < 2 {
        eprintln!("Usage: xtask <command>");
        eprintln!("  release      Build release and compress with UPX");
        std::process::exit(1);
    }

    match args[1].as_str() {
        "release" => build_and_compress(),
        _ => {
            eprintln!("Unknown command: {}", args[1]);
            std::process::exit(1);
        }
    }
}

fn build_and_compress() {
    println!("🔨 Building release binary...");

    let output = Command::new("cargo")
        .args(&["build", "--release"])
        .output()
        .expect("Failed to run cargo build");

    if !output.status.success() {
        eprintln!("Build failed!");
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        std::process::exit(1);
    }

    println!("✅ Build successful");

    // 查找可执行文件
    let target_dir = PathBuf::from("target/release");
    let exe_name = if cfg!(windows) { "koipy.exe" } else { "koipy" };
    let exe_path = target_dir.join(exe_name);

    if !exe_path.exists() {
        eprintln!("❌ Executable not found: {}", exe_path.display());
        std::process::exit(1);
    }

    let original_size = fs::metadata(&exe_path)
        .map(|m| m.len())
        .unwrap_or(0);

    println!("📦 Original size: {:.2} MB", original_size as f64 / 1024.0 / 1024.0);

    // 尝试使用 UPX 压缩
    compress_with_upx(&exe_path, &target_dir);
}

fn compress_with_upx(exe_path: &Path, target_dir: &Path) {
    // 尝试找到 UPX 可执行文件
    let upx_paths = if cfg!(windows) {
        vec![
            "upx.exe",
            "C:\\Program Files\\upx\\upx.exe",
        ]
    } else {
        vec!["upx"]
    };

    let upx_path = upx_paths
        .iter()
        .find(|p| which_command(p).is_ok())
        .copied();

    let upx_path = match upx_path {
        Some(p) => p,
        None => {
            println!("⚠️  UPX not found, skipping compression");
            println!("   Install from: https://upx.github.io/");
            return;
        }
    };

    println!("🗜️  Compressing with UPX ({})...", upx_path);

    let exe_name = exe_path.file_name().unwrap();
    let compressed_name = if cfg!(windows) {
        format!("{}-compressed.exe", exe_name.to_string_lossy().trim_end_matches(".exe"))
    } else {
        format!("{}-compressed", exe_name.to_string_lossy())
    };

    let compressed_path = target_dir.join(&compressed_name);

    let output = Command::new(upx_path)
        .args(&[
            "--best",
            "--lzma",
            exe_path.to_str().unwrap(),
            "-o",
            compressed_path.to_str().unwrap(),
        ])
        .output()
        .expect("Failed to run UPX");

    if !output.status.success() {
        eprintln!("⚠️  UPX compression failed:");
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        return;
    }

    let compressed_size = fs::metadata(&compressed_path)
        .map(|m| m.len())
        .unwrap_or(0);

    let ratio = (compressed_size as f64 / fs::metadata(exe_path).unwrap().len() as f64) * 100.0;
    let saved = (fs::metadata(exe_path).unwrap().len() as f64 - compressed_size as f64) / 1024.0 / 1024.0;

    println!("✅ Compression successful!");
    println!("   Original:  {:.2} MB", fs::metadata(exe_path).unwrap().len() as f64 / 1024.0 / 1024.0);
    println!("   Compressed: {:.2} MB", compressed_size as f64 / 1024.0 / 1024.0);
    println!("   Ratio: {:.1}%", ratio);
    println!("   Saved: {:.2} MB", saved);
    println!("\n   📍 Output: {}", compressed_path.display());
}

fn which_command(cmd: &str) -> Result<(), ()> {
    Command::new(cmd)
        .arg("--version")
        .output()
        .map(|_| ())
        .map_err(|_| ())
}
