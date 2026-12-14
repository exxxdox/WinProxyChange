use super::{AUTO_PROXY_FLAGS, EnvValue, MANUAL_PROXY, Settings};

/// A known HTTPS path can share a measurement. Windows retains control when
/// automatic configuration or a nonstandard rule makes that path uncertain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Route {
    Windows,
    Direct,
    Http(String),
}

impl Settings {
    pub fn system_route(&self, host: &str) -> Route {
        if self.flags & AUTO_PROXY_FLAGS != 0 {
            return Route::Windows;
        }
        if self.flags & MANUAL_PROXY == 0 {
            return Route::Direct;
        }
        // Only infer the outcome of simple Windows rules for the two public FQDNs.
        // Let WinINet handle protocol maps, port-specific rules and other patterns.
        let host = host.to_ascii_lowercase();
        for rule in self.bypass.split(';').map(str::trim) {
            if rule.is_empty() || rule.eq_ignore_ascii_case("<local>") {
                continue;
            }
            if !rule
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '*'))
            {
                return Route::Windows;
            }
            // A single wildcard may appear anywhere, e.g. 127.* or *example.org.
            let rule = rule.to_ascii_lowercase();
            let matches = match rule.split_once('*') {
                None => host == rule,
                Some((_, suffix)) if suffix.contains('*') => return Route::Windows,
                Some((prefix, suffix)) => host
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.ends_with(suffix)),
            };
            if matches {
                return Route::Direct;
            }
        }
        http_proxy(&self.server).unwrap_or(Route::Windows)
    }

    pub fn environment_route(&self, host: &str) -> Option<Route> {
        // HTTPS probes never inherit the application's process environment or HTTP_PROXY.
        let proxy = literal(&self.env[1])?;
        if proxy.trim().is_empty() {
            return Some(Route::Direct);
        }
        let bypass = literal(&self.env[2])?;
        if bypass
            .split(',')
            .any(|rule| bypasses_https(host, rule.trim()))
        {
            return Some(Route::Direct);
        }
        http_proxy(&proxy)
    }
}

fn literal(value: &Option<EnvValue>) -> Option<String> {
    match value {
        Some(value) => value.literal_text(),
        None => Some(String::new()),
    }
}

fn is_subdomain(host: &str, domain: &str) -> bool {
    host.to_ascii_lowercase()
        .strip_suffix(&domain.to_ascii_lowercase())
        .is_some_and(|prefix| prefix.ends_with('.'))
}

fn bypasses_https(host: &str, rule: &str) -> bool {
    let rule = rule.strip_suffix(":443").unwrap_or(rule);
    if rule == "*" {
        return true;
    }
    let domain = rule
        .strip_prefix("*.")
        .or_else(|| rule.strip_prefix('.'))
        .unwrap_or(rule);
    host.eq_ignore_ascii_case(domain) || is_subdomain(host, domain)
}

fn http_proxy(value: &str) -> Option<Route> {
    // WinINet accepts a proxy list. Pass only one validated HTTP authority, never
    // credentials, other schemes, or arbitrary text from the registry.
    let value = value.trim();
    let authority = match value.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => rest,
        Some(_) => return None,
        None => value,
    };
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if authority.ends_with(':')
        || !authority
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
    {
        return None;
    }
    let url = url::Url::parse(&format!("http://{authority}")).ok()?;
    let port = url.port_or_known_default()?;
    (port != 0).then_some(Route::Http(format!("{}:{port}", url.host()?)))
}
