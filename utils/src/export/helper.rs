//! 对应 `utils/helper.py` 中绘图用到的两个纯函数：`atof` 与 `count_continuous_elements`。

/// 对应 `AutoMata2`：逐字符状态机解析浮点数，非法字符截断。
///
/// 与原版一致：前导空白可跳过、首个符号位有效、第二个 `.` 进入 end 态、
/// 非法字符直接进入 end 态（后续数字不再累计）。
struct Automata2 {
    state: &'static str,
    integer_part: i64,
    fractional_part: i64,
    fractional_scale: i64,
    sign: i64,
}

impl Automata2 {
    fn new() -> Self {
        Self {
            state: "start",
            integer_part: 0,
            fractional_part: 0,
            fractional_scale: 1,
            sign: 1,
        }
    }

    /// 返回列索引：空白/符号/数字/点/其它。
    fn update_status(c: char) -> usize {
        if c.is_whitespace() {
            0
        } else if c == '+' || c == '-' {
            1
        } else if c.is_ascii_digit() {
            2
        } else if c == '.' {
            3
        } else {
            4
        }
    }

    fn get(&mut self, c: char) {
        const TABLE: [[&str; 5]; 6] = [
            // start
            ["start", "sign", "integer", "dot", "end"],
            // sign
            ["end", "end", "integer", "dot", "end"],
            // integer
            ["end", "end", "integer", "dot", "end"],
            // dot
            ["end", "end", "fraction", "end", "end"],
            // fraction
            ["end", "end", "fraction", "end", "end"],
            // end
            ["end", "end", "end", "end", "end"],
        ];
        const ROWS: [&str; 6] = ["start", "sign", "integer", "dot", "fraction", "end"];
        let row = ROWS.iter().position(|s| *s == self.state).unwrap_or(5);
        let col = Self::update_status(c);
        self.state = TABLE[row][col];
        match self.state {
            "integer" => {
                self.integer_part = self.integer_part * 10 + i64::from(c as u8 - b'0');
            }
            "fraction" => {
                self.fractional_part = self.fractional_part * 10 + i64::from(c as u8 - b'0');
                self.fractional_scale *= 10;
            }
            "sign" => {
                if c == '-' {
                    self.sign = -1;
                }
            }
            _ => {}
        }
    }
}

/// 对应 `helper.atof`：宽松的字符串转浮点。
///
/// 输入若本身是数字（调用方已在 `CellValue` 层面字符串化）不适用；
/// 这里只处理字符串形态。非法输入返回 0.0（状态机天然如此）。
pub fn atof(string: &str) -> f64 {
    let mut auto = Automata2::new();
    for c in string.chars() {
        auto.get(c);
    }
    auto.sign as f64 * (auto.integer_part as f64 + auto.fractional_part as f64 / auto.fractional_scale as f64)
}

/// 对应 `helper.count_continuous_elements`：统计 `list[index]` 左右连续相等的元素数。
pub fn count_continuous_elements<T: PartialEq>(l1: &[T], index: usize) -> (usize, usize) {
    if l1.is_empty() {
        return (0, 0);
    }
    let index = index.min(l1.len() - 1);
    let target = &l1[index];

    let mut left = 0;
    let mut i = index;
    while i > 0 && &l1[i - 1] == target {
        left += 1;
        i -= 1;
    }

    let mut right = 0;
    let mut j = index + 1;
    while j < l1.len() && &l1[j] == target {
        right += 1;
        j += 1;
    }
    (left, right)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]
    use super::*;

    #[test]
    fn atof_basic() {
        assert_eq!(atof("12.34"), 12.34);
        assert_eq!(atof("-3.5ms"), -3.5);
        assert_eq!(atof("  42"), 42.0);
        assert_eq!(atof("N/A"), 0.0);
        assert_eq!(atof("12.34.56"), 12.34);
        assert_eq!(atof("+7"), 7.0);
        assert_eq!(atof("abc12"), 0.0);
    }

    #[test]
    fn count_continuous_basic() {
        assert_eq!(count_continuous_elements(&[1, 1, 2, 1], 0), (0, 1));
        assert_eq!(count_continuous_elements(&[1, 1, 2, 1], 1), (1, 0));
        assert_eq!(count_continuous_elements(&[1, 1, 2, 1], 2), (0, 0));
        assert_eq!(count_continuous_elements::<i32>(&[], 0), (0, 0));
    }
}
