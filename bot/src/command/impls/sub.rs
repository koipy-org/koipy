//! Reports subscription usage and backend health.

use koipy_core::config::{ParsedSlave, SlaveConfig};

use super::{getargs, lang_text, parse_url_simple};
use crate::command::{Action, MessageContext};
use crate::miaospeed::executor::MiaoSpeedBackendPinger;
use crate::perf::{RenderSource, RenderTimer};
use crate::state::AppState;

/// Fetches and displays subscription traffic and expiry details.
pub fn subinfo(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let sender_id = ctx.sender_id.unwrap_or(-1);
    let config = state.config();

    let is_member = config.user.iter().any(|v| super::value_as_i64(v) == Some(sender_id));
    let has_proxy = config.network.httpProxy.as_deref().is_some_and(|p| !p.is_empty());
    if !is_member && !has_proxy {
        return vec![Action::plain(lang_text(state, "subinfo6"))];
    }

    let args = getargs(&ctx.text, ' ');
    if args.len() == 1 {
        return vec![Action::plain(lang_text(state, "subinfo2"))];
    }

    let mut actions = vec![Action::plain(lang_text(state, "subinfo3"))];

    let subname = args.get(1).cloned().unwrap_or_default();
    let (url, no_url) = match parse_url_simple(&ctx.text) {
        Some(url) => (url, false),
        None => {
            // 规则名查询：校验规则存在与所有权。
            let Some(rule) = config
                .rules
                .iter()
                .find(|r| r.name.as_deref() == Some(subname.as_str()))
            else {
                actions.push(Action::plain(lang_text(state, "parse_url_err")));
                return actions;
            };
            let is_owner = rule.owner == Some(sender_id) || is_admin(state, sender_id);
            if !is_owner {
                actions.push(Action::plain(lang_text(state, "rule3")));
                return actions;
            }
            (rule.url.clone().unwrap_or_default(), true)
        }
    };

    let Some(info) = fetch_sub_traffic(&url, &config) else {
        actions.push(Action::plain(lang_text(state, "subinfo1")));
        return actions;
    };
    let call_time = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let mut pretty = info.pretty_str(&state.language());
    pretty.push_str(&format!("{}{}", lang_text(state, "subinfo12"), call_time));
    let header = if no_url {
        format!("{}{}\n", lang_text(state, "subinfo13"), subname)
    } else {
        format!("{}{}\n", lang_text(state, "subinfo14"), url)
    };
    actions.push(Action::plain(format!("{header}{pretty}")));
    actions
}

/// Fetches subscription usage with a blocking request.
fn fetch_sub_traffic(url: &str, config: &koipy_core::config::KoiConfig) -> Option<koipy_core::types::subinfo::SubInfo> {
    let url = url.to_string();
    let config = config.clone();
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| {
            handle.block_on(async move {
                let collector = koipy_core::collector::sub::SubCollector::new(&url, Some(&config));
                collector.get_sub_traffic(None).await.ok().flatten()
            })
        }),
        Err(_) => None,
    }
}

/// Resolves the requested health report format.
fn output_type_of(cmd_opt: &serde_json::Value) -> String {
    cmd_opt
        .get("output")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("image")
        .trim()
        .to_lowercase()
}

/// Caches the most recent text report.
fn check_time_cache() -> &'static std::sync::Mutex<Vec<(f64, String)>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Vec<(f64, String)>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Reuses the cached report for regular users and for admins within ten seconds.
fn cached_check_text(ctx: &MessageContext, state: &AppState) -> Option<String> {
    let (t1, alive) = {
        let guard = check_time_cache().lock().unwrap_or_else(|p| p.into_inner());
        guard.last().cloned()?
    };
    let cached = format!("{alive}\n\n{t1}{}", lang_text(state, "ws_info5"));
    let sender = ctx.sender_id.unwrap_or(-1);
    let is_admin = crate::filters::is_admin_actor(&state.config().admin, sender, ctx.sender_username.as_deref());
    if !is_admin {
        return Some(cached);
    }
    let elapsed = now_secs() - t1;
    if elapsed < 10.0 {
        let remain = (10.0 - elapsed) as i64;
        return Some(format!(
            "{cached}\n{}{remain}{}",
            lang_text(state, "ws_info6"),
            lang_text(state, "ws_info7"),
        ));
    }
    None
}

fn store_check_text(text: String) {
    let mut guard = check_time_cache().lock().unwrap_or_else(|p| p.into_inner());
    guard.push((now_secs(), text));
}

/// Formats backend health checks as a text report.
fn build_text_report(state: &AppState, slaves: &[ParsedSlave], results: &[(i64, String)]) -> String {
    let ws_info = lang_text(state, "ws_info");
    let colon = lang_text(state, "colon");
    let mut ok_lines = Vec::new();
    let mut fail_lines = Vec::new();
    for (slave, (latency, version)) in slaves.iter().zip(results.iter()) {
        if !matches!(slave, ParsedSlave::MiaoSpeed(_)) {
            continue;
        }
        let comment = slave_comment(slave);
        let id = slave_id(slave).unwrap_or_default();
        let line = format!("{ws_info}{comment}({version}){colon}`{id}`");
        if *latency > 0 {
            ok_lines.push(line);
        } else {
            fail_lines.push(line);
        }
    }
    let mut text = format!(
        "{}{}{} \n\n{}",
        lang_text(state, "ws_info3"),
        ok_lines.len(),
        lang_text(state, "ws_info10"),
        ok_lines.join("\n"),
    );
    if !fail_lines.is_empty() {
        text.push_str(&format!(
            "\n\n{}{}{} \n\n{}",
            lang_text(state, "ws_info4"),
            fail_lines.len(),
            lang_text(state, "ws_info10"),
            fail_lines.join("\n"),
        ));
    }
    text.push('\n');
    text
}

/// Collects backend measurements for a health report.
fn build_metric_result(
    state: &AppState,
    slaves: &[ParsedSlave],
    results: &[(i64, String)],
    probe_tcp: bool,
) -> koipy_core::types::ipcheck::NetworkMetricResult {
    use koipy_core::types::ipcheck::{NetworkMetricResult, NetworkMetrics};

    let health = state.config().slaveConfig.healthCheck.numSamples.max(1) as usize;
    let unsupported = lang_text(state, "NetworkMetrics_unsupported");
    let mut metrics = Vec::new();
    let mut slaves_json = Vec::new();

    for (slave, (latency, version)) in slaves.iter().zip(results.iter()) {
        slaves_json.push(slave_json(slave));
        let Some(ms) = crate::miaospeed::task_types::miaospeed_slave(slave) else {
            continue;
        };
        let address = ms.address.clone().unwrap_or_default();
        let slave_id_text = ms.id.clone().unwrap_or_default();
        let mut metric = if probe_tcp
            && !ms.is_reverse()
            && let Some((host, port)) = parse_host_port(&address)
        {
            measure_sync(&host, port, health, &slave_id_text, &ms.comment)
        } else {
            let mut placeholder = NetworkMetrics::na();
            placeholder.mark_unsupported(&unsupported);
            placeholder.status = koipy_core::collector::netmetrics::classify_status(*latency as f64).to_string();
            placeholder
        };
        metric.id = slave_id_text;
        metric.name = ms.comment.clone();
        metric.url_test = *latency as f64;
        metric.version = version.clone();
        metrics.push(metric);
    }

    NetworkMetricResult {
        metrics,
        slaves: slaves_json,
    }
}

/// 同步等待一次网络测量（handler 是同步上下文，借多线程 runtime）。
fn measure_sync(
    host: &str,
    port: u16,
    num_samples: usize,
    sid: &str,
    name: &str,
) -> koipy_core::types::ipcheck::NetworkMetrics {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| {
            handle.block_on(koipy_core::collector::netmetrics::measure_network_metrics(
                host,
                port,
                num_samples,
                5.0,
                Some(sid),
                Some(name),
            ))
        }),
        Err(_) => koipy_core::types::ipcheck::NetworkMetrics::na(),
    }
}

/// Splits a backend address into host and port.
fn parse_host_port(address: &str) -> Option<(String, u16)> {
    let idx = address.rfind(':')?;
    if idx == 0 {
        return None;
    }
    let port = address[idx + 1..].parse::<u16>().ok()?;
    Some((address[..idx].to_string(), port))
}

fn slave_json(slave: &ParsedSlave) -> serde_json::Value {
    serde_json::json!({
        "id": slave_id(slave).unwrap_or_default(),
        "comment": slave_comment(slave),
    })
}

/// Renders backend metrics as a PNG report.
fn render_metrics_png(
    state: &AppState,
    result: &koipy_core::types::ipcheck::NetworkMetricResult,
    include: &str,
    exclude: &str,
    measure_secs: i64,
) -> Option<(Vec<u8>, (u32, u32))> {
    use crate::miaospeed::publishing::load_font;
    use koipy_core::export::config::DrawConfig;
    use koipy_core::export::metrics_draw::NetworkMetricsDraw;

    let config = state.config();
    let timer = RenderTimer::start(RenderSource::Checkslaves, config.image.memoryMonitor);
    let resources = state
        .resources_dir()
        .or_else(|| state.data_dir().map(|dir| dir.join("resources")))?;
    let mut cfg = DrawConfig {
        image: config.image.clone(),
        resources_dir: resources,
        app_version: koipy_core::VERSION.to_string(),
        ..DrawConfig::default()
    };
    cfg.slavereq.task_name = lang_text(state, "checkslaves_report");
    cfg.filter.include = include.to_string();
    cfg.filter.exclude = exclude.to_string();
    cfg.timeused = measure_secs.to_string();
    let font = load_font(&cfg.resources_dir, &config, cfg.frontsize).ok()?;
    let pack = state.language();
    let mut draw = NetworkMetricsDraw::new(result, cfg, &pack, font).ok()?;
    // 连尺寸一起返回：调用方要按 `image.pixelThreshold` 选照片/文件。
    let (png, size) = draw.draw_with_size().ok()?;
    timer.finish(size, result.metrics.len(), png.len());
    Some((png, size))
}

/// Schedules a backend health check or returns a cached report.
pub fn checkslaves(ctx: &MessageContext, state: &AppState) -> Vec<Action> {
    let args = getargs(&ctx.text, ' ');
    let cmd_opt = koipy_core::cleaner::parse_command_option(args.first().map(String::as_str).unwrap_or(""));
    let include = cmd_opt.get("include").and_then(serde_json::Value::as_str).unwrap_or("");
    let exclude = cmd_opt.get("exclude").and_then(serde_json::Value::as_str).unwrap_or("");
    let slaveid = cmd_opt
        .get("slaves")
        .and_then(serde_json::Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(",")
        })
        .or_else(|| {
            cmd_opt
                .get("slave")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        });
    let output = output_type_of(&cmd_opt);

    // 1) 文本形态且已有体检结果 → 按 `should_refresh_check_time` 决定是否直接回缓存。
    if output == "text"
        && let Some(cached) = cached_check_text(ctx, state)
    {
        return vec![Action::plain(cached)];
    }

    let Some(slot) = try_acquire_check_slot() else {
        return vec![Action::plain(lang_text(state, "ws_info8"))];
    };

    // Telegram sends the progress prompt so the job can use its message ID.
    let config = state.config();
    let ws_slave = resolve_ws_slaves(&config.slaveConfig, include, exclude, slaveid.as_deref());

    // 名额随 job 一起交给后台任务，任务结束（含 panic 展开）时释放。
    vec![Action::CheckSlaves(crate::command::CheckSlavesJob {
        output,
        include: include.to_string(),
        exclude: exclude.to_string(),
        slaves: ws_slave,
        bot_msg_id: 0,
        slot,
    })]
}

/// Tracks whether a backend health check is already running.
fn check_inflight() -> &'static std::sync::atomic::AtomicBool {
    static INFLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    &INFLIGHT
}

/// 尝试占用体检名额；已被占用时返回 `None`（调用方回 `ws_info8`）。
pub fn try_acquire_check_slot() -> Option<CheckSlot> {
    use std::sync::atomic::Ordering;
    check_inflight()
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .ok()
        .map(|_| CheckSlot::acquired())
}

/// 体检名额的 RAII 句柄：drop（含 panic 展开）时释放，避免异常路径永久占锁。
#[derive(Debug)]
pub struct CheckSlot {
    /// 是否真的持有名额。`false` 用于「只读副本」（`CheckSlavesJob::clone`），
    /// 它的 drop 不能去清掉真正持有者的标记。
    owned: bool,
}

impl CheckSlot {
    fn acquired() -> Self {
        Self { owned: true }
    }

    /// 不持有名额的哨兵（仅供结构体 `Clone` 使用）。
    pub fn detached() -> Self {
        Self { owned: false }
    }
}

impl Drop for CheckSlot {
    fn drop(&mut self) {
        if self.owned {
            check_inflight().store(false, std::sync::atomic::Ordering::Release);
        }
    }
}

/// Runs the health check and delivers the requested report format.
pub fn run_check_job(state: &AppState, job: &crate::command::CheckSlavesJob) -> Vec<Action> {
    let pinger = MiaoSpeedBackendPinger {
        default_invoker: state.default_invoker(),
    };
    let measured_at = std::time::Instant::now();
    let results: Vec<(i64, String)> = job.slaves.iter().map(|s| pinger.ping(s)).collect();
    let measure_secs = measured_at.elapsed().as_secs() as i64;

    let mut actions = Vec::new();
    let result = build_metric_result(state, &job.slaves, &results, job.output != "text");
    if !result.metrics.is_empty() {
        crate::cache::store_check_slave(&result);
    }
    match job.output.as_str() {
        "text" => {
            let text = build_text_report(state, &job.slaves, &results);
            store_check_text(text.clone());
            actions.push(Action::plain(text));
        }
        _ => {
            if result.metrics.is_empty() {
                tracing::warn!("Checkslaves: no backend in the slave list, falling back to text");
                actions.push(Action::plain(build_text_report(state, &job.slaves, &results)));
                return actions;
            }
            if job.output == "json" {
                actions.push(Action::SendDocument {
                    source: crate::command::DocumentSource::Bytes {
                        data: result.to_json().into_bytes(),
                        name: "checkslaves_results.json".to_string(),
                    },
                    caption: Some(lang_text(state, "checkslaves_report")),
                    delete_after_secs: None,
                });
            } else {
                match render_metrics_png(state, &result, &job.include, &job.exclude, measure_secs) {
                    Some((png, size)) => actions.push(Action::SendImage {
                        data: png,
                        name: "checkslaves.png".to_string(),
                        caption: Some(lang_text(state, "checkslaves_report")),
                        delete_after_secs: None,
                        force_document: koipy_core::export::requires_document(
                            Some(size),
                            false,
                            &state.config().image.pixelThreshold,
                        ),
                    }),
                    // 字体或资源缺失时退化为文本。
                    None => actions.push(Action::plain(build_text_report(state, &job.slaves, &results))),
                }
            }
        }
    }
    actions
}

/// Measures backend reachability for health reports.
pub trait BackendPinger: Send + Sync {
    fn ping(&self, slave: &ParsedSlave) -> (i64, String);
}

/// Resolves the WebSocket backends to check.
pub fn resolve_ws_slaves(
    slave_config: &SlaveConfig,
    include: &str,
    exclude: &str,
    slaveid: Option<&str>,
) -> Vec<ParsedSlave> {
    let slaves = slave_config.parsed_slaves();

    let mut selected: Vec<ParsedSlave> = Vec::new();
    if !include.is_empty() {
        selected = filter_by_comment(&slaves, include);
    }
    if !exclude.is_empty() {
        let excluded = filter_by_comment(&slaves, exclude);
        selected.retain(|s| !excluded.iter().any(|e| same_slave(e, s)));
    }
    if let Some(slaveid) = slaveid.filter(|s| !s.is_empty()) {
        let ids: Vec<&str> = slaveid.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        let mut picked: Vec<ParsedSlave> = Vec::new();
        for sid in ids {
            if let Some(matched) = slaves.iter().find(|s| slave_id(s) == Some(sid))
                && !picked.iter().any(|p| same_slave(p, matched))
            {
                picked.push(matched.clone());
            }
        }
        if !picked.is_empty() {
            selected = picked;
        }
    }

    if selected.is_empty() {
        selected = slaves
            .into_iter()
            .filter(|s| matches!(s, ParsedSlave::MiaoSpeed(_)))
            .collect();
    }
    selected
}

/// Checks whether two entries refer to the same backend.
pub(crate) fn same_slave(a: &ParsedSlave, b: &ParsedSlave) -> bool {
    match (a, b) {
        (ParsedSlave::MiaoSpeed(x), ParsedSlave::MiaoSpeed(y)) => x.id == y.id,
        (ParsedSlave::AiohttpWs(x), ParsedSlave::AiohttpWs(y)) => x.id == y.id,
        _ => false,
    }
}

/// Filters backends by matching their comments against a pattern.
fn filter_by_comment(slaves: &[ParsedSlave], pattern: &str) -> Vec<ParsedSlave> {
    let regex = regex::Regex::new(pattern).ok();
    slaves
        .iter()
        .filter(|s| {
            let comment = slave_comment(s);
            match &regex {
                Some(re) => re.is_match(comment),
                None => comment.contains(pattern),
            }
        })
        .cloned()
        .collect()
}

fn slave_comment(slave: &ParsedSlave) -> &str {
    match slave {
        ParsedSlave::MiaoSpeed(s) => &s.comment,
        ParsedSlave::AiohttpWs(s) => &s.comment,
    }
}

pub(crate) fn slave_id(slave: &ParsedSlave) -> Option<&str> {
    match slave {
        ParsedSlave::MiaoSpeed(s) => s.id.as_deref(),
        ParsedSlave::AiohttpWs(s) => s.id.as_deref(),
    }
}

fn is_admin(state: &AppState, sender_id: i64) -> bool {
    crate::filters::is_admin_actor(&state.config().admin, sender_id, None)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::command::ChatKind;
    use crate::state::{AppState, builtin_language};
    use koipy_core::config::KoiConfig;

    fn ctx(sender: i64, text: &str) -> MessageContext {
        MessageContext {
            chat_id: 1,
            sender_id: Some(sender),
            sender_username: None,
            message_id: 3,
            text: text.to_string(),
            chat_kind: ChatKind::Private,
            reply_to_message_id: None,
            reply_to_sender_id: None,
            replies_to_bot: false,
            reply_text: None,
        }
    }

    fn state_with(yaml: &str) -> AppState {
        let config = KoiConfig::from_yaml_str(yaml).expect("配置解析失败");
        AppState::new(config, builtin_language())
    }

    /// `/checkslave(s)` 全链路测试的串行锁 + 全局状态重置。
    ///
    /// `checkslaves` 读写两个**进程级**静态：`check_time_cache()`（文本报告缓存）与
    /// `safe_lock()`（并发互斥）。cargo test 默认多线程并发跑测试，这两个全局量会
    /// 让不同测试互相干扰，表现为「偶发」失败：
    ///
    /// - 别人存过缓存 → 本测试走 `cached_check_text` 提前返回，拿不到 JSON 文档；
    /// - 别人正持锁 → `try_lock` 失败，只回「正在检查中」，同样没有 JSON。
    ///
    /// 这类失败与网络无关（测试没有 tokio runtime，`ping` 恒为 `(0, "N/A")`）。
    /// 所以每次进测试先拿串行锁（保证同一时刻只有一个测试在用全局状态），
    /// 并把缓存清空（保证起点确定）。`safe_lock` 是同步锁且持锁区间内不含
    /// `await`，前一测试退出作用域即释放，串行化后不会再被 `try_lock` 拒。
    fn checkslaves_guard() -> std::sync::MutexGuard<'static, ()> {
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        check_time_cache().lock().unwrap_or_else(|p| p.into_inner()).clear();
        guard
    }

    fn only_text(actions: Vec<Action>) -> String {
        match actions.into_iter().next() {
            Some(Action::Reply { text, .. })
            | Some(Action::ReplyEphemeral { text, .. })
            | Some(Action::ReplyKeyboard { text, .. }) => text,
            _ => panic!("必须产出一条回复"),
        }
    }

    #[test]
    fn subinfo_denies_guest_without_proxy() {
        let st = state_with("user: [2]\n");
        let body = only_text(subinfo(&ctx(99, "/subinfo https://a.b/sub"), &st));
        assert!(body.contains("游客暂时无法查看"), "应回复 subinfo6: {body}");
    }

    #[test]
    fn subinfo_allows_guest_when_proxy_configured() {
        let st = state_with("user: []\nnetwork:\n  httpProxy: http://127.0.0.1:7890\n");
        let actions = subinfo(&ctx(99, "/subinfo https://a.b/sub"), &st);
        assert_eq!(actions.len(), 2, "先提示再回结果");
    }

    #[test]
    fn subinfo_without_args_replies_usage() {
        let st = state_with("user: [2]\n");
        let body = only_text(subinfo(&ctx(2, "/subinfo"), &st));
        assert!(body.contains("使用方法"), "应回复 subinfo2: {body}");
    }

    #[test]
    fn subinfo_by_unknown_rule_replies_parse_err() {
        let st = state_with("user: [2]\n");
        let actions = subinfo(&ctx(2, "/subinfo nosuchrule"), &st);
        let texts: Vec<String> = actions
            .into_iter()
            .filter_map(|a| match a {
                Action::Reply { text, .. } => Some(text),
                Action::Shutdown { .. }
                | Action::ReplyRich { .. }
                | Action::ReplyKeyboard { .. }
                | Action::ReplyEphemeral { .. }
                | Action::SendDocument { .. }
                | Action::SendImage { .. }
                | Action::SubmitTask { .. }
                | Action::LeaveChat { .. }
                | Action::SubmitPreparedTask { .. }
                | Action::InvitePass { .. }
                | Action::InviteStart { .. }
                | Action::CheckSlaves(_) => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t.contains("无法从消息")), "实际: {texts:?}");
    }

    #[test]
    fn checkslaves_filters_by_include_exclude_and_slaveid() {
        let yaml = concat!(
            "slaveConfig:\n",
            "  slaves:\n",
            "    - id: s1\n",
            "      type: miaospeed\n",
            "      comment: US-01\n",
            "      address: 'a:1'\n",
            "    - id: s2\n",
            "      type: miaospeed\n",
            "      comment: HK-01\n",
            "      address: 'b:2'\n",
            "    - id: s3\n",
            "      type: fulltclash\n",
            "      comment: US-02\n",
        );
        let config = KoiConfig::from_yaml_str(yaml).expect("配置解析失败");

        // include 命中 US
        let picked = resolve_ws_slaves(&config.slaveConfig, "US", "", None);
        assert_eq!(picked.len(), 2);
        // include+exclude 组合：US 里排除 HK（无交集时仍是 include 结果）
        let picked = resolve_ws_slaves(&config.slaveConfig, "US", "US-01", None);
        assert_eq!(picked.len(), 1);
        assert_eq!(slave_id(&picked[0]), Some("s3"));
        // An exclusion alone leaves the selection empty and triggers the default backend list.
        let picked = resolve_ws_slaves(&config.slaveConfig, "", "US", None);
        assert_eq!(picked.len(), 2);
        // slaveid 精确选择
        let picked = resolve_ws_slaves(&config.slaveConfig, "", "", Some("s2"));
        assert_eq!(picked.len(), 1);
        assert_eq!(slave_id(&picked[0]), Some("s2"));
        // 无筛选：回退为全部 miaospeed 类型
        let picked = resolve_ws_slaves(&config.slaveConfig, "", "", None);
        assert_eq!(picked.len(), 2);
    }

    /// Executes a backend check job.
    fn run_job(st: &AppState, actions: Vec<Action>) -> Vec<Action> {
        let job = actions
            .into_iter()
            .find_map(|a| match a {
                Action::CheckSlaves(job) => Some(job),
                _ => None,
            })
            .expect("应产出 CheckSlaves 任务");
        run_check_job(st, &job)
    }

    #[test]
    fn checkslaves_defaults_to_png_with_data_dir() {
        let _guard = checkslaves_guard();
        let st = state_with(
            "user: [2]\nslaveConfig:\n  slaves:\n    - id: s1\n      type: miaospeed\n      comment: US-01\n",
        );
        st.set_data_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".."));
        let actions = run_job(&st, checkslaves(&ctx(2, "/checkslave"), &st));
        assert!(matches!(
            actions.as_slice(),
            [Action::SendImage { data, .. }] if data.starts_with(b"\x89PNG\r\n\x1a\n")
        ));
    }

    #[test]
    fn checkslaves_accepts_single_slave_option() {
        let _guard = checkslaves_guard();
        let st = state_with(
            "user: [2]\nslaveConfig:\n  slaves:\n    - id: s1\n      type: miaospeed\n      comment: US-01\n      address: 'a:1'\n    - id: s2\n      type: miaospeed\n      comment: HK-01\n      address: 'b:2'\n",
        );
        let actions = run_job(&st, checkslaves(&ctx(2, "/checkslaves?slave=s2&output=json"), &st));
        let doc = actions
            .iter()
            .find_map(|a| match a {
                Action::SendDocument {
                    source: crate::command::DocumentSource::Bytes { data, .. },
                    ..
                } => Some(data.clone()),
                _ => None,
            })
            .expect("应产出 JSON 文档");
        let json: serde_json::Value = serde_json::from_slice(&doc).expect("json");
        let slaves = json["slaves"].as_array().expect("slaves 数组");
        assert_eq!(slaves.len(), 1, "?slave=s2 应只保留 1 个后端: {json}");
        assert_eq!(slaves[0]["id"], "s2");
    }

    #[test]
    fn checkslaves_text_updates_selector_visibility() {
        let _guard = checkslaves_guard();
        let st = state_with(
            "slaveConfig:\n  healthCheck:\n    autoHideOnFailure: true\n  slaves:\n    - {id: text-check, type: miaospeed, address: 'localhost:1', token: t, comment: Test}\n",
        );
        let config = st.config();
        let slaves = config.slaveConfig.parsed_slaves();
        let success = build_metric_result(&st, &slaves, &[(12, String::new())], false);
        crate::cache::store_check_slave(&success);
        assert_eq!(crate::query::visible_slaves(&config).len(), 1);
        run_job(&st, checkslaves(&ctx(2, "/checkslave?output=text"), &st));
        assert!(crate::query::visible_slaves(&config).is_empty());
        crate::cache::store_check_slave(&success);
        assert_eq!(crate::query::visible_slaves(&config).len(), 1);
    }

    #[test]
    fn checkslaves_replies_zero_alive() {
        let _guard = checkslaves_guard();
        let st = state_with(
            "user: [2]\nslaveConfig:\n  slaves:\n    - id: s1\n      type: miaospeed\n      comment: US-01\n",
        );
        let actions = run_job(&st, checkslaves(&ctx(2, "/checkslaves?output=text"), &st));
        let texts: Vec<String> = actions
            .into_iter()
            .filter_map(|a| match a {
                Action::Reply { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("✅存活后端 0个")),
            "应报 0 个存活: {texts:?}"
        );
    }

    /// 回归守卫：`/checkslave` 的耗时探测**不能**跑在 handler 里。
    ///
    /// handler 必须是纯判定：返回得快、且只产出 `Action::CheckSlaves`（提示消息与后台
    /// 探测都由 telegram 层接力）。此前 handler 里直接 `block_in_place` 做 ping +
    /// 网络测量，串行的更新循环被占住，体检结束前其它指令全无响应。
    #[test]
    fn checkslaves_handler_never_blocks_and_defers_probing() {
        let _guard = checkslaves_guard();
        let st = state_with(
            "user: [2]\nslaveConfig:\n  slaves:\n    - id: s1\n      type: miaospeed\n      comment: US-01\n      address: '127.0.0.1:1'\n",
        );
        let started = std::time::Instant::now();
        let actions = checkslaves(&ctx(2, "/checkslaves"), &st);
        // 探测要在后台做：handler 应立即返回（没有 ping 的秒级等待）。
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "handler 不该阻塞，实际耗时 {:?}",
            started.elapsed()
        );
        assert_eq!(actions.len(), 1, "handler 只产出后台任务，不产出文本结果");
        assert!(matches!(actions[0], Action::CheckSlaves(_)), "实际: {actions:?}");
    }

    /// Verifies that only one backend check can run at a time.
    #[test]
    fn checkslaves_rejects_concurrent_run_while_slot_held() {
        let _guard = checkslaves_guard();
        let st = state_with(
            "user: [2]\nslaveConfig:\n  slaves:\n    - id: s1\n      type: miaospeed\n      comment: US-01\n",
        );
        let first = checkslaves(&ctx(2, "/checkslaves"), &st);
        assert!(matches!(first[0], Action::CheckSlaves(_)));
        // 第一个任务还没被 drop（名额仍被占用）。
        let second = checkslaves(&ctx(2, "/checkslaves"), &st);
        assert_eq!(second.len(), 1);
        let text = only_text(second);
        assert!(
            text.contains("正在进行检查") || text.contains("正在检查"),
            "应回 ws_info8: {text}"
        );
        drop(first);
        // 名额释放后又能派任务。
        let third = checkslaves(&ctx(2, "/checkslaves"), &st);
        assert!(matches!(third[0], Action::CheckSlaves(_)), "释放后应可再次体检");
    }

    /// Checks that backend probes leave the async runtime responsive.
    #[test]
    fn checkslaves_job_does_not_block_the_runtime() {
        // 串行锁在 runtime 之外持有：它保护的是进程级全局状态，不是 async 资源。
        let _guard = checkslaves_guard();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let st = std::sync::Arc::new(state_with(
                "user: [2]\nslaveConfig:\n  slaves:\n    - id: s1\n      type: miaospeed\n      comment: US-01\n      address: '127.0.0.1:1'\n",
            ));
            let actions = checkslaves(&ctx(2, "/checkslaves"), st.as_ref());
            let job = match actions.into_iter().next() {
                Some(Action::CheckSlaves(job)) => job,
                other => panic!("应产出 CheckSlaves: {other:?}"),
            };

            let job_state = std::sync::Arc::clone(&st);
            let handle = tokio::task::spawn_blocking(move || {
                // 体检本体（测试环境里 ping 立即返回，这里额外睡一会儿模拟耗时）。
                std::thread::sleep(std::time::Duration::from_millis(300));
                run_check_job(&job_state, &job)
            });

            // 「其它指令」：与体检并行，必须在体检结束前完成。
            let started = std::time::Instant::now();
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            assert!(
                started.elapsed() < std::time::Duration::from_millis(250),
                "更新循环被体检阻塞了：其它指令等了 {:?}",
                started.elapsed()
            );
            assert!(!handle.is_finished(), "此时体检应仍在后台运行");

            let actions = handle.await.expect("体检任务不应 panic");
            assert!(!actions.is_empty(), "体检应产出结果");
        });
    }

    #[test]
    fn output_type_defaults_to_image() {
        assert_eq!(output_type_of(&serde_json::json!({})), "image");
        assert_eq!(output_type_of(&serde_json::json!({ "output": " TEXT " })), "text");
        assert_eq!(output_type_of(&serde_json::json!({ "output": "json" })), "json");
    }

    #[test]
    fn host_port_parsing_matches_probe_endpoint() {
        assert_eq!(parse_host_port("1.2.3.4:443"), Some(("1.2.3.4".to_string(), 443)));
        assert_eq!(parse_host_port("[::1]:8443"), Some(("[::1]".to_string(), 8443)));
        assert_eq!(parse_host_port("nohostport"), None);
        assert_eq!(
            parse_host_port(":443"),
            None,
            "缺 host 视为非法（原版 probe_endpoint 同）"
        );
    }
}
