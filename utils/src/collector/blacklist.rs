//! 黑名单，对应 Python `utils/blacklist.py` 与
//! `utils/collector.py::BlacklistCollector`。

use std::sync::{OnceLock, RwLock};

use futures_util::future::join_all;

use super::{CollectorError, CollectorResult, default_ua};

/// 内存黑名单存储，对应 Python 的 `BlackList(list)`。
///
/// `update` 语义：把每个条目按 `\n` 切行，去首尾空白、转小写，
/// 丢空行后追加（原版还要求条目本身是 str，Rust 类型系统天然保证）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlackList(pub Vec<String>);

impl BlackList {
    pub fn new() -> Self {
        Self::default()
    }

    /// 对应 `BlackList.update`；返回自身以支持链式调用。
    pub fn update(&mut self, other: impl IntoIterator<Item = impl AsRef<str>>) -> &mut Self {
        for item in other {
            for value in item.as_ref().split('\n') {
                if !value.trim().is_empty() {
                    self.0.push(value.trim().to_lowercase());
                }
            }
        }
        self
    }

    /// 查询也按小写比较（存入时已统一转小写）。
    pub fn contains(&self, value: &str) -> bool {
        let value = value.to_lowercase();
        self.0.contains(&value)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// 对应 `utils/blacklist.py::SUB_URL_BLACK_LIST` 全局单例。
pub fn sub_url_black_list() -> &'static RwLock<BlackList> {
    static LIST: OnceLock<RwLock<BlackList>> = OnceLock::new();
    LIST.get_or_init(|| RwLock::new(BlackList::new()))
}

/// 对应 `utils/blacklist.py::SUB_DOMAIN_BLACK_LIST` 全局单例。
pub fn sub_domain_black_list() -> &'static RwLock<BlackList> {
    static LIST: OnceLock<RwLock<BlackList>> = OnceLock::new();
    LIST.get_or_init(|| RwLock::new(BlackList::new()))
}

/// 黑名单采集器，对应 `utils/collector.py::BlacklistCollector`。
#[derive(Debug)]
pub struct BlacklistCollector {
    pub proxy: Option<String>,
    pub remote_url: Vec<String>,
    pub remote_url2: Vec<String>,
}

impl Default for BlacklistCollector {
    fn default() -> Self {
        Self {
            proxy: None,
            remote_url: Self::DEFAULT_REMOTE_URL.iter().map(|s| s.to_string()).collect(),
            remote_url2: Self::DEFAULT_REMOTE_URL2.iter().map(|s| s.to_string()).collect(),
        }
    }
}

impl BlacklistCollector {
    pub const DEFAULT_REMOTE_URL: &'static [&'static str] =
        &["https://raw.githubusercontent.com/koipy-org/koihub/master/proxypool_url.txt"];
    pub const DEFAULT_REMOTE_URL2: &'static [&'static str] =
        &["https://raw.githubusercontent.com/koipy-org/koihub/master/proxypool_domain.txt"];

    pub fn new(remote_url: Option<Vec<String>>, remote_url2: Option<Vec<String>>, proxy: Option<&str>) -> Self {
        Self {
            proxy: proxy.map(str::to_string),
            remote_url: remote_url.unwrap_or_else(|| Self::DEFAULT_REMOTE_URL.iter().map(|s| s.to_string()).collect()),
            remote_url2: remote_url2
                .unwrap_or_else(|| Self::DEFAULT_REMOTE_URL2.iter().map(|s| s.to_string()).collect()),
        }
    }

    /// 对应 `collect`：并发拉取 URL 黑名单与域名黑名单。
    ///
    /// 每个请求失败返回 `None`（原版 fetch_text 吞掉错误）；
    /// 客户端构造失败对应原版的外层 `except` 返回 `(None, None)`。
    pub async fn collect(&self, proxy: Option<&str>) -> CollectorResult<(Vec<Option<String>>, Vec<Option<String>>)> {
        // reqwest 的代理是 client 级配置；原版同一次 collect 里所有请求共用
        // 同一个有效代理（kwargs 或 self.proxy），所以放在 client 上等价。
        let mut builder = reqwest::Client::builder()
            .tls_backend_preconfigured((*crate::tls::reqwest_tls_config()).clone())
            .user_agent(default_ua());
        if let Some(proxy) = proxy.or(self.proxy.as_deref()) {
            let proxy = reqwest::Proxy::all(proxy).map_err(|e| CollectorError::Http(format!("invalid proxy: {e}")))?;
            builder = builder.proxy(proxy);
        }
        let client = builder
            .build()
            .map_err(|e| CollectorError::Http(format!("client build failed: {e}")))?;

        let url_tasks: Vec<_> = self
            .remote_url
            .iter()
            .map(|url| self.fetch_text(&client, url))
            .collect();
        let domain_tasks: Vec<_> = self
            .remote_url2
            .iter()
            .map(|url| self.fetch_text(&client, url))
            .collect();

        let (results, results2) = tokio::join!(join_all(url_tasks), join_all(domain_tasks));
        Ok((results, results2))
    }

    /// 对应 `fetch_text`：非 200 或请求失败 → None。
    async fn fetch_text(&self, client: &reqwest::Client, url: &str) -> Option<String> {
        match client.get(url).send().await {
            Ok(response) => {
                if response.status().as_u16() != 200 {
                    return None;
                }
                response.text().await.ok()
            }
            Err(error) => {
                tracing::error!("Error fetching {url}: {error}");
                None
            }
        }
    }
}

#[allow(clippy::panic, clippy::unwrap_used)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_splits_strips_lowercases_and_skips_empty() {
        let mut list = BlackList::new();
        list.update(["A.com\nB.COM", "\n", "  c.com  "]);
        assert_eq!(list.0, vec!["a.com", "b.com", "c.com"]);
    }

    #[test]
    fn update_is_chainable_and_accumulates() {
        let mut list = BlackList::new();
        list.update(["one"]).update(["two"]);
        assert_eq!(list.len(), 2);
        assert!(list.contains("ONE"));
        assert!(!list.contains("three"));
    }

    #[test]
    fn default_lists_are_not_trivial() {
        assert_eq!(
            BlacklistCollector::default().remote_url,
            vec!["https://raw.githubusercontent.com/koipy-org/koihub/master/proxypool_url.txt"]
        );
        assert_eq!(
            BlacklistCollector::default().remote_url2,
            vec!["https://raw.githubusercontent.com/koipy-org/koihub/master/proxypool_domain.txt"]
        );
    }

    #[test]
    fn new_overrides_lists_only_when_given() {
        let collector = BlacklistCollector::new(None, Some(vec!["d.com".to_string()]), None);
        assert_eq!(collector.remote_url.len(), 1);
        assert_eq!(collector.remote_url2, vec!["d.com".to_string()]);
    }

    #[test]
    fn globals_are_shared_singletons() {
        sub_url_black_list().write().unwrap().update(["shared.com"]);
        assert!(sub_url_black_list().read().unwrap().contains("shared.com"));
        assert!(!sub_domain_black_list().read().unwrap().contains("shared.com"));
    }
}
