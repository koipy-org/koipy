//! 订阅采集器，对应 Python `utils/collector.py::SubCollector`。

use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use super::{CollectorError, CollectorResult};
use crate::config::{AgeCfg, KoiConfig, NetworkCfg, SubConverterCfg};
use crate::safe::decrypt_age_if_needed;
use crate::types::subinfo::SubInfo;

/// 订阅下载的大小上限：50 MiB（原版 `52428800`）。
pub const SUB_SIZE_LIMIT: usize = 52428800;

const DEFAULT_SUB_UA: &str = "ClashMetaForAndroid/2.8.9.Meta Mihomo/0.16 Clash-verge/1.7.5";

/// `get_sub_config` 的三种返回形态，对应 Python 返回 bytes / True / False。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubConfigResult {
    /// 订阅内容（原版返回 bytes）。
    Data(Vec<u8>),
    /// 已写入 `save_path`（原版返回 True）。
    Saved,
    /// 失败（原版返回 False）。
    Failed,
}

/// 订阅采集器，默认采集 clash 配置文件。
#[derive(Debug)]
pub struct SubCollector {
    /// 有序 header 列表（原版是 dict，注入 age publicKey header 时追加在后面）。
    pub headers: Vec<(String, String)>,
    pub subcvt_conf: Option<SubConverterCfg>,
    pub sub_age: Option<AgeCfg>,
    pub network: NetworkCfg,
    pub raw_url: String,
    pub cvt_url: String,
}

impl SubCollector {
    /// 对应 `__init__`：在下载订阅前读取订阅转换配置（subconverter）。
    pub fn new(suburl: &str, config: Option<&KoiConfig>) -> Self {
        let mut headers = vec![("user-agent".to_string(), DEFAULT_SUB_UA.to_string())];
        let mut subcvt_conf = None;
        let mut sub_age = None;
        let mut network = NetworkCfg::default();

        if let Some(config) = config {
            network = config.network.clone();
            if let Some(user_agent) = &network.userAgent {
                headers = vec![("user-agent".to_string(), user_agent.clone())];
            }
            if config.subscription.age.enable {
                sub_age = Some(config.subscription.age.clone());
                let age = config.subscription.age.clone();
                let public_key = age.publicKey.trim();
                let public_key_header = age.publicKeyHeader.trim();
                if !public_key.is_empty() && !public_key_header.is_empty() {
                    headers.push((public_key_header.to_string(), public_key.to_string()));
                }
            }
            if config.subconverter.enable {
                subcvt_conf = Some(config.subconverter.clone());
            }
        }

        let raw_url = suburl.to_string();
        let cvt_url = if raw_url.contains("target=") {
            raw_url.clone()
        } else {
            // Python: sub_convert(self.raw_url, self.subcvt_conf)，conf 为 None 时返回 ''
            subcvt_conf
                .as_ref()
                .map_or_else(String::new, |conf| crate::cleaner::sub_convert(&raw_url, conf))
        };

        Self {
            headers,
            subcvt_conf,
            sub_age,
            network,
            raw_url,
            cvt_url,
        }
    }

    /// 对应 `_local_subconvet_target`。
    pub fn local_subconvet_target(&self) -> String {
        let Some(conf) = &self.subcvt_conf else {
            return "ClashMeta".to_string();
        };
        if let serde_yaml::Value::Mapping(defaults) = &conf.defaults
            && let Some(target) = defaults.get(serde_yaml::Value::String("target".to_string()))
            && !target.is_null()
        {
            return crate::subconvet::producers::py_str(target);
        }
        "ClashMeta".to_string()
    }

    /// 对应 `_decrypt_age_if_needed`：解密失败时返回 `None`（原版返回 False）。
    fn decrypt_age_if_needed(&self, data: Vec<u8>) -> Option<Vec<u8>> {
        let Some(age) = &self.sub_age else {
            return Some(data);
        };
        if !age.enable {
            return Some(data);
        }
        match decrypt_age_if_needed(&data, &age.effective_secret_key()) {
            Ok(decrypted) => Some(decrypted),
            Err(error) => {
                tracing::warn!("age 订阅解密失败: {error}");
                None
            }
        }
    }

    /// 把 header 列表转成 reqwest 的 HeaderMap；非法键值对应原版请求时抛错。
    fn header_map(&self) -> CollectorResult<HeaderMap> {
        let mut map = HeaderMap::new();
        for (name, value) in &self.headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|e| CollectorError::Http(format!("invalid header name {name:?}: {e}")))?;
            let value = HeaderValue::from_str(value)
                .map_err(|e| CollectorError::Http(format!("invalid header value {value:?}: {e}")))?;
            map.insert(name, value);
        }
        Ok(map)
    }

    fn build_client(&self, timeout_secs: u64, proxy: Option<&str>) -> CollectorResult<reqwest::Client> {
        let mut builder = reqwest::Client::builder()
            .tls_backend_preconfigured((*crate::tls::reqwest_tls_config()).clone())
            .timeout(Duration::from_secs(timeout_secs))
            .default_headers(self.header_map()?);
        if let Some(proxy) = proxy.or(self.network.httpProxy.as_deref()) {
            let proxy = reqwest::Proxy::all(proxy).map_err(|e| CollectorError::Http(format!("invalid proxy: {e}")))?;
            builder = builder.proxy(proxy);
        }
        builder
            .build()
            .map_err(|e| CollectorError::Http(format!("client build failed: {e}")))
    }

    /// 对应 `get_site_title`：抓站点标题，失败回退二级域名。
    pub async fn get_site_title(&self, proxy: Option<&str>) -> String {
        let Ok(client) = self.build_client(5, proxy) else {
            return String::new();
        };

        let fetch_title = |url: String| {
            let client = &client;
            async move {
                let Ok(response) = client.get(url).send().await else {
                    return String::new();
                };
                let Ok(html) = response.text().await else {
                    return String::new();
                };
                match title_regex().captures(&html) {
                    Some(caps) => {
                        let title = caps[1].trim();
                        if title.to_lowercase().contains("just a moment") {
                            "Cloudflare WAF".to_string()
                        } else {
                            title.to_string()
                        }
                    }
                    None => String::new(),
                }
            }
        };

        let parsed = crate::subconvet::util::urlsplit(&self.raw_url);
        let domain = crate::cleaner::netloc_of(&self.raw_url);
        let domain2 = second_level_domain(&domain);

        let mut domain_title = String::new();
        if !domain.is_empty() {
            let url_domain = format!("{}://{domain}", parsed.scheme);
            tracing::info!("获取域名的站点标题: {url_domain}");
            domain_title = fetch_title(url_domain).await;
        }
        if domain_title.is_empty() && !domain2.is_empty() {
            let url_subdomain = format!("{}://{domain2}", parsed.scheme);
            tracing::info!("尝试获取二级域名站点标题: {url_subdomain}");
            domain_title = fetch_title(url_subdomain).await;
        }
        domain_title
    }

    /// 对应 `get_sub_traffic`：拉订阅响应头，解析 `subscription-userinfo`。
    ///
    /// 返回 `Ok(None)` 表示超时 / 连接失败（原版返回 None）；
    /// `Err` 对应原版会继续向外抛的异常（非法 header 数值等）。
    pub async fn get_sub_traffic(&self, proxy: Option<&str>) -> CollectorResult<Option<SubInfo>> {
        let client = match self.build_client(20, proxy) {
            Ok(client) => client,
            Err(error) => {
                // 原版连接失败路径：ClientConnectorError → None
                tracing::warn!("{error}");
                return Ok(None);
            }
        };

        let response = match client.get(&self.raw_url).send().await {
            Ok(response) => response,
            Err(error) => {
                if error.is_timeout() {
                    tracing::info!("获取订阅超时");
                } else if error.is_connect() {
                    tracing::warn!("{error}");
                } else {
                    return Err(CollectorError::Http(error.to_string()));
                }
                return Ok(None);
            }
        };

        let info = response
            .headers()
            .get("subscription-userinfo")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let site_url = response
            .headers()
            .get("Profile-Web-Page-Url")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let update_interval_raw = response
            .headers()
            .get("Profile-Update-Interval")
            .and_then(|v| v.to_str().ok());

        let mut sub_info = parse_userinfo_header(info)?;
        sub_info.site = if site_url.is_empty() {
            None
        } else {
            Some(site_url.to_string())
        };
        // Python 侧：header 缺失/为空 → 0，存在 → int(值)，非法值外抛 ValueError
        sub_info.update_interval = Some(parse_update_interval(update_interval_raw)?);
        Ok(Some(sub_info))
    }

    /// 对应 `get_sub_config`：下载订阅内容（含大小限制 / age 解密 / 本地转换 / 回退）。
    ///
    /// 注意原版行为：这里只用传入的 `proxy` 参数，不回退到 `network.httpProxy`；
    /// 非 2xx/3xx 且与原始 URL 不同时会回退重试，且重试调用**不携带**
    /// `save_path` / `proxy`（原版递归调用同样丢失这两个参数）。
    pub async fn get_sub_config(
        &mut self,
        save_path: Option<&str>,
        proxy: Option<&str>,
    ) -> CollectorResult<SubConfigResult> {
        let mut save_path = save_path;
        let mut proxy = proxy;

        loop {
            let suburl = match &self.subcvt_conf {
                Some(conf) if conf.enable => self.cvt_url.clone(),
                _ => self.raw_url.clone(),
            };

            // 本地转换模式 + 非 HTTP scheme：直接走本地订阅转换
            if let Some(conf) = &self.subcvt_conf {
                let scheme = crate::subconvet::util::urlsplit(&suburl).scheme;
                if conf.islocal() && conf.enable && scheme != "http" && scheme != "https" {
                    return crate::subconvet::convert(&suburl, "ClashMeta", false)
                        .map(|converted| SubConfigResult::Data(converted.into_bytes()))
                        .map_err(|e| CollectorError::Http(e.to_string()));
                }
            }

            let client = match self.build_client(20, proxy) {
                Ok(client) => client,
                Err(error) => {
                    tracing::warn!("{error}");
                    return Ok(SubConfigResult::Failed);
                }
            };

            let response = match client.get(&suburl).send().await {
                Ok(response) => response,
                Err(error) => {
                    if error.is_timeout() {
                        tracing::info!("获取订阅超时");
                    } else if error.is_connect() {
                        tracing::warn!("{error}");
                    } else {
                        return Err(CollectorError::Http(error.to_string()));
                    }
                    return Ok(SubConfigResult::Failed);
                }
            };

            let status = response.status().as_u16();
            if (200..400).contains(&status) {
                return match read_body(response, save_path).await? {
                    SubConfigResult::Data(data) => self.after_download(data),
                    other => Ok(other),
                };
            } else if self.raw_url == self.cvt_url {
                return Ok(SubConfigResult::Failed);
            } else {
                // 回退到原始 URL 重试
                self.cvt_url = self.raw_url.clone();
                save_path = None;
                proxy = None;
            }
        }
    }

    /// 对应下载成功后的 age 解密 + 本地转换分发逻辑。
    fn after_download(&self, data: Vec<u8>) -> CollectorResult<SubConfigResult> {
        let Some(data) = self.decrypt_age_if_needed(data) else {
            return Ok(SubConfigResult::Failed);
        };
        let Some(conf) = &self.subcvt_conf else {
            return Ok(SubConfigResult::Data(data));
        };
        if conf.islocal() && conf.enable {
            tracing::info!("正在使用原生编写的订阅转换器（实验性）");
            return match crate::subconvet::convert(
                std::str::from_utf8(&data).map_err(|e| CollectorError::Http(e.to_string()))?,
                &self.local_subconvet_target(),
                false,
            ) {
                Ok(converted) if !converted.is_empty() => Ok(SubConfigResult::Data(converted.into_bytes())),
                Ok(_) => Ok(SubConfigResult::Failed),
                Err(error) => Err(CollectorError::Http(error.to_string())),
            };
        }
        Ok(SubConfigResult::Data(data))
    }
}

/// 对应 `safe_read`：content-length 预检 + 流式累计，超限返回 `Failed`。
async fn read_body(response: reqwest::Response, save_path: Option<&str>) -> CollectorResult<SubConfigResult> {
    if let Some(length) = response.content_length()
        && length as usize > SUB_SIZE_LIMIT
    {
        tracing::warn!(
            "订阅文件大小超过了{}MB的阈值，已取消获取。",
            SUB_SIZE_LIMIT / 1024 / 1024
        );
        return Ok(SubConfigResult::Failed);
    }

    if let Some(save_path) = save_path {
        use tokio::io::AsyncWriteExt as _;
        let mut file = tokio::fs::File::create(save_path)
            .await
            .map_err(|e| CollectorError::Http(format!("open {save_path:?}: {e}")))?;
        let mut response = response;
        loop {
            let chunk = response
                .chunk()
                .await
                .map_err(|e| CollectorError::Http(e.to_string()))?;
            let Some(chunk) = chunk else {
                tracing::info!("获取订阅成功");
                break;
            };
            file.write_all(&chunk)
                .await
                .map_err(|e| CollectorError::Http(format!("write {save_path:?}: {e}")))?;
        }
        return Ok(SubConfigResult::Saved);
    }

    let mut data: Vec<u8> = Vec::new();
    let mut response = response;
    loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|e| CollectorError::Http(e.to_string()))?;
        let Some(chunk) = chunk else {
            tracing::info!("获取订阅成功");
            break;
        };
        data.extend_from_slice(&chunk);
        if data.len() > SUB_SIZE_LIMIT {
            tracing::warn!(
                "订阅文件大小超过了{}MB的阈值，已取消获取。",
                SUB_SIZE_LIMIT / 1024 / 1024
            );
            return Ok(SubConfigResult::Failed);
        }
    }
    Ok(SubConfigResult::Data(data))
}

/// 对应 `get_sub_traffic` 里 `subscription-userinfo` 的解析：
/// `k=v; k=v` → 映射 → `SubInfo::from_obj`。
///
/// 与原版一致：`=` 缺失的段跳过；空值当 0.0；非数字值报错（原版抛 ValueError）。
pub fn parse_userinfo_header(header: &str) -> CollectorResult<SubInfo> {
    let mut info2 = serde_json::Map::new();
    info2.insert("upload".to_string(), serde_json::json!(0.0f64));
    info2.insert("download".to_string(), serde_json::json!(0.0f64));
    info2.insert("total".to_string(), serde_json::json!(0.0f64));
    info2.insert("expire".to_string(), serde_json::json!(0.0f64));

    for part in header.split(';') {
        let mut pieces = part.trim().split('=');
        let key = pieces.next().unwrap_or("");
        let Some(value) = pieces.next() else {
            // i1[1] 触发 IndexError → 跳过
            continue;
        };
        let parsed = if value.is_empty() {
            0.0
        } else {
            value
                .trim()
                .parse::<f64>()
                .map_err(|_| CollectorError::Header(format!("invalid float in userinfo: {value:?}")))?
        };
        info2.insert(key.to_string(), serde_json::json!(parsed));
    }

    Ok(SubInfo::from_obj(&serde_json::Value::Object(info2)))
}

/// 对应 `int(update_interval) if update_interval else 0`。
pub fn parse_update_interval(raw: Option<&str>) -> CollectorResult<i64> {
    match raw {
        None | Some("") => Ok(0),
        Some(value) => value
            .trim()
            .parse::<i64>()
            .map_err(|_| CollectorError::Header(format!("invalid update interval: {value:?}"))),
    }
}

/// `get_site_title` 里的二级域名推导（原版是内联代码，抽出来便于测试）。
/// `a.b.example.com:8443` → `example.com:8443`；无点号 → 空串。
pub fn second_level_domain(netloc: &str) -> String {
    if netloc.contains('.') {
        let parts: Vec<&str> = netloc.split('.').collect();
        format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        String::new()
    }
}

#[allow(clippy::expect_used)]
fn title_regex() -> &'static regex::Regex {
    static TITLE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    TITLE.get_or_init(|| regex::Regex::new(r"(?is)<title>(.*?)</title>").expect("title 正则必须可编译"))
}

#[allow(clippy::unwrap_used, clippy::panic, clippy::field_reassign_with_default)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SubConverterCfg;

    fn config_with(mut patch: impl FnMut(&mut KoiConfig)) -> KoiConfig {
        let mut config = KoiConfig::default();
        patch(&mut config);
        config
    }

    #[test]
    fn default_headers_without_config() {
        let collector = SubCollector::new("https://sub.example.com/token", None);
        assert_eq!(
            collector.headers,
            vec![("user-agent".to_string(), DEFAULT_SUB_UA.to_string())]
        );
        // 原版 sub_convert(url, None) → ''
        assert_eq!(collector.cvt_url, "");
    }

    #[test]
    fn user_agent_override_replaces_headers() {
        let config = config_with(|c| c.network.userAgent = Some("Custom/1.0".to_string()));
        let collector = SubCollector::new("https://a.com/sub", Some(&config));
        assert_eq!(
            collector.headers,
            vec![("user-agent".to_string(), "Custom/1.0".to_string())]
        );
    }

    #[test]
    fn age_public_key_header_injection() {
        let config = config_with(|c| {
            let age = &mut c.subscription.age;
            age.enable = true;
            age.publicKey = " pk1 ".to_string();
            age.publicKeyHeader = " X-Age-Public-Key ".to_string();
        });
        let collector = SubCollector::new("https://a.com/sub", Some(&config));
        assert_eq!(
            collector.headers,
            vec![
                ("user-agent".to_string(), DEFAULT_SUB_UA.to_string()),
                ("X-Age-Public-Key".to_string(), "pk1".to_string()),
            ]
        );
    }

    #[test]
    fn age_without_key_no_injection() {
        let config = config_with(|c| c.subscription.age.enable = true);
        let collector = SubCollector::new("https://a.com/sub", Some(&config));
        assert_eq!(collector.headers.len(), 1);
    }

    #[test]
    fn cvt_url_passthrough_with_target() {
        let collector = SubCollector::new("http://127.0.0.1:25500/sub?target=ClashMeta&url=x", None);
        assert_eq!(collector.cvt_url, "http://127.0.0.1:25500/sub?target=ClashMeta&url=x");
    }

    #[test]
    fn cvt_url_rendered_with_subconverter() {
        let config = config_with(|c| {
            c.subconverter.enable = true;
            c.subconverter.mode = "subconverter".to_string();
            c.subconverter.template.backend = "http://127.0.0.1:25500/sub?target=$Target&url=$EncodedURL".to_string();
        });
        let collector = SubCollector::new("https://sub.example.com/token", Some(&config));
        assert!(
            collector
                .cvt_url
                .starts_with("http://127.0.0.1:25500/sub?target=clash&url=https%3A//")
        );
    }

    #[test]
    fn local_target_from_defaults() {
        let mut collector = SubCollector::new("https://a.com/sub", None);
        assert_eq!(collector.local_subconvet_target(), "ClashMeta");
        let mut conf = SubConverterCfg::default();
        conf.defaults = serde_yaml::from_str("target: JSON").unwrap();
        collector.subcvt_conf = Some(conf);
        assert_eq!(collector.local_subconvet_target(), "JSON");
    }

    #[test]
    fn userinfo_parsing() {
        let info = parse_userinfo_header("upload=1234; download= 4567 ;total=100000;expire=1700000000").unwrap();
        assert_eq!(info.upload, 1234.0);
        assert_eq!(info.download, 4567.0);
        assert_eq!(info.used, 5801.0);
        assert_eq!(info.remain, 94199.0);
        assert_eq!(info.expire, 1700000000.0);
    }

    #[test]
    fn userinfo_edge_cases() {
        // 缺 '=' 的段跳过
        let info = parse_userinfo_header("garbage; upload=5").unwrap();
        assert_eq!(info.upload, 5.0);
        // 空值 → 0.0
        let info = parse_userinfo_header("upload=").unwrap();
        assert_eq!(info.upload, 0.0);
        // 空串 → 全 0
        let info = parse_userinfo_header("").unwrap();
        assert_eq!(info.upload, 0.0);
        // 非数字 → Err（原版 ValueError 外抛）
        assert!(parse_userinfo_header("upload=abc").is_err());
    }

    #[test]
    fn update_interval_parsing() {
        assert_eq!(parse_update_interval(None).unwrap(), 0);
        assert_eq!(parse_update_interval(Some("")).unwrap(), 0);
        assert_eq!(parse_update_interval(Some("24")).unwrap(), 24);
        // 原版 int("20.5") 抛 ValueError
        assert!(parse_update_interval(Some("20.5")).is_err());
    }

    #[test]
    fn second_level_domain_fallback() {
        assert_eq!(second_level_domain("sub.example.com"), "example.com");
        assert_eq!(second_level_domain("example.com"), "example.com");
        assert_eq!(second_level_domain("sub.example.com:8443"), "example.com:8443");
        assert_eq!(second_level_domain("localhost"), "");
    }
}
