//! Defines task requests, runtime options, and results.

#![allow(non_snake_case)]

use serde_json::{Map, Value};

use koipy_core::config::ParsedSlave;
use koipy_core::config::model::{MiaoSpeedSlave, RuntimeCfg};
use koipy_core::types::items::{self, ItemType};

// ---------------------------------------------------------------------------
// Task
// ---------------------------------------------------------------------------

/// Describes the work requested by a task creator.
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
    /// Checks that the task has an ID, subscription URL, site, and creator.
    pub fn ready(&self) -> bool {
        !self.taskID.is_empty() && !self.url.is_empty() && !self.site.is_empty() && self.creator.is_some()
    }
}

// ---------------------------------------------------------------------------
// SlaveRuntimeOption
// ---------------------------------------------------------------------------

/// Runtime options for a backend task.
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
    /// Converts task runtime settings into backend options.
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
        if let Some(v) = runtime.ipstack {
            self.ipstack = Some(v);
        }
        if let Some(v) = runtime.entrance {
            self.entrance = Some(v);
        }
        if let Some(v) = runtime.realtime {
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
        if let Some(v) = runtime.disableSubCvt {
            self.disableSubCvt = v;
        }
        if let Some(v) = runtime.protectContent {
            self.protectContent = Some(v);
        }
        if runtime.enableDNSInject.is_some() {
            self.enableDNSInject = runtime.enableDNSInject;
        }
        self
    }

    /// Reads runtime settings from an object.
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

/// Shares one immutable configuration across the lifetime of a task.
#[derive(Clone)]
pub struct TaskConfig(pub std::sync::Arc<koipy_core::config::KoiConfig>);

impl std::fmt::Debug for TaskConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TaskConfig")
    }
}

impl PartialEq for TaskConfig {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Inputs for a task submitted to a backend.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskRequest {
    pub snapshot: Option<TaskConfig>,
    pub slave: Option<MiaoSpeedSlave>,
    pub slaves: Vec<MiaoSpeedSlave>,
    pub command: Option<String>,
    pub items: Vec<ItemType>,
    pub task: Task,
    pub runtime: SlaveRuntimeOption,
    /// Proxy nodes selected for the task.
    pub proxies: Vec<Value>,
    /// Additional task parameters.
    pub extra: Map<String, Value>,
    pub dns_conf: Value,
    pub hosts_conf: Value,
    pub ready: bool,
    pub error: Option<String>,
    /// Configuration entries used by this request.
    pub configs: Option<koipy_core::miaospeed::SlaveRequestConfigs>,
}

pub const OUTPUT_CSV: &str = "csv";
pub const OUTPUT_JSON: &str = "json";
pub const OUTPUT_HTML: &str = "html";
pub const OUTPUT_IMAGE: &str = "image";
pub const OUTPUT_TEXT: &str = "text";
pub const OUTPUT_VIDEO: &str = "video";

impl TaskRequest {
    pub fn config(&self, state: &crate::state::AppState) -> std::sync::Arc<koipy_core::config::KoiConfig> {
        self.snapshot
            .as_ref()
            .map(|cfg| cfg.0.clone())
            .unwrap_or_else(|| state.config())
    }

    pub fn contain_speed(&self) -> bool {
        self.items.iter().any(|i| items::is_speed_item(&i.name))
    }

    pub fn contain_uspeed(&self) -> bool {
        self.items.iter().any(|i| items::is_uspeed_item(&i.name))
    }

    /// Checks whether the task includes a topology test.
    pub fn contain_geo(&self) -> bool {
        self.items
            .iter()
            .any(|i| items::is_geo_item(&i.name) || i.script.as_ref().is_some_and(|s| items::is_geo_item(&s.name)))
    }

    pub fn contain_script(&self) -> bool {
        self.items.iter().any(|i| i.name == "TEST_SCRIPT")
    }

    /// Checks whether the task includes a ping test.
    pub fn contain_ping(&self) -> bool {
        self.items
            .iter()
            .any(|i| items::is_ping_item(&i.name) || i.script.as_ref().is_some_and(|s| items::is_ping_item(&s.name)))
    }

    /// Requires a configured backend, selected test items, and a complete task.
    pub fn is_ready(&self) -> bool {
        self.slave.as_ref().is_some_and(|s| s.ready()) && !self.items.is_empty() && self.task.ready()
    }

    /// Adds matching scripts before falling back to built-in tests.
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

    /// Selects backends by ID and optional comment and uses the first as primary.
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

    /// Copies the request with a fresh creation time.
    pub fn copy(&self) -> Self {
        let mut sr = self.clone();
        sr.task.createTime = now_secs();
        sr
    }

    /// Creates a copy with a fresh timestamp and task ID.
    pub fn clone_new_task(&self) -> Self {
        let mut sr = self.copy();
        sr.task.taskID = new_task_id();
        sr
    }
}

/// Generates a random task ID as 32 hexadecimal digits.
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

/// Result data and timing for a completed task.
#[derive(Debug, Clone, Default)]
pub struct TaskResult {
    pub data: Map<String, Value>,
    pub error: Option<String>,
    pub timeUsed: f64,
    pub startTime: f64,
    pub endTime: f64,
}

impl TaskResult {
    /// Checks whether the task produced result data.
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

/// Returns the Miaospeed settings if the backend uses that protocol.
pub fn miaospeed_slave(slave: &ParsedSlave) -> Option<&MiaoSpeedSlave> {
    match slave {
        ParsedSlave::MiaoSpeed(s) => Some(s),
        _ => None,
    }
}
