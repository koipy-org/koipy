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

    #[error("Telegram requested a {kind:?} wait of {seconds} seconds")]
    TelegramWait { kind: TelegramWaitKind, seconds: u32 },

    #[error("更新流异常: {0}")]
    UpdateStream(String),

    #[error("初始化失败: {0}")]
    Init(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelegramWaitKind {
    Flood,
    SlowMode,
}

impl From<grammers_client::InvocationError> for Error {
    fn from(value: grammers_client::InvocationError) -> Self {
        use grammers_client::InvocationError;

        if let InvocationError::Rpc(rpc) = &value
            && let Some(seconds) = rpc.value
        {
            let kind = match rpc.name.as_str() {
                "FLOOD_WAIT" => Some(TelegramWaitKind::Flood),
                "SLOWMODE_WAIT" => Some(TelegramWaitKind::SlowMode),
                _ => None,
            };
            if let Some(kind) = kind {
                return Self::TelegramWait { kind, seconds };
            }
        }
        Self::Invoke(value.to_string())
    }
}
