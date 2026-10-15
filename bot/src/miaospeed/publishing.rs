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
    let bytes = std::fs::read(&path).map_err(|e| format!("读取字体 {} 失败: {e}", path.display()))?;
    KoiFont::from_bytes(bytes, size).map_err(|e| format!("字体加载失败: {e}"))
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
            return finish(canvas, size);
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
    finish(canvas, size)
}

fn table_of(data: &Map<String, Value>, key: &str) -> InfoTable {
    match data.get(key).and_then(Value::as_object) {
        Some(map) => info_table_from_data(map),
        None => InfoTable::new(),
    }
}

fn finish(canvas: koipy_core::export::Canvas, size: (u32, u32)) -> Result<RenderedImage, String> {
    let bytes = canvas.to_png().map_err(|e| format!("PNG 编码失败: {e}"))?;
    Ok(RenderedImage {
        bytes,
        size,
        force_document: false,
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
    format!("{now}-{}-{}.json", request.task.site, request.task.name)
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

/// 结果 → 文本（图片渲染不可用时的退化输出，对应原版 text 输出形态）。
#[must_use]
pub fn render_result_text(lang: &LanguagePack, result: &TaskResult) -> String {
    if let Some(error) = result.data.get("error").and_then(Value::as_str) {
        return format!("❌{error}");
    }
    let keys = ResultKeys::from_pack(lang);
    let mut lines = vec![format!(
        "✅任务完成，耗时 {}",
        koipy_core::export::config::format_duration(result.timeUsed as i64)
    )];
    for (name, info) in &result.data {
        let Some(info) = info.as_object() else {
            continue;
        };
        let get = |key: &str| info.get(key).and_then(Value::as_str).unwrap_or("-");
        lines.push(format!(
            "▸ {name} | 延迟 {} | 速度 {} | 丢包 {}",
            get(&keys.http_s_delay),
            get(&keys.avg_speed),
            get(&keys.packet_loss)
        ));
    }
    lines.join(
        "
",
    )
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
}

#[cfg(test)]
mod sort_tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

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
}
