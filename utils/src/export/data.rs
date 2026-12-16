//! Represents report tables and selects values from grouped measurements.

use std::borrow::Cow;

/// Display value for one report cell.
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

    /// Formats the cell value for display.
    pub fn display(&self) -> String {
        self.display_text().into_owned()
    }

    pub(super) fn display_text(&self) -> Cow<'_, str> {
        match self {
            CellValue::Scalar(s) => Cow::Borrowed(s),
            CellValue::Nested(items) if items.is_empty() => Cow::Borrowed("[]"),
            CellValue::Nested(items) => Cow::Owned(format!("['{}']", items.join("', '"))),
        }
    }

    /// Returns the first value that is not a placeholder.
    pub fn pick_representative(&self) -> Option<String> {
        self.representative().map(str::to_owned)
    }

    pub(super) fn representative(&self) -> Option<&str> {
        match self {
            CellValue::Scalar(s) => Some(s.trim()).filter(|s| !s.is_empty()),
            CellValue::Nested(list) => {
                let mut fallback = None;
                for text in list.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    if !matches!(text, "-" | "N/A") {
                        return Some(text);
                    }
                    fallback.get_or_insert(text);
                }
                fallback
            }
        }
    }

    /// Selects a stable value for comparing grouped cells.
    pub fn pick_compare(&self) -> String {
        self.compare_key().to_owned()
    }

    fn compare_key(&self) -> &str {
        normalized(self.representative().unwrap_or("-"))
    }

    pub(super) fn backends_agree(&self) -> bool {
        match self {
            CellValue::Scalar(_) => true,
            CellValue::Nested(items) => items.split_first().is_some_and(|(first, rest)| {
                let key = normalized(first);
                rest.iter().all(|s| normalized(s) == key)
            }),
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

fn normalized(text: &str) -> &str {
    match text.trim() {
        "" | "-" | "N/A" => "-",
        other => other,
    }
}

/// Stores each row's distance to the start and end of its merge group.
#[derive(Default)]
pub(super) struct MergeRuns(Vec<(usize, usize)>);

impl MergeRuns {
    pub(super) fn display(cells: &[CellValue]) -> Self {
        Self::from_keys(cells.iter().map(CellValue::display_text))
    }

    pub(super) fn grouped(cells: &[CellValue]) -> Self {
        Self::from_keys(cells.iter().map(CellValue::compare_key))
    }

    fn from_keys<T: PartialEq>(keys: impl ExactSizeIterator<Item = T>) -> Self {
        let mut rows = Vec::with_capacity(keys.len());
        let mut keys = keys.peekable();
        while let Some(key) = keys.next() {
            let mut last = 0;
            while keys.next_if_eq(&key).is_some() {
                last += 1;
            }
            rows.extend((0..=last).map(|left| (left, last - left)));
        }
        Self(rows)
    }

    pub(super) fn at(&self, row: usize) -> (usize, usize) {
        self.0.get(row).or_else(|| self.0.last()).copied().unwrap_or_default()
    }
}

/// Tabular data used to render a report.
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

    pub(super) fn into_entries(self) -> Vec<(String, Vec<CellValue>)> {
        self.entries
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
    fn merge_runs_match_adjacent_counts() {
        use crate::export::helper::count_continuous_elements;
        let cells = [
            CellValue::scalar(""),
            CellValue::scalar("N/A"),
            CellValue::nested(["-", " "]),
            CellValue::scalar("a"),
            CellValue::nested(["N/A", " a "]),
            CellValue::scalar("b"),
            CellValue::scalar("a"),
            CellValue::scalar("a"),
            CellValue::scalar("a"),
        ];
        let display = MergeRuns::display(&cells);
        let grouped = MergeRuns::grouped(&cells);
        let printed = ["", "N/A", "['-', ' ']", "a", "['N/A', ' a ']", "b", "a", "a", "a"];
        let compared = ["-", "-", "-", "a", "a", "b", "a", "a", "a"];
        for i in 0..=cells.len() {
            assert_eq!(display.at(i), count_continuous_elements(&printed, i));
            assert_eq!(grouped.at(i), count_continuous_elements(&compared, i));
        }
        assert_eq!(MergeRuns::grouped(&[]).at(0), (0, 0));
        assert!(cells[2].backends_agree());
        assert!(!cells[4].backends_agree());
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
