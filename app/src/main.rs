//! Initializes the bot and manages its runtime and shutdown.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Parser;
use koipy_bot::command::Registry;
use koipy_bot::state::{AppState, load_language};
use koipy_core::config::{BotCredentials, LoadedConfig, load_file, load_from_dirs};
use tracing::{info, warn};

#[derive(Debug, Parser)]
#[command(name = "koipy", version = koipy_core::VERSION, about = "koipy bot")]
struct Cli {
    /// 配置文件路径。默认查找顺序为 config.yaml -> config.yaml.backup -> config.yml -> (KOIPY_LICENSE + KOIPY_BOT_TOKEN)。
    #[arg(long, short = 'c', env = "KOIPY_CONFIG")]
    config: Option<PathBuf>,

    /// 资源目录。默认为数据目录下的 `resources/`。
    #[arg(long, env = "KOIPY_RESOURCES_DIR")]
    resources_dir: Option<PathBuf>,

    /// 数据目录（logs/、results/、config.yaml 的查找起点）。默认为当前工作目录。
    #[arg(long, env = "KOIPY_DATA_DIR")]
    data_dir: Option<PathBuf>,

    /// 只做配置校验与自检，不连接 Telegram。
    #[arg(long)]
    check_config: bool,

    /// 登录 Telegram 做一次连通性自检，然后退出。
    /// **不消费任何更新**，因此不会与正在运行的实例抢消息。
    #[arg(long)]
    probe: bool,
}

/// 主线程栈大小。
///
/// Windows 的主线程栈默认只有 **1 MB**（Linux 是 8 MB），而我们的 async 调用链
/// （更新循环 -> 分发 -> 指令 -> 发送）在 release + fat LTO 下会被内联成很深的
/// 状态机；在主线程上 `block_on` 它曾出现 `thread 'main' has overflowed its stack`。
/// 因此显式在**带大栈的专用线程**上跑 runtime
const MAIN_STACK_SIZE: usize = 16 * 1024 * 1024;

fn main() -> anyhow::Result<()> {
    let worker = std::thread::Builder::new()
        .name("koipy-main".to_string())
        .stack_size(MAIN_STACK_SIZE)
        .spawn(|| -> anyhow::Result<()> {
            let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
            runtime.block_on(real_main())
        })?;
    match worker.join() {
        Ok(result) => result,
        Err(_) => Err(anyhow::anyhow!("主线程 panic，进程退出")),
    }
}

async fn real_main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let data_dir = match &cli.data_dir {
        Some(dir) => dir.clone(),
        None => std::env::current_dir()?,
    };
    let resources_dir = cli.resources_dir.clone().unwrap_or_else(|| data_dir.join("resources"));
    ensure_runtime_dirs(&data_dir)?;

    let loaded = match &cli.config {
        Some(path) => load_file(path)?,
        None => {
            let fallback = std::env::var_os("KOIPY_CONFIG_FALLBACK_DIR")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from);
            load_from_dirs(std::iter::once(data_dir.as_path()).chain(fallback.as_deref()))?
        }
    };
    // Keep the log writer alive until shutdown so queued records are flushed.
    let _log_guard = koipy_bot::ops::init_logging(&data_dir, &loaded.config.log_level);
    info!(version = koipy_core::VERSION, dir = %data_dir.display(), "koipy 启动中");
    info!(source = %loaded.source, "配置已加载");

    let language = load_language(&loaded.config, &data_dir);
    let state = Arc::new(AppState::new(loaded.config.clone(), language));
    // 记录配置文件路径与数据目录，供 /set /grant /rule /log 等落盘类指令使用。
    if let Some(path) = &loaded.path {
        state.set_config_path(path.clone());
    }
    state.set_data_dir(data_dir.clone());
    let registry = Registry::with_all();

    if cli.check_config {
        print_summary(&loaded, &resources_dir, &registry);
        return Ok(());
    }

    if cli.probe {
        let credentials = BotCredentials::from_config(&loaded.config.bot)?;
        info!(token = %credentials.redacted_token(), "开始 Telegram 登录自检");
        match koipy_bot::telegram::probe(&credentials, &loaded.config).await {
            Ok(report) => {
                println!("登录成功");
                println!("  bot_id     : {}", report.id);
                println!(
                    "  用户名     : {}",
                    report.username.unwrap_or_else(|| "（无）".to_string())
                );
                println!("  显示名     : {}", report.display_name);
                return Ok(());
            }
            Err(err) => {
                eprintln!("登录失败: {err}");
                std::process::exit(1);
            }
        }
    }

    let background = koipy_bot::background::BackgroundTaskManager::new();

    // 关闭广播：Ctrl+C 后通知 Web API 与 Telegram 循环一起收尾。
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let webapi_state = Arc::clone(&state);
    let _ = background.create(Some("webapi"), async move {
        if let Err(err) = koipy_bot::webapi::start(webapi_state, shutdown_rx).await {
            warn!(error = %err, "Web API 异常退出");
        }
    });

    if koipy_bot::command::impls::born::born_armed(&state.config()) {
        warn!("管理员列表为空：私聊发送任意消息即可被初始化为管理员（born）");
    }

    {
        let supervisor = std::sync::Arc::clone(koipy_core::miaospeed::global_supervisor());
        for error in supervisor.refresh_from_config(&state.config()).await {
            warn!(error = %error, "反向端点启动失败");
        }
        let hook_state = Arc::clone(&state);
        let hook_supervisor = Arc::clone(&supervisor);
        state.on_reload(Arc::new(move || {
            let supervisor = Arc::clone(&hook_supervisor);
            let config = hook_state.config();
            // Schedule asynchronous updates outside the synchronous configuration hook.
            tokio::spawn(async move {
                for error in supervisor.refresh_from_config(&config).await {
                    tracing::error!(error = %error, "反向端点刷新失败");
                }
            });
            Ok(())
        }));
    }

    koipy_bot::ops::print_startup_banner(&data_dir, &loaded.source.to_string(), true);

    // Download missing assets only for the local Twemoji provider.
    if loaded.config.image.emoji.enable && loaded.config.image.emoji.source == "TwemojiLocalSource" {
        koipy_core::export::emoji::ensure_twemoji(&resources_dir, loaded.config.network.httpProxy.as_deref()).await;
    }

    koipy_bot::telegram::run(state, registry, shutdown_signal()).await?;
    let _ = shutdown_tx.send(true);
    background.cancel_all().await;
    // 反向端点最后收尾：先停监听，再关掉池里的后端连接。
    koipy_core::miaospeed::global_supervisor().shutdown().await;
    info!("已停止");
    Ok(())
}

/// 首次启动创建 `logs/` 与 `results/`。
fn ensure_runtime_dirs(data_dir: &Path) -> anyhow::Result<()> {
    for name in ["logs", "results"] {
        let dir = data_dir.join(name);
        if !dir.exists() {
            std::fs::create_dir_all(&dir)?;
            info!(dir = %dir.display(), "已创建运行目录");
        }
    }
    Ok(())
}

async fn shutdown_signal() {
    if let Err(err) = tokio::signal::ctrl_c().await {
        warn!(error = %err, "无法监听 Ctrl+C，改为直接运行");
    }
}

/// `--check-config` 的输出。所有敏感字段都经过脱敏。
fn print_summary(loaded: &LoadedConfig, resources_dir: &Path, registry: &Registry) {
    let config = &loaded.config;
    println!("配置来源   : {}", loaded.source);
    println!("资源目录   : {}", resources_dir.display());
    println!("日志等级   : {}", config.log_level);
    println!("语言包     : {}", config.translation.lang);
    println!(
        "后端数量   : {}",
        config.slaveConfig.slaves.as_ref().map_or(0, Vec::len)
    );
    println!(
        "Web API    : {}",
        if config.webapi.enable {
            format!("启用 @ {}", config.webapi.address)
        } else {
            "未启用".to_string()
        }
    );

    match BotCredentials::from_config(&config.bot) {
        Ok(creds) => {
            println!("api_id     : {}", creds.api_id);
            println!("bot_token  : {}", creds.redacted_token());
            println!("Telegram   : 凭据完整，可以启动");
        }
        Err(err) => println!("Telegram   : 不可启动 —— {err}"),
    }

    println!("已注册指令 : {}", registry.names().join(", "));
}
