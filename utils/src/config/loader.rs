//! Locates configuration files and resolves Telegram credentials.

use std::path::{Path, PathBuf};

use super::model::{BotCfg, KoiConfig};

/// 加载结果：配置本身 + 实际来源（用于日志与错误信息）。
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub path: Option<PathBuf>,
    pub source: ConfigSource,
    pub config: KoiConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigSource {
    File(PathBuf),
    Environment,
}

impl std::fmt::Display for ConfigSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(p) => write!(f, "{}", p.display()),
            Self::Environment => write!(f, "环境变量 KOIPY_LICENSE + KOIPY_BOT_TOKEN"),
        }
    }
}

/// Lists candidate configuration paths in search order.
pub fn default_candidates(dir: impl AsRef<Path>) -> Vec<PathBuf> {
    let dir = dir.as_ref();
    vec![
        dir.join("config.yaml"),
        dir.join("config.yaml.backup"),
        dir.join("config.yml"),
    ]
}

/// 从指定文件加载。
pub fn load_file(path: impl AsRef<Path>) -> crate::Result<LoadedConfig> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path).map_err(|e| crate::Error::io(path, e))?;
    let source = path.display().to_string();
    let config = KoiConfig::from_yaml_str_named(&text, &source)?;
    Ok(LoadedConfig {
        path: Some(path.to_path_buf()),
        source: ConfigSource::File(path.to_path_buf()),
        config,
    })
}

/// Loads configuration from the given directory.
pub fn load_from_dir(dir: impl AsRef<Path>) -> crate::Result<LoadedConfig> {
    load_from_dirs([dir.as_ref()])
}

/// Searches directories in order before using environment credentials.
pub fn load_from_dirs<'a>(dirs: impl IntoIterator<Item = &'a Path>) -> crate::Result<LoadedConfig> {
    for candidate in dirs.into_iter().flat_map(default_candidates) {
        match candidate.metadata() {
            Ok(meta) if meta.is_file() => return load_file(candidate),
            Ok(_) => {
                return Err(crate::Error::ConfigPath(format!(
                    "{} 不是普通文件",
                    candidate.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(crate::Error::io(candidate, e)),
        }
    }
    load_from_env()
}

/// Builds configuration from environment variables.
pub fn load_from_env() -> crate::Result<LoadedConfig> {
    let license = std::env::var("KOIPY_LICENSE").ok().filter(|s| !s.trim().is_empty());
    let token = std::env::var("KOIPY_BOT_TOKEN").ok().filter(|s| !s.trim().is_empty());

    match (license, token) {
        (Some(license), Some(token)) => {
            let config = KoiConfig {
                license,
                bot: BotCfg {
                    bot_token: Some(token),
                    api_id: std::env::var("KOIPY_API_ID").ok().and_then(|v| v.trim().parse().ok()),
                    api_hash: std::env::var("KOIPY_API_HASH").ok().filter(|s| !s.trim().is_empty()),
                    ..BotCfg::default()
                },
                ..KoiConfig::default()
            };
            Ok(LoadedConfig {
                path: None,
                source: ConfigSource::Environment,
                config,
            })
        }
        _ => Err(crate::Error::Config(
            "未找到配置文件，且 KOIPY_LICENSE / KOIPY_BOT_TOKEN 未同时设置。\
             请在当前目录放置 config.yaml（可参考 resources/config.example.yaml）"
                .to_string(),
        )),
    }
}

/// Default Telegram application ID.
pub const DEFAULT_APP_ID: i32 = 12700000 + 6503;
pub const DEFAULT_APP_HASH: &str = concat!("4344a75f9ae9d1d", "03f577b61e7313884");

/// 连接 Telegram 所需的最小凭据集合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotCredentials {
    pub api_id: i32,
    pub api_hash: String,
    pub bot_token: String,
}

impl BotCredentials {
    /// Loads Telegram credentials using built-in application defaults when omitted.
    pub fn from_config(bot: &BotCfg) -> crate::Result<Self> {
        let token = bot.bot_token.as_deref().unwrap_or("").trim();
        if token.is_empty() {
            return Err(crate::Error::Config(
                "缺少连接 Telegram 所需的配置项: bot.bot-token".to_string(),
            ));
        }
        let api_hash = bot
            .api_hash
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .unwrap_or(DEFAULT_APP_HASH);
        let api_id = bot.api_id.filter(|id| *id != 0).unwrap_or(DEFAULT_APP_ID as i64);
        Ok(Self {
            api_id: api_id as i32,
            api_hash: api_hash.to_string(),
            bot_token: token.to_string(),
        })
    }
}

impl BotCredentials {
    /// 脱敏展示，用于日志。只保留 token 的机器人 ID 段与后 4 位。
    pub fn redacted_token(&self) -> String {
        redact_token(&self.bot_token)
    }
}

/// 把 `123456:AA...xyz` 脱敏成 `123456:***xyz`。
///
/// 非标准形态（没有 `:` 分隔，或整体过短）一律退化为 `***` ——
/// 短串只留后 4 位等于几乎没脱敏。
pub fn redact_token(token: &str) -> String {
    let trimmed = token.trim();
    match trimmed.split_once(':') {
        Some((id, secret)) if secret.len() > 8 => {
            let tail = &secret[secret.len() - 4..];
            format!("{id}:***{tail}")
        }
        _ if trimmed.len() > 8 => format!("***{}", &trimmed[trimmed.len() - 4..]),
        _ => "***".to_string(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic)]

    use super::*;

    #[test]
    fn candidates_follow_the_documented_order() {
        let list = default_candidates("/tmp/app");
        assert_eq!(
            list,
            vec![
                PathBuf::from("/tmp/app/config.yaml"),
                PathBuf::from("/tmp/app/config.yaml.backup"),
                PathBuf::from("/tmp/app/config.yml"),
            ]
        );
    }

    #[test]
    fn config_search_uses_the_first_directory_and_propagates_errors() -> crate::Result<()> {
        let root = std::env::temp_dir().join(format!("koipy-search-{}", rand::random::<u64>()));
        let data = root.join("data");
        std::fs::create_dir_all(&data).map_err(|e| crate::Error::io(&data, e))?;
        let legacy = root.join("config.yml");
        let primary = data.join("config.yaml");
        let load = || load_from_dirs([data.as_path(), root.as_path()]);
        std::fs::write(&legacy, "{}").map_err(|e| crate::Error::io(&legacy, e))?;
        assert_eq!(load()?.path.as_ref(), Some(&legacy));
        std::fs::write(&primary, "{}").map_err(|e| crate::Error::io(&primary, e))?;
        assert_eq!(load()?.path.as_ref(), Some(&primary));
        std::fs::write(&primary, "bot: [").map_err(|e| crate::Error::io(&primary, e))?;
        assert!(matches!(load(), Err(crate::Error::ConfigParse(_))));
        std::fs::remove_dir_all(&root).map_err(|e| crate::Error::io(&root, e))
    }

    #[test]
    fn loads_the_example_config_from_disk() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/config.example.yaml");
        let loaded = load_file(&example).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(loaded.config.log_level, "INFO");
        assert!(matches!(loaded.source, ConfigSource::File(_)));
    }

    #[test]
    fn missing_file_reports_the_path() {
        let Err(err) = load_file("/definitely/not/here.yaml") else {
            panic!("不存在的路径必须报错");
        };
        let text = err.to_string();
        assert!(text.contains("here.yaml"), "错误里应包含路径: {text}");
    }

    #[test]
    fn missing_bot_token_is_reported() {
        let bot = BotCfg::default();
        let Err(err) = BotCredentials::from_config(&bot) else {
            panic!("缺 bot-token 时必须报错");
        };
        assert!(err.to_string().contains("bot.bot-token"), "实际: {err}");
    }

    #[test]
    fn api_id_and_hash_fall_back_to_builtin_defaults() {
        let bot = BotCfg {
            bot_token: Some("111:AAA".to_string()),
            ..BotCfg::default()
        };
        let creds = BotCredentials::from_config(&bot).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(creds.api_id, DEFAULT_APP_ID);
        assert_eq!(creds.api_hash, DEFAULT_APP_HASH);
    }

    #[test]
    fn explicit_api_credentials_win_over_defaults() {
        let bot = BotCfg {
            bot_token: Some("111:AAA".to_string()),
            api_id: Some(999),
            api_hash: Some("custom".to_string()),
            ..BotCfg::default()
        };
        let creds = BotCredentials::from_config(&bot).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(creds.api_id, 999);
        assert_eq!(creds.api_hash, "custom");
    }

    #[test]
    fn credentials_are_extracted_when_complete() {
        let bot = BotCfg {
            api_id: Some(12345),
            api_hash: Some("  abcdef  ".to_string()),
            bot_token: Some(" 111:AAA  ".to_string()),
            ..BotCfg::default()
        };
        let creds = BotCredentials::from_config(&bot).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(creds.api_id, 12345);
        assert_eq!(creds.api_hash, "abcdef");
        assert_eq!(creds.bot_token, "111:AAA");
    }

    #[test]
    fn token_redaction_keeps_id_and_tail_only() {
        assert_eq!(redact_token("123456:AAFsecret9xyz"), "123456:***9xyz");
        assert_eq!(redact_token("short"), "***");
        assert_eq!(redact_token(""), "***");
    }
}
