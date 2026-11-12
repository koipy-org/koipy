//! 构建期元数据注入：`/version` `/panel` `/about` 里的提交哈希与编译时间。
//!
//! 之前只有 CI（`.github/workflows/release.yml`）、`xtask release-pack`、Dockerfile
//! 会往进程里塞 `KOIPY_COMMIT` / `KOIPY_BUILD_TIME`；普通 `cargo build` / `cargo test`
//! 没有这两个变量，bot crate 里的 `option_env!` 就一律落到 `"unknown"`。
//!
//! 这里用 `cargo:rustc-env` 在**编译期**补上，优先级：
//!
//! 1. 外部已注入（CI / xtask / Docker）→ 原样沿用，发布产物保持可复现；
//! 2. `SOURCE_DATE_EPOCH` → 转成 UTC 时间，便于本地可复现构建；
//! 3. 本地 `git rev-parse HEAD` + 当前 UTC 时间；git 不可用才回退 `unknown`
//!    （与 Python 原版 `get_git_commit()` 的回退一致）。
//!
//! commit 格式与 `xtask::util::git_commit()` 一致（完整 hash），时间格式与
//! CI / xtask 一致：`%Y-%m-%dT%H:%M:%SZ`。

use std::path::Path;
use std::process::Command;

fn main() {
    // 显式声明监听项：源码变化会重跑（刷新编译时间），注入变量变化也会重跑。
    // 一旦声明了任何 rerun-if-*，Cargo 就不再默认监听整个包，所以要把 src/ 列上。
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-env-changed=KOIPY_COMMIT");
    println!("cargo:rerun-if-env-changed=KOIPY_BUILD_TIME");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");

    let commit = injected("KOIPY_COMMIT").unwrap_or_else(git_commit);
    let build_time = injected("KOIPY_BUILD_TIME")
        .or_else(|| {
            injected("SOURCE_DATE_EPOCH")
                .and_then(|raw| raw.parse::<i64>().ok())
                .and_then(|epoch| chrono::DateTime::from_timestamp(epoch, 0))
                .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        })
        .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string());

    println!("cargo:rustc-env=KOIPY_COMMIT={commit}");
    println!("cargo:rustc-env=KOIPY_BUILD_TIME={build_time}");
}

/// 读外部注入值；空串 / `unknown` 当作没注入。
///
/// Dockerfile 的 `ARG KOIPY_*=unknown` 默认值就是后者，放行的话会把
/// 本地兜底（git + 当前时间）挡掉，编译时间也会跟着变成 unknown。
fn injected(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty() && value != "unknown")
}

/// 与 `xtask::util::git_commit()` 同形：`git rev-parse HEAD`，失败回退 unknown。
/// 在 `CARGO_MANIFEST_DIR`（`bot/`）里执行即可，git 会自己找到仓库根。
fn git_commit() -> String {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(Path::new(&root))
        .output();
    match output {
        Ok(out) if out.status.success() => {
            let hash = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if hash.is_empty() { "unknown".to_string() } else { hash }
        }
        _ => "unknown".to_string(),
    }
}
