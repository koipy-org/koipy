//! 端到端任务演练（不经过 Telegram）：真实订阅 → 真实 miaospeed 后端 → 真实出图。
//!
//! 用法：
//!   cargo run --release -p koipy-bot --example e2e_task -- <订阅地址> [输出PNG] [配置文件]
//!
//! 复用与线上完全相同的代码路径：`TaskExecutor::plan` → `job::load_proxies`
//! → `TaskExecutor::execute` → `publishing::render_result_image`。

use std::sync::Arc;

use koipy_bot::command::{ChatKind, MessageContext};
use koipy_bot::miaospeed::connections::ConnectionRegistry;
use koipy_bot::miaospeed::{executor, job, publishing};
use koipy_bot::state::{AppState, load_language};

const MAIN_STACK: usize = 16 * 1024 * 1024;

#[allow(clippy::expect_used)]
fn main() {
    let worker = std::thread::Builder::new()
        .stack_size(MAIN_STACK)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(run())
        })
        .expect("spawn");
    match worker.join() {
        Ok(result) => {
            if let Err(err) = result {
                eprintln!("演练失败: {err}");
                std::process::exit(1);
            }
        }
        Err(_) => {
            eprintln!("演练线程 panic");
            std::process::exit(1);
        }
    }
}

async fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let url = args.next().ok_or("缺少订阅地址")?;
    let out_png = args.next().unwrap_or_else(|| "target/e2e-result.png".to_string());
    let config_path = args
        .next()
        .unwrap_or_else(|| std::env::var("KOIPY_E2E_CONFIG").unwrap_or_else(|_| "../koipy/config.yaml".to_string()));

    // 1) 配置（只用第一个本地后端，避免多后端干扰；线上配置原样可跑）
    let loaded = koipy_core::config::load_file(&config_path).map_err(|e| e.to_string())?;
    let mut config = loaded.config.clone();
    if let Some(slaves) = config.slaveConfig.slaves.clone() {
        let local: Vec<serde_yaml::Value> = slaves
            .into_iter()
            .filter(|s| {
                s.get("address")
                    .and_then(serde_yaml::Value::as_str)
                    .is_some_and(|a| a.contains("127.0.0.1:8765"))
            })
            .take(1)
            .collect();
        if !local.is_empty() {
            println!("使用本地后端: {}", local[0]["comment"].as_str().unwrap_or("?"));
            config.slaveConfig.slaves = Some(local);
        }
    }

    let data_dir =
        std::path::PathBuf::from(std::env::var("KOIPY_E2E_DATA_DIR").unwrap_or_else(|_| "../koipy".to_string()));
    let resources_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../resources");
    let language = load_language(&config, &resources_dir);
    let state = Arc::new(AppState::new(config.clone(), language));
    state.set_data_dir(data_dir);
    state.set_resources_dir(resources_dir.clone());

    // 2) 装执行器（与线上一致）
    executor::install_task_executor(&state, Arc::new(ConnectionRegistry::new()), None);

    // 3) 构造 /test 指令上下文
    let ctx = MessageContext {
        chat_id: 1,
        sender_id: Some(1),
        sender_username: None,
        message_id: 1,
        text: format!("/test {url}"),
        chat_kind: ChatKind::Private,
        reply_to_message_id: None,
        reply_to_sender_id: None,
        replies_to_bot: false,
        reply_text: None,
    };

    let executor = state.task_executor().ok_or("执行器未安装")?;
    let mut plan = executor
        .plan(
            &ctx,
            &state,
            "test",
            &["/test?thread=4".to_string(), url.clone()],
            &serde_json::Value::Null,
        )
        .map_err(|e| format!("plan 失败: {e}"))?;
    println!(
        "任务请求已构造: site={} items={}",
        plan.request.task.site,
        plan.request.items.len()
    );

    // 4) 节点来源（真实订阅）+ 与线上一致的准备阶段：
    //    节点过滤（include/exclude）→ 节点数上限校验 → DNS → 任务名兜底。
    println!("正在拉取订阅: {url}");
    let mut cleaner = job::load_cleaner(&config, &url).await?;
    let language = state.language();
    let submission = koipy_bot::miaospeed::submit::TaskSubmissionService::new(&config, &language);
    if let Some(err) = submission.prepare_for_execution(&mut plan.request, &mut cleaner, false) {
        return Err(err);
    }
    println!("清洗出节点数: {}", plan.request.proxies.len());
    if let Ok(max) = std::env::var("KOIPY_E2E_MAX_NODES")
        && let Ok(max) = max.parse::<usize>()
    {
        println!("（演练限制节点数 = {max}）");
        plan.request.proxies.truncate(max);
    }

    // 5) 执行（真实后端）
    let started = std::time::Instant::now();
    let result = executor.execute(&mut plan.request, koipy_core::VERSION, "1").await?;
    println!(
        "执行完成: 耗时 {:.1}s, 结果列 {} 个",
        started.elapsed().as_secs_f64(),
        result.data.len()
    );
    for (key, value) in result.data.iter().take(4) {
        let preview: String = value.to_string().chars().take(120).collect();
        println!("  {key} = {preview}");
    }

    // 6) 出图
    match publishing::render_result_image(
        &plan.request,
        &result,
        &config,
        &state.language(),
        &resources_dir,
        koipy_core::VERSION,
    ) {
        Ok(image) => {
            std::fs::write(&out_png, &image.bytes).map_err(|e| e.to_string())?;
            println!(
                "✅ 结果图已保存: {out_png} ({}x{}, {} 字节)",
                image.size.0,
                image.size.1,
                image.bytes.len()
            );
        }
        Err(err) => {
            println!("⚠️ 出图失败（退化为文本）: {err}");
            println!("{}", publishing::render_result_text(&state.language(), &result));
        }
    }
    Ok(())
}
