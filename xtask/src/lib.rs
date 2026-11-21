//! koipy 运维/构建工具集，替代原 Python 的 `utils/tools/*.py`。
//!
//! 原版 git 跟踪的工具（MIGRATION_PLAN.md Phase 7 基线）与落点：
//! - `get_koipy_version.py` → `version` 子命令（有意偏离：版本单一来源 =
//!   workspace Cargo.toml，不再写 version.txt / patch.py 双源）
//! - `substore_deploy.py` → `substore` 子命令
//! - `miaospeed_installer.py` → `miaospeed` 子命令（原版是空 stub，这里是
//!   增强实现，默认 dry-run）
//! - `release.py` → `release` 子命令（仅 CI 未覆盖的 Telegram 播报；上传/打包由
//!   release-pack 与 release.yml 承担）
//! - `update_claude_region.py` → `claude-region` 子命令
//! - `login.py` → 不适用：Rust bot 使用 MemorySession（无 session 文件可生成），
//!   登录自检由 `koipy --probe` 覆盖
//!
//! 这些工具不允许在运行时依赖 Python。

pub mod claude_region;
pub mod manifest;
pub mod miaospeed;
pub mod pkg;
pub mod release;
pub mod substore;
pub mod upx;
pub mod util;
pub mod version;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(name = "xtask", about = "koipy build & ops tooling")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// 打印构建元数据（版本、目标三元组、profile）。
    Info,
    /// 本地打包：cargo build --release + 组装 resources + 归档 + SHA-256。
    ///
    /// 对原版的合理增强：原版只在 CI（Nuitka）打包，无本地打包脚本。
    /// 产物布局与原版一致：koipy(二进制) + resources/。
    /// 仅构建当前宿主平台；交叉编译请走 CI（.github/workflows/release.yml）。
    ReleasePack {
        /// 输出目录。
        #[arg(long, default_value = "dist")]
        output_dir: PathBuf,
        /// 跳过 cargo build，直接对 target/release 现有产物打包。
        #[arg(long)]
        no_build: bool,
    },
    /// 版本管理：单一来源 = workspace Cargo.toml 的 [workspace.package].version。
    ///
    /// 替代原版 get_koipy_version.py（写 version.txt）与 patch.py 的版本注入。
    /// 有意偏离：不再维护 version.txt / pyproject 三套版本号。
    Version {
        #[command(subcommand)]
        action: Option<version::VersionAction>,
    },
    /// Sub-Store 部署：安装 bun、下载 sub-store.bundle.js、生成 sub-store.json、启动后端。
    ///
    /// 移植自 utils/tools/substore_deploy.py；MIGRATION_PLAN 2.5 规定落点为 `xtask substore ...`。
    Substore(substore::SubstoreArgs),
    /// miaospeed 安装与版本探测（原版 utils/tools/miaospeed_installer.py 是空 stub，
    /// 这里是增强实现；所有写盘操作默认 dry-run，需 --yes 才执行）。
    Miaospeed {
        #[command(subcommand)]
        action: miaospeed::MiaospeedAction,
    },
    /// 发布辅助：Telegram 发布播报与 changelog（CI 已覆盖构建/上传，不重复）。
    Release {
        #[command(subcommand)]
        action: release::ReleaseAction,
    },
    /// 更新 Claude 支持区域列表（resources/scripts/Claude-supported-regions.json）。
    ClaudeRegion {
        #[command(subcommand)]
        action: claude_region::ClaudeRegionAction,
    },
    /// BASE-01：tracked 源/资源清单 + SHA-256（可离线重放校验）。
    Manifest {
        #[command(subcommand)]
        action: manifest::ManifestAction,
    },
    /// 构建 release，并在检测到 UPX 时生成压缩副本。
    ReleaseUpx,
}

/// 入口：解析命令行并分发。
pub fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Info => pkg::info(),
        Command::ReleasePack { output_dir, no_build } => pkg::release_pack(&output_dir, no_build),
        Command::Version { action } => version::run(action),
        Command::Substore(args) => substore::run(&args),
        Command::Miaospeed { action } => miaospeed::run(action),
        Command::Release { action } => release::run(action),
        Command::ClaudeRegion { action } => claude_region::run(action),
        Command::Manifest { action } => manifest::run(action),
        Command::ReleaseUpx => upx::run(),
    }
}
