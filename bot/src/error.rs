use koipy_core::Error as CoreError;

/// koipy-bot 的统一错误类型。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Config(#[from] CoreError),

    #[error("Telegram 登录失败: {0}")]
    SignIn(String),

    #[error("Telegram API 调用失败: {0}")]
    Invoke(String),

    #[error("更新流异常: {0}")]
    UpdateStream(String),

    #[error("初始化失败: {0}")]
    Init(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<grammers_client::InvocationError> for Error {
    fn from(value: grammers_client::InvocationError) -> Self {
        Self::Invoke(value.to_string())
    }
}
