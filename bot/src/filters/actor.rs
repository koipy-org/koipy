//! 用户身份判定，对应 Python `bot/check.py` 的 `_split_actor_config` /
//! `_actor_identity` / `is_admin_actor` / `is_user_actor` / `is_member_actor` /
//! `is_actor_in`（原版读取全局 CONFIG，这里改为显式传入配置切片，保持纯函数）。

use std::collections::HashSet;

use serde_yaml::Value;

/// 把 ID/用户名混合配置列表拆成 `{int id}` 与 `{小写用户名}`，兼容数字字符串。
///
/// 与原版一致的两处细节：
/// - Python 里 `bool` 是 `int` 的子类，`admin: [true]` 会被当成 ID `1`，这里照搬；
/// - `str.isdigit()` 只按 ASCII 数字近似（全角/Unicode 数字在原版里会走 `int()`，
///   实际配置不会出现，见报告）。
pub fn split_actor_config(values: &[Value]) -> (HashSet<i64>, HashSet<String>) {
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for v in values {
        match v {
            Value::Number(n) => {
                if let Some(id) = n.as_i64() {
                    ids.insert(id);
                }
            }
            // Python: isinstance(True, int) == True
            Value::Bool(b) => {
                ids.insert(i64::from(*b));
            }
            Value::String(s) => {
                let stripped = s.trim();
                if !stripped.is_empty() && stripped.chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(id) = stripped.parse::<i64>() {
                        ids.insert(id);
                    }
                } else if !stripped.is_empty() {
                    names.insert(stripped.to_lowercase());
                }
            }
            _ => {}
        }
    }
    (ids, names)
}

/// 把 actor 的 ID/用户名归一为可比较的集合。
pub fn actor_identity(actor_id: Option<i64>, username: Option<&str>) -> (HashSet<i64>, HashSet<String>) {
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    if let Some(id) = actor_id {
        ids.insert(id);
    }
    if let Some(name) = username.map(str::trim).filter(|s| !s.is_empty()) {
        names.insert(name.to_lowercase());
    }
    (ids, names)
}

fn actor_hits_config(config: &[Value], actor_id: Option<i64>, username: Option<&str>) -> bool {
    let (ids, names) = actor_identity(actor_id, username);
    let (cfg_ids, cfg_names) = split_actor_config(config);
    !ids.is_disjoint(&cfg_ids) || !names.is_disjoint(&cfg_names)
}

/// 判断 actor 是否为管理员（ID 或用户名，大小写不敏感）。
///
/// `actor_id` 传 `None` 时等价于原版 `get_tgid` 兜底出的 `-1` 之外「无发送者」
/// 的情形（调用方也可以直接传 `-1`，两种写法行为一致，只要 `-1` 不在配置里）。
pub fn is_admin_actor(admin: &[Value], actor_id: i64, username: Option<&str>) -> bool {
    actor_hits_config(admin, Some(actor_id), username)
}

/// 判断 actor 是否在授权用户列表。
pub fn is_user_actor(user: &[Value], actor_id: i64, username: Option<&str>) -> bool {
    actor_hits_config(user, Some(actor_id), username)
}

/// 判断 actor 是否为授权成员（管理员或授权用户）。
pub fn is_member_actor(admin: &[Value], user: &[Value], actor_id: i64, username: Option<&str>) -> bool {
    is_admin_actor(admin, actor_id, username) || is_user_actor(user, actor_id, username)
}

/// 通用判断：actor 是否命中任意 ID/用户名列表。
pub fn is_actor_in(values: &[Value], actor_id: Option<i64>, username: Option<&str>) -> bool {
    actor_hits_config(values, actor_id, username)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_yaml::Value as Yaml;

    fn vals(list: &[&str]) -> Vec<Value> {
        list.iter()
            .map(|s| serde_yaml::from_str::<Yaml>(s).unwrap_or_else(|e| panic!("fixture 解析失败: {e}")))
            .collect()
    }

    #[test]
    fn splits_ids_digit_strings_and_names() {
        let cfg = vals(&["12345", "67890", "admin", "Alice", "  Bob  ", "007"]);
        let (ids, names) = split_actor_config(&cfg);
        assert!(ids.contains(&12345) && ids.contains(&67890) && ids.contains(&7));
        assert_eq!(ids.len(), 3);
        assert!(names.contains("admin") && names.contains("alice") && names.contains("bob"));
        assert_eq!(names.len(), 3);
    }

    #[test]
    fn bool_is_treated_as_int_like_python() {
        let cfg = vals(&["true"]);
        let (ids, _) = split_actor_config(&cfg);
        assert!(ids.contains(&1), "Python isinstance(True, int) 为真，照搬");
    }

    #[test]
    fn float_values_are_skipped() {
        let cfg = vals(&["1.5"]);
        let (ids, names) = split_actor_config(&cfg);
        assert!(ids.is_empty() && names.is_empty());
    }

    #[test]
    fn username_matching_is_case_insensitive() {
        let cfg = vals(&["Alice"]);
        assert!(is_admin_actor(&cfg, -1, Some("ALICE")));
        assert!(is_admin_actor(&cfg, -1, Some("  alice ")));
        assert!(!is_admin_actor(&cfg, -1, Some("alice2")));
    }

    #[test]
    fn digit_string_actor_id_matches_int_config() {
        let cfg = vals(&["12345"]);
        assert!(is_actor_in(&cfg, Some(12345), None));
        assert!(!is_actor_in(&cfg, Some(54321), None));
    }

    #[test]
    fn member_is_admin_or_user() {
        let admin = vals(&["1"]);
        let user = vals(&["2"]);
        assert!(is_member_actor(&admin, &user, 1, None));
        assert!(is_member_actor(&admin, &user, 2, None));
        assert!(!is_member_actor(&admin, &user, 3, None));
    }
}
