use super::super::util::unquote_plus;
use super::{ParseError, Proxy, Result, set, unquote, urlsplit};

pub(super) fn port_start(range: &str) -> Result<u16> {
    let error = || ParseError::Invalid("invalid port range".into());
    let parse = |s: &str| {
        s.parse::<u16>()
            .ok()
            .filter(|&n| n > 0 && !s.starts_with('+'))
            .ok_or_else(error)
    };
    if let Some((first, last)) = range.split_once('-') {
        let start = parse(first)?;
        if start > parse(last)? {
            return Err(error());
        }
        Ok(start)
    } else {
        parse(range)
    }
}

pub(super) fn parse(line: &str) -> Result<Vec<Proxy>> {
    let parsed = urlsplit(line);
    let error = || ParseError::Invalid("invalid Mieru link".into());
    let user = parsed.username.filter(|s| !s.is_empty()).ok_or_else(error)?;
    let password = parsed.password.filter(|s| !s.is_empty()).ok_or_else(error)?;
    if parsed.hostname.is_empty() || parsed.port.is_some() || !matches!(parsed.path.as_str(), "" | "/") {
        return Err(error());
    }
    let mut base = Proxy::new();
    set(&mut base, "type", "mieru");
    set(&mut base, "username", unquote(&user));
    set(&mut base, "password", unquote(&password));
    set(&mut base, "server", parsed.hostname.as_str());
    set(&mut base, "udp", true);
    let mut ports = Vec::new();
    let mut protocols = Vec::new();
    let mut transport = Vec::new();
    let mut label = unquote(&parsed.fragment);
    for part in parsed.query.split('&') {
        let Some((key, raw)) = part.split_once('=') else {
            continue;
        };
        let value = unquote_plus(raw);
        match key {
            "port" => ports.push(value),
            "protocol" => protocols.push(value),
            "transport" => transport.push(value),
            "profile" if label.is_empty() => label = value,
            "multiplexing" | "handshake-mode" | "traffic-pattern" if !base.contains_key(key) && !value.is_empty() => {
                set(&mut base, key, value)
            }
            _ => (),
        }
    }
    if label.is_empty() {
        label = parsed.hostname;
    }
    if protocols.is_empty() {
        protocols = transport;
    }
    if ports.is_empty() || ports.len() != protocols.len() {
        return Err(error());
    }
    let multi = ports.len() > 1;
    ports
        .into_iter()
        .zip(protocols)
        .map(|(port, protocol)| {
            let start = port_start(&port)?;
            let protocol = protocol.to_ascii_uppercase();
            if !matches!(protocol.as_str(), "TCP" | "UDP") {
                return Err(error());
            }
            let mut node = base.clone();
            set(
                &mut node,
                "name",
                if multi {
                    format!("{label}:{port}/{protocol}")
                } else {
                    label.clone()
                },
            );
            set(&mut node, "transport", protocol);
            if port.contains('-') {
                set(&mut node, "port-range", port);
            } else {
                set(&mut node, "port", start);
            }
            Ok(node)
        })
        .collect()
}
