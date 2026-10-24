//! 通用下载，对应 Python `utils/collector.py::Download`。
//!
//! 未移植：`DownloadProgressBar`（Telegram 实时进度条，属展示层）与
//! 终端打印；下载结果语义保持一致。

use std::time::Duration;

use chrono::Local;

use super::{CollectorError, CollectorResult, default_ua};

/// 对应 `Download`。
#[derive(Debug, Clone)]
pub struct Download {
    pub url: Option<String>,
    pub savepath: Option<String>,
    pub savename: String,
}

impl Default for Download {
    fn default() -> Self {
        Self::new(None, None, None)
    }
}

impl Download {
    pub fn new(url: Option<&str>, savepath: Option<&str>, savename: Option<&str>) -> Self {
        let formatted_now = Local::now().format("%Y-%m-%dT%H-%M-%S").to_string();
        Self {
            url: url.map(str::to_string),
            savepath: savepath.map(str::to_string),
            savename: savename
                .map(str::to_string)
                .unwrap_or_else(|| format!("download-{formatted_now}")),
        }
    }

    /// 对应 `download_common`：返回写入路径。
    ///
    /// 原版对每个 1024 字节读应用 20s 超时（整条慢速链接可以超过 20s 完成），
    /// Rust 侧用逐 chunk 超时保持同语义。
    pub async fn download_common(&self, url: Option<&str>, savepath: Option<&str>) -> CollectorResult<String> {
        let url = url.or(self.url.as_deref()).unwrap_or("");
        let savepath = savepath.or(self.savepath.as_deref()).unwrap_or(".");
        // 原版：savepath 不以 / 结尾则补上
        let mut savepath = savepath.to_string();
        if !savepath.ends_with('/') {
            savepath.push('/');
        }
        let savename = self.savename.trim_start_matches('/');
        let write_path = format!("{savepath}{savename}");

        // 原版：urlparse(url).geturl() 后判空；空串才会触发 Invalid URL
        if url.is_empty() {
            return Err(CollectorError::InvalidUrl(url.to_string()));
        }

        let client = reqwest::Client::builder()
            .tls_backend_preconfigured((*crate::tls::reqwest_tls_config()).clone())
            .user_agent(default_ua())
            .build()
            .map_err(|e| CollectorError::Download(format!("Download failed: {e}")))?;

        let response = client
            .get(url)
            .send()
            .await
            .map_err(|e| CollectorError::Download(format!("Download failed: {e}")))?;
        let status = response.status().as_u16();

        if !(200..300).contains(&status) {
            if status == 404 {
                return Err(CollectorError::Download(format!(
                    "Resources not found: {status}==>\t{url}"
                )));
            }
            return Err(CollectorError::Download(format!("Error Status:{status}")));
        }

        let mut file = tokio::fs::File::create(&write_path)
            .await
            .map_err(|e| CollectorError::Download(format!("Download failed: {e}")))?;
        let mut response = response;
        loop {
            let chunk = tokio::time::timeout(Duration::from_secs(20), response.chunk())
                .await
                .map_err(|_| CollectorError::Download(format!("Download timeout: {url}")))?
                .map_err(|e| CollectorError::Download(format!("Download failed: {e}")))?;
            let Some(chunk) = chunk else {
                break;
            };
            use tokio::io::AsyncWriteExt as _;
            file.write_all(&chunk)
                .await
                .map_err(|e| CollectorError::Download(format!("Download failed: {e}")))?;
        }
        Ok(write_path)
    }

    /// 对应 `dowload`（原版拼写如此）。
    pub async fn dowload(&self, url: Option<&str>, savepath: Option<&str>) -> CollectorResult<String> {
        self.download_common(url, savepath).await
    }
}

#[allow(clippy::panic, clippy::unwrap_used)]
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn empty_url_is_rejected() {
        let downloader = Download::new(None, None, Some("out.bin"));
        let err = downloader.download_common(Some(""), None).await.unwrap_err();
        assert!(matches!(err, CollectorError::InvalidUrl(_)));
    }

    #[tokio::test]
    async fn savename_default_has_timestamp_shape() {
        let downloader = Download::default();
        assert!(downloader.savename.starts_with("download-"));
        assert_eq!(downloader.savename.len(), "download-2026-10-08T19-30-00".len());
    }
}
