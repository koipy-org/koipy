//! 对应 Python `utils/types/task.py` 的任务层类型（`Task` / `SlaveRequest` /
//! `TaskResult` / `SlaveRuntimeOption`）。
//!
//! 这些类型在 Python 里位于 utils，但依赖 Telegram 任务语义与 items 目录，
//! MS 切片按交接约定放在 bot 侧；`utils/src/types/items.rs` 只承载测试项目录。

// 字段名与 Python 原版保持一致（wire 语义），禁用 snake_case 命名检查。
#![allow(non_snake_case)]

use serde_json::{Map, Value};

use koipy_core::config::ParsedSlave;
use koipy_core::config::model::{MiaoSpeedSlave, RuntimeCfg};
use koipy_core::types::items::{self, ItemType};

// ---------------------------------------------------------------------------
// Task
// ---------------------------------------------------------------------------

/// 对应 `Task`。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Task {
    pub taskID: String,
    pub url: String,
    pub site: String,
    pub name: String,
    pub creator: Option<i64>,
    pub messageID: Option<i64>,
    pub chatID: Option<i64>,
    pub botMsgID: Option<i64>,
    pub botMsgChatID: Option<i64>,
    pub createTime: f64,
    pub addons: Map<String, Value>,
}

impl Task {
    /// 对应 `Task.ready`。
    pub fn ready(&self) -> bool {
        !self.taskID.is_empty() && !self.url.is_empty() && !self.site.is_empty() && self.creator.is_some()
    }
}

// ---------------------------------------------------------------------------
// SlaveRuntimeOption
// ---------------------------------------------------------------------------

/// 对应 `SlaveRuntimeOption`（任务级 runtime 覆盖，全字段版本）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SlaveRuntimeOption {
    pub pingURL: Option<String>,
    pub speedFiles: Vec<String>,
    pub speedThreads: Option<i64>,
    pub speedNodes: Option<i64>,
    pub stunURL: Option<String>,
    pub ipstack: Option<bool>,
    pub duration: Option<i64>,
    pub entrance: Option<bool>,
    pub includeFilter: String,
    pub excludeFilter: String,
    pub sort: Option<String>,
    pub output: Option<String>,
    pub realtime: bool,
    pub disableSubCvt: bool,
    pub protectContent: Option<bool>,
    pub enableDNSInject: Option<bool>,
}

impl SlaveRuntimeOption {
    /// 对应 `from_runtime`：只拷贝非空字段。
    pub fn from_runtime(&mut self, runtime: &RuntimeCfg) -> &mut Self {
        if let Some(v) = &runtime.pingURL
            && !v.is_empty()
        {
            self.pingURL = Some(v.clone());
        }
        if let Some(files) = &runtime.speedFiles
            && !files.is_empty()
        {
            self.speedFiles = files.clone();
        }
        if let Some(v) = &runtime.sort
            && !v.is_empty()
        {
            self.sort = Some(v.clone());
        }
        if let Some(v) = runtime.speedThreads
            && v != 0
        {
            self.speedThreads = Some(v);
        }
        if let Some(v) = runtime.speedNodes
            && v != 0
        {
            self.speedNodes = Some(v);
        }
        if let Some(v) = &runtime.includeFilter
            && !v.is_empty()
        {
            self.includeFilter = v.clone();
        }
        if let Some(v) = &runtime.excludeFilter
            && !v.is_empty()
        {
            self.excludeFilter = v.clone();
        }
        if let Some(v) = runtime.ipstack
            && v
        {
            self.ipstack = Some(v);
        }
        if let Some(v) = runtime.entrance
            && v
        {
            self.entrance = Some(v);
        }
        if let Some(v) = runtime.realtime
            && v
        {
            self.realtime = v;
        }
        if let Some(v) = runtime.duration
            && v != 0
        {
            self.duration = Some(v);
        }
        if let Some(v) = &runtime.output
            && !v.is_empty()
        {
            self.output = Some(v.clone());
        }
        if let Some(v) = runtime.disableSubCvt
            && v
        {
            self.disableSubCvt = v;
        }
        if let Some(v) = runtime.protectContent
            && v
        {
            self.protectContent = Some(v);
        }
        if runtime.enableDNSInject.is_some() {
            self.enableDNSInject = runtime.enableDNSInject;
        }
        self
    }

    /// 从配置 YAML 的局部覆盖对象还原（对应 `DictCFG.from_obj` 兼容规则）。
    pub fn from_obj(obj: &Map<String, Value>) -> Self {
        let mut o = Self::default();
        for (key, value) in obj {
            match key.as_str() {
                "pingURL" => o.pingURL = value.as_str().map(str::to_string),
                "speedFiles" => {
                    if let Some(list) = value.as_array() {
                        o.speedFiles = list.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
                    }
                }
                "speedThreads" => o.speedThreads = value.as_i64(),
                "speedNodes" => o.speedNodes = value.as_i64(),
                "stunURL" => o.stunURL = value.as_str().map(str::to_string),
                "ipstack" => o.ipstack = value.as_bool(),
                "duration" => o.duration = value.as_i64(),
                "entrance" => o.entrance = value.as_bool(),
                "includeFilter" => {
                    if let Some(v) = value.as_str() {
                        o.includeFilter = v.to_string();
                    }
                }
                "excludeFilter" => {
                    if let Some(v) = value.as_str() {
                        o.excludeFilter = v.to_string();
                    }
                }
                "sort" => o.sort = value.as_str().map(str::to_string),
                "output" => o.output = value.as_str().map(str::to_string),
                "realtime" => {
                    if let Some(v) = value.as_bool() {
                        o.realtime = v;
                    }
                }
                "disableSubCvt" => {
                    if let Some(v) = value.as_bool() {
                        o.disableSubCvt = v;
                    }
                }
                "protectContent" => o.protectContent = value.as_bool(),
                "enableDNSInject" => o.enableDNSInject = value.as_bool(),
                _ => {}
            }
        }
        o
    }
}

// ---------------------------------------------------------------------------
// TaskRequest（task 层的 SlaveRequest）
// ---------------------------------------------------------------------------

/// 对应 task 层的 `SlaveRequest`（与协议层的 `koipy_core::miaospeed::SlaveRequest`
/// 区分，这里叫 [`TaskRequest`]）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskRequest {
    pub slave: Option<MiaoSpeedSlave>,
    pub slaves: Vec<MiaoSpeedSlave>,
    pub command: Option<String>,
    pub items: Vec<ItemType>,
    pub task: Task,
    pub runtime: SlaveRuntimeOption,
    /// 订阅清洗后的节点字典（原版 `proxies: List[dict]`）。
    pub proxies: Vec<Value>,
    /// 对应 `extra`：按协议划分的附加参数。
    pub extra: Map<String, Value>,
    pub dns_conf: Value,
    pub hosts_conf: Value,
    pub ready: bool,
    pub error: Option<String>,
    /// 执行时由服务层回填的「实际发给后端的 wire 配置」（原版 `publish(request, result, source_config)`
    /// 里的 `source_config`）。渲染层（`publishing.rs::build_draw_config`）从它取
    /// `DownloadThreading` / `UploadThreading` 填报告页脚的 `线程=↓N`。
    pub configs: Option<koipy_core::miaospeed::SlaveRequestConfigs>,
}

pub const OUTPUT_CSV: &str = "csv";
pub const OUTPUT_JSON: &str = "json";
pub const OUTPUT_HTML: &str = "html";
pub const OUTPUT_IMAGE: &str = "image";
pub const OUTPUT_TEXT: &str = "text";
pub const OUTPUT_VIDEO: &str = "video";

impl TaskRequest {
    pub fn contain_speed(&self) -> bool {
        self.items.iter().any(|i| items::is_speed_item(&i.name))
    }

    pub fn contain_uspeed(&self) -> bool {
        self.items.iter().any(|i| items::is_uspeed_item(&i.name))
    }

    /// 对应 `contain_geo`：item 名或脚本名命中 GEO_ITEMS 都算。
    pub fn contain_geo(&self) -> bool {
        self.items
            .iter()
            .any(|i| items::is_geo_item(&i.name) || i.script.as_ref().is_some_and(|s| items::is_geo_item(&s.name)))
    }

    pub fn contain_script(&self) -> bool {
        self.items.iter().any(|i| i.name == "TEST_SCRIPT")
    }

    /// 对应 `contain_ping`。
    pub fn contain_ping(&self) -> bool {
        self.items
            .iter()
            .any(|i| items::is_ping_item(&i.name) || i.script.as_ref().is_some_and(|s| items::is_ping_item(&s.name)))
    }

    /// 对应 `ready`。
    pub fn is_ready(&self) -> bool {
        self.slave.as_ref().is_some_and(|s| s.ready()) && !self.items.is_empty() && self.task.ready()
    }

    /// 对应 `merge_items`：把测试项名字清单合并进 items 并按 rank 排序。
    pub fn merge_items(&mut self, items_list: &[String], config: &koipy_core::config::KoiConfig) {
        for item_str in items_list {
            if let Some(item) = items::script_item_from_scripts(item_str, config.scripts()) {
                self.items.push(item);
            } else if let Some(item) = items::merge_item_by_name(item_str) {
                self.items.push(item);
            }
        }
        items::sort_items_by_rank(&mut self.items);
    }

    /// 对应 `set_slave`：按 id（可选 comment 匹配）从后端清单挑出目标。
    pub fn set_slave(&mut self, slave_ids: &[&str], slaves_list: &[MiaoSpeedSlave], slave_comment: Option<&str>) {
        self.slaves.clear();
        for sid in slave_ids {
            for s in slaves_list {
                if s.id.as_deref() != Some(*sid) {
                    continue;
                }
                if let Some(comment) = slave_comment
                    && comment != s.comment
                {
                    continue;
                }
                self.slaves.push(s.clone());
                break;
            }
        }
        self.slave = self.slaves.first().cloned();
    }

    /// 对应 `copy`：快照副本，重置构建时间。
    pub fn copy(&self) -> Self {
        let mut sr = self.clone();
        sr.task.createTime = now_secs();
        sr
    }

    /// 对应 `clone`：独立执行副本，换新任务 ID。
    pub fn clone_new_task(&self) -> Self {
        let mut sr = self.copy();
        sr.task.taskID = new_task_id();
        sr
    }
}

/// `uuid4().hex` 的本地实现（随机 32 个十六进制字符）。
pub fn new_task_id() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------------
// TaskResult
// ---------------------------------------------------------------------------

/// 对应 `TaskResult`。`data` 的键顺序 = Python dict 插入序
/// （serde_json 开启 preserve_order）。
#[derive(Debug, Clone, Default)]
pub struct TaskResult {
    pub data: Map<String, Value>,
    pub error: Option<String>,
    pub timeUsed: f64,
    pub startTime: f64,
    pub endTime: f64,
}

impl TaskResult {
    /// 原版 `__bool__`：`bool(self.data)`。
    pub fn has_data(&self) -> bool {
        !self.data.is_empty()
    }

    pub fn error_result(message: impl Into<String>) -> Self {
        let mut data = Map::new();
        data.insert("error".to_string(), Value::String(message.into()));
        Self {
            data,
            ..Self::default()
        }
    }
}

// ---------------------------------------------------------------------------
// 配置侧辅助
// ---------------------------------------------------------------------------

/// 从 `ParsedSlave` 拿出 miaospeed 后端（对应 `isinstance(slave, MiaoSpeedSlave)`）。
pub fn miaospeed_slave(slave: &ParsedSlave) -> Option<&MiaoSpeedSlave> {
    match slave {
        ParsedSlave::MiaoSpeed(s) => Some(s),
        _ => None,
    }
}
