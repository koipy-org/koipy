//! Tracks task selections and builds paginated keyboards.

use std::collections::{BTreeMap, BTreeSet};

use koipy_core::config::ParsedSlave;
use koipy_core::config::model::{Command, KoiConfig, Rule};
use koipy_core::localization::LanguagePack;
use koipy_core::types::items::GEO_ITEMS;

use crate::miaospeed::task_types::TaskRequest;
use crate::query::api::Api;
use crate::query::keyboard::{InlineButton, PageLang, page_frame};

/// Built-in task types offered for selection.
pub const BUILTIN_TASK_TYPES: &[&str] = &["test", "analyze", "speed", "uspeed", "full", "ping", "udptype"];

/// Aliases accepted for invitation tasks.
pub const INVITE_TASK_ALIASES: &[(&str, &str)] = &[("topo", "analyze")];

/// Current selection step for a guest task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestStage {
    Slave,
    Sort,
    Script,
    Ready,
}

impl GuestStage {
    /// Returns the step name used in callback data.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Slave => "slave",
            Self::Sort => "sort",
            Self::Script => "script",
            Self::Ready => "ready",
        }
    }

    /// Returns the next guest selection step.
    pub fn next(has_slaves: bool, has_sort: bool, has_items: bool) -> Self {
        if !has_slaves {
            Self::Slave
        } else if !has_sort {
            Self::Sort
        } else if !has_items {
            Self::Script
        } else {
            Self::Ready
        }
    }
}

/// Sort order available for task results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortOption {
    pub guest_key: &'static str,
    pub normal_key: &'static str,
    /// Returns the value stored in task options.
    pub value: &'static str,
    /// Returns the language key for the sort label.
    pub text_key: &'static str,
}

/// Sort choices in display order.
pub const SORT_OPTIONS: &[SortOption] = &[
    SortOption {
        guest_key: "o",
        normal_key: "origin",
        value: "订阅原序",
        text_key: "b_origin",
    },
    SortOption {
        guest_key: "h",
        normal_key: "http",
        value: "HTTP升序",
        text_key: "b_http",
    },
    SortOption {
        guest_key: "rh",
        normal_key: "rhttp",
        value: "HTTP降序",
        text_key: "b_rhttp",
    },
    SortOption {
        guest_key: "rtt",
        normal_key: "rtt",
        value: "RTT升序",
        text_key: "b_rtt",
    },
    SortOption {
        guest_key: "rrtt",
        normal_key: "rrtt",
        value: "RTT降序",
        text_key: "b_rrtt",
    },
    SortOption {
        guest_key: "as",
        normal_key: "aspeed",
        value: "平均速度升序",
        text_key: "b_aspeed",
    },
    SortOption {
        guest_key: "ras",
        normal_key: "arspeed",
        value: "平均速度降序",
        text_key: "b_arspeed",
    },
    SortOption {
        guest_key: "ms",
        normal_key: "mspeed",
        value: "最大速度升序",
        text_key: "b_mspeed",
    },
    SortOption {
        guest_key: "rms",
        normal_key: "mrspeed",
        value: "最大速度降序",
        text_key: "b_mrspeed",
    },
];

/// Looks up the sort order selected by a guest.
pub fn sort_option_from_guest_key(key: &str) -> &'static str {
    for option in SORT_OPTIONS {
        if option.guest_key == key {
            return option.value;
        }
    }
    unreachable!("unknown guest sort key: {key}")
}

/// normal_key → 规范排序值。
pub fn sort_option_value(normal_key: &str) -> Option<&'static str> {
    SORT_OPTIONS
        .iter()
        .find(|option| option.normal_key == normal_key)
        .map(|option| option.value)
}

/// Resolves invitation task aliases to their canonical names.
pub fn normalize_invite_task_name(name: Option<&str>) -> String {
    let Some(name) = name else {
        return String::new();
    };
    let normalized = name.trim().strip_prefix('/').unwrap_or(name.trim()).to_lowercase();
    for (from, to) in INVITE_TASK_ALIASES {
        if normalized == *from {
            return (*to).to_string();
        }
    }
    normalized
}

/// A task choice offered in the invitation menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteOption {
    pub name: String,
    pub text: String,
    pub rule: Option<String>,
}

/// Resolves display text for built-in invitation types.
pub fn invite_builtin_texts(lang: &LanguagePack) -> Vec<(&'static str, String)> {
    [
        ("test", "b_test"),
        ("analyze", "b_topo"),
        ("speed", "b_speed"),
        ("uspeed", "b_uspeed"),
        ("full", "b_full"),
        ("ping", "b_ping"),
        ("udptype", "b_udptype"),
    ]
    .into_iter()
    .map(|(name, key)| (name, lang.get_or(key, name).to_string()))
    .collect()
}

/// Lists configured commands available for invitations.
fn configured_invite_commands(commands: &[Command]) -> BTreeMap<String, &Command> {
    let mut out = BTreeMap::new();
    for command in commands {
        let name = normalize_invite_task_name(Some(&command.name));
        if !name.is_empty() {
            out.insert(name, command);
        }
    }
    out
}

/// Collects built-in and configured invitation options.
pub fn build_invite_options(commands: &[Command], builtin_texts: &[(&str, String)]) -> Vec<InviteOption> {
    let configured = configured_invite_commands(commands);
    let default_text = |name: &str| {
        builtin_texts
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, t)| t.clone())
            .unwrap_or_else(|| name.to_string())
    };

    let mut options = Vec::new();
    for name in BUILTIN_TASK_TYPES {
        let command = configured.get(*name).copied();
        if let Some(command) = command
            && (!command.enable || !command.attachToInvite)
        {
            continue;
        }
        let configured_text = command.map(|c| c.text.clone()).unwrap_or_default();
        let text = if configured_text.is_empty() {
            default_text(name)
        } else {
            configured_text
        };
        options.push(InviteOption {
            name: (*name).to_string(),
            text,
            rule: command.and_then(|c| c.rule.clone()),
        });
    }

    let mut custom = Vec::new();
    for (name, command) in &configured {
        if BUILTIN_TASK_TYPES.contains(&name.as_str()) {
            continue;
        }
        if !command.enable || !command.attachToInvite {
            continue;
        }
        // Only commands backed by a rule can appear in the invitation menu.
        let Some(rule) = command.rule.clone() else {
            continue;
        };
        let text = if command.text.is_empty() {
            name.clone()
        } else {
            command.text.clone()
        };
        custom.push(InviteOption {
            name: name.clone(),
            text,
            rule: Some(rule),
        });
    }
    custom.sort_by(|a, b| a.text.cmp(&b.text));
    options.extend(custom);
    options
}

/// Lists task types allowed for the invitation.
pub fn get_invite_task_types(commands: &[Command], builtin_texts: &[(&str, String)]) -> Vec<String> {
    build_invite_options(commands, builtin_texts)
        .into_iter()
        .map(|option| option.name)
        .collect()
}

/// Looks up the command for a selected invitation option.
pub fn find_invite_command<'a>(commands: &'a [Command], task_name: &str) -> Option<&'a Command> {
    let normalized = normalize_invite_task_name(Some(task_name));
    let mut found = None;
    for candidate in commands {
        if normalize_invite_task_name(Some(&candidate.name)) == normalized {
            found = Some(candidate);
        }
    }
    found
}

/// Determines the test items for an invitation.
pub fn invite_item_selection(test_str: &str, script_names: &[String], rules: &[Rule]) -> BTreeSet<String> {
    let mut selected = BTreeSet::new();
    let mut items: BTreeSet<String> = script_names
        .iter()
        .filter(|name| !GEO_ITEMS.contains(&name.as_str()))
        .cloned()
        .collect();

    let add = |set: &mut BTreeSet<String>, names: &[&str]| {
        for name in names {
            set.insert((*name).to_string());
        }
    };

    if let Some(rule) = rules.iter().find(|r| r.name.as_deref() == Some(test_str)) {
        selected.extend(rule.script.iter().cloned());
        return selected;
    }

    match test_str {
        "test" => {
            selected.extend(items.iter().cloned());
            add(&mut selected, &["TEST_PING_RTT", "TEST_PING_CONN"]);
        }
        "speed" => add(
            &mut selected,
            &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "SPEED_AVERAGE",
                "SPEED_MAX",
                "SPEED_PER_SECOND",
                "UDP_TYPE",
            ],
        ),
        "uspeed" => add(
            &mut selected,
            &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "USPEED_AVERAGE",
                "USPEED_MAX",
                "USPEED_PER_SECOND",
                "UDP_TYPE",
            ],
        ),
        "analyze" => add(&mut selected, &["GEOIP_INBOUND", "GEOIP_OUTBOUND"]),
        "ping" => add(
            &mut selected,
            &[
                "TEST_PING_RTT",
                "TEST_PING_CONN",
                "TEST_PING_SD_RTT",
                "TEST_PING_MAX_RTT",
            ],
        ),
        "full" => {
            for geo in GEO_ITEMS {
                items.remove(*geo);
            }
            selected.extend(items.iter().cloned());
            add(
                &mut selected,
                &[
                    "TEST_PING_RTT",
                    "TEST_PING_CONN",
                    "TEST_PING_SD_RTT",
                    "TEST_PING_MAX_RTT",
                    "SPEED_AVERAGE",
                    "SPEED_MAX",
                    "SPEED_PER_SECOND",
                    "UDP_TYPE",
                ],
            );
        }
        "udptype" => add(&mut selected, &["UDP_TYPE"]),
        _ => {}
    }
    selected
}

/// Builds the invitation task keyboard.
pub fn invite_keyboard(
    username: &str,
    invite_key: &str,
    options: &[InviteOption],
    additional: Option<&[String]>,
) -> Result<Vec<Vec<InlineButton>>, String> {
    if username.is_empty() {
        return Err("无法找到BOT的用户名，邀请测试无法进行。".to_string());
    }
    let suffix = match additional {
        Some(parts) if !parts.is_empty() => format!("_{}", parts.join("_")),
        _ => "_default".to_string(),
    };
    Ok(options
        .iter()
        .map(|option| {
            vec![InlineButton::url(
                &option.text,
                format!("https://t.me/{username}?start={invite_key}_{}{suffix}", option.name),
            )]
        })
        .collect())
}

/// Stores a task's selections between keyboard interactions.
#[derive(Debug, Clone, Default)]
pub struct SelectionCache {
    /// Selected test items.
    pub selected: BTreeSet<String>,
    /// Pages whose selections have been confirmed.
    pub locked: BTreeSet<i64>,
    /// Backends selected in multi-select mode.
    pub slaves: Vec<String>,
    /// Backend selected in single-select mode.
    pub slave: Option<String>,
    /// Selected result sort order.
    pub sort: Option<String>,
    /// Current selection page.
    pub page: Option<i64>,
    /// Snapshot of available backends.
    pub slave_options: Vec<String>,
    /// Current test item page.
    pub script_page: i64,
    /// Current backend page.
    pub slave_page: i64,
    /// Subscription URL for the task.
    pub suburl: Option<Vec<u8>>,
    /// Indicates an invitation task.
    pub invite: bool,
    /// 邀请目标用户 ID（会话键；无回复时是发起人自己）。
    pub invite_target_uid: Option<i64>,
    /// Request being edited by the selector.
    pub request: Option<TaskRequest>,
}

/// Current step in interactive task setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskFlowStage {
    Slave,
    Sort,
    Script,
    Submit,
}

impl SelectionCache {
    /// Determines which selection step remains.
    pub fn flow_stage(&self) -> TaskFlowStage {
        if self.slave.is_none() {
            TaskFlowStage::Slave
        } else if self.sort.is_none() {
            TaskFlowStage::Sort
        } else if self.selected.is_empty() {
            TaskFlowStage::Script
        } else {
            TaskFlowStage::Submit
        }
    }

    /// Toggles a test item in the current selection.
    pub fn toggle_script(&mut self, script_name: &str) {
        if !self.selected.remove(script_name) {
            self.selected.insert(script_name.to_string());
        }
    }

    /// Locks the current page after confirmation.
    pub fn lock_page(&mut self, page: i64) {
        self.locked.insert(page);
    }

    /// Toggles a backend in the selected set.
    pub fn toggle_slave(&mut self, slave_id: &str) {
        if let Some(pos) = self.slaves.iter().position(|s| s == slave_id) {
            self.slaves.remove(pos);
        } else {
            self.slaves.push(slave_id.to_string());
        }
    }

    /// Toggles a guest backend by its displayed position.
    pub fn guest_toggle_slave_at(&mut self, index: usize) -> Option<()> {
        let slave_id = self.slave_options.get(index)?.clone();
        self.toggle_slave(&slave_id);
        Some(())
    }

    /// Applies a guest shortcut to the selection.
    pub fn guest_quick_action(
        &mut self,
        quick: &str,
        options: &[String],
        rule_item: &BTreeMap<&str, Vec<String>>,
    ) -> bool {
        match quick {
            "reverse" => {
                let inverted: BTreeSet<String> = options
                    .iter()
                    .filter(|o| !self.selected.contains(*o))
                    .cloned()
                    .collect();
                self.selected = inverted;
                false
            }
            "all" => {
                self.selected.extend(options.iter().cloned());
                if let Some(items) = rule_item.get("all") {
                    self.selected.extend(items.iter().cloned());
                }
                true
            }
            other => {
                if let Some(items) = rule_item.get(other) {
                    self.selected.extend(items.iter().cloned());
                    true
                } else {
                    false
                }
            }
        }
    }
}

/// Rejects an empty selection and caps standard licenses at three backends.
pub fn slave_selection_validate(
    selected: &[String],
    is_standard_license: bool,
    empty_alert: &str,
    license_warning: &mut Option<String>,
) -> Result<Vec<String>, String> {
    if selected.is_empty() {
        return Err(empty_alert.to_string());
    }
    if is_standard_license && selected.len() > 3 {
        *license_warning = Some("license_err4".to_string());
        return Ok(selected[..3].to_vec());
    }
    Ok(selected.to_vec())
}

/// guest 脚本视图的按钮矩阵构建输入（不含 I/O，纯数据）。
#[derive(Debug, Clone)]
pub struct GuestScriptView {
    /// 当前页（已钳制）。
    pub page: i64,
    pub max_page: i64,
    /// 本页可见的脚本名。
    pub visible: Vec<String>,
    /// 本页可见的脚本是否已勾选。
    pub checked: Vec<bool>,
}

/// Renders the guest test item page.
pub fn guest_script_view(options: &[String], selected: &BTreeSet<String>, requested_page: i64) -> GuestScriptView {
    const PAGE_SIZE: i64 = 10;
    let max_page = (options.len() as i64 + PAGE_SIZE - 1) / PAGE_SIZE.max(1);
    let max_page = max_page.max(1);
    let page = requested_page.clamp(1, max_page);
    let start = ((page - 1) * PAGE_SIZE) as usize;
    let end = ((start as i64 + PAGE_SIZE) as usize).min(options.len());
    let visible = options[start..end].to_vec();
    let checked = visible.iter().map(|name| selected.contains(name)).collect();
    GuestScriptView {
        page,
        max_page,
        visible,
        checked,
    }
}

/// Builds the guest test item buttons.
pub fn guest_script_buttons(view: &GuestScriptView) -> Vec<Vec<InlineButton>> {
    let mut rows: Vec<Vec<InlineButton>> = Vec::new();
    let mut current: Vec<InlineButton> = Vec::new();
    for (offset, (name, checked)) in view.visible.iter().zip(&view.checked).enumerate() {
        let index = (view.page as usize - 1) * 10 + offset;
        let text = if *checked { format!("✅ {name}") } else { name.clone() };
        current.push(InlineButton::localized(&text, format!("/api/g/i:{index}")));
        if current.len() == 2 {
            rows.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        rows.push(current);
    }
    rows.push(vec![
        InlineButton::localized("page1", format!("/api/g/p:{}", (view.page - 1).max(1))),
        InlineButton::localized(&format!("{}/{}", view.page, view.max_page), "blank"),
        InlineButton::localized("page2", format!("/api/g/p:{}", (view.page + 1).min(view.max_page))),
    ]);
    rows
}

/// Backend available for selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleSlave {
    pub id: String,
    pub comment: String,
}

/// Looks up a localized selector label.
fn pack_text(pack: &LanguagePack, key: &str, fallback: &str) -> String {
    pack.get(key)
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

/// Pairs a localized label with a fixed callback.
fn atomic(pack: &LanguagePack, key: &str, fallback: &str, callback: &str) -> InlineButton {
    InlineButton::localized(&pack_text(pack, key, fallback), callback)
}

/// Collects the names of selectable scripts.
pub fn script_names(config: &KoiConfig) -> Vec<String> {
    config
        .scripts()
        .iter()
        .map(|s| s.name.clone())
        .filter(|name| !GEO_ITEMS.contains(&name.as_str()))
        .collect()
}

/// Lists the backends visible to the current user.
pub fn visible_slaves(config: &KoiConfig) -> Vec<VisibleSlave> {
    let report = crate::cache::health_cache().snapshot(config.slaveConfig.healthCheck.cacheTime);
    visible_slaves_with(config, Some(&report))
}

/// Applies the supplied visibility rules to backend choices.
pub fn visible_slaves_with(
    config: &KoiConfig,
    metric: Option<&koipy_core::types::ipcheck::NetworkMetricResult>,
) -> Vec<VisibleSlave> {
    let show_id = config.slaveConfig.showID;
    let health = &config.slaveConfig.healthCheck;
    let mut out = Vec::new();
    for parsed in config.slaveConfig.parsed_slaves() {
        let (id, comment, hidden, ready) = match &parsed {
            ParsedSlave::MiaoSpeed(s) => (s.id.clone().unwrap_or_default(), s.comment.clone(), s.hidden, s.ready()),
            ParsedSlave::AiohttpWs(s) => (
                s.id.clone().unwrap_or_default(),
                s.comment.clone(),
                s.hidden,
                !(s.id.is_none() || s.r#type.is_none() || s.address.is_none() || s.token.is_none()),
            ),
        };
        if hidden || !ready {
            continue;
        }
        let mut comment = comment;
        if let Some(current) = metric.and_then(|report| report.metrics.iter().find(|m| m.id == id)) {
            if health.autoHideOnFailure
                && current.counts_as_failure()
                && current.consecutive_failures >= health.failureThreshold.clamp(1, 1000) as u32
            {
                continue;
            }
            match health.showStatusStyle.as_str() {
                "number" if current.available() => {
                    comment = format!(
                        "({}){comment}",
                        koipy_core::types::ipcheck::NetworkMetrics::format_ms(current.url_test)
                    )
                }
                "number" => comment = format!("{}{comment}", current.status),
                "emoji" => comment = format!("{}{comment}", current.status),
                _ => {}
            }
        }
        if show_id {
            comment.push_str(&format!("({id})"));
        }
        out.push(VisibleSlave { id, comment });
    }
    out
}

/// Arranges shared sort options for chat and guest keyboards.
pub fn sort_option_rows(pack: &LanguagePack, callback: impl Fn(&SortOption) -> String) -> Vec<Vec<InlineButton>> {
    let button = |normal_key: &str| -> InlineButton {
        let option = SORT_OPTIONS.iter().find(|o| o.normal_key == normal_key);
        let text = option.and_then(|o| pack.get(o.text_key)).unwrap_or("");
        let call = option.map(&callback).unwrap_or_default();
        InlineButton::localized(text, call)
    };
    vec![
        vec![button("origin")],
        vec![button("rrtt"), button("rtt")],
        vec![button("rhttp"), button("http")],
        vec![button("aspeed"), button("arspeed")],
        vec![button("mspeed"), button("mrspeed")],
    ]
}

/// Builds the sort keyboard with a close button.
pub fn sort_selector_buttons(pack: &LanguagePack) -> Vec<Vec<InlineButton>> {
    let mut rows = sort_option_rows(pack, |option| format!("{}{}", Api::SORT, option.normal_key));
    rows.push(vec![atomic(
        pack,
        "b_close",
        "{c:danger}❌关闭页面{}",
        Api::KEYBOARD_CLOSE,
    )]);
    rows
}

/// Builds a paginated keyboard for choosing one backend.
pub fn slave_selector_buttons(pack: &LanguagePack, visible: &[VisibleSlave], page: i64) -> Vec<Vec<InlineButton>> {
    let page_lang = PageLang::from_pack(pack);
    let content: Vec<String> = visible.iter().map(|s| s.comment.clone()).collect();
    let call: Vec<String> = visible.iter().map(|s| s.id.clone()).collect();
    let mut board = page_frame(
        &page_lang,
        Api::SLAVE_PAGE,
        Api::SLAVE_CONTENT,
        &content,
        "?c=",
        page,
        5,
        1,
        Some(&call),
    );
    board.push(vec![atomic(
        pack,
        "b_close",
        "{c:danger}❌关闭页面{}",
        Api::KEYBOARD_CLOSE,
    )]);
    board
}

/// Builds a paginated keyboard for selecting multiple backends.
pub fn slave_multi_selector_buttons(
    pack: &LanguagePack,
    visible: &[VisibleSlave],
    selected: &BTreeSet<String>,
    page: i64,
) -> Vec<Vec<InlineButton>> {
    let page_lang = PageLang::from_pack(pack);
    let content: Vec<String> = visible
        .iter()
        .map(|s| {
            if selected.contains(&s.id) {
                format!("✅{}", s.comment)
            } else {
                s.comment.clone()
            }
        })
        .collect();
    let call: Vec<String> = visible.iter().map(|s| s.id.clone()).collect();
    let mut board = page_frame(
        &page_lang,
        Api::SLAVE_MULTI_PAGE,
        Api::SLAVE_MULTI_CONTENT,
        &content,
        "?c=",
        page,
        5,
        1,
        Some(&call),
    );
    board.push(vec![
        atomic(pack, "b_cancel", "{c:danger}👋取消任务{}", Api::CANCEL),
        atomic(pack, "b_ok2", "{c:success}👌完成选择{}", Api::SLAVE_MULTI_OK),
    ]);
    board
}

/// Builds the test item buttons shared by both page layouts.
fn script_page_board(
    pack: &LanguagePack,
    raw: &[String],
    selected: &BTreeSet<String>,
    page: i64,
) -> Vec<Vec<InlineButton>> {
    let page_lang = PageLang::from_pack(pack);
    let display: Vec<String> = raw
        .iter()
        .map(|name| {
            if selected.contains(name) {
                format!("✅{name}")
            } else {
                name.clone()
            }
        })
        .collect();
    page_frame(
        &page_lang,
        Api::SCRIPT_PAGE,
        Api::SCRIPT,
        &display,
        "",
        page,
        5,
        2,
        Some(raw),
    )
}

/// Builds the initial test item keyboard.
pub fn script_selector_buttons_initial(
    pack: &LanguagePack,
    raw: &[String],
    selected: &BTreeSet<String>,
    page: i64,
) -> Vec<Vec<InlineButton>> {
    let mut board = script_page_board(pack, raw, selected, page);
    board.insert(
        0,
        vec![atomic(pack, "b_okpage", "{c:success}🔒完成本页选择{}", Api::OKPAGE)],
    );
    board.extend([
        vec![
            atomic(pack, "b_speed", "{c:primary}🚗 下行速度测试{}", Api::ONLYSPEED),
            atomic(pack, "b_uspeed", "{c:primary}🚗 上行速度测试{}", Api::ONLYUSPEED),
            atomic(pack, "b_topo", "{c:primary}🔗 拓扑测试{}", Api::ONLYTOPO),
        ],
        vec![
            atomic(pack, "b_hijack", "{c:primary}🕵️‍♂️ 劫持检测{}", Api::HIJACK),
            atomic(pack, "b_udptype", "{c:primary}📶 UDP类型{}", Api::UDPTYPE),
            atomic(pack, "b_alive", "{c:primary}🩺节点存活率{}", Api::ALIVE),
        ],
        vec![atomic(pack, "b_all", "{c:primary}♾️全测{}", Api::ALL)],
        vec![
            atomic(pack, "b_cancel", "{c:danger}👋取消任务{}", Api::CANCEL),
            atomic(pack, "b_reverse", "{c:primary}🪞选项翻转{}", Api::REVERSE),
        ],
        vec![atomic(pack, "b_ok", "{c:success}👌完成设置{}", Api::SCRIPT_OK)],
    ]);
    board
}

/// Refreshes the test item keyboard after a button press.
pub fn script_selector_buttons_callback(
    pack: &LanguagePack,
    raw: &[String],
    selected: &BTreeSet<String>,
    page: i64,
    locked: &BTreeSet<i64>,
) -> Vec<Vec<InlineButton>> {
    let mut board = script_page_board(pack, raw, selected, page);
    if locked.contains(&page) {
        let nav = board.pop().unwrap_or_default();
        board = vec![
            vec![atomic(pack, "selected", "{c:success}已完成本页提交{}", "blank")],
            nav,
            vec![
                atomic(pack, "b_cancel", "{c:danger}👋取消任务{}", Api::CANCEL),
                atomic(pack, "b_ok", "{c:success}👌完成设置{}", Api::SCRIPT_OK),
            ],
        ];
    } else {
        board.insert(
            0,
            vec![atomic(pack, "b_okpage", "{c:success}🔒完成本页选择{}", Api::OKPAGE)],
        );
        board.extend([
            vec![
                atomic(pack, "b_all", "{c:primary}♾️全测{}", Api::ALL),
                atomic(pack, "b_udptype", "{c:primary}📶 UDP类型{}", Api::UDPTYPE),
                atomic(pack, "b_alive", "{c:primary}🩺节点存活率{}", Api::ALIVE),
            ],
            vec![atomic(pack, "b_hijack", "{c:primary}🕵️‍♂️ 劫持检测{}", Api::HIJACK)],
            vec![
                atomic(pack, "b_cancel", "{c:danger}👋取消任务{}", Api::CANCEL),
                atomic(pack, "b_reverse", "{c:primary}🪞选项翻转{}", Api::REVERSE),
            ],
            vec![atomic(pack, "b_ok", "{c:success}👌完成设置{}", Api::SCRIPT_OK)],
        ]);
    }
    board
}

/// Formats the task submission receipt.
pub fn submission_text(pack: &LanguagePack, request: &TaskRequest) -> String {
    let empty_bar = format!(
        "{}{}{}",
        pack_text(pack, "KoiConfig_bot_bleft", "[`"),
        pack_text(pack, "KoiConfig_bot_bspace", " ").repeat(20),
        pack_text(pack, "KoiConfig_bot_bright", "`]"),
    );
    format!(
        "{}{}{}{}{}{}\n\n{}",
        pack_text(pack, "submit", ""),
        pack_text(pack, "task_name", ""),
        request.task.site,
        pack_text(pack, "items", ""),
        request.items.len(),
        pack_text(pack, "ws_info10", ""),
        empty_bar,
    )
}

/// Builds the controls shown after submission.
pub fn submission_keyboard(pack: &LanguagePack, _request: &TaskRequest) -> Vec<Vec<InlineButton>> {
    vec![vec![atomic(
        pack,
        "task_stop_1",
        "{c:danger}🛑中止测试{}",
        Api::SPEED_STOP,
    )]]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn guest_stage_progression() {
        assert_eq!(GuestStage::next(false, false, false), GuestStage::Slave);
        assert_eq!(GuestStage::next(true, false, false), GuestStage::Sort);
        assert_eq!(GuestStage::next(true, true, false), GuestStage::Script);
        assert_eq!(GuestStage::next(true, true, true), GuestStage::Ready);
    }

    #[test]
    fn toggle_script_and_slave() {
        let mut cache = SelectionCache::default();
        cache.toggle_script("ping");
        cache.toggle_script("ping");
        assert!(cache.selected.is_empty());
        cache.toggle_script("ping");
        assert_eq!(cache.selected, BTreeSet::from(["ping".to_string()]));

        cache.toggle_slave("a");
        cache.toggle_slave("b");
        cache.toggle_slave("a");
        assert_eq!(cache.slaves, vec!["b".to_string()]);
    }

    #[test]
    fn standard_license_truncates_to_three() {
        let selected: Vec<String> = ["1", "2", "3", "4", "5"].iter().map(|s| s.to_string()).collect();
        let mut warning = None;
        let ok = slave_selection_validate(&selected, true, "err4", &mut warning).unwrap_or_default();
        assert_eq!(ok.len(), 3);
        assert_eq!(warning.as_deref(), Some("license_err4"));

        let mut warning = None;
        let ok = slave_selection_validate(&selected, false, "err4", &mut warning).unwrap_or_default();
        assert_eq!(ok.len(), 5);
        assert!(warning.is_none());
    }

    #[test]
    fn empty_selection_alerts() {
        let mut warning = None;
        let err = slave_selection_validate(&[], false, "err4", &mut warning).unwrap_err();
        assert_eq!(err, "err4");
    }

    #[test]
    fn guest_quick_reverse_all() {
        let options: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let mut cache = SelectionCache {
            selected: BTreeSet::from(["a".to_string()]),
            ..Default::default()
        };

        assert!(!cache.guest_quick_action("reverse", &options, &Default::default()));
        assert_eq!(cache.selected, BTreeSet::from(["b".to_string(), "c".to_string()]));

        let mut rules: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        rules.insert("all", vec!["geo".to_string()]);
        assert!(cache.guest_quick_action("all", &options, &rules));
        assert!(cache.selected.contains("a"));
        assert!(cache.selected.contains("geo"));

        assert!(!cache.guest_quick_action("unknown", &options, &rules));
    }

    #[test]
    fn normalize_names_and_aliases() {
        assert_eq!(normalize_invite_task_name(Some("test")), "test");
        assert_eq!(normalize_invite_task_name(Some("/TEST")), "test");
        assert_eq!(normalize_invite_task_name(Some(" topo ")), "analyze");
        assert_eq!(normalize_invite_task_name(None), "");
        assert_eq!(normalize_invite_task_name(Some("custom-x")), "custom-x");
    }

    #[test]
    fn sort_catalog_resolves() {
        assert_eq!(sort_option_from_guest_key("o"), "订阅原序");
        assert_eq!(sort_option_from_guest_key("rtt"), "RTT升序");
        assert_eq!(sort_option_value("aspeed"), Some("平均速度升序"));
        assert_eq!(sort_option_value("nope"), None);
    }

    #[test]
    fn script_view_pages_and_checks() {
        let options: Vec<String> = (0..23).map(|i| format!("s{i}")).collect();
        let mut selected = BTreeSet::new();
        selected.insert("s10".to_string());
        let view = guest_script_view(&options, &selected, 2);
        assert_eq!(view.page, 2);
        assert_eq!(view.max_page, 3);
        assert_eq!(view.visible.len(), 10);
        assert_eq!(view.visible[0], "s10");
        assert!(view.checked[0]);

        // 越界钳制
        let view = guest_script_view(&options, &selected, 99);
        assert_eq!(view.page, 3);
        assert_eq!(view.visible.len(), 3);
    }

    #[test]
    fn guest_slave_index_toggle() {
        let mut cache = SelectionCache {
            slave_options: vec!["a".to_string(), "b".to_string()],
            ..Default::default()
        };
        cache.guest_toggle_slave_at(0).unwrap_or_else(|| panic!("应成功"));
        cache.guest_toggle_slave_at(1).unwrap_or_else(|| panic!("应成功"));
        assert_eq!(cache.slaves, vec!["a".to_string(), "b".to_string()]);
        assert!(cache.guest_toggle_slave_at(9).is_none(), "越界应返回 None");
    }

    // ---- 新增：四步流程与页面构造 ----

    fn pack() -> LanguagePack {
        crate::state::builtin_language()
    }

    fn slave_yaml(id: &str, comment: &str, hidden: bool) -> serde_yaml::Value {
        serde_yaml::from_str(&format!(
            "type: miaospeed\nid: {id}\naddress: 127.0.0.1:8765\ntoken: t\ncomment: {comment}\nhidden: {hidden}\n"
        ))
        .unwrap()
    }

    /// `flow_stage`：无后端 → 无排序 → 无脚本 → 提交。
    #[test]
    fn flow_stage_progression() {
        let mut cache = SelectionCache::default();
        assert_eq!(cache.flow_stage(), TaskFlowStage::Slave);
        cache.slave = Some("a".to_string());
        assert_eq!(cache.flow_stage(), TaskFlowStage::Sort);
        cache.sort = Some("订阅原序".to_string());
        assert_eq!(cache.flow_stage(), TaskFlowStage::Script);
        cache.selected.insert("ping".to_string());
        assert_eq!(cache.flow_stage(), TaskFlowStage::Submit);
    }

    /// `visible_slaves`：hidden 与未 ready 被过滤，`showID` 追加 `(id)`。
    #[test]
    fn visible_slaves_filters_and_labels() {
        let mut config = KoiConfig::default();
        config.slaveConfig.showID = true;
        config.slaveConfig.slaves = Some(vec![slave_yaml("bj", "北京", false), slave_yaml("hk", "香港", true)]);
        // 用纯函数版本：`visible_slaves` 会读进程级体检缓存，测试间会互相影响。
        let visible = visible_slaves_with(&config, None);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "bj");
        assert_eq!(visible[0].comment, "北京(bj)");

        // 关闭 showID → 不追加
        config.slaveConfig.showID = false;
        let visible = visible_slaves_with(&config, None);
        assert_eq!(visible[0].comment, "北京");
    }

    /// `healthCheck.showStatusStyle` / `autoHideOnFailure` 必须真正影响后端列表。
    #[test]
    fn visible_slaves_applies_health_check_style() {
        use koipy_core::types::ipcheck::{NetworkMetricResult, NetworkMetrics, NetworkStatus};

        let mut config = KoiConfig::default();
        config.slaveConfig.showID = false;
        config.slaveConfig.slaves = Some(vec![slave_yaml("bj", "北京", false), slave_yaml("hk", "香港", false)]);
        let metric = NetworkMetricResult {
            metrics: vec![
                NetworkMetrics {
                    id: "bj".to_string(),
                    status: NetworkStatus::DEAD.to_string(),
                    avg_rtt: 12.0,
                    url_test: 34.0,
                    ..NetworkMetrics::na()
                },
                NetworkMetrics {
                    id: "hk".to_string(),
                    status: "✅".to_string(),
                    avg_rtt: 20.0,
                    url_test: 56.0,
                    ..NetworkMetrics::na()
                },
            ],
            slaves: Vec::new(),
        };

        // number：前缀 `(url_test ms)`
        config.slaveConfig.healthCheck.showStatusStyle = "number".to_string();
        let visible = visible_slaves_with(&config, Some(&metric));
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].comment, "(34ms)北京");
        assert_eq!(visible[1].comment, "(56ms)香港");

        // emoji：前缀 status
        config.slaveConfig.healthCheck.showStatusStyle = "emoji".to_string();
        let visible = visible_slaves_with(&config, Some(&metric));
        assert_eq!(visible[0].comment, "❌北京");
        assert_eq!(visible[1].comment, "✅香港");

        // default：不加前缀
        config.slaveConfig.healthCheck.showStatusStyle = "default".to_string();
        let visible = visible_slaves_with(&config, Some(&metric));
        assert_eq!(visible[0].comment, "北京");

        // Only the backend ping determines automatic visibility.
        config.slaveConfig.healthCheck.autoHideOnFailure = true;
        let mut metric = metric;
        assert_eq!(visible_slaves_with(&config, Some(&metric)).len(), 2);
        metric.metrics[1].url_test = 0.0;
        metric.metrics[1].consecutive_failures = 1;
        assert_eq!(visible_slaves_with(&config, Some(&metric)).len(), 2);
        metric.metrics[1].consecutive_failures = 2;
        for latency in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            metric.metrics[1].url_test = latency;
            let visible = visible_slaves_with(&config, Some(&metric));
            assert_eq!(visible.len(), 1);
            assert_eq!(visible[0].id, "bj");
        }
        metric.metrics[1].url_test = 56.0;
        assert_eq!(visible_slaves_with(&config, Some(&metric)).len(), 2);

        // 无体检结果时不加前缀、也不隐藏
        let visible = visible_slaves_with(&config, None);
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].comment, "北京");
    }

    /// `SortSelector`：6 行，最后一行是 Close。
    #[test]
    fn sort_selector_layout() {
        let board = sort_selector_buttons(&pack());
        assert_eq!(board.len(), 6);
        assert_eq!(board[0].len(), 1);
        assert_eq!(board[0][0].callback_data, Api::SORT_ORIGIN);
        assert_eq!(board[1][0].callback_data, Api::SORT_RRTT);
        assert_eq!(board[1][1].callback_data, Api::SORT_RTT);
        assert_eq!(board[5][0].callback_data, Api::KEYBOARD_CLOSE);
    }

    /// `SlaveSelector`：内容回调是 `/api/gsid?c=<id>`，末行 Close。
    #[test]
    fn slave_selector_layout() {
        let visible = vec![
            VisibleSlave {
                id: "a".to_string(),
                comment: "甲".to_string(),
            },
            VisibleSlave {
                id: "b".to_string(),
                comment: "乙".to_string(),
            },
        ];
        let board = slave_selector_buttons(&pack(), &visible, 1);
        assert_eq!(board[0][0].callback_data, "/api/gsid?c=a");
        assert_eq!(board[1][0].callback_data, "/api/gsid?c=b");
        assert_eq!(board.last().unwrap()[0].callback_data, Api::KEYBOARD_CLOSE);
    }

    /// `SlaveMultiSelector`：选中项带 ✅，末行 Cancel + OKMulti。
    #[test]
    fn slave_multi_selector_marks_selected() {
        let visible = vec![
            VisibleSlave {
                id: "a".to_string(),
                comment: "甲".to_string(),
            },
            VisibleSlave {
                id: "b".to_string(),
                comment: "乙".to_string(),
            },
        ];
        let selected = BTreeSet::from(["b".to_string()]);
        let board = slave_multi_selector_buttons(&pack(), &visible, &selected, 1);
        assert_eq!(board[0][0].text, "甲");
        assert_eq!(board[1][0].text, "✅乙");
        let last = board.last().unwrap();
        assert_eq!(last[0].callback_data, Api::CANCEL);
        assert_eq!(last[1].callback_data, Api::SLAVE_MULTI_OK);
    }

    /// 脚本选择器：初始布局含 OKPage，回调布局非锁定含 TestAll/UDPType/Alive。
    #[test]
    fn script_selector_layouts() {
        let raw: Vec<String> = ["ping", "speed", "topo"].iter().map(|s| s.to_string()).collect();
        let selected = BTreeSet::new();

        let initial = script_selector_buttons_initial(&pack(), &raw, &selected, 1);
        assert_eq!(initial[0][0].callback_data, Api::OKPAGE);
        // 末行为 OKButton
        assert_eq!(initial.last().unwrap()[0].callback_data, Api::SCRIPT_OK);

        let cb = script_selector_buttons_callback(&pack(), &raw, &selected, 1, &BTreeSet::new());
        assert_eq!(cb[0][0].callback_data, Api::OKPAGE);
        // 倒数第二行是 Cancel + Reverse
        let cancel_row = &cb[cb.len() - 2];
        assert_eq!(cancel_row[0].callback_data, Api::CANCEL);
        assert_eq!(cancel_row[1].callback_data, Api::REVERSE);

        // 锁定页：只保留 selected 标记 + 导航行 + Cancel/OK
        let locked = script_selector_buttons_callback(&pack(), &raw, &selected, 1, &BTreeSet::from([1]));
        assert_eq!(locked[0][0].callback_data, "blank");
        assert_eq!(locked[2][0].callback_data, Api::CANCEL);
        assert_eq!(locked[2][1].callback_data, Api::SCRIPT_OK);
    }

    /// 提交回执文案：含任务名、测项数与空进度条；键盘只有「🛑中止测试」。
    ///
    /// 「实时渲染」按钮不在这里出现 —— 它要等后端真的开始测试、且条件满足时
    /// 才由 `SingleBackendProgressObserver::progress_keyboard` 补上。
    #[test]
    fn submission_receipt_shape() {
        let mut request = TaskRequest::default();
        request.task.site = "example.com".to_string();
        request.runtime.realtime = false;
        let text = submission_text(&pack(), &request);
        assert!(text.contains("example.com"));
        assert!(text.contains("[`"));
        assert!(text.contains("`]"));

        let board = submission_keyboard(&pack(), &request);
        assert_eq!(board.len(), 1, "只应有一行按钮");
        assert_eq!(board[0].len(), 1, "只应有中止按钮");
        assert_eq!(board[0][0].callback_data, Api::SPEED_STOP);

        // 即使 runtime.realtime=true 也不在回执上显示实时开关。
        request.runtime.realtime = true;
        let board = submission_keyboard(&pack(), &request);
        assert_eq!(board[0][0].callback_data, Api::SPEED_STOP);
    }

    /// Checks the exact text and layout of the submission receipt.
    #[test]
    fn submission_receipt_matches_python_byte_for_byte() {
        let mut request = TaskRequest::default();
        request.task.site = "ID-f0a90d07".to_string();
        for _ in 0..6 {
            request.items.push(koipy_core::types::items::ItemType::base());
        }
        let text = submission_text(&pack(), &request);

        let empty_bar = format!("[`{}`]", " ".repeat(20));
        let expected =
            format!("⏳任务提交成功，正在处理中......\n🎉任务名称: ID-f0a90d07\n🧵测试项: 6个\n\n{empty_bar}");
        assert_eq!(text, expected, "回执文案必须与原版逐字节一致");
        assert_eq!(text.len(), 121, "原版输出为 121 字节（UTF-8）");
    }

    /// `script_names` 排除 GEO_ITEMS。
    #[test]
    fn script_names_excludes_geo() {
        let mut config = KoiConfig::default();
        config.scriptConfig = Some(koipy_core::config::model::ScriptCfg {
            scripts: vec![
                koipy_core::config::model::Script {
                    name: "ping".to_string(),
                    ..Default::default()
                },
                koipy_core::config::model::Script {
                    name: "GEOIP_INBOUND".to_string(),
                    ..Default::default()
                },
            ],
        });
        assert_eq!(script_names(&config), vec!["ping".to_string()]);
    }

    fn texts() -> Vec<(&'static str, String)> {
        vec![
            ("test", "T".to_string()),
            ("analyze", "A".to_string()),
            ("speed", "S".to_string()),
            ("uspeed", "U".to_string()),
            ("full", "F".to_string()),
            ("ping", "P".to_string()),
            ("udptype", "D".to_string()),
        ]
    }

    fn cmd(name: &str) -> Command {
        Command {
            name: name.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn build_invite_options_keeps_builtin_order_then_custom_by_text() {
        let mut custom_z = cmd("zzz");
        custom_z.text = "Z".to_string();
        custom_z.rule = Some("r-z".to_string());
        let mut custom_a = cmd("aaa");
        custom_a.text = "A2".to_string();
        custom_a.rule = Some("r-a".to_string());
        // 没有 rule 的自定义指令被丢弃
        let commands = vec![cmd("custom-norule"), custom_z, custom_a];

        let options = build_invite_options(&commands, &texts());
        let names: Vec<&str> = options.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "test", "analyze", "speed", "uspeed", "full", "ping", "udptype", "aaa", "zzz"
            ],
            "内置在前保持顺序，自定义按 text 排序"
        );
        assert_eq!(options[7].text, "A2");
    }

    #[test]
    fn build_invite_options_skips_disabled_or_unattached() {
        let mut disabled = cmd("test");
        disabled.enable = false;
        let mut unattached = cmd("speed");
        unattached.attachToInvite = false;
        let options = build_invite_options(&[disabled, unattached], &texts());
        let names: Vec<&str> = options.iter().map(|o| o.name.as_str()).collect();
        assert!(!names.contains(&"test"));
        assert!(!names.contains(&"speed"));
        assert!(names.contains(&"analyze"));
    }

    #[test]
    fn configured_text_overrides_builtin_text() {
        let mut c = cmd("ping");
        c.text = "自定义 ping".to_string();
        let options = build_invite_options(&[c], &texts());
        let ping = options.iter().find(|o| o.name == "ping").unwrap();
        assert_eq!(ping.text, "自定义 ping");
    }

    #[test]
    fn get_invite_task_types_matches_option_names() {
        let types = get_invite_task_types(&[], &texts());
        assert_eq!(
            types,
            vec!["test", "analyze", "speed", "uspeed", "full", "ping", "udptype"]
        );
    }

    #[test]
    fn find_invite_command_normalizes_and_takes_last_match() {
        let commands = vec![cmd("/TEST"), cmd("test")];
        // 两个都规范化成 test → 后匹配者胜
        let found = find_invite_command(&commands, "test").unwrap();
        assert_eq!(found.name, "test");
        // 别名 topo → analyze
        let commands = vec![cmd("analyze")];
        assert!(find_invite_command(&commands, "topo").is_some());
        assert!(find_invite_command(&commands, "nope").is_none());
    }

    #[test]
    fn invite_item_selection_by_task_type() {
        let scripts = vec!["ping".to_string(), "GEOIP_INBOUND".to_string()];
        let none: Vec<Rule> = Vec::new();

        let ping = invite_item_selection("ping", &scripts, &none);
        assert!(ping.contains("TEST_PING_RTT"));
        assert!(ping.contains("TEST_PING_MAX_RTT"));
        assert!(!ping.contains("SPEED_AVERAGE"), "ping 不含测速项");

        let analyze = invite_item_selection("analyze", &scripts, &none);
        assert_eq!(
            analyze.iter().cloned().collect::<Vec<_>>(),
            vec!["GEOIP_INBOUND", "GEOIP_OUTBOUND"]
        );

        // test：脚本名（剔除 GEO_ITEMS）+ 两个 ping 项
        let test = invite_item_selection("test", &scripts, &none);
        assert!(test.contains("ping"));
        assert!(test.contains("TEST_PING_RTT"));
        assert!(!test.contains("GEOIP_INBOUND"), "GEO_ITEMS 已剔除");

        // full：同样是脚本名（剔除 GEO）+ 全量内置项
        let full = invite_item_selection("full", &scripts, &none);
        assert!(full.contains("SPEED_AVERAGE"));
        assert!(full.contains("UDP_TYPE"));

        // 未知类型 → 空
        assert!(invite_item_selection("nope", &scripts, &none).is_empty());
    }

    #[test]
    fn invite_keyboard_builds_deep_links() {
        let options = build_invite_options(&[], &texts());
        let board = invite_keyboard("mybot", "ABCD1234", &options, None).expect("应生成键盘");
        assert_eq!(board.len(), options.len(), "每个选项一行");
        assert_eq!(
            board[0][0].url.as_deref(),
            Some("https://t.me/mybot?start=ABCD1234_test_default")
        );
        assert!(board[0][0].callback_data.is_empty(), "URL 按钮不带 callback_data");
        assert_eq!(board[0][0].text, "T");

        // 附加参数拼进深链尾部
        let extra = vec!["a".to_string(), "b".to_string()];
        let board = invite_keyboard("mybot", "K", &options, Some(&extra)).expect("应生成键盘");
        assert_eq!(
            board[1][0].url.as_deref(),
            Some("https://t.me/mybot?start=K_analyze_a_b")
        );

        assert!(invite_keyboard("", "K", &options, None).is_err());
    }

    #[test]
    fn invite_item_selection_prefers_rule_script() {
        let scripts = vec!["ping".to_string()];
        let rules = vec![Rule {
            name: Some("myrule".to_string()),
            script: vec!["s1".to_string(), "s2".to_string()],
            ..Default::default()
        }];
        let selected = invite_item_selection("myrule", &scripts, &rules);
        assert_eq!(selected.iter().cloned().collect::<Vec<_>>(), vec!["s1", "s2"]);
        // 规则存在但 script 为空 → 空集（不回落任务类型分支）
        let rules = vec![Rule {
            name: Some("empty".to_string()),
            ..Default::default()
        }];
        assert!(invite_item_selection("empty", &scripts, &rules).is_empty());
    }
}
