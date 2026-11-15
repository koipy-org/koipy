//! 任务提交流水线（对应 Python `bot/impl/query/submit.py` 的 `TaskSubmissionService`）。
//!
//! 只移植与 Telegram 无关的准备阶段：订阅缓存复用 → **节点过滤** → 节点数上限校验
//! → DNS/Hosts 落地 → 任务名兜底。对应原版 `prepare` / `prepare_for_execution`。
//!
//! 这补上了 GAP-012 里「节点过滤没接线」那一环：原版在清洗阶段调用
//! `clashcleaner.node_filter(include, exclude)`，Rust 之前完全没接。

use serde_json::{Map, Value};

use koipy_core::cleaner::clash::ClashCleaner;
use koipy_core::config::KoiConfig;
use koipy_core::localization::LanguagePack;

use crate::miaospeed::task_types::TaskRequest;

/// 对应 `TaskSubmissionService`。
pub struct TaskSubmissionService<'a> {
    config: &'a KoiConfig,
    language: &'a LanguagePack,
}

impl std::fmt::Debug for TaskSubmissionService<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskSubmissionService").finish_non_exhaustive()
    }
}

impl<'a> TaskSubmissionService<'a> {
    pub fn new(config: &'a KoiConfig, language: &'a LanguagePack) -> Self {
        Self { config, language }
    }

    fn lang(&self, key: &str, fallback: &str) -> String {
        self.language.get_or(key, fallback).to_string()
    }

    /// 对应 `prepare`：节点过滤 + DNS + 任务名。
    pub fn prepare(&self, request: &mut TaskRequest, cleaner: &mut ClashCleaner, is_invite: bool) {
        self.apply_nodes(request, cleaner);
        self.apply_dns(request, cleaner, is_invite);
        self.set_task_name(request);
    }

    /// 对应 `prepare_for_execution`：准备后返回面向用户的校验错误（`None` 表示可执行）。
    pub fn prepare_for_execution(
        &self,
        request: &mut TaskRequest,
        cleaner: &mut ClashCleaner,
        is_invite: bool,
    ) -> Option<String> {
        self.prepare(request, cleaner, is_invite);
        if let Some(error) = &request.error {
            return Some(error.clone());
        }
        if !request.is_ready() {
            return Some(self.lang("submit2", "❌任务提交失败，尝试检查指令上的参数是否正确"));
        }
        None
    }

    /// 对应 `_apply_nodes`：`node_filter` 就地过滤 + 节点数上限校验。
    pub fn apply_nodes(&self, request: &mut TaskRequest, cleaner: &mut ClashCleaner) {
        // 正则非法时原版返回节点名列表且不改状态；Rust 侧同样只记日志。
        let _ = cleaner.node_filter(&request.runtime.includeFilter, &request.runtime.excludeFilter, false);
        let nodes = cleaner.get_proxies();
        request.proxies = nodes.iter().filter_map(|p| serde_json::to_value(p).ok()).collect();
        request.extra = cleaner.extras();

        // `limit_n = runtime.speedNodes or config.runtime.speedNodes`
        let limit_n = request
            .runtime
            .speedNodes
            .or(self.config.runtime.speedNodes)
            .unwrap_or(0);
        if request.proxies.is_empty() {
            request.error = Some(self.lang("error_4", "❌节点数量为空，请检查你的过滤器或者订阅格式是否正确。"));
        } else if limit_n > 0 && request.proxies.len() as i64 > limit_n {
            request.error = Some(self.lang("subget_err2", "❌节点数量超出限制，已取消测试"));
        }
    }

    /// 对应 `_apply_dns`。
    pub fn apply_dns(&self, request: &mut TaskRequest, cleaner: &ClashCleaner, is_invite: bool) {
        // `clashcleaner.dns/hosts` 是 serde_yaml::Value，任务层存 serde_json::Value。
        let dns = cleaner.dns();
        request.dns_conf = if dns.is_mapping() {
            yaml_to_json(&dns)
        } else {
            Value::Object(Map::new())
        };

        let hosts = cleaner.hosts();
        request.hosts_conf = if hosts.as_mapping().is_some_and(|m| !m.is_empty()) {
            yaml_to_json(&hosts)
        } else {
            Value::Object(Map::new())
        };

        // 普通用户（非 invite）未显式设置时默认开启 DNS 动态注入。
        if request.runtime.enableDNSInject.is_none() && !is_invite && self.is_configured_user(request.task.creator) {
            request.runtime.enableDNSInject = Some(true);
        }
    }

    /// 对应 `_set_task_name`：名字为空时按测项类型兜底。
    pub fn set_task_name(&self, request: &mut TaskRequest) {
        if !request.task.name.is_empty() {
            return;
        }
        request.task.name = if request.contain_speed() {
            self.lang("speed", "速度测试")
        } else if request.contain_geo() {
            self.lang("topo", "节点拓扑分析")
        } else {
            self.lang("test", "连通性测试")
        };
    }

    /// 对应 `slavereq.task.creator in self.config.user`。
    fn is_configured_user(&self, actor: Option<i64>) -> bool {
        let Some(actor) = actor else {
            return false;
        };
        self.config.user.iter().any(|v| match v {
            serde_yaml::Value::Number(n) => n.as_i64() == Some(actor),
            serde_yaml::Value::String(s) => s.trim().parse::<i64>().ok() == Some(actor),
            _ => false,
        })
    }
}

/// `serde_yaml::Value` → `serde_json::Value`（失败时退化为空对象）。
fn yaml_to_json(value: &serde_yaml::Value) -> Value {
    serde_json::to_value(value).unwrap_or_else(|_| Value::Object(Map::new()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::state::builtin_language;

    const CLASH: &str = "proxies:\n  - name: HK-01\n    type: ss\n    server: 1.2.3.4\n    port: 8388\n    cipher: aes-256-gcm\n    password: pw\n  - name: JP-01\n    type: ss\n    server: 5.6.7.8\n    port: 8388\n    cipher: aes-256-gcm\n    password: pw\n";

    fn cleaner(raw: &str) -> ClashCleaner {
        let mut c = ClashCleaner::new(None, false);
        c.load(raw);
        c.check();
        c
    }

    fn service<'a>(config: &'a KoiConfig, lang: &'a LanguagePack) -> TaskSubmissionService<'a> {
        TaskSubmissionService::new(config, lang)
    }

    /// 无过滤时全部节点通过，且落到 `request.proxies`。
    #[test]
    fn no_filter_keeps_all_nodes() {
        let config = KoiConfig::default();
        let lang = builtin_language();
        let mut request = TaskRequest::default();
        let mut c = cleaner(CLASH);
        service(&config, &lang).apply_nodes(&mut request, &mut c);
        assert_eq!(request.proxies.len(), 2);
        assert!(request.error.is_none());
    }

    /// include 过滤只保留命中项（GAP-012 的核心行为）。
    #[test]
    fn include_filter_keeps_matching_nodes() {
        let config = KoiConfig::default();
        let lang = builtin_language();
        let mut request = TaskRequest::default();
        request.runtime.includeFilter = "HK".to_string();
        let mut c = cleaner(CLASH);
        service(&config, &lang).apply_nodes(&mut request, &mut c);
        assert_eq!(request.proxies.len(), 1);
        assert_eq!(request.proxies[0]["name"], Value::String("HK-01".to_string()));
    }

    /// exclude 过滤剔除命中项。
    #[test]
    fn exclude_filter_removes_matching_nodes() {
        let config = KoiConfig::default();
        let lang = builtin_language();
        let mut request = TaskRequest::default();
        request.runtime.excludeFilter = "JP".to_string();
        let mut c = cleaner(CLASH);
        service(&config, &lang).apply_nodes(&mut request, &mut c);
        assert_eq!(request.proxies.len(), 1);
        assert_eq!(request.proxies[0]["name"], Value::String("HK-01".to_string()));
    }

    /// 过滤后为空 → `error_4`。
    #[test]
    fn empty_result_sets_error_4() {
        let config = KoiConfig::default();
        let lang = builtin_language();
        let mut request = TaskRequest::default();
        request.runtime.includeFilter = "NOPE".to_string();
        let mut c = cleaner(CLASH);
        service(&config, &lang).apply_nodes(&mut request, &mut c);
        assert!(request.proxies.is_empty());
        assert_eq!(request.error.as_deref(), Some(lang.get("error_4").unwrap()));
    }

    /// 超过 `speedNodes` 上限 → `subget_err2`。
    #[test]
    fn node_limit_sets_subget_err2() {
        let config = KoiConfig::default();
        let lang = builtin_language();
        let mut request = TaskRequest::default();
        request.runtime.speedNodes = Some(1);
        let mut c = cleaner(CLASH);
        service(&config, &lang).apply_nodes(&mut request, &mut c);
        assert_eq!(request.error.as_deref(), Some(lang.get("subget_err2").unwrap()));
    }

    /// 任务名兜底：速度 → speed，地理 → topo，其余 → test；已有名字不覆盖。
    #[test]
    fn task_name_fallback() {
        let config = KoiConfig::default();
        let lang = builtin_language();
        let svc = service(&config, &lang);

        let mut request = TaskRequest::default();
        svc.set_task_name(&mut request);
        assert_eq!(request.task.name, lang.get("test").unwrap());

        let mut named = TaskRequest::default();
        named.task.name = "自定义".to_string();
        svc.set_task_name(&mut named);
        assert_eq!(named.task.name, "自定义");
    }

    /// `prepare_for_execution`：未 ready（无 taskID/url/site/creator）时回 `submit2`。
    #[test]
    fn not_ready_reports_submit2() {
        let config = KoiConfig::default();
        let lang = builtin_language();
        let mut request = TaskRequest::default();
        let mut c = cleaner(CLASH);
        let err = service(&config, &lang).prepare_for_execution(&mut request, &mut c, false);
        assert_eq!(err.as_deref(), Some(lang.get("submit2").unwrap()));
    }
}
