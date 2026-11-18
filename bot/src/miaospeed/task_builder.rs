//! 任务请求构建器（对应 Python `bot/impl/task.py` 的 `TaskRuleResolver` /
//! `TaskRequestBuilder` / `get_builtin_task_profile` / `TaskRuleResolution` /
//! `TaskRequestBuildResult`）。
//!
//! 这是 `/test` 系指令把「一条聊天消息」翻译成 [`TaskRequest`] 的纯逻辑层：
//! 规则解析（命令级 + 位置参数级）、runtime 覆盖、订阅来源解析、测项与后端选择。
//! 全部为纯计算（除 [`TaskRequestBuilder::fetch_sub`]），可离线单测。
//!
//! 说明：原版 `utils/types/rule.py` 的 `Rule` 在本仓 Python 侧**无人 import**
//! （死代码），故不移植；这里用的 `Rule` 是 `utils/types/config.py` 的配置级 Rule。

use std::collections::HashSet;

use serde_json::{Map, Value};

use koipy_core::config::KoiConfig;
use koipy_core::config::model::{Command, MiaoSpeedSlave, Rule, RuntimeCfg, SORT_ORIGIN};
use koipy_core::localization::LanguagePack;
use koipy_core::types::items::BuiltinItemPresetCatalog;

use crate::miaospeed::task_types::{TaskRequest, miaospeed_slave, now_secs};

// ---------------------------------------------------------------------------
// Task profile
// ---------------------------------------------------------------------------

/// 对应 `BUILTIN_TASK_PROFILES` 的一项（非交互式默认值）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskProfile {
    pub items: Vec<String>,
    pub sort: Option<String>,
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

/// 对应 `get_builtin_task_profile`：返回内置命令的非交互默认值副本。
///
/// `test` 与未知命令都返回空 profile（原版 `BUILTIN_TASK_PROFILES.get(cmd, {})`）。
pub fn get_builtin_task_profile(command: &str) -> TaskProfile {
    match command {
        "analyze" | "topo" => TaskProfile {
            items: names(BuiltinItemPresetCatalog::command_names(command)),
            sort: Some(SORT_ORIGIN.to_string()),
        },
        "speed" | "uspeed" => TaskProfile {
            items: names(BuiltinItemPresetCatalog::command_names(command)),
            sort: None,
        },
        _ => TaskProfile::default(),
    }
}

// ---------------------------------------------------------------------------
// 规则解析
// ---------------------------------------------------------------------------

/// 对应 `TaskRuleResolution`。
#[derive(Debug, Clone, Default)]
pub struct TaskRuleResolution {
    pub command_cfg: Option<Command>,
    pub command_rule: Option<Rule>,
    pub positional_rule: Option<Rule>,
}

impl TaskRuleResolution {
    /// 对应 `rules` property：按 `(command_rule, positional_rule)` 顺序返回命中的规则。
    pub fn rules(&self) -> Vec<&Rule> {
        let mut out = Vec::new();
        if let Some(rule) = &self.command_rule {
            out.push(rule);
        }
        if let Some(rule) = &self.positional_rule {
            out.push(rule);
        }
        out
    }
}

/// 对应 `TaskRuleResolver`：按「普通消息」的优先级解析命令级与位置参数级规则。
pub struct TaskRuleResolver<'a> {
    config: &'a KoiConfig,
}

impl std::fmt::Debug for TaskRuleResolver<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskRuleResolver").finish_non_exhaustive()
    }
}

impl<'a> TaskRuleResolver<'a> {
    pub fn new(config: &'a KoiConfig) -> Self {
        Self { config }
    }

    /// 对应 `resolve(command, first_argument)`。
    pub fn resolve(&self, command: &str, first_argument: Option<&str>) -> TaskRuleResolution {
        let command_cfg = self.config.bot.commands.iter().find(|c| c.name == command).cloned();
        let command_rule = command_cfg.as_ref().and_then(|cfg| self.get_rule(cfg.rule.as_deref()));
        let positional_rule = self.get_rule(first_argument);
        TaskRuleResolution {
            command_cfg,
            command_rule,
            positional_rule,
        }
    }

    /// 对应 `_get_rule` / `RuleList.get`：按名线性查找；空名返回 `None`。
    fn get_rule(&self, name: Option<&str>) -> Option<Rule> {
        let name = name?;
        if name.is_empty() {
            return None;
        }
        self.config
            .rules
            .iter()
            .find(|r| r.name.as_deref() == Some(name))
            .cloned()
    }
}

// ---------------------------------------------------------------------------
// 构建错误
// ---------------------------------------------------------------------------

/// 构建失败原因。对应原版抛出的 `ValueError` / `PermissionError`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskBuildError {
    /// `ValueError`：文案直接来自语言包（如 `parse_url_err`）。
    Invalid(String),
    /// `PermissionError`（`rule3`）：非规则拥有者。
    Forbidden(String),
}

impl std::fmt::Display for TaskBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(msg) | Self::Forbidden(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for TaskBuildError {}

// ---------------------------------------------------------------------------
// 调用描述
// ---------------------------------------------------------------------------

/// 回复消息里的文档（作为订阅来源，原版 `document.file_id` / `file_unique_id`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskDocument {
    pub file_id: Option<String>,
    pub file_unique_id: Option<String>,
}

impl TaskDocument {
    /// 对应 `_document_id`。
    pub fn document_id(&self) -> Option<String> {
        self.file_id
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| self.file_unique_id.clone().filter(|s| !s.is_empty()))
    }
}

/// 对应 `TaskInvocation`：前端无关的任务调用描述。
#[derive(Debug, Clone, Default)]
pub struct TaskInvocation {
    pub actor_id: Option<i64>,
    pub command: String,
    pub arguments: Vec<String>,
    pub options: Value,
    pub text: String,
    /// 回复消息的文本（位置参数缺失时的 URL 兜底来源，对应 `reply_text`）。
    pub reply_text: Option<String>,
    /// 回复消息里的文档。
    pub document: Option<TaskDocument>,
}

// ---------------------------------------------------------------------------
// 构建结果
// ---------------------------------------------------------------------------

/// 对应 `TaskRequestBuildResult`。
#[derive(Debug, Clone)]
pub struct TaskRequestBuildResult {
    pub request: TaskRequest,
    pub resolution: TaskRuleResolution,
    pub selected_items: Vec<String>,
    pub slave_ids: Vec<String>,
}

impl TaskRequestBuildResult {
    /// 对应 `materialize`：把选中的测项与后端落到请求上。
    pub fn materialize(&mut self, config: &KoiConfig) {
        self.request.merge_items(&self.selected_items, config);
        let parsed = config.slaveConfig.parsed_slaves();
        let slaves: Vec<MiaoSpeedSlave> = parsed.iter().filter_map(miaospeed_slave).cloned().collect();
        let ids: Vec<&str> = self.slave_ids.iter().map(String::as_str).collect();
        self.request.set_slave(&ids, &slaves, None);
    }
}

// ---------------------------------------------------------------------------
// 构建器
// ---------------------------------------------------------------------------

/// 对应 `TaskRequestBuilder`。
pub struct TaskRequestBuilder<'a> {
    config: &'a KoiConfig,
    language: &'a LanguagePack,
}

impl std::fmt::Debug for TaskRequestBuilder<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskRequestBuilder").finish_non_exhaustive()
    }
}

impl<'a> TaskRequestBuilder<'a> {
    pub fn new(config: &'a KoiConfig, language: &'a LanguagePack) -> Self {
        Self { config, language }
    }

    fn lang(&self, key: &str, fallback: &str) -> String {
        self.language.get_or(key, fallback).to_string()
    }

    /// 对应 `build(..., enforce_rule_owner=True, materialize=True)`。
    pub fn build(
        &self,
        invocation: &TaskInvocation,
        request: Option<TaskRequest>,
    ) -> Result<TaskRequestBuildResult, TaskBuildError> {
        self.build_with(invocation, request, true, true)
    }

    /// 对应 `build`：完整参数版。
    pub fn build_with(
        &self,
        invocation: &TaskInvocation,
        request: Option<TaskRequest>,
        enforce_rule_owner: bool,
        materialize: bool,
    ) -> Result<TaskRequestBuildResult, TaskBuildError> {
        let mut arguments = invocation.arguments.clone();
        let options: Map<String, Value> = invocation.options.as_object().cloned().unwrap_or_default();

        // 回复文档时只有显式源或规则名占位，其余位置参数全留给过滤器。
        let keep_filters = invocation.document.is_some()
            && arguments
                .first()
                .is_some_and(|value| !self.is_rule_name(value) && !Self::is_explicit_source(value));
        let mut candidate = if keep_filters || arguments.is_empty() {
            String::new()
        } else {
            arguments.remove(0)
        };
        if candidate.is_empty() && invocation.document.is_none() {
            candidate = invocation.reply_text.clone().unwrap_or_default();
        }

        let resolved = TaskRuleResolver::new(self.config).resolve(
            &invocation.command,
            if candidate.is_empty() { None } else { Some(&candidate) },
        );

        if enforce_rule_owner && let Some(rule) = resolved.positional_rule.as_ref() {
            self.check_rule_owner(rule, invocation.actor_id)?;
        }

        let profile = get_builtin_task_profile(&invocation.command);
        let mut req = request.unwrap_or_default();
        self.initialize_request(&mut req, invocation, resolved.command_cfg.as_ref());

        let rules = resolved.rules();
        self.apply_runtime(&mut req, &rules, &profile, &mut arguments, &options);
        self.resolve_source(&mut req, &candidate, &resolved, invocation.document.as_ref())?;
        let (selected_items, slave_ids) = self.resolve_items_and_slaves(&rules, &profile, &options);
        drop(rules);

        let mut result = TaskRequestBuildResult {
            request: req,
            resolution: resolved,
            selected_items,
            slave_ids,
        };
        if materialize {
            result.materialize(self.config);
        }
        Ok(result)
    }

    /// 对应原版 `_is_explicit_source`：只把带 scheme 的参数视为订阅源。
    fn is_explicit_source(value: &str) -> bool {
        value.contains("://") || koipy_core::cleaner::parse_url(value, None).is_some()
    }

    /// 位置参数是否命中已配置规则。
    fn is_rule_name(&self, value: &str) -> bool {
        self.config.rules.iter().any(|rule| rule.name.as_deref() == Some(value))
    }

    /// 对应 `build_guest`。
    pub fn build_guest(&self, invocation: &TaskInvocation) -> Result<TaskRequest, TaskBuildError> {
        Ok(self.build(invocation, None)?.request)
    }

    /// 对应 `_initialize_request`。
    fn initialize_request(&self, req: &mut TaskRequest, invocation: &TaskInvocation, command_cfg: Option<&Command>) {
        req.command = Some(invocation.command.clone());
        req.task.creator = invocation.actor_id;
        req.task.createTime = now_secs();
        if let Some(cfg) = command_cfg
            && !cfg.title.is_empty()
        {
            req.task.name = cfg.title.clone();
        }
        let mut params = Vec::with_capacity(invocation.arguments.len() + 1);
        params.push(Value::String(invocation.command.clone()));
        params.extend(invocation.arguments.iter().cloned().map(Value::String));
        req.task.addons.insert("start_params".to_string(), Value::Array(params));
        req.task.addons.insert("is_invite".to_string(), Value::Bool(false));
    }

    /// 对应 `_apply_runtime`：profile 默认 → 规则 runtime → 命令选项 → 位置参数过滤器。
    fn apply_runtime(
        &self,
        req: &mut TaskRequest,
        rules: &[&Rule],
        profile: &TaskProfile,
        arguments: &mut Vec<String>,
        options: &Map<String, Value>,
    ) {
        if let Some(sort) = &profile.sort {
            req.runtime.sort = Some(sort.clone());
        }
        for rule in rules {
            if let Some(serde_yaml::Value::Mapping(map)) = &rule.runtime
                && let Ok(rt) = serde_yaml::from_value::<RuntimeCfg>(serde_yaml::Value::Mapping(map.clone()))
            {
                req.runtime.from_runtime(&rt);
            }
        }

        // 对应 `option_fields` 映射表（顺序不影响结果）。
        const OPTION_FIELDS: [&str; 8] = [
            "sort", "thread", "duration", "output", "realtime", "nocvt", "include", "exclude",
        ];
        for option_name in OPTION_FIELDS {
            if let Some(value) = options.get(option_name) {
                apply_option_field(&mut req.runtime, option_name, value);
            }
        }

        // 位置参数过滤器保持与普通聊天指令一致的优先级（覆盖选项值）。
        if !arguments.is_empty() {
            req.runtime.includeFilter = arguments.remove(0);
        }
        if !arguments.is_empty() {
            req.runtime.excludeFilter = arguments.remove(0);
        }
    }

    /// 对应 `parse_positional_source` + `_resolve_source`。
    fn resolve_source(
        &self,
        req: &mut TaskRequest,
        candidate: &str,
        resolution: &TaskRuleResolution,
        document: Option<&TaskDocument>,
    ) -> Result<(), TaskBuildError> {
        for rule in resolution.rules() {
            if let Some(url) = &rule.url
                && !url.is_empty()
            {
                req.task.url = url.clone();
                req.task.site = rule.name.clone().unwrap_or_default();
            }
        }

        let subcvt = if req.runtime.disableSubCvt {
            None
        } else {
            Some(&self.config.subconverter)
        };
        // 位置参数若已命中规则，则不再当作 URL 解析。
        let positional_source = if resolution.positional_rule.is_some() {
            None
        } else {
            koipy_core::cleaner::parse_url(candidate, subcvt)
        };

        if let Some(source) = positional_source {
            req.task.url = source;
            req.task.site = koipy_core::cleaner::parse_site(candidate);
        } else if let Some(doc) = document {
            let Some(document_id) = doc.document_id() else {
                return Err(TaskBuildError::Invalid(
                    self.lang("parse_url_err", "❌无法解析订阅链接"),
                ));
            };
            req.task.url = format!("tg://{document_id}");
            req.task.site = koipy_core::cleaner::parse_site(&document_id);
        }

        if req.task.url.is_empty() {
            return Err(TaskBuildError::Invalid(
                self.lang("parse_url_err", "❌无法解析订阅链接"),
            ));
        }
        Ok(())
    }

    /// 对应 `_resolve_items_and_slaves`。
    fn resolve_items_and_slaves(
        &self,
        rules: &[&Rule],
        profile: &TaskProfile,
        options: &Map<String, Value>,
    ) -> (Vec<String>, Vec<String>) {
        let mut selected_items: Vec<String> = Vec::new();
        for rule in rules {
            if !rule.script.is_empty() {
                selected_items = rule.script.clone();
            }
        }
        // 对应原版：`if profile.sort and profile_items: items` / `elif not selected: items`。
        if (profile.sort.is_some() && !profile.items.is_empty()) || selected_items.is_empty() {
            selected_items = profile.items.clone();
        }

        let parsed = self.config.slaveConfig.parsed_slaves();
        let configured_ids: HashSet<&str> = parsed.iter().filter_map(slave_id_of).collect();
        let mut slave_ids: Vec<String> = Vec::new();
        for rule in rules {
            let resolved: Vec<String> = rule
                .slaveid
                .iter()
                .filter(|sid| configured_ids.contains(sid.as_str()))
                .cloned()
                .collect();
            if !resolved.is_empty() {
                slave_ids = resolved;
            }
        }

        // 命令选项 `?slaves=` / `?slave=` 覆盖规则里的后端。
        let mut option_slave_ids: Vec<String> = options
            .get("slaves")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        if option_slave_ids.is_empty()
            && let Some(single) = options.get("slave").and_then(Value::as_str)
        {
            option_slave_ids = vec![single.to_string()];
        }
        if !option_slave_ids.is_empty() {
            slave_ids = option_slave_ids;
        }
        (selected_items, slave_ids)
    }

    /// 对应 `_check_rule_owner`。
    fn check_rule_owner(&self, rule: &Rule, actor_id: Option<i64>) -> Result<(), TaskBuildError> {
        let actor = actor_id.unwrap_or(-1);
        if !crate::filters::is_admin_actor(&self.config.admin, actor, None) && rule.owner != Some(actor) {
            return Err(TaskBuildError::Forbidden(self.lang("rule3", "❌您不是该规则的拥有者")));
        }
        Ok(())
    }
}

/// 从 `ParsedSlave` 取 id（对应 `slave.id`）。
fn slave_id_of(slave: &koipy_core::config::ParsedSlave) -> Option<&str> {
    match slave {
        koipy_core::config::ParsedSlave::MiaoSpeed(s) => s.id.as_deref(),
        koipy_core::config::ParsedSlave::AiohttpWs(s) => s.id.as_deref(),
    }
}

/// 把 `parse_command_option` 的一项写进 runtime（对应 `setattr(runtime, field, value)`）。
fn apply_option_field(rt: &mut crate::miaospeed::task_types::SlaveRuntimeOption, option_name: &str, value: &Value) {
    let as_int = |v: &Value| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    };
    match option_name {
        "sort" => {
            if let Some(s) = value.as_str() {
                rt.sort = Some(s.to_string());
            }
        }
        "thread" => {
            if let Some(n) = as_int(value) {
                rt.speedThreads = Some(n);
            }
        }
        "duration" => {
            if let Some(n) = as_int(value) {
                rt.duration = Some(n);
            }
        }
        "output" => {
            if let Some(s) = value.as_str() {
                rt.output = Some(s.to_string());
            }
        }
        "realtime" => {
            if let Some(b) = value.as_bool() {
                rt.realtime = b;
            }
        }
        "nocvt" => {
            if let Some(b) = value.as_bool() {
                rt.disableSubCvt = b;
            }
        }
        "include" => {
            if let Some(s) = value.as_str() {
                rt.includeFilter = s.to_string();
            }
        }
        "exclude" => {
            if let Some(s) = value.as_str() {
                rt.excludeFilter = s.to_string();
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::state::builtin_language;

    fn slave_yaml(id: &str, comment: &str) -> serde_yaml::Value {
        serde_yaml::from_str(&format!(
            "type: miaospeed\nid: {id}\naddress: 127.0.0.1:8765\ncomment: {comment}\n"
        ))
        .unwrap()
    }

    fn base_config() -> KoiConfig {
        let mut config = KoiConfig::default();
        config.slaveConfig.slaves = Some(vec![slave_yaml("local", "本地"), slave_yaml("bj", "北京")]);
        config
    }

    fn invocation(command: &str, arguments: &[&str]) -> TaskInvocation {
        TaskInvocation {
            actor_id: Some(1),
            command: command.to_string(),
            arguments: arguments.iter().map(|s| (*s).to_string()).collect(),
            options: Value::Null,
            text: String::new(),
            reply_text: None,
            document: None,
        }
    }

    /// 普通消息路径：`enforce_rule_owner=False`（与原版 `process()` 一致）。
    fn build(config: &KoiConfig, inv: &TaskInvocation) -> TaskRequestBuildResult {
        let lang = builtin_language();
        TaskRequestBuilder::new(config, &lang)
            .build_with(inv, None, false, true)
            .expect("应构建成功")
    }

    /// 对应 `BUILTIN_TASK_PROFILES`：test 为空，analyze/topo 带 sort，speed/uspeed 带测项。
    #[test]
    fn builtin_task_profiles_match_python() {
        assert_eq!(get_builtin_task_profile("test"), TaskProfile::default());
        assert_eq!(get_builtin_task_profile("nosuch"), TaskProfile::default());

        let analyze = get_builtin_task_profile("analyze");
        assert_eq!(analyze.items, vec!["GEOIP_INBOUND", "GEOIP_OUTBOUND"]);
        assert_eq!(analyze.sort.as_deref(), Some(SORT_ORIGIN));

        assert_eq!(get_builtin_task_profile("topo").sort.as_deref(), Some(SORT_ORIGIN));

        let speed = get_builtin_task_profile("speed");
        assert!(speed.items.contains(&"SPEED_AVERAGE".to_string()));
        assert!(speed.sort.is_none());

        let uspeed = get_builtin_task_profile("uspeed");
        assert!(uspeed.items.contains(&"USPEED_AVERAGE".to_string()));
    }

    /// 规则解析：命令级规则与位置参数级规则各按名命中，空名不命中。
    #[test]
    fn rule_resolver_hits_command_and_positional_rules() {
        let mut config = base_config();
        config.bot.commands = vec![Command {
            name: "test".to_string(),
            rule: Some("cmdrule".to_string()),
            ..Command::default()
        }];
        config.rules = vec![
            Rule {
                name: Some("cmdrule".to_string()),
                url: Some("https://cmd.example/sub".to_string()),
                ..Rule::default()
            },
            Rule {
                name: Some("posrule".to_string()),
                url: Some("https://pos.example/sub".to_string()),
                ..Rule::default()
            },
        ];

        let resolver = TaskRuleResolver::new(&config);
        let resolved = resolver.resolve("test", Some("posrule"));
        assert!(resolved.command_rule.is_some());
        assert!(resolved.positional_rule.is_some());
        assert_eq!(resolved.rules().len(), 2);

        // 空名 / 未知名都不命中
        assert!(resolver.resolve("test", Some("")).positional_rule.is_none());
        assert!(resolver.resolve("test", None).positional_rule.is_none());
        assert!(resolver.resolve("test", Some("nope")).positional_rule.is_none());
        // 没有对应 Command 时命令级规则为空
        assert!(resolver.resolve("other", Some("posrule")).command_rule.is_none());
    }

    /// 位置参数命中规则 → 订阅来源取规则 url/site，且不再当 URL 解析。
    #[test]
    fn positional_rule_supplies_source() {
        let mut config = base_config();
        config.rules = vec![Rule {
            name: Some("posrule".to_string()),
            url: Some("https://pos.example/sub".to_string()),
            ..Rule::default()
        }];
        let result = build(&config, &invocation("test", &["posrule"]));
        assert_eq!(result.request.task.url, "https://pos.example/sub");
        assert_eq!(result.request.task.site, "posrule");
        assert!(result.resolution.positional_rule.is_some());
    }

    /// 位置参数不是规则名 → 当作 URL 解析，site 由 parse_site 得出。
    #[test]
    fn positional_url_is_parsed() {
        let result = build(&base_config(), &invocation("test", &["https://a.b/sub?x=1"]));
        assert_eq!(result.request.task.url, "https://a.b/sub?x=1");
        // 对应原版 `parse_site`：取域名后缀并加 `*.` 前缀（如 network.tw → *.tw）。
        assert_eq!(result.request.task.site, "*.b");
    }

    /// 没有 URL 也没有文档 → `parse_url_err`（对应原版 `_resolve_source` 抛 ValueError）。
    #[test]
    fn missing_source_is_invalid() {
        let lang = builtin_language();
        let err = TaskRequestBuilder::new(&base_config(), &lang)
            .build(&invocation("test", &[]), None)
            .expect_err("无来源应失败");
        assert!(matches!(err, TaskBuildError::Invalid(_)));
    }

    /// 回复消息里的文档作为订阅来源 → `tg://<file_id>`。
    #[test]
    fn document_supplies_source() {
        let mut inv = invocation("test", &[]);
        inv.document = Some(TaskDocument {
            file_id: Some("FILE123".to_string()),
            file_unique_id: None,
        });
        let result = build(&base_config(), &inv);
        assert_eq!(result.request.task.url, "tg://FILE123");
    }

    /// 回复文档不是显式订阅源，位置参数应全部保留为过滤器。
    #[test]
    fn document_keeps_positional_filters() {
        let mut inv = invocation("test", &["HK", "JP"]);
        inv.document = Some(TaskDocument {
            file_id: Some("FILE123".to_string()),
            file_unique_id: None,
        });
        let result = build(&base_config(), &inv);
        assert_eq!(result.request.task.url, "tg://FILE123");
        assert_eq!(result.request.runtime.includeFilter, "HK");
        assert_eq!(result.request.runtime.excludeFilter, "JP");
    }

    /// 回复文档时仍可先用规则名配置任务，再追加位置过滤器。
    #[test]
    fn document_keeps_filters_after_positional_rule() {
        let mut config = base_config();
        config.rules = vec![Rule {
            name: Some("posrule".to_string()),
            url: Some("https://pos.example/sub".to_string()),
            ..Rule::default()
        }];
        let mut inv = invocation("test", &["posrule", "HK", "JP"]);
        inv.document = Some(TaskDocument {
            file_id: Some("FILE123".to_string()),
            file_unique_id: None,
        });
        let result = build(&config, &inv);
        assert_eq!(result.request.task.url, "tg://FILE123");
        assert!(result.resolution.positional_rule.is_some());
        assert_eq!(result.request.runtime.includeFilter, "HK");
        assert_eq!(result.request.runtime.excludeFilter, "JP");
    }

    /// 位置参数过滤器（覆盖命令选项），且顺序为 include 后 exclude。
    #[test]
    fn positional_filters_override_options() {
        let mut inv = invocation("test", &["https://a.b/sub", "HK", "JP"]);
        inv.options = koipy_core::cleaner::parse_command_option("/test?include=US&exclude=CN");
        let result = build(&base_config(), &inv);
        assert_eq!(result.request.runtime.includeFilter, "HK");
        assert_eq!(result.request.runtime.excludeFilter, "JP");
    }

    /// 命令选项映射到 runtime（include/exclude/thread/duration/output/nocvt/realtime）。
    #[test]
    fn option_fields_map_to_runtime() {
        let mut inv = invocation("test", &["https://a.b/sub"]);
        inv.options = koipy_core::cleaner::parse_command_option(
            "/test?include=US&exclude=CN&thread=8&duration=5&output=json&nocvt=true",
        );
        let result = build(&base_config(), &inv);
        let rt = &result.request.runtime;
        assert_eq!(rt.includeFilter, "US");
        assert_eq!(rt.excludeFilter, "CN");
        assert_eq!(rt.speedThreads, Some(8));
        assert_eq!(rt.duration, Some(5));
        assert_eq!(rt.output.as_deref(), Some("json"));
        assert!(rt.disableSubCvt);
    }

    /// 规则 script 决定测项；规则 slaveid 需与已配置后端交集才生效。
    #[test]
    fn rule_script_and_slaveid_are_applied() {
        let mut config = base_config();
        config.rules = vec![Rule {
            name: Some("posrule".to_string()),
            url: Some("https://pos.example/sub".to_string()),
            script: vec!["GEOIP_INBOUND".to_string()],
            slaveid: vec!["bj".to_string(), "ghost".to_string()],
            ..Rule::default()
        }];
        let result = build(&config, &invocation("test", &["posrule"]));
        assert_eq!(result.selected_items, vec!["GEOIP_INBOUND"]);
        // ghost 不在已配置后端里 → 只保留 bj
        assert_eq!(result.slave_ids, vec!["bj"]);
    }

    /// `?slaves=` / `?slave=` 覆盖规则里的后端选择。
    #[test]
    fn option_slave_ids_override_rules() {
        let mut config = base_config();
        config.rules = vec![Rule {
            name: Some("posrule".to_string()),
            url: Some("https://pos.example/sub".to_string()),
            slaveid: vec!["bj".to_string()],
            ..Rule::default()
        }];
        let mut inv = invocation("test", &["posrule"]);
        inv.options = koipy_core::cleaner::parse_command_option("/test?slave=local");
        let result = build(&config, &inv);
        assert_eq!(result.slave_ids, vec!["local"]);
    }

    /// 非规则拥有者提交位置规则 → `Forbidden`（管理员放行）。
    #[test]
    fn positional_rule_enforces_owner() {
        let mut config = base_config();
        config.rules = vec![Rule {
            name: Some("posrule".to_string()),
            url: Some("https://pos.example/sub".to_string()),
            owner: Some(999),
            ..Rule::default()
        }];
        let lang = builtin_language();
        let builder = TaskRequestBuilder::new(&config, &lang);

        let mut inv = invocation("test", &["posrule"]);
        inv.actor_id = Some(1); // 既不是管理员也不是 owner
        assert!(matches!(
            builder.build(&inv, None).expect_err("应被拒绝"),
            TaskBuildError::Forbidden(_)
        ));

        // 管理员放行
        config.admin = vec![serde_yaml::Value::Number(1.into())];
        let builder = TaskRequestBuilder::new(&config, &lang);
        assert!(builder.build(&inv, None).is_ok());

        // owner 本人放行
        inv.actor_id = Some(999);
        assert!(builder.build(&inv, None).is_ok());
    }

    /// materialize：按 slave_ids 从已配置后端挑出（含 comment 语义的 id 精确匹配）。
    #[test]
    fn materialize_selects_configured_slaves() {
        let mut config = base_config();
        config.rules = vec![Rule {
            name: Some("posrule".to_string()),
            url: Some("https://pos.example/sub".to_string()),
            slaveid: vec!["local".to_string()],
            ..Rule::default()
        }];
        let result = build(&config, &invocation("test", &["posrule"]));
        assert_eq!(result.request.slaves.len(), 1);
        assert_eq!(result.request.slaves[0].id.as_deref(), Some("local"));
        assert_eq!(result.request.slave.as_ref().unwrap().id.as_deref(), Some("local"));
    }
}
