//! Provides build, packaging, and maintenance commands for Koipy.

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
    /// 在当前平台构建并打包 koipy 和 resources，生成归档及 SHA-256 校验值。
    ReleasePack {
        /// 输出目录。
        #[arg(long, default_value = "dist")]
        output_dir: PathBuf,
        /// 跳过 cargo build，直接对 target/release 现有产物打包。
        #[arg(long)]
        no_build: bool,
    },
    /// 查看或更新工作区 Cargo.toml 中的版本号。
    Version {
        #[command(subcommand)]
        action: Option<version::VersionAction>,
    },
    /// 部署 Sub-Store，安装 Bun、下载脚本、生成配置并启动后端。
    Substore(substore::SubstoreArgs),
    /// 安装 miaospeed 或查询版本，默认仅预览，指定 --yes 后才写入文件。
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
    /// 生成或离线校验 Git 跟踪的源码与资源文件的 SHA-256 清单。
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
