//! 选择器状态机（对应 Python `selector.py` 的可离线复刻部分）。
//!
//! 与原版的差异（架构优化，行为不变）：原版把「按钮状态」存在
//! `ACCEPT_CACHE[msg_key]` 字典里，回调处理函数之间靠隐式的缓存形状传递状态；
//! 这里收敛成显式的 [`SelectionCache`] 结构体 + 纯转移函数，
//! Telegram I/O 留在 telegram 层。转移语义逐条对照原版实现。

use std::collections::{BTreeMap, BTreeSet};

use koipy_core::config::ParsedSlave;
use koipy_core::config::model::{Command, KoiConfig, Rule};
use koipy_core::localization::LanguagePack;
use koipy_core::types::items::GEO_ITEMS;

use crate::miaospeed::task_types::TaskRequest;
use crate::query::api::Api;
use crate::query::keyboard::{InlineButton, PageLang, page_frame};

/// 内置任务类型（原版 `BUILTIN_TASK_TYPES`）。
pub const BUILTIN_TASK_TYPES: &[&str] = &["test", "analyze", "speed", "uspeed", "full", "ping", "udptype"];

/// 任务名别名（原版 `INVITE_TASK_ALIASES`）。
pub const INVITE_TASK_ALIASES: &[(&str, &str)] = &[("topo", "analyze")];

/// guest 任务机的阶段（原版 `GuestInlineSelector.next_stage`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestStage {
    Slave,
    Sort,
    Script,
    Ready,
}

impl GuestStage {
    /// 阶段名（对应原版 `selecting_<stage>` 字符串的后缀）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Slave => "slave",
            Self::Sort => "sort",
            Self::Script => "script",
            Self::Ready => "ready",
        }
    }

    /// 下一个阶段：无 slaves → 选后端；无排序 → 选排序；无 items → 选脚本；
    /// 否则就绪。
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

/// 排序选项目录（原版 `SortOptionCatalog`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortOption {
    pub guest_key: &'static str,
    pub normal_key: &'static str,
    /// 写入 `request.runtime.sort` 的规范值（原版 `SortType.ORIGIN` 等字符串）。
    pub value: &'static str,
    /// 按钮文案在语言包里的键（原版 `SortOption.text = lang.b_origin` 等）。
    pub text_key: &'static str,
}

/// 原版 `SortOptionCatalog.OPTIONS`（顺序敏感，`resolve_guest` 按 guest_key 线性查找）。
/// `value` 逐字对照 `SortType` 常量（中文串即存储值）。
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

/// guest 键 → 规范排序值（原版 `resolve_guest`；找不到时 panic —— 原版 `next()`
/// 在 StopIteration 时同样炸，这里如实对齐为 unreachable）。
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

/// 邀请任务名规范化（原版 `normalize_invite_task_name`）：
/// 非 str → 空串；去首尾空白、去前导 `/`、小写、应用别名。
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

// ---------------------------------------------------------------------------
// 邀请（原版 `selector.py` 的 `InviteOption` / `build_invite_options` /
// `get_invite_task_types` / `find_invite_command`，以及 `invite.py::get_invite_item`）
// ---------------------------------------------------------------------------

/// 一个邀请选项（原版 `InviteOption`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteOption {
    pub name: String,
    pub text: String,
    pub rule: Option<String>,
}

/// 内置任务类型的默认按钮文案（原版 `_invite_builtin_texts`）。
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

/// 已配置指令按规范化名索引（原版 `_configured_invite_commands`）。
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

/// 对应 `build_invite_options`：内置类型在前（保持 `BUILTIN_TASK_TYPES` 顺序），
/// 自定义指令按 `text` 排序追加。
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
        // 自定义指令必须挂在规则上（原版 `if not rule: continue`）。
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

/// 对应 `get_invite_task_types`。
pub fn get_invite_task_types(commands: &[Command], builtin_texts: &[(&str, String)]) -> Vec<String> {
    build_invite_options(commands, builtin_texts)
        .into_iter()
        .map(|option| option.name)
        .collect()
}

/// 对应 `find_invite_command`：按规范化名匹配，**后匹配者胜**（原版循环不 break）。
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

/// 邀请任务类型 → 预选测项（原版 `invite.py::get_invite_item`）。
///
/// `script_names` 对应 `CONFIG.scriptConfig.scripts` 的名字列表（内部先剔除 `GEO_ITEMS`），
/// `rules` 对应 `CONFIG.rules`。命中规则时用规则自己的 `script`，否则按任务类型预置。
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

/// 邀请深链键盘（原版 `Invite.gen_keyboard`）。
///
/// 每个选项一行，URL 形如 `https://t.me/<bot>?start=<key>_<name>_<params...>`；
/// 没有附加参数时用 `_default` 占位。`username` 为空时返回 `Err`
/// （原版此处抛 `ValueError`，文案即 `invite_3` 之外的固定中文串）。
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

/// 按钮选择状态（原版 `ACCEPT_CACHE[msg_key]` 字典的显式化）。///
/// 字段与原版 `msg_cache` 的键一一对应：`selected` / `locked` / `slaves` /
/// `slave` / `sort` / `page` / `slave_options` / `script_page` / `slave_page` /
/// `suburl` / `invite`，外加本仓把 `SLAVE_REQ_CACHE[msg_key]` 一并收敛进
/// [`Self::request`]（原版两者是分开的两张表，同一 msg_key 关联）。
///
/// 注意：不再派生 `PartialEq/Eq`（内含 [`TaskRequest`]）。
#[derive(Debug, Clone, Default)]
pub struct SelectionCache {
    /// 已勾选的脚本名（原版 `selected`，Python set → BTreeSet 保证顺序）。
    pub selected: BTreeSet<String>,
    /// 已「本页提交」锁定的页码（原版 `locked`）。
    pub locked: BTreeSet<i64>,
    /// 多选后端 id 列表（原版 `slaves`，保持插入序）。
    pub slaves: Vec<String>,
    /// 单选后端 id（原版 `slave`；键不存在时为 `None`）。
    pub slave: Option<String>,
    /// 排序值（原版 `sort`；键不存在时为 `None`）。
    pub sort: Option<String>,
    /// 脚本选择页码（原版 `page`）。
    pub page: Option<i64>,
    /// 可见后端选项快照（原版 `slave_options`）。
    pub slave_options: Vec<String>,
    /// guest 流程的脚本翻页页码（原版 `script_page`）。
    pub script_page: i64,
    /// guest 流程的后端翻页页码（原版 `slave_page`）。
    pub slave_page: i64,
    /// 预取的订阅原始数据（原版 `suburl`）。
    pub suburl: Option<Vec<u8>>,
    /// 是否 invite 流程（原版 `invite` 键）。
    pub invite: bool,
    /// 邀请目标用户 ID（会话键；无回复时是发起人自己）。
    pub invite_target_uid: Option<i64>,
    /// 待提交的任务请求（原版 `SLAVE_REQ_CACHE[msg_key]`）。
    pub request: Option<TaskRequest>,
}

/// `process()` 的下一步阶段（原版 `"slave"/"sort"/"selected" not in msg_cache` 链）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskFlowStage {
    Slave,
    Sort,
    Script,
    Submit,
}

impl SelectionCache {
    /// 按原版优先级推导下一步：无后端 → 选后端；无排序 → 选排序；
    /// 无选中脚本 → 选脚本；否则直接提交。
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

    /// 切换脚本勾选状态（原版 `ScriptSelector.toggle`）。
    pub fn toggle_script(&mut self, script_name: &str) {
        if !self.selected.remove(script_name) {
            self.selected.insert(script_name.to_string());
        }
    }

    /// 锁定当前页（原版 `select_page_ok` 把分页行解析出的页码加入 locked）。
    pub fn lock_page(&mut self, page: i64) {
        self.locked.insert(page);
    }

    /// 多选后端：切换勾选（原版 `SlaveMultiSelector.accept`，保持插入序去重）。
    pub fn toggle_slave(&mut self, slave_id: &str) {
        if let Some(pos) = self.slaves.iter().position(|s| s == slave_id) {
            self.slaves.remove(pos);
        } else {
            self.slaves.push(slave_id.to_string());
        }
    }

    /// guest 阶段机：按下标切换后端（原版 `GuestInlineSelector._handle_slave`，
    /// 越界时返回 None 由调用方应答 query_not_found）。
    pub fn guest_toggle_slave_at(&mut self, index: usize) -> Option<()> {
        let slave_id = self.slave_options.get(index)?.clone();
        self.toggle_slave(&slave_id);
        Some(())
    }

    /// guest 阶段机：quick 动作（reverse/all/预设）对 selected 的改写 +
    /// 是否推进阶段（原版 `_handle_script` 的 `q:` 分支）。
    ///
    /// 返回 `Some(advance)`；未知 quick 键为 `Some(false)`（无推进）。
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

/// 多选校验策略（原版 `SlaveSelectionPolicy.validate`）：
/// 空选择 → 错误提示；standard license 下最多取前 3 个（截断，不报错）。
///
/// 返回 `Err(alert_text)` 表示要弹 alert；`Ok(list)` 为校验后的选择。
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

/// 计算 guest 脚本视图的分页（原版 `_script_view` 的页码与可见区间逻辑；
/// PAGE_SIZE = 10）。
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

/// 用 `page_frame` 风格构建 guest 脚本按钮矩阵（原版 `_script_view` 的 rows）。
///
/// 返回的按钮矩阵不含底部操作行（Cancel/OK 等由调用方按 lang 拼），
/// callback 前缀使用 guest URI 形式。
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

// ---------------------------------------------------------------------------
// 可见后端目录（原版 `TaskSelectionCatalog`）
// ---------------------------------------------------------------------------

/// 一个可展示的后端（原版 `visible_slaves()` 返回的 `Slave` 元素的相关字段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleSlave {
    pub id: String,
    pub comment: String,
}

/// 取语言包一条文案，缺失时用兜底值（原版 dataclass 字段默认值）。
fn pack_text(pack: &LanguagePack, key: &str, fallback: &str) -> String {
    pack.get(key)
        .map(str::to_string)
        .unwrap_or_else(|| fallback.to_string())
}

/// 原子按钮：语言包文案 + 固定 callback（原版各 `AtomicButton` 子类）。
fn atomic(pack: &LanguagePack, key: &str, fallback: &str, callback: &str) -> InlineButton {
    InlineButton::localized(&pack_text(pack, key, fallback), callback)
}

/// 原版 `TaskSelectionCatalog.script_names()`：配置脚本里排除 GEO_ITEMS 后的名字。
pub fn script_names(config: &KoiConfig) -> Vec<String> {
    config
        .scripts()
        .iter()
        .map(|s| s.name.clone())
        .filter(|name| !GEO_ITEMS.contains(&name.as_str()))
        .collect()
}

/// 原版 `TaskSelectionCatalog.visible_slaves()`：配置里所有未 hidden 且 ready 的后端，
/// comment 先按最近一次体检结果加状态前缀（`healthCheck.showStatusStyle`），
/// 再按 `slaveConfig.showID` 追加 `(id)`。
pub fn visible_slaves(config: &KoiConfig) -> Vec<VisibleSlave> {
    visible_slaves_with(config, crate::cache::latest_check_slave().as_ref())
}

/// [`visible_slaves`] 的纯函数版本（体检结果由调用方注入，便于离线单测）。
///
/// 对应原版 `NetworkMetricResult.resolve_slave_list(CONFIG.slaveConfig)`：
/// - `showStatusStyle`：`number` → 前缀 `(url_test ms)`；`emoji` → 前缀 `status`；
///   `default`（及其它值）→ 不加前缀；
/// - `autoHideOnFailure`：状态是 `DEAD`/`INVAILD` 时把该后端隐藏。
///
/// 前缀只在「有体检结果 + status 非空 + avg_rtt 非 0」时生效（与原版条件一致）。
pub fn visible_slaves_with(
    config: &KoiConfig,
    metric: Option<&koipy_core::types::ipcheck::NetworkMetricResult>,
) -> Vec<VisibleSlave> {
    let show_id = config.slaveConfig.showID;
    let health = &config.slaveConfig.healthCheck;
    let mut out = Vec::new();
    for parsed in config.slaveConfig.parsed_slaves() {
        let (id, comment, mut hidden, ready) = match &parsed {
            ParsedSlave::MiaoSpeed(s) => (s.id.clone().unwrap_or_default(), s.comment.clone(), s.hidden, s.ready()),
            ParsedSlave::AiohttpWs(s) => (
                s.id.clone().unwrap_or_default(),
                s.comment.clone(),
                s.hidden,
                !(s.id.is_none() || s.r#type.is_none() || s.address.is_none() || s.token.is_none()),
            ),
        };
        let mut comment = comment;
        if let Some(metrics) = metric
            && let Some(current) = metrics.metrics.iter().find(|m| m.id == id)
            && !current.status.is_empty()
            && current.avg_rtt != 0.0
        {
            match health.showStatusStyle.as_str() {
                "number" => comment = format!("({}ms){comment}", current.url_test as i64),
                "emoji" => comment = format!("{}{comment}", current.status),
                _ => {}
            }
            if health.autoHideOnFailure
                && (current.status == koipy_core::types::ipcheck::NetworkStatus::DEAD
                    || current.status == koipy_core::types::ipcheck::NetworkStatus::INVAILD)
            {
                hidden = true;
            }
        }
        if hidden || !ready {
            continue;
        }
        if show_id {
            comment.push_str(&format!("({id})"));
        }
        out.push(VisibleSlave { id, comment });
    }
    out
}

// ---------------------------------------------------------------------------
// 选择器页面构造（对应各 `BaseSelector.update` / `update_from_callback`）
// ---------------------------------------------------------------------------

/// 聊天/guest 共用的排序按钮版式（原版 `SortSelector.update` 的矩阵）。
///
/// 这是「一份版式、两处使用」：普通消息 `SortSelector.update` 与 guest
/// `_sort_view` 都用它，区别只在按钮的 callback 前缀与末行按钮（关闭页 / 取消）。
///
/// 原版两条路径各自手写矩阵，实际版式并不相同（guest 是按 `SortOptionCatalog.OPTIONS`
/// 原序两两配对），这里统一成聊天路径的版式 —— 见 `docs/compat/known-issues.md`
/// 的 FIX-006。
pub fn sort_option_rows(pack: &LanguagePack, callback: impl Fn(&SortOption) -> String) -> Vec<Vec<InlineButton>> {
    // 这里的 `normal_key` 全是下面字面量里写死的，`SORT_OPTIONS` 必含其一，
    // 找不到时退回空文案（与旧实现一致，不 panic）。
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

/// `SortSelector.update()` 的按钮矩阵。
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

/// `SlaveSelector.update()` / `update_from_callback()` 的按钮矩阵。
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

/// `SlaveMultiSelector.update()` / `update_from_callback()` 的按钮矩阵。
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

/// 脚本按钮矩阵的公共内容部分（`ScriptSelector.update` / `update_from_callback` 的 page_frame）。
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

/// `ScriptSelector.update()`（初始 build）的按钮矩阵。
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

/// `ScriptSelector.update_from_callback()` 的按钮矩阵（回调触发的重绘）。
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

// ---------------------------------------------------------------------------
// 提交回执（对应 `submit.py::_submission_text` / `_submission_keyboard`）
// ---------------------------------------------------------------------------

/// 原版 `TaskSubmissionService._submission_text`。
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

/// 原版 `TaskSubmissionService._submission_keyboard` 的**中止按钮**部分。
///
/// 与原版的差异（负责人 2026-10-31 要求）：提交回执**不再**带「实时渲染」按钮。
/// 原版从提交那一刻就显示实时开关，但此时后端还没开始测、实时渲染根本无从谈起；
/// 现在改为「后端真的开始测试（第一条进度帧）+ 条件满足」时才由
/// `SingleBackendProgressObserver::progress_keyboard` 补上该按钮。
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

        // autoHideOnFailure：DEAD 的后端被隐藏
        config.slaveConfig.healthCheck.autoHideOnFailure = true;
        let visible = visible_slaves_with(&config, Some(&metric));
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "hk");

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

    /// 回执文案与 Python 原版**逐字节**一致（含所有换行）。
    ///
    /// 期望值取自原版 `TaskSubmissionService._submission_text` 的实际输出
    /// （`python -c` 用同一份 `zh-CN.yml` 跑出来的 repr，121 字节）。
    ///
    /// 关键点（容易在重构时被"顺手修掉"）：
    /// - `task-name` / `items` 在语言包里是**多行 YAML 标量**
    ///   （`task-name: '` + 空行 + `  🎉任务名称: '`），按 YAML 折叠规则解析成
    ///   `"\n🎉任务名称: "` —— 也就是**每个字段自带一个前置换行**。
    ///   所以文案里"任务名称""测试项"各占一行，靠的是这个前导 `\n`，而不是拼接处的换行。
    /// - 进度条之前是 `\n\n`（一个空行），不能少成一个 `\n`。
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

    // ---------------- 邀请辅助（selector.py::build_invite_options 等） ----------------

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

        // 没有用户名 → Err（原版抛 ValueError）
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
