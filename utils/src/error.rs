use std::path::PathBuf;

/// koipy-core 的统一错误类型。
///
/// 领域错误必须可分类（见 MIGRATION_PLAN.md 3.1），
/// 因此不用 `anyhow` 贯穿核心层，只在 app 边界做转换。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("配置错误: {0}")]
    Config(String),

    #[error("配置路径错误: {0}")]
    ConfigPath(String),

    #[error("YAML 解析失败: {0}")]
    Yaml(#[from] serde_yaml::Error),

    #[error("JSON 解析失败: {0}")]
    Json(#[from] serde_json::Error),

    #[error("文件读写失败 {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("加密操作失败: {0}")]
    Crypto(String),

    #[error("订阅解析失败: {0}")]
    Subscription(String),

    #[error("本地化资源错误: {0}")]
    Localization(String),

    #[error("传输层错误: {0}")]
    Transport(String),

    #[error("绘图错误: {0}")]
    Draw(String),

    #[error("不支持的输入: {0}")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// 包装 io 错误并带上路径，便于定位。
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    /// 绘图域错误。
    pub fn draw(msg: impl Into<String>) -> Self {
        Self::Draw(msg.into())
    }
}
