//! 更新 Claude 支持区域列表（`resources/scripts/Claude-supported-regions.json`）。
//!
//! 移植自 `utils/tools/update_claude_region.py`：
//! 1. 拉取 pycountry 的 iso3166-1.json（国家代码 + 名称 + flag emoji）
//! 2. 拉取 Anthropic 支持页，解析出支持区域文本列表
//! 3. 区域名 -> alpha_2（`name` 子串匹配 / `official_name` / `common_name` 精确匹配）
//! 4. 写出 `{alpha_2: flag}` 映射
//!
//! 有意偏离：原版 lxml + 固定 xpath，这里用 scraper + CSS 选择器 `#main-content article ul li div p`
//! （同一批元素；页面结构变动时两个实现同样需要人工核对）。
//! 该 JSON 未被 Git 跟踪（运行时资源），字节格式不要求与 Python 一致。

use std::fs;
use std::path::PathBuf;

use clap::Subcommand;
use serde_json::Value;

use crate::util;

pub const ISO3166_URL: &str =
    "https://raw.githubusercontent.com/pycountry/pycountry/refs/heads/main/src/pycountry/databases/iso3166-1.json";
pub const SUPPORT_PAGE_URL: &str = "https://support.anthropic.com/en/articles/8461763-where-can-i-access-claude-ai";
const SUPPORT_REGIONS_SELECTOR: &str = "#main-content article ul li div p";
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/58.0.3029.110 Safari/537.36";

#[derive(Debug, Subcommand)]
pub enum ClaudeRegionAction {
    /// 拉取并生成 Claude-supported-regions.json（--dry-run 只打印计划）。
    Update {
        /// 输出路径，默认 resources/scripts/Claude-supported-regions.json。
        #[arg(long)]
        output: Option<PathBuf>,
        /// 代理，例如 socks5://127.0.0.1:1080。
        #[arg(long)]
        proxy: Option<String>,
        /// 只打印将要抓取的 URL 与输出路径，不联网。
        #[arg(long)]
        dry_run: bool,
    },
}

pub fn run(action: ClaudeRegionAction) -> anyhow::Result<()> {
    match action {
        ClaudeRegionAction::Update { output, proxy, dry_run } => {
            let base = util::workspace_root();
            let output = match output {
                Some(p) => p,
                None => base.join("resources/scripts/Claude-supported-regions.json"),
            };
            if dry_run {
                println!("[dry-run] 抓取: {ISO3166_URL}");
                println!("[dry-run] 抓取: {SUPPORT_PAGE_URL}");
                println!("[dry-run] 选择器: {SUPPORT_REGIONS_SELECTOR}");
                println!("[dry-run] 输出: {}", output.display());
                return Ok(());
            }

            let client = util::http_client(proxy.as_deref(), Some(30))?;
            println!("[claude-region] fetching iso3166-1 db ...");
            let db_text = client
                .get(ISO3166_URL)
                .header("User-Agent", BROWSER_UA)
                .send()?
                .error_for_status()?
                .text()?;
            let db: Value = serde_json::from_str(&db_text)?;
            let entries = db["3166-1"]
                .as_array()
                .ok_or_else(|| anyhow::anyhow!("iso3166-1.json 缺少 3166-1 数组"))?;

            println!("[claude-region] fetching support page ...");
            let page = client
                .get(SUPPORT_PAGE_URL)
                .header("User-Agent", BROWSER_UA)
                .send()?
                .error_for_status()?
                .text()?;

            let regions = extract_support_regions(&page);
            println!("[claude-region] support regions: {}", regions.len());

            let mapping = match_regions(entries, &regions);
            println!("[claude-region] matched: {}", mapping.len());

            if let Some(parent) = output.parent() {
                fs::create_dir_all(parent)?;
            }
            let obj: serde_json::Map<String, Value> = mapping
                .iter()
                .map(|(code, flag)| (code.clone(), Value::String(flag.clone())))
                .collect();
            fs::write(&output, serde_json::to_string(&Value::Object(obj))?)?;
            println!("[claude-region] wrote: {}", output.display());
            Ok(())
        }
    }
}

/// 解析支持页，提取区域文本列表（对应原版 xpath 的 `<ul><li><div><p>` 文本）。
pub fn extract_support_regions(html: &str) -> Vec<String> {
    use scraper::{Html, Selector};
    let document = Html::parse_document(html);
    let Ok(selector) = Selector::parse(SUPPORT_REGIONS_SELECTOR) else {
        return Vec::new();
    };
    document
        .select(&selector)
        .map(|el| el.text().collect::<String>().trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// 区域名 -> (alpha_2, flag)。
/// 匹配规则对齐原版：`region in name`（子串）或 `official_name == region` 或 `common_name == region`；
/// 找不到时 alpha_2 = "no match region: {region}"、flag = ""（原版占位行为）。
pub fn match_regions(entries: &[Value], regions: &[String]) -> Vec<(String, String)> {
    regions
        .iter()
        .map(|region| {
            let hit = entries.iter().find(|entry| {
                name_of(entry, "name")
                    .map(|n| n.contains(region.as_str()))
                    .unwrap_or(false)
                    || name_of(entry, "official_name").as_deref() == Some(region.as_str())
                    || name_of(entry, "common_name").as_deref() == Some(region.as_str())
            });
            match hit {
                Some(entry) => {
                    let alpha_2 = name_of(entry, "alpha_2").unwrap_or_default();
                    let flag = name_of(entry, "flag").unwrap_or_default();
                    (alpha_2, flag)
                }
                None => (format!("no match region: {region}"), String::new()),
            }
        })
        .collect()
}

fn name_of(entry: &Value, key: &str) -> Option<String> {
    entry.get(key).and_then(Value::as_str).map(String::from)
}

#[cfg(test)]
#[allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_db() -> Vec<Value> {
        vec![
            json!({"alpha_2": "US", "name": "United States the", "official_name": "United States of America", "flag": "🇺🇸"}),
            json!({"alpha_2": "JP", "name": "Japan", "flag": "🇯🇵"}),
            json!({"alpha_2": "TW", "name": "Taiwan, Province of China", "flag": "🇹🇼"}),
        ]
    }

    #[test]
    fn match_by_substring_of_name() {
        let got = match_regions(&sample_db(), &["States".to_string()]);
        assert_eq!(got, vec![("US".to_string(), "🇺🇸".to_string())]);
    }

    #[test]
    fn match_by_official_name_exact() {
        let got = match_regions(&sample_db(), &["United States of America".to_string()]);
        assert_eq!(got, vec![("US".to_string(), "🇺🇸".to_string())]);
    }

    #[test]
    fn no_match_yields_placeholder() {
        let got = match_regions(&sample_db(), &["Atlantis".to_string()]);
        assert_eq!(got, vec![("no match region: Atlantis".to_string(), String::new())]);
    }

    #[test]
    fn multiple_regions_keep_order() {
        let got = match_regions(
            &sample_db(),
            &["Japan".to_string(), "Taiwan".to_string(), "Nowhere".to_string()],
        );
        let codes: Vec<&str> = got.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(codes, vec!["JP", "TW", "no match region: Nowhere"]);
    }

    #[test]
    fn extract_support_regions_parses_list_items() {
        let html = r#"
        <html><body><div id="main-content">
          <section><div><div><div><div><div><div><article><div>
            <ul>
              <li><div><p> United States </p></div></li>
              <li><div><p>Japan</p></div></li>
              <li><div><p></p></div></li>
            </ul>
          </div></article></div></div></div></div></div></div></section>
        </div></body></html>"#;
        let got = extract_support_regions(html);
        assert_eq!(got, vec!["United States".to_string(), "Japan".to_string()]);
    }

    #[test]
    fn extract_support_regions_empty_on_missing_structure() {
        assert!(extract_support_regions("<html><body>nothing</body></html>").is_empty());
    }
}
