//! 数据模型：列数据与单元格值，对应 Python `export.py` 里松散的 `dict`/嵌套 `list`。

/// 单元格值。Python 侧是任意标量或嵌套列表；调用方负责先按 Python 的
/// `str()` 语义字符串化（数字：`3` → `"3"`、`3.0` → `"3.0"`）。
#[derive(Debug, Clone, PartialEq)]
pub enum CellValue {
    /// 单后端标量（或已是字符串的任意值）。
    Scalar(String),
    /// 多后端嵌套列表（Pro 系列使用）。
    Nested(Vec<String>),
}

impl CellValue {
    pub fn scalar(s: impl Into<String>) -> Self {
        CellValue::Scalar(s.into())
    }

    pub fn nested<I: IntoIterator<Item = S>, S: Into<String>>(items: I) -> Self {
        CellValue::Nested(items.into_iter().map(Into::into).collect())
    }

    /// Python `str(value)` 的展示形态（用于比较/绘制的统一入口）。
    pub fn display(&self) -> String {
        match self {
            CellValue::Scalar(s) => s.clone(),
            // 对应 Python `str(list)`：元素 repr 带单引号（布局与渲染共用该形态）。
            CellValue::Nested(items) => format!(
                "[{}]",
                items.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ")
            ),
        }
    }

    /// 对应 `_pick_representative_value`：优先取第一个有意义的占位外值。
    ///
    /// 返回 `None` 表示整格为占位符，调用方使用 `default`。
    pub fn pick_representative(&self) -> Option<String> {
        const PLACEHOLDERS: [&str; 3] = ["", "-", "N/A"];
        match self {
            CellValue::Scalar(text) => {
                let text = text.trim();
                Some(text.to_string()).filter(|t| !t.is_empty())
            }
            CellValue::Nested(list) => {
                for v in list {
                    let text = v.trim();
                    if !PLACEHOLDERS.contains(&text) {
                        return Some(text.to_string());
                    }
                }
                for v in list {
                    let text = v.trim();
                    if !text.is_empty() {
                        return Some(text.to_string());
                    }
                }
                None
            }
        }
    }

    /// 对应 `_pick_compare_value`：分组比较用的稳定值。
    pub fn pick_compare(&self) -> String {
        let text = self.pick_representative().unwrap_or_else(|| "-".to_string());
        if ["", "-", "N/A"].contains(&text.as_str()) {
            "-".to_string()
        } else {
            text
        }
    }

    /// 取嵌套列表（若该格是嵌套结构）。
    pub fn as_nested(&self) -> Option<&[String]> {
        match self {
            CellValue::Nested(items) => Some(items),
            CellValue::Scalar(_) => None,
        }
    }
}

/// 有序列表：键 → 列数据。对应 Python 侧 `dict`（保持插入序）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InfoTable {
    entries: Vec<(String, Vec<CellValue>)>,
}

impl InfoTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: impl Into<String>, column: Vec<CellValue>) {
        let key = key.into();
        if let Some(slot) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = column;
        } else {
            self.entries.push((key, column));
        }
    }

    pub fn get(&self, key: &str) -> Option<&Vec<CellValue>> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Vec<CellValue>> {
        self.entries.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.iter().map(|(k, _)| k)
    }

    pub fn iter(&self) -> impl Iterator<Item = &(String, Vec<CellValue>)> {
        self.entries.iter()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn remove(&mut self, key: &str) -> Option<Vec<CellValue>> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        Some(self.entries.remove(pos).1)
    }

    /// 在指定键之后插入新列（KoiDrawPro/Topo* Pro 注入后端名列用）。
    pub fn insert_after(&mut self, after: &str, key: impl Into<String>, column: Vec<CellValue>) {
        let pos = self
            .entries
            .iter()
            .position(|(k, _)| k == after)
            .map(|p| p + 1)
            .unwrap_or(self.entries.len());
        self.entries.insert(pos, (key.into(), column));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn pick_representative() {
        assert_eq!(CellValue::scalar("x").pick_representative().unwrap(), "x");
        assert_eq!(
            CellValue::nested(["N/A", "-", "3.2ms"]).pick_representative().unwrap(),
            "3.2ms"
        );
        assert_eq!(CellValue::nested(["N/A", ""]).pick_representative().unwrap(), "N/A");
        assert_eq!(CellValue::scalar("-").pick_representative(), Some("-".to_string()));
        assert_eq!(CellValue::scalar("").pick_representative(), None);
        assert_eq!(CellValue::nested(Vec::<String>::new()).pick_representative(), None);
    }

    #[test]
    fn pick_compare_normalizes_placeholders() {
        assert_eq!(CellValue::scalar("N/A").pick_compare(), "-");
        assert_eq!(CellValue::scalar("ok").pick_compare(), "ok");
    }

    #[test]
    fn table_order_preserved() {
        let mut t = InfoTable::new();
        t.insert("a", vec![CellValue::scalar("1")]);
        t.insert("b", vec![CellValue::scalar("2")]);
        t.insert_after("a", "c", vec![CellValue::scalar("3")]);
        let keys: Vec<_> = t.keys().cloned().collect();
        assert_eq!(keys, vec!["a", "c", "b"]);
        assert_eq!(t.remove("c").unwrap().len(), 1);
        assert_eq!(t.len(), 2);
    }
}
