//! GAP-011：任务结果 → 表格图片 → 发送，对应 `bot/miaospeed/publishing.py` 的渲染部分。
//!
//! 原版把 `result.data` 直接当作 `KoiDraw` 的 `allinfo`（**列标签 → 每节点值列表**），
//! 再按 `contain_geo()` / `_slave_names` 选择 KoiDraw / KoiDrawPro / TopoDraw / TopoDrawPro。
//! 这里复刻同一决策链。

use std::path::Path;

use serde_json::{Map, Value};

use koipy_core::config::model::KoiConfig;
use koipy_core::export::config::{DrawConfig, ExportLang, SlaveReqView};
use koipy_core::export::data::{CellValue, InfoTable};
use koipy_core::export::font::KoiFont;
use koipy_core::export::koi_draw::{KoiDraw, KoiVariant};
use koipy_core::export::pro::{ProDraw, ProVariant, TopoDraw, TopoDrawPro};
use koipy_core::localization::LanguagePack;

use crate::miaospeed::results::ResultKeys;
use crate::miaospeed::task_types::{OUTPUT_IMAGE, OUTPUT_VIDEO, TaskRequest, TaskResult};
use crate::perf::{RenderSource, RenderTimer};

/// 渲染产物。
#[derive(Debug, Clone)]
pub struct RenderedImage {
    pub bytes: Vec<u8>,
    pub size: (u32, u32),
    /// 原版对视频产物用 document 发送；图片为 `false`。
    pub force_document: bool,
}

/// 原版 `image_renderer` 的变体选择结果（便于测试断言决策链）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderKind {
    Koi,
    KoiPro,
    Topo,
    TopoPro,
}

/// 决定用哪种渲染器（对应 `publishing.py::image_renderer` 的分支顺序）。
#[must_use]
pub fn select_render_kind(request: &TaskRequest, data: &Map<String, Value>) -> RenderKind {
    if request.contain_geo() {
        return if data.contains_key("_slave_names") {
            RenderKind::TopoPro
        } else {
            RenderKind::Topo
        };
    }
    if data.contains_key("_slave_names") {
        RenderKind::KoiPro
    } else {
        RenderKind::Koi
    }
}

/// `result.data` → `InfoTable`（原版 `allinfo` 形态：列标签 → 每节点值列表）。
///
/// 标量按 Python `str()` 语义字符串化；嵌套列表 → [`CellValue::Nested`]。
#[must_use]
pub fn info_table_from_data(data: &Map<String, Value>) -> InfoTable {
    let mut table = InfoTable::new();
    for (label, column) in data {
        if label.starts_with('_') {
            continue;
        }
        let Some(items) = column.as_array() else {
            continue;
        };
        let cells: Vec<CellValue> = items.iter().map(cell_from_value).collect();
        table.insert(label.clone(), cells);
    }
    table
}

fn cell_from_value(value: &Value) -> CellValue {
    match value {
        Value::Array(items) => CellValue::nested(items.iter().map(stringify).collect::<Vec<_>>()),
        other => CellValue::scalar(stringify(other)),
    }
}

/// Python `str(value)`：`None` → `"None"`，布尔 → `True/False`，数字保持原样。
fn stringify(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|i| format!("'{}'", stringify(i)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(_) => value.to_string(),
    }
}

fn slave_names_of(data: &Map<String, Value>) -> Vec<String> {
    data.get("_slave_names")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(stringify).collect())
        .unwrap_or_default()
}

/// 构造绘制配置（对应原版 `publishing.py::_draw_config` 的关键字段）。
fn build_draw_config(
    request: &TaskRequest,
    result: &TaskResult,
    config: &KoiConfig,
    lang: &LanguagePack,
    resources_dir: &Path,
    app_version: &str,
) -> DrawConfig {
    let mut cfg = DrawConfig {
        image: config.image.clone(),
        resources_dir: resources_dir.to_path_buf(),
        app_version: app_version.to_string(),
        ..DrawConfig::default()
    };
    // 原版：不含 geo 时关闭解锁统计列；不含速度项时也不显示解锁统计。
    cfg.no_unlocked_stats = !request.contain_geo() || !request.contain_speed();
    // 对应 `config.sort = SORT_STR_MAP.get(request.runtime.sort, SortType.ORIGIN)`：
    // 未指定/无法识别时是「订阅原序」，而不是 DrawConfig 的占位值。
    cfg.sort = request
        .runtime
        .sort
        .as_deref()
        .and_then(|raw| koipy_core::config::sort_alias(&raw.to_lowercase()))
        .unwrap_or("订阅原序")
        .to_string();
    // 原版 `timeused=str(int(result.timeUsed))`；这里按原版计划提前做单位换算。
    cfg.timeused = koipy_core::export::config::format_duration_bare(result.timeUsed as i64);
    // 原版 `config.trafficused = result.data.get(lang.Export_TrafficUsed, 0)`
    // —— 键是**本地化列名**（由 `ResultCleaner.calc_used` 写入），不是 `traffic_used`。
    let traffic_key = lang.get_or("Export_TrafficUsed", "消耗流量");
    cfg.trafficused = result.data.get(traffic_key).and_then(Value::as_f64).unwrap_or(0.0);
    // GAP-012 报告「过滤器」行：`config.filter.include/exclude = runtime.include/excludeFilter`。
    cfg.filter.include = request.runtime.includeFilter.clone();
    cfg.filter.exclude = request.runtime.excludeFilter.clone();
    // `config.slaveVersion = result.data.get("version", "")`（后端名后缀）。
    cfg.slave_version = result
        .data
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // 页脚 `线程=↓N`（原版 `DrawConfigFactory.build` 从 `source_config` 取
    // `DownloadThreading`；含上传测速时追加 `↑UploadThreading`）。
    let (download_threads, upload_threads) = request
        .configs
        .as_ref()
        .map(|c| (c.DownloadThreading, c.UploadThreading))
        .unwrap_or((4, 4));
    cfg.thread_num = if request.contain_uspeed() {
        format!("↓{download_threads}↑{upload_threads}")
    } else {
        format!("↓{download_threads}")
    };
    cfg.slavereq = SlaveReqView {
        slave: request.slave.clone(),
        slaves: request.slaves.clone(),
        task_name: request.task.name.clone(),
        task_site: request.task.site.clone(),
        task_creator: request.task.creator,
        task_create_time: request.task.createTime,
        contain_geo: request.contain_geo(),
        contain_ping: request.contain_ping(),
        slave_ready: request.slave.as_ref().is_some_and(|s| !s.is_reverse()),
        ping_url: request.runtime.pingURL.clone().unwrap_or_default(),
    };
    cfg
}

fn load_font(resources_dir: &Path, config: &KoiConfig, size: i64) -> Result<KoiFont, String> {
    // 原版默认值是 `./resources/alibaba-Regular.otf`；resources_dir 本身可能就是
    // `.../resources`，这里两种形态都试。
    let raw = config.image.font.trim_start_matches("./");
    let candidate = resources_dir.join(raw);
    let path = if candidate.is_file() {
        candidate
    } else {
        resources_dir.join(raw.strip_prefix("resources/").unwrap_or(raw))
    };
    // 走进程级字体缓存：实时渲染每帧都会调用这里，避免重复读盘 + OTF 解析。
    KoiFont::load(&path, size).map_err(|e| format!("字体加载失败: {e}"))
}

/// 渲染任务结果图片（原版 `publishing.py::_publish_image` 的渲染段）。
pub fn render_result_image(
    request: &TaskRequest,
    result: &TaskResult,
    config: &KoiConfig,
    lang: &LanguagePack,
    resources_dir: &Path,
    app_version: &str,
) -> Result<RenderedImage, String> {
    if !result.has_data() {
        return Err(lang
            .get_or("ws_info13", "❌无效的测试结果数据，任务已被丢弃")
            .to_string());
    }

    let cfg = build_draw_config(request, result, config, lang, resources_dir, app_version);
    let export_lang = ExportLang::from_pack(lang);
    let keys = ResultKeys::from_pack(lang);
    let kind = select_render_kind(request, &result.data);

    let canvas = match kind {
        RenderKind::Topo | RenderKind::TopoPro => {
            let inbound = table_of(&result.data, "inbound");
            let outbound = table_of(&result.data, "outbound");
            let font = load_font(resources_dir, config, cfg.frontsize)?;
            let (canvas, size) = if kind == RenderKind::TopoPro {
                TopoDrawPro::render(
                    &cfg,
                    &export_lang,
                    &font,
                    &inbound,
                    &outbound,
                    slave_names_of(&result.data),
                )
                .map_err(|e| format!("拓扑图渲染失败: {e}"))?
            } else {
                TopoDraw::render(&cfg, &export_lang, &font, &inbound, &outbound)
                    .map_err(|e| format!("拓扑图渲染失败: {e}"))?
            };
            return finish(canvas, size, &config.image.pixelThreshold);
        }
        RenderKind::KoiPro => {
            let table = info_table_from_data(&result.data);
            let font = load_font(resources_dir, config, cfg.frontsize)?;
            let draw = ProDraw::new(
                ProVariant::KoiPro,
                &keys.node_name,
                table,
                cfg,
                export_lang,
                font,
                slave_names_of(&result.data),
            )
            .map_err(|e| format!("多后端渲染失败: {e}"))?;
            draw.render().map_err(|e| format!("多后端渲染失败: {e}"))?
        }
        RenderKind::Koi => {
            let table = info_table_from_data(&result.data);
            let font = load_font(resources_dir, config, cfg.frontsize)?;
            let draw = KoiDraw::new(KoiVariant::Koi, &keys.node_name, table, cfg, export_lang, font)
                .map_err(|e| format!("渲染失败: {e}"))?;
            draw.render().map_err(|e| format!("渲染失败: {e}"))?
        }
    };

    let size = canvas.size();
    finish(canvas, size, &config.image.pixelThreshold)
}

/// Render a result image and emit render performance metrics.
pub fn render_result_image_with_perf(
    request: &TaskRequest,
    result: &TaskResult,
    config: &KoiConfig,
    lang: &LanguagePack,
    resources_dir: &Path,
    app_version: &str,
    source: RenderSource,
) -> Result<RenderedImage, String> {
    let timer = RenderTimer::start(source, config.image.memoryMonitor);
    let image = render_result_image(request, result, config, lang, resources_dir, app_version)?;
    timer.finish(image.size, result_node_count(lang, result), image.bytes.len());
    Ok(image)
}

/// Count rendered nodes from the primary result column.
#[must_use]
pub fn result_node_count(lang: &LanguagePack, result: &TaskResult) -> usize {
    let node_key = ResultKeys::from_pack(lang).node_name;
    if let Some(nodes) = result.data.get(&node_key).and_then(Value::as_array) {
        return nodes.len();
    }
    if let Some(nodes) = result.data.get("_slave_names").and_then(Value::as_array) {
        return nodes.len();
    }
    result
        .data
        .get("inbound")
        .and_then(Value::as_object)
        .and_then(|table| table.values().find_map(Value::as_array))
        .map_or(0, Vec::len)
}

fn table_of(data: &Map<String, Value>, key: &str) -> InfoTable {
    match data.get(key).and_then(Value::as_object) {
        Some(map) => info_table_from_data(map),
        None => InfoTable::new(),
    }
}

/// 收尾：编码 PNG，并按 `image.pixelThreshold` 决定投递形态。
///
/// 对应原版 `check.py::ImageDeliveryPolicy.requires_document(size)`：
/// 宽/高达到阈值就按**文档**（原图）发送，否则按照片（TG 会压缩、自动下载）。
fn finish(
    canvas: koipy_core::export::Canvas,
    size: (u32, u32),
    pixel_threshold: &str,
) -> Result<RenderedImage, String> {
    let bytes = canvas.to_png().map_err(|e| format!("PNG 编码失败: {e}"))?;
    Ok(RenderedImage {
        bytes,
        size,
        force_document: koipy_core::export::requires_document(Some(size), false, pixel_threshold),
    })
}

/// 对应 `ResultPublisher.effective_output`：`?output=` 的**实际**形态。
///
/// 原版 chat 路径只支持 `image` / `video` / `json`（`text` 会抛
/// `Unsupported output type`）。`video` 在「含拓扑 / 不含速度项 / 节点数超过实时额度」
/// 时降级为 `image`。
#[must_use]
pub fn effective_output(request: &TaskRequest) -> String {
    let output = request
        .runtime
        .output
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(OUTPUT_IMAGE);
    if output == OUTPUT_VIDEO
        && (request.contain_geo()
            || !request.contain_speed()
            || request.proxies.len() > crate::miaospeed::ui::REALTIME_LIMIT)
    {
        return OUTPUT_IMAGE.to_string();
    }
    output.to_string()
}

/// 结果 JSON 文件名（原版 `_publish_json`：`{本地时间}-{site}-{name}.json`）。
#[must_use]
pub fn result_json_filename(request: &TaskRequest) -> String {
    let now = chrono::Local::now().format("%Y%m%d%H%M%S");
    let site = koipy_core::export::sanitize_file_stem(&request.task.site);
    let name = koipy_core::export::sanitize_file_stem(&request.task.name);
    format!("{now}-{site}-{name}.json")
}

/// 结果图片/视频文件名（原版渲染器：`{export_time}-{site.lstrip('*.')}.{ext}`）。
#[must_use]
pub fn result_media_filename(request: &TaskRequest, ext: &str) -> String {
    let site = request.task.site.trim_start_matches(['*', '.']);
    let site = koipy_core::export::sanitize_file_stem(site);
    format!("{}-{site}.{ext}", koipy_core::export::next_export_time())
}

/// 结果消息 caption：`int(timeUsed)` + 可选总耗时 + trace。
#[must_use]
pub fn result_delivery_caption(
    lang: &LanguagePack,
    config: &KoiConfig,
    request: &TaskRequest,
    result: &TaskResult,
    with_total_elapsed: bool,
) -> String {
    let elapsed = result.timeUsed as i64;
    let total_elapsed = if with_total_elapsed {
        (crate::miaospeed::task_types::now_secs() - request.task.createTime) as i64
    } else {
        0
    };
    let trace = result_trace_caption(config, request);
    image_delivery_caption(lang, elapsed, total_elapsed, trace.as_deref())
}

/// 渲染结果视频（原版 `publishing.py::_publish_video`，`KoiAnimeDraw.draw(frames=60, fps=30)`）。
///
/// 需要环境里有 `ffmpeg`；缺失时返回与原版一致的错误文案，由调用方退化。
///
/// `KoiDraw` 内部有 `RefCell` / `Box<dyn TextMeter>`，**不是 `Sync`**，
/// 不能出现在 `tokio::spawn` 的 future 里跨 `await`，因此整体丢给 `spawn_blocking`。
pub async fn render_result_video(
    request: &TaskRequest,
    result: &TaskResult,
    config: &KoiConfig,
    lang: &LanguagePack,
    resources_dir: &Path,
    app_version: &str,
) -> Result<RenderedImage, String> {
    if !result.has_data() {
        return Err(lang
            .get_or("ws_info13", "❌无效的测试结果数据，任务已被丢弃")
            .to_string());
    }
    let request = request.clone();
    let result = result.clone();
    let config = config.clone();
    let lang = lang.clone();
    let resources = resources_dir.to_path_buf();
    let version = app_version.to_string();
    tokio::task::spawn_blocking(move || {
        render_result_video_blocking(&request, &result, &config, &lang, &resources, &version)
    })
    .await
    .map_err(|e| format!("视频渲染任务失败: {e}"))?
}

fn render_result_video_blocking(
    request: &TaskRequest,
    result: &TaskResult,
    config: &KoiConfig,
    lang: &LanguagePack,
    resources_dir: &Path,
    app_version: &str,
) -> Result<RenderedImage, String> {
    let timer = RenderTimer::start(RenderSource::Video, config.image.memoryMonitor);
    let cfg = build_draw_config(request, result, config, lang, resources_dir, app_version);
    let export_lang = ExportLang::from_pack(lang);
    let keys = ResultKeys::from_pack(lang);
    let table = info_table_from_data(&result.data);
    let font = load_font(resources_dir, config, cfg.frontsize)?;
    let draw = KoiDraw::new(KoiVariant::Koi, &keys.node_name, table, cfg, export_lang, font)
        .map_err(|e| format!("渲染失败: {e}"))?;
    let anime = koipy_core::export::anime::KoiAnimeDraw::new(draw);
    let out_dir = std::env::temp_dir();
    let (path, size) = anime.draw_video_blocking(&out_dir, 60, 30).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&path).map_err(|e| format!("读取视频失败: {e}"))?;
    let _ = std::fs::remove_file(&path);
    timer.finish(size, result_node_count(lang, result), bytes.len());
    Ok(RenderedImage {
        bytes,
        size,
        // 原版 `force_document = output_path.endswith(".mp4")`。
        force_document: true,
    })
}

/// 结果 JSON 文本（原版 `check.check_json` 发送的 `result.data`）。
#[must_use]
pub fn render_result_json(result: &TaskResult) -> String {
    serde_json::to_string_pretty(&result.data).unwrap_or_else(|_| "{}".to_string())
}

/// 提取结果中的任务错误，避免重复添加错误前缀。
#[must_use]
pub fn result_error_text(lang: &LanguagePack, result: &TaskResult) -> Option<String> {
    let error = result
        .data
        .get("error")
        .and_then(Value::as_str)
        .or(result.error.as_deref())?
        .trim();
    if error.is_empty() {
        return None;
    }
    if error.starts_with('❌') {
        Some(error.to_string())
    } else {
        Some(format!("{} {error}", lang.get_or("error", "❌发生错误:")))
    }
}

/// 结果缺少可渲染表格时展示的提示。
#[must_use]
pub fn invalid_result_text(lang: &LanguagePack) -> String {
    lang.get_or(
        "result_invalid",
        "❌任务未返回有效的测速结果，请确认测速后端已启动且连接正常",
    )
    .to_string()
}

/// 当前渲染器是否拿到了必需的主键列。
#[must_use]
pub fn has_required_result_columns(request: &TaskRequest, lang: &LanguagePack, result: &TaskResult) -> bool {
    match select_render_kind(request, &result.data) {
        RenderKind::Koi | RenderKind::KoiPro => result
            .data
            .get(&ResultKeys::from_pack(lang).node_name)
            .and_then(Value::as_array)
            .is_some_and(|nodes| !nodes.is_empty()),
        RenderKind::Topo | RenderKind::TopoPro => true,
    }
}

/// 结果 → 文本（图片渲染不可用时的退化输出，对应原版 text 输出形态）。
#[must_use]
pub fn render_result_text(lang: &LanguagePack, result: &TaskResult) -> String {
    if let Some(error) = result_error_text(lang, result) {
        return error;
    }
    let (node_count, node_lines) = compact_node_lines(lang, result);
    if node_count == 0 {
        return invalid_result_text(lang);
    }
    let duration = koipy_core::export::config::format_duration(result.timeUsed as i64);
    let completed = lang
        .get_or("result_completed", "✅任务完成，耗时 %1")
        .replace("%1", &duration);
    let mut lines = Vec::with_capacity(node_lines.len() + 1);
    lines.push(completed);
    lines.extend(node_lines);
    truncate_compact_text(lines.join("\n"))
}

/// 渲染失败后的用户提示，保留具体原因和文本结果。
#[must_use]
pub fn render_result_fallback_text(lang: &LanguagePack, reason: &str, result: &TaskResult) -> String {
    let reason = reason.trim();
    let reason = if reason.is_empty() { "-" } else { reason };
    let header = lang
        .get_or("result_render_fallback", "⚠️结果图生成失败，已改为文本结果。\n原因：%1")
        .replace("%1", reason);
    format!("{header}\n\n{}", render_result_text(lang, result))
}

/// guest 紧凑文本结果的常量（对应原版 `GuestResultPublisher` 的类属性）。
pub const GUEST_COMPACT_MAX_NODES: usize = 12;
pub const GUEST_COMPACT_MAX_METRICS: usize = 4;
pub const GUEST_COMPACT_MAX_TEXT_LENGTH: usize = 3900;

/// 节点 + 指标列的紧凑文本行。
fn compact_node_lines(lang: &LanguagePack, result: &TaskResult) -> (usize, Vec<String>) {
    let node_key = ResultKeys::from_pack(lang).node_name;
    let node_names: Vec<&Value> = result
        .data
        .get(&node_key)
        .and_then(Value::as_array)
        .map(|names| names.iter().collect())
        .unwrap_or_default();
    let node_count = node_names.len();
    let metric_columns: Vec<(&String, &Vec<Value>)> = result
        .data
        .iter()
        .filter(|(name, values)| {
            name.as_str() != node_key
                && !name.starts_with('_')
                && values.as_array().is_some_and(|values| values.len() >= node_count)
        })
        .filter_map(|(name, values)| values.as_array().map(|values| (name, values)))
        .take(GUEST_COMPACT_MAX_METRICS)
        .collect();
    let mut lines = Vec::new();
    for (index, node_name) in node_names.iter().enumerate().take(GUEST_COMPACT_MAX_NODES) {
        let mut metrics = Vec::new();
        for (metric_name, values) in &metric_columns {
            let mut value = py_str(values.get(index).unwrap_or(&Value::Null));
            if value.chars().count() > 48 {
                value = value.chars().take(45).collect::<String>() + "...";
            }
            metrics.push(format!("{metric_name}: {value}"));
        }
        let mut line = format!("{}. {}", index + 1, py_str(node_name));
        if !metrics.is_empty() {
            line += &format!(" | {}", metrics.join(" | "));
        }
        lines.push(line);
    }
    if node_count > GUEST_COMPACT_MAX_NODES {
        lines.push(format!(
            "... +{}{}",
            node_count - GUEST_COMPACT_MAX_NODES,
            lang.get_or("ws_info16", "个节点")
        ));
    }
    (node_count, lines)
}

fn truncate_compact_text(text: String) -> String {
    if text.chars().count() > GUEST_COMPACT_MAX_TEXT_LENGTH {
        text.chars().take(GUEST_COMPACT_MAX_TEXT_LENGTH - 3).collect::<String>() + "..."
    } else {
        text
    }
}

/// guest 内联消息的紧凑文本结果（对应原版 `GuestResultPublisher._compact_text`）。
///
/// 与普通聊天路径的退化文本 [`render_result_text`] 不同：guest 只列节点名 +
/// 前 4 个指标列（按 `result.data` 的列序），上限 12 节点 / 3900 字符。
#[must_use]
pub fn guest_compact_text(lang: &LanguagePack, request: &TaskRequest, result: &TaskResult) -> String {
    let (node_count, node_lines) = compact_node_lines(lang, result);
    // 原版 `request.task.name or lang.test`：空任务名用「连通性测试」兜底。
    let task_name = if request.task.name.is_empty() {
        lang.get_or("test", "连通性测试")
    } else {
        request.task.name.as_str()
    };
    let mut lines = vec![
        format!("{}: {}", task_name, lang.get_or("success", "成功")),
        format!("{}{}", lang.get_or("task_name", "'"), request.task.site),
        format!("{}{}", node_count, lang.get_or("ws_info16", "个节点")),
        format!(
            "{} {:.1}s",
            lang.get_or("time_used", "⏱️测试耗时="),
            result.timeUsed.max(0.0)
        ),
    ];
    lines.extend(node_lines);
    truncate_compact_text(lines.join("\n"))
}

/// JSON 值 → Python `str()` 形态（compact 文本沿用原版的字面量渲染，
/// `True`/`False`/`None` 不会变成 JSON 的小写形态）。
fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Null => "None".to_string(),
        other => other.to_string(),
    }
}

/// 对应原版 `check.py::ImageDeliveryPolicy.caption`（结果图/文件 caption）。
///
/// `total_elapsed` 为 0 时不拼（Python 的 truthy 判定）；`additional_caption`
/// 是 watermark trace 打开时的 `#uid_… #timestamp_…` 行。
#[must_use]
pub fn image_delivery_caption(
    lang: &LanguagePack,
    elapsed: i64,
    total_elapsed: i64,
    additional_caption: Option<&str>,
) -> String {
    let mut caption = format!("{} {elapsed}s", lang.get_or("time_used", "⏱️测试耗时="));
    if total_elapsed != 0 {
        caption += &format!("{} {total_elapsed}s", lang.get_or("time_used2", "'"));
    }
    if let Some(additional) = additional_caption {
        caption += &format!("\n{additional}");
    }
    caption
}

/// 对应原版 `ResultPublisher.get_caption`：`image.watermark.trace` 打开时
/// 结果图 caption 追加 `#uid_<creator> #timestamp_<createTime>`。
#[must_use]
pub fn result_trace_caption(config: &KoiConfig, request: &TaskRequest) -> Option<String> {
    if !config.image.watermark.trace {
        return None;
    }
    let creator = request
        .task
        .creator
        .map(|id| id.to_string())
        .unwrap_or_else(|| "None".to_string());
    Some(format!("#uid_{creator} #timestamp_{}", request.task.createTime as i64))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    fn pack() -> LanguagePack {
        LanguagePack::from_yaml_str(include_str!("../../../resources/localization/zh-CN.yml")).unwrap()
    }

    fn resources_dir() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../resources")
    }

    fn data_koi() -> Map<String, Value> {
        let mut data = Map::new();
        data.insert("节点名称".to_string(), json!(["香港01", "日本02"]));
        data.insert("类型".to_string(), json!(["vmess", "trojan"]));
        data.insert("HTTP(S)延迟".to_string(), json!(["12.3ms", "N/A"]));
        data.insert("地区解锁".to_string(), json!([["解锁", "N/A"], ["失败", "失败"]]));
        data
    }

    #[test]
    fn table_skips_underscore_keys_and_nests_lists() {
        let mut data = data_koi();
        data.insert("_slave_names".to_string(), json!(["A", "B"]));
        let table = info_table_from_data(&data);
        assert!(table.get("_slave_names").is_none(), "下划线键不进表");
        assert_eq!(table.get("节点名称").unwrap()[0], CellValue::scalar("香港01"));
        assert_eq!(table.get("地区解锁").unwrap()[0], CellValue::nested(["解锁", "N/A"]));
    }

    #[test]
    fn stringify_matches_python_str() {
        assert_eq!(stringify(&Value::Null), "None");
        assert_eq!(stringify(&json!(true)), "True");
        assert_eq!(stringify(&json!(3.0)), "3.0");
        assert_eq!(stringify(&json!("x")), "x");
    }

    #[test]
    fn render_kind_follows_original_branch_order() {
        let mut request = TaskRequest::default();
        assert_eq!(select_render_kind(&request, &data_koi()), RenderKind::Koi);
        let mut with_names = data_koi();
        with_names.insert("_slave_names".to_string(), json!(["A"]));
        assert_eq!(select_render_kind(&request, &with_names), RenderKind::KoiPro);

        // 含 geo 测项 → 拓扑图分支
        let geo_name = koipy_core::types::items::GEO_ITEMS
            .first()
            .expect("应有 geo 测项")
            .to_string();
        request.items = vec![koipy_core::types::items::ItemType {
            name: geo_name,
            ..Default::default()
        }];
        assert_eq!(select_render_kind(&request, &data_koi()), RenderKind::Topo);
        assert_eq!(select_render_kind(&request, &with_names), RenderKind::TopoPro);
    }

    #[test]
    fn renders_png_from_result_data() {
        let mut request = TaskRequest::default();
        request.task.name = "连通性测试".to_string();
        request.task.site = "example.com".to_string();
        let result = TaskResult {
            data: data_koi(),
            error: None,
            timeUsed: 3.5,
            startTime: 0.0,
            endTime: 3.5,
        };
        let config = KoiConfig::default();
        let lang = pack();
        let image = render_result_image(&request, &result, &config, &lang, &resources_dir(), "2.0.2-test").unwrap();
        assert!(image.bytes.starts_with(b"\x89PNG"), "应为 PNG 字节");
        assert!(image.size.0 > 100 && image.size.1 > 100, "尺寸: {:?}", image.size);
        assert!(!image.force_document);
    }

    #[test]
    fn empty_result_is_rejected() {
        let request = TaskRequest::default();
        let result = TaskResult::default();
        let err =
            render_result_image(&request, &result, &KoiConfig::default(), &pack(), &resources_dir(), "x").unwrap_err();
        assert!(err.contains("无效的测试结果数据"), "err={err}");
    }

    #[test]
    fn text_fallback_renders_columns() {
        let result = TaskResult {
            data: data_koi(),
            error: None,
            timeUsed: 3.5,
            startTime: 0.0,
            endTime: 3.5,
        };
        let text = render_result_text(&pack(), &result);
        assert!(text.starts_with("✅任务完成，耗时 3s"), "{text}");
        assert!(text.contains("1. 香港01"), "{text}");
        assert!(text.contains("HTTP(S)延迟: 12.3ms"), "{text}");
        assert!(text.contains("2. 日本02"), "{text}");
    }

    #[test]
    fn text_fallback_surfaces_backend_error() {
        let mut result = TaskResult::default();
        result.data.insert("error".to_string(), json!("后端连接失败"));
        assert_eq!(render_result_text(&pack(), &result), "❌发生错误: 后端连接失败");

        result.data.insert("error".to_string(), json!("❌后端连接失败"));
        assert_eq!(render_result_text(&pack(), &result), "❌后端连接失败");
    }

    #[test]
    fn text_fallback_reports_missing_primary_key() {
        let mut result = TaskResult::default();
        result.data.insert("thread".to_string(), json!([4]));
        assert_eq!(render_result_text(&pack(), &result), invalid_result_text(&pack()));
    }

    #[test]
    fn render_failure_text_keeps_reason_and_result() {
        let result = TaskResult {
            data: data_koi(),
            timeUsed: 2.0,
            ..TaskResult::default()
        };
        let text = render_result_fallback_text(&pack(), "allinfo 缺少主键列 节点名称", &result);
        assert!(
            text.starts_with("⚠️结果图生成失败，已改为文本结果。\n原因：allinfo 缺少主键列 节点名称"),
            "{text}"
        );
        assert!(text.contains("1. 香港01"), "{text}");
    }

    #[test]
    fn required_columns_follow_render_kind() {
        let lang = pack();
        let request = TaskRequest::default();
        let valid = TaskResult {
            data: data_koi(),
            ..TaskResult::default()
        };
        assert!(has_required_result_columns(&request, &lang, &valid));

        let mut missing = TaskResult::default();
        missing.data.insert("thread".to_string(), json!([4]));
        assert!(!has_required_result_columns(&request, &lang, &missing));

        let mut empty = TaskResult::default();
        empty.data.insert("节点名称".to_string(), json!([]));
        assert!(!has_required_result_columns(&request, &lang, &empty));
    }

    #[test]
    fn text_fallback_uses_english_pack() {
        let lang = LanguagePack::from_yaml_str(include_str!("../../../resources/localization/en-us.yml")).unwrap();
        let keys = ResultKeys::from_pack(&lang);
        let mut data = Map::new();
        data.insert(keys.node_name.clone(), json!(["HK-01"]));
        data.insert(keys.http_s_delay.clone(), json!(["12ms"]));
        let result = TaskResult {
            data,
            timeUsed: 3.0,
            ..TaskResult::default()
        };
        let text = render_result_text(&lang, &result);
        assert!(text.starts_with("✅Task completed in 3s"), "{text}");
        assert!(text.contains("1. HK-01"), "{text}");
    }
}

#[cfg(test)]
mod sort_tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    fn lang() -> LanguagePack {
        LanguagePack::from_yaml_str(include_str!("../../../resources/localization/zh-CN.yml")).unwrap()
    }

    /// 未指定排序时页脚应是「订阅原序」（原版 `SORT_STR_MAP.get(None, ORIGIN)`）。
    #[test]
    fn sort_defaults_to_origin_label() {
        let request = TaskRequest::default();
        let cfg = build_draw_config(
            &request,
            &TaskResult::default(),
            &KoiConfig::default(),
            &lang(),
            std::path::Path::new("resources"),
            "2.0.2",
        );
        assert_eq!(cfg.sort, "订阅原序");
    }

    /// 指定 `?sort=as` 时映射到「平均速度升序」。
    #[test]
    fn sort_alias_is_mapped() {
        let mut request = TaskRequest::default();
        request.runtime.sort = Some("as".to_string());
        let cfg = build_draw_config(
            &request,
            &TaskResult::default(),
            &KoiConfig::default(),
            &lang(),
            std::path::Path::new("resources"),
            "2.0.2",
        );
        assert_eq!(cfg.sort, "平均速度升序");
    }

    /// GAP-012：runtime 的 include/exclude 落到绘图配置；后端版本取自 `result.data["version"]`。
    #[test]
    fn filter_and_slave_version_are_wired() {
        let mut request = TaskRequest::default();
        request.runtime.includeFilter = "HK".to_string();
        request.runtime.excludeFilter = "JP".to_string();
        let mut result = TaskResult::default();
        result
            .data
            .insert("version".to_string(), Value::String("4.7.4".to_string()));

        let cfg = build_draw_config(
            &request,
            &result,
            &KoiConfig::default(),
            &lang(),
            std::path::Path::new("resources"),
            "2.0.2",
        );
        assert_eq!(cfg.filter.include, "HK");
        assert_eq!(cfg.filter.exclude, "JP");
        assert_eq!(cfg.slave_version, "4.7.4");
    }

    /// 页脚 `线程=↓N` 取自执行时回填的 `TaskRequest.configs.DownloadThreading`。
    #[test]
    fn thread_num_follows_request_configs() {
        let request = TaskRequest {
            configs: Some(koipy_core::miaospeed::SlaveRequestConfigs {
                DownloadThreading: 8,
                UploadThreading: 3,
                ..Default::default()
            }),
            ..TaskRequest::default()
        };
        let cfg = build_draw_config(
            &request,
            &TaskResult::default(),
            &KoiConfig::default(),
            &lang(),
            std::path::Path::new("resources"),
            "2.0.2",
        );
        assert_eq!(cfg.thread_num, "↓8");
    }

    /// `effective_output`：`?output=video` 在不含速度项时降级为 image。
    #[test]
    fn effective_output_downgrades_video_without_speed() {
        let mut request = TaskRequest::default();
        request.runtime.output = Some(OUTPUT_VIDEO.to_string());
        assert_eq!(effective_output(&request), OUTPUT_IMAGE, "不含速度项应降级");
        request.items = vec![koipy_core::types::items::ItemType {
            name: "SPEED_AVERAGE".to_string(),
            ..Default::default()
        }];
        assert_eq!(effective_output(&request), OUTPUT_VIDEO, "含速度项应保留 video");
        // 未指定 output → 默认 image
        request.runtime.output = None;
        assert_eq!(effective_output(&request), OUTPUT_IMAGE);
    }

    /// `guest_compact_text`：节点列 + 前 4 个指标列 + 溢出省略行，格式对齐原版。
    #[test]
    fn guest_compact_text_lists_nodes_and_metrics() {
        let lang = lang();
        let keys = ResultKeys::from_pack(&lang);
        let mut data = Map::new();
        data.insert(
            keys.node_name.clone(),
            json!([
                "HK-01", "JP-02", "US-03", "SG-04", "DE-05", "FR-06", "UK-07", "IT-08", "ES-09", "NL-10", "KR-11",
                "TW-12", "CA-13", "AU-14"
            ]),
        );
        data.insert(
            "延迟RTT".to_string(),
            json!([
                "123ms", "45ms", "999ms", "1ms", "2ms", "3ms", "4ms", "5ms", "6ms", "7ms", "8ms", "9ms", "10ms", "11ms"
            ]),
        );
        data.insert("非列表".to_string(), json!("不是列表"));

        let mut request = TaskRequest::default();
        request.task.name = "测速".to_string();
        request.task.site = "example.com".to_string();
        let result = TaskResult {
            data,
            error: None,
            timeUsed: 12.34,
            startTime: 0.0,
            endTime: 12.34,
        };

        let text = guest_compact_text(&lang, &request, &result);
        let lines: Vec<&str> = text.split('\n').collect();
        // 头四行：任务名/站点/节点数/耗时（超过 12 节点追加省略行）。
        // 注意：语言包里 `task-name` 的文案自带前导换行（原版同样如此），
        // 所以站点行前会多出一个空行。
        assert_eq!(lines[0], "测速: 成功");
        assert_eq!(lines[1], "");
        assert_eq!(lines[2], "🎉任务名称: example.com");
        assert_eq!(lines[3], "14个节点");
        assert!(lines[4].starts_with("⏱️测试耗时="), "{}", lines[4]);
        assert!(lines[4].ends_with("12.3s"), "{}", lines[4]);
        // 第 6 行 = 节点 1（指标列只有「延迟RTT」，"非列表" 不是列表被排除）。
        assert_eq!(lines[5], "1. HK-01 | 延迟RTT: 123ms");
        assert_eq!(lines[6], "2. JP-02 | 延迟RTT: 45ms");
        // 节点只列前 12 个，随后是省略行。
        assert_eq!(lines[16], "12. TW-12 | 延迟RTT: 9ms");
        assert_eq!(lines[17], "... +2个节点");
    }

    /// `guest_compact_text`：指标值超 48 字符截成 45 + `...`；空任务名用 lang.test 兜底。
    #[test]
    fn guest_compact_text_truncates_long_values() {
        let lang = lang();
        let keys = ResultKeys::from_pack(&lang);
        let long_value = "x".repeat(60);
        let mut data = Map::new();
        data.insert(keys.node_name.clone(), json!(["A"]));
        data.insert("字段".to_string(), json!([long_value]));

        let request = TaskRequest::default();
        let result = TaskResult {
            data,
            error: None,
            timeUsed: 0.5,
            startTime: 0.0,
            endTime: 0.5,
        };

        let text = guest_compact_text(&lang, &request, &result);
        let lines: Vec<&str> = text.split('\n').collect();
        // 空任务名 → lang.test（连通性测试）。
        assert!(lines[0].starts_with("连通性测试: "), "{}", lines[0]);
        assert_eq!(lines[5], format!("1. A | 字段: {}...", "x".repeat(45)));
    }

    /// `image_delivery_caption` / `result_trace_caption`：对齐原版拼接规则。
    #[test]
    fn guest_caption_and_trace() {
        let lang = lang();
        assert_eq!(image_delivery_caption(&lang, 5, 0, None), "⏱️测试耗时= 5s");
        // `time-used2` 的文案自带前导换行（原版 `lang.time_used2` 同样如此）。
        assert_eq!(
            image_delivery_caption(&lang, 5, 9, None),
            "⏱️测试耗时= 5s\n⏱️总体耗时= 9s"
        );
        assert_eq!(
            image_delivery_caption(&lang, 5, 9, Some("#uid_42")),
            "⏱️测试耗时= 5s\n⏱️总体耗时= 9s\n#uid_42"
        );

        let mut request = TaskRequest::default();
        request.task.creator = Some(42);
        request.task.createTime = 1699999999.7;
        let mut config = KoiConfig::default();
        assert_eq!(result_trace_caption(&config, &request), None, "trace 默认关");
        config.image.watermark.trace = true;
        assert_eq!(
            result_trace_caption(&config, &request).as_deref(),
            Some("#uid_42 #timestamp_1699999999")
        );
    }

    /// `result_delivery_caption`：图片/视频带总耗时，JSON 不带。
    #[test]
    fn result_caption_matches_delivery_policy() {
        let lang = lang();
        let mut request = TaskRequest::default();
        request.task.site = "*.example.com".to_string();
        request.task.creator = Some(42);
        let mut config = KoiConfig::default();
        let result = TaskResult {
            timeUsed: 5.9,
            ..TaskResult::default()
        };

        assert_eq!(
            result_delivery_caption(&lang, &config, &request, &result, false),
            "⏱️测试耗时= 5s"
        );

        request.task.createTime = 1.0;
        let caption = result_delivery_caption(&lang, &config, &request, &result, true);
        assert!(caption.starts_with("⏱️测试耗时= 5s\n⏱️总体耗时= "), "{caption}");

        config.image.watermark.trace = true;
        let caption = result_delivery_caption(&lang, &config, &request, &result, false);
        assert_eq!(caption, "⏱️测试耗时= 5s\n#uid_42 #timestamp_1");
    }

    /// `result_media_filename`：`{YYYY-MM-DDTHH-MM-SS.mmm}-{site}.png`。
    #[test]
    fn media_filename_matches_export_time_format() {
        let mut request = TaskRequest::default();
        request.task.site = "*.example.com".to_string();
        let name = result_media_filename(&request, "png");
        let (stem, ext) = name.rsplit_once('.').expect("扩展名");
        assert_eq!(ext, "png");
        let time = stem.strip_suffix("-example.com").expect("站点后缀");
        assert_eq!(time.len(), 23, "{time}");
        for index in [4, 7, 13, 16] {
            assert_eq!(&time[index..=index], "-", "{time}");
        }
        assert_eq!(&time[10..=10], "T", "{time}");
        assert_eq!(&time[19..=19], ".", "{time}");
    }
}
