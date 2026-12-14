//! Initializes bot commands, latency logging, and subscription blocklists.

use std::time::Instant;

use grammers_client::Client;
use grammers_client::tl;

use koipy_core::collector::blacklist::{BlacklistCollector, sub_domain_black_list, sub_url_black_list};
use koipy_core::config::KoiConfig;
use koipy_core::localization::LanguagePack;

/// Updates the Telegram command list from configuration.
pub async fn sync_bot_commands(client: &Client, config: &KoiConfig, lang: &LanguagePack) {
    if config.bot.bypassMode {
        tracing::debug!("{}", lang.get_or("bypass", ""));
    }

    let mut botcmds: Vec<tl::enums::BotCommand> = if config.bot.autoResetCommands {
        Vec::new()
    } else {
        match client
            .invoke(&tl::functions::bots::GetBotCommands {
                scope: tl::enums::BotCommandScope::Default,
                lang_code: String::new(),
            })
            .await
        {
            Ok(commands) => commands,
            Err(error) => {
                tracing::warn!(error = %error, "读取 TG 已有 bot 命令失败，按空列表处理");
                Vec::new()
            }
        }
    };

    if config.bot.commands.is_empty() {
        return;
    }
    tracing::info!("{}", lang.get_or("setcmd", ""));

    let mut cmd_lists = config.bot.commands.clone();
    cmd_lists.sort_by(|a, b| a.name.cmp(&b.name));

    for item in &cmd_lists {
        if !item.enable || item.name.is_empty() {
            continue;
        }
        let description = if item.text.is_empty() {
            item.name.trim_start_matches('/').to_string()
        } else {
            item.text.clone()
        };
        let target = tl::types::BotCommand {
            command: item.name.trim_start_matches('/').to_string(),
            description,
            ephemeral: false,
        };
        let same = |existing: &tl::enums::BotCommand| match existing {
            tl::enums::BotCommand::Command(x) => x.command == target.command && x.description == target.description,
        };
        if item.pin {
            if !botcmds.iter().any(same) {
                botcmds.push(tl::enums::BotCommand::Command(target));
            }
        } else {
            botcmds.retain(|existing| !same(existing));
        }
    }

    if let Err(error) = client
        .invoke(&tl::functions::bots::SetBotCommands {
            scope: tl::enums::BotCommandScope::Default,
            lang_code: String::new(),
            commands: botcmds.clone(),
        })
        .await
    {
        tracing::warn!(error = %error, "设置 bot 命令失败");
        return;
    }
    tracing::debug!("{}{botcmds:?}", lang.get_or("setcmd2", ""));
}

/// Logs the round-trip time of a Telegram ping.
pub async fn log_latency(client: &Client) {
    let started = Instant::now();
    match client.invoke(&tl::functions::Ping { ping_id: 0 }).await {
        Ok(_) => {
            let ms = (started.elapsed().as_secs_f64() * 1000.0).round() as i64;
            tracing::info!("Ping Pong time used: {ms}ms");
        }
        Err(error) => tracing::warn!(error = %error, "Ping 失败"),
    }
}

/// Loads subscription blocklists into the shared cache.
pub async fn init_sub_blacklist(config: &KoiConfig, lang: &LanguagePack) {
    let collector = BlacklistCollector::new(
        config.bot.inviteBlacklistURL.as_ref().map(|v| yaml_strings(v)),
        config.bot.inviteBlacklistDomain.as_ref().map(|v| yaml_strings(v)),
        config.network.httpProxy.as_deref(),
    );
    let Ok((urls, domains)) = collector.collect(None).await else {
        tracing::warn!("{}", lang.get_or("init2", ""));
        return;
    };

    if first_is_usable(&urls) {
        sub_url_black_list()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .update(urls.iter().flatten());
        tracing::info!("{}{:?}", lang.get_or("init1", ""), collector.remote_url);
    }
    if first_is_usable(&domains) {
        sub_domain_black_list()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .update(domains.iter().flatten());
        tracing::info!("{}{:?}", lang.get_or("init3", ""), collector.remote_url2);
    } else {
        tracing::warn!("{}", lang.get_or("init2", ""));
    }
}

/// Checks whether the first blocklist entry is usable.
fn first_is_usable(list: &[Option<String>]) -> bool {
    list.first()
        .is_some_and(|item| item.as_ref().is_some_and(|text| !text.is_empty()))
}

/// Extracts strings from an optional YAML list.
fn yaml_strings(values: &[serde_yaml::Value]) -> Vec<String> {
    values
        .iter()
        .filter_map(serde_yaml::Value::as_str)
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn first_is_usable_matches_python_truthiness() {
        assert!(!first_is_usable(&[]));
        assert!(!first_is_usable(&[None]));
        assert!(!first_is_usable(&[Some(String::new())]));
        assert!(first_is_usable(&[Some("a.com".to_string())]));
        assert!(!first_is_usable(&[None, Some("a.com".to_string())]));
    }

    #[test]
    fn yaml_strings_keeps_only_strings() {
        let values: Vec<serde_yaml::Value> = serde_yaml::from_str("- a.com\n- 1\n- b.com\n").expect("yaml");
        assert_eq!(yaml_strings(&values), vec!["a.com", "b.com"]);
    }

    #[test]
    fn blacklist_update_consumes_collected_urls() {
        let urls = [Some("A.com\nB.com".to_string()), None];
        let mut list = koipy_core::collector::blacklist::BlackList::new();
        list.update(urls.iter().flatten());
        assert_eq!(list.0, vec!["a.com", "b.com"]);
    }
}
