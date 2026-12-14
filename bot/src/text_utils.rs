//! Parses proxy settings and extracts command arguments from messages.

use crate::query::InlineButton;

/// Error encountered while parsing proxy settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Failed to parse proxy address")]
pub struct ParseProxyError;

/// Connection settings for a Telegram proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    pub scheme: String,
    pub hostname: String,
    pub port: i64,
    pub username: Option<String>,
    pub password: Option<String>,
}

/// Parses a proxy address and its optional credentials.
pub fn parse_proxy(url: Option<&str>) -> Result<Option<ProxyConfig>, ParseProxyError> {
    let Some(url) = url else {
        return Ok(None);
    };

    let Some((scheme, rest)) = split_scheme(url) else {
        tracing::warn!(url, "缺少协议头，预期形如 socks5://user:pass@host:1080");
        return Ok(None);
    };
    if !matches!(scheme.as_str(), "socks5" | "http" | "socks4") {
        tracing::warn!(url, "不支持的代理类型");
        return Ok(None);
    }

    let netloc = match rest.strip_prefix("//") {
        Some(after) => after.split(['/', '?', '#']).next().unwrap_or(""),
        None => "",
    };

    let (username, password, hostport) = match netloc.split_once('@') {
        Some((userinfo, hostport)) => {
            let (user, pass) = split_pair(userinfo)?;
            (user, pass, hostport)
        }
        None => ("", "", netloc),
    };
    let (host, port_str) = split_pair(hostport)?;
    let port: i64 = port_str.trim().parse().map_err(|_| ParseProxyError)?;

    let mut config = ProxyConfig {
        scheme,
        hostname: host.to_string(),
        port,
        username: None,
        password: None,
    };
    if !username.is_empty() {
        config.username = Some(username.to_string());
    }
    if !password.is_empty() {
        config.password = Some(password.to_string());
    }
    Ok(Some(config))
}

/// 拆分出小写 scheme 与 ':' 之后的剩余部分；不满足 urlparse 的 scheme 规则时返回 `None`。
fn split_scheme(url: &str) -> Option<(String, &str)> {
    let colon = url.find(':')?;
    if colon == 0 {
        return None;
    }
    let head = &url[..colon];
    let mut chars = head.chars();
    if !chars.next()?.is_ascii_alphabetic() {
        return None;
    }
    if !head
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    Some((head.to_ascii_lowercase(), &url[colon + 1..]))
}

/// Requires exactly two colon-separated components.
fn split_pair(value: &str) -> Result<(&str, &str), ParseProxyError> {
    let mut parts = value.split(':');
    let first = parts.next().unwrap_or("");
    match (parts.next(), parts.next()) {
        (Some(second), None) => Ok((first, second)),
        _ => Err(ParseProxyError),
    }
}

/// Message and reply fields used to find input text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuessTextInput {
    /// Text of the current message.
    pub text: Option<String>,
    /// `msg.quote.text`：`Some` 表示存在 quote 且有文本；无 quote 或文本为空时传 `None`。
    pub quote_text: Option<String>,
    /// `msg.reply_to_message`：`None` 表示没有回复消息。
    pub reply: Option<GuessTextReply>,
}

/// 被回复消息（`msg.reply_to_message`）中 `guess_text` 用到的字段。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuessTextReply {
    /// `reply_to_message.text`。
    pub text: Option<String>,
    /// Indicates a message that replies to itself.
    pub same_id: bool,
    /// `reply_to_message.empty`。
    pub empty: bool,
}

/// Resolves input text from the message and its reply.
pub fn guess_text(input: &GuessTextInput) -> String {
    let tgargs = getarg(input.text.as_deref());
    if tgargs.len() > 1 {
        return tgargs[1].clone();
    }
    if let Some(quote) = input.quote_text.as_deref().filter(|s| !s.is_empty()) {
        return quote.to_string();
    }
    if let Some(reply) = &input.reply {
        if reply.empty {
            return String::new();
        }
        let has_text = reply.text.as_deref().is_some_and(|t| !t.is_empty());
        if has_text && !reply.same_id {
            return reply.text.clone().unwrap_or_default();
        }
        return String::new();
    }
    String::new()
}

/// Splits input into nonempty space-separated arguments.
fn getarg(string: Option<&str>) -> Vec<String> {
    match string {
        None => Vec::new(),
        Some(s) => s
            .trim()
            .split(' ')
            .filter(|x| !x.is_empty())
            .map(str::to_string)
            .collect(),
    }
}

/// Finds the Telegram ID associated with a message.
pub fn get_telegram_id_from_message(from_user_id: Option<i64>, sender_chat_id: Option<i64>) -> i64 {
    from_user_id.or(sender_chat_id).unwrap_or(-1)
}

/// Resolves a Telegram ID from the supplied input.
pub fn get_tgid(from_user_id: Option<i64>, sender_chat_id: Option<i64>) -> i64 {
    get_telegram_id_from_message(from_user_id, sender_chat_id)
}

/// Reads the current page from a pagination button or defaults to page one.
pub fn get_current_page_with_keyboard(keyboard: Option<&[Vec<InlineButton>]>) -> u32 {
    let Some(rows) = keyboard else {
        return 1;
    };
    for row in rows {
        for button in row {
            let text = button.text.as_str();
            if text.is_empty() || !text.contains('/') {
                continue;
            }
            if let Some(page) = match_page(text) {
                return page;
            }
        }
    }
    1
}

/// 匹配 `^(\d+)/\d+$` 并返回第一组数字。
fn match_page(text: &str) -> Option<u32> {
    let (head, tail) = text.split_once('/')?;
    if head.is_empty() || tail.is_empty() {
        return None;
    }
    if !head.bytes().all(|b| b.is_ascii_digit()) || !tail.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    head.parse().ok()
}

/// Generates a random string of the requested length.
pub fn generate_random_string(length: usize) -> String {
    use rand::Rng as _;

    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..length)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn button(text: &str) -> InlineButton {
        InlineButton {
            text: text.to_string(),
            callback_data: String::new(),
            url: None,
        }
    }

    #[test]
    fn parse_proxy_none_returns_none() {
        assert_eq!(parse_proxy(None), Ok(None));
    }

    #[test]
    fn parse_proxy_basic_and_credentials() {
        assert_eq!(
            parse_proxy(Some("socks5://proxy.example.com:1080")).unwrap(),
            Some(ProxyConfig {
                scheme: "socks5".to_string(),
                hostname: "proxy.example.com".to_string(),
                port: 1080,
                username: None,
                password: None,
            })
        );
        assert_eq!(
            parse_proxy(Some("socks5://user:pass@proxy.example.com:1080")).unwrap(),
            Some(ProxyConfig {
                scheme: "socks5".to_string(),
                hostname: "proxy.example.com".to_string(),
                port: 1080,
                username: Some("user".to_string()),
                password: Some("pass".to_string()),
            })
        );
        assert_eq!(
            parse_proxy(Some("http://user:pass@proxy.example.com:8080"))
                .unwrap()
                .unwrap()
                .scheme,
            "http"
        );
        assert_eq!(parse_proxy(Some("socks4://h:1")).unwrap().unwrap().port, 1);
    }

    #[test]
    fn parse_proxy_scheme_is_lowercased_and_netloc_stops_at_path() {
        let cfg = parse_proxy(Some("SOCKS5://Host:1080")).unwrap().unwrap();
        assert_eq!(cfg.scheme, "socks5");
        assert_eq!(cfg.hostname, "Host");

        let cfg = parse_proxy(Some("socks5://h:1080/path?x")).unwrap().unwrap();
        assert_eq!((cfg.hostname.as_str(), cfg.port), ("h", 1080));

        let cfg = parse_proxy(Some("socks5://user:pw@h:1080#f")).unwrap().unwrap();
        assert_eq!(cfg.username.as_deref(), Some("user"));
        assert_eq!(cfg.password.as_deref(), Some("pw"));
        assert_eq!(cfg.hostname, "h");
    }

    #[test]
    fn parse_proxy_empty_credentials_are_omitted() {
        let cfg = parse_proxy(Some("socks5://:1080")).unwrap().unwrap();
        assert_eq!(cfg.hostname, "");
        assert_eq!(cfg.port, 1080);
        assert_eq!(cfg.username, None);
        assert_eq!(cfg.password, None);
    }

    #[test]
    fn parse_proxy_unsupported_scheme_returns_none() {
        assert_eq!(parse_proxy(Some("https://www.example.com/path?x=1#s")), Ok(None));
        assert_eq!(parse_proxy(Some("ftp://a:1")), Ok(None));
        // 'proxy.example.com:1080' -> urlparse scheme='proxy.example.com'（不受支持）
        assert_eq!(parse_proxy(Some("proxy.example.com:1080")), Ok(None));
    }

    #[test]
    fn parse_proxy_malformed_raises() {
        assert_eq!(parse_proxy(Some("socks5://onlyhost")), Err(ParseProxyError));
        assert_eq!(
            parse_proxy(Some("socks5://user:pass:extra@host:1080")),
            Err(ParseProxyError)
        );
        assert_eq!(parse_proxy(Some("socks5://user@host:1080")), Err(ParseProxyError));
        assert_eq!(parse_proxy(Some("socks5://host:port")), Err(ParseProxyError));
        assert_eq!(parse_proxy(Some("socks5:host:1080")), Err(ParseProxyError));
        assert_eq!(parse_proxy(Some("socks5://a@b@h:1")), Err(ParseProxyError));
    }

    fn msg(text: Option<&str>) -> GuessTextInput {
        GuessTextInput {
            text: text.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn guess_text_prefers_second_arg() {
        assert_eq!(guess_text(&msg(Some("/test ss://a b"))), "ss://a");
        assert_eq!(guess_text(&msg(Some("/test  ss://x  y"))), "ss://x");
        // 只有命令、无参数 -> 空
        assert_eq!(guess_text(&msg(Some("/test"))), "");
        // 参数优先于 quote/reply
        let input = GuessTextInput {
            text: Some("/test ss://a b".to_string()),
            quote_text: Some("q".to_string()),
            reply: Some(GuessTextReply {
                text: Some("r".to_string()),
                ..Default::default()
            }),
        };
        assert_eq!(guess_text(&input), "ss://a");
    }

    #[test]
    fn guess_text_falls_back_to_quote_then_reply() {
        let quote = GuessTextInput {
            text: Some("/test".to_string()),
            quote_text: Some("quoted".to_string()),
            ..Default::default()
        };
        assert_eq!(guess_text(&quote), "quoted");

        let reply = GuessTextInput {
            text: Some("/test".to_string()),
            reply: Some(GuessTextReply {
                text: Some("replied".to_string()),
                same_id: false,
                empty: false,
            }),
            ..Default::default()
        };
        assert_eq!(guess_text(&reply), "replied");
    }

    #[test]
    fn guess_text_empty_cases() {
        // 自引用（reply.id == msg.id）-> 空
        let same = GuessTextInput {
            text: Some("/test".to_string()),
            reply: Some(GuessTextReply {
                text: Some("replied".to_string()),
                same_id: true,
                empty: false,
            }),
            ..Default::default()
        };
        assert_eq!(guess_text(&same), "");
        // reply 文本为空 -> 空
        let blank = GuessTextInput {
            text: Some("/test".to_string()),
            reply: Some(GuessTextReply {
                text: Some(String::new()),
                same_id: false,
                empty: false,
            }),
            ..Default::default()
        };
        assert_eq!(guess_text(&blank), "");
        // reply.empty -> 空
        let empty = GuessTextInput {
            text: Some("/test".to_string()),
            reply: Some(GuessTextReply {
                text: Some("x".to_string()),
                same_id: false,
                empty: true,
            }),
            ..Default::default()
        };
        assert_eq!(guess_text(&empty), "");
        // quote 存在但文本为空 -> 空
        let empty_quote = GuessTextInput {
            text: Some(String::new()),
            quote_text: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(guess_text(&empty_quote), "");
        // text 为 None -> 空
        assert_eq!(guess_text(&msg(None)), "");
    }

    // ---- get_telegram_id_from_message ----

    #[test]
    fn telegram_id_prefers_from_user_then_sender_chat() {
        assert_eq!(get_telegram_id_from_message(Some(111), None), 111);
        assert_eq!(get_telegram_id_from_message(None, Some(222)), 222);
        assert_eq!(get_telegram_id_from_message(None, None), -1);
        // A zero ID is valid and must not trigger the fallback.
        assert_eq!(get_telegram_id_from_message(Some(0), Some(9)), 0);
        assert_eq!(get_tgid(None, Some(9)), 9);
    }

    // ---- get_current_page_with_keyboard ----

    #[test]
    fn current_page_matches_or_defaults_to_one() {
        assert_eq!(get_current_page_with_keyboard(None), 1);
        assert_eq!(get_current_page_with_keyboard(Some(&[vec![button("1/3")]])), 1);
        // 前后带空格不匹配 `^\d+/\d+$`
        assert_eq!(get_current_page_with_keyboard(Some(&[vec![button(" 2/5 ")]])), 1);
        // 跳过无关按钮后命中
        assert_eq!(
            get_current_page_with_keyboard(Some(&[vec![button("abc"), button("7/9")]])),
            7
        );
        // '1/3/4' 不匹配
        assert_eq!(get_current_page_with_keyboard(Some(&[vec![button("1/3/4")]])), 1);
        assert_eq!(get_current_page_with_keyboard(Some(&[vec![button("10/10")]])), 10);
        assert_eq!(get_current_page_with_keyboard(Some(&[vec![button("hello")]])), 1);
        assert_eq!(get_current_page_with_keyboard(Some(&[vec![button("")]])), 1);
    }

    // ---- generate_random_string ----

    #[test]
    fn random_string_has_expected_length_and_charset() {
        let s = generate_random_string(24);
        assert_eq!(s.len(), 24);
        assert!(s.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_eq!(generate_random_string(0), "");
        assert_ne!(generate_random_string(16), generate_random_string(16));
    }
}
