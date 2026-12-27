//! Which sites the browser tools may act on: the patterns a saved grant or a blocked site
//! names, and the verdict for a page's URL. Pure; the grants file is `imperium-web`'s.

/// A site as grants name it: the lowercase ASCII (punycode) host without a trailing dot or a
/// leading `www.`, with the port when it is not the scheme's default. `None` for a URL that is
/// not on a site (`about:blank`, `data:`, `file:`) or cannot be read. Userinfo is never part
/// of it.
pub fn site_of(url: &str) -> Option<String> {
    let url = url::Url::parse(url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
        return None;
    }
    let host = plain_host(url.host_str()?);
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

fn plain_host(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    match host.strip_prefix("www.") {
        Some(rest) if rest.contains('.') => rest.to_string(),
        _ => host,
    }
}

/// A pattern the user or a config wrote, as [`site_of`] spells sites: a host, `host:port`,
/// `*.domain` or a URL. `None` for anything else.
pub fn normalize_pattern(pattern: &str) -> Option<String> {
    let pattern = pattern.trim();
    let (wild, rest) = match pattern.strip_prefix("*.") {
        Some(rest) => (true, rest),
        None => (false, pattern),
    };
    if rest.is_empty() || rest.contains('*') || rest.contains('@') {
        return None;
    }
    let site = if rest.contains("://") {
        site_of(rest)?
    } else if rest.contains(['/', '?', '#']) {
        return None;
    } else {
        site_of(&format!("https://{rest}"))?
    };
    Some(if wild { format!("*.{site}") } else { site })
}

/// Whether `pattern` covers `site` (a [`site_of`] value). `*.domain` covers the domain and
/// its subdomains; a plain pattern covers that site only.
pub fn covers(pattern: &str, site: &str) -> bool {
    match pattern.strip_prefix("*.") {
        Some(domain) => {
            site == domain
                || site
                    .strip_suffix(domain)
                    .is_some_and(|head| head.ends_with('.'))
        }
        None => site == pattern,
    }
}

/// Whether a `browser.blocked_sites` entry covers `site`: a blocked domain blocks its
/// subdomains and every port too.
pub fn blocked(entry: &str, site: &str) -> bool {
    let Some(entry) = normalize_pattern(entry) else {
        return false;
    };
    let domain = entry.strip_prefix("*.").unwrap_or(&entry);
    let host = match site.rsplit_once(':') {
        Some((host, port)) if !domain.contains(':') && port.parse::<u16>().is_ok() => host,
        _ => site,
    };
    covers(&format!("*.{domain}"), host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_is_the_host_however_it_is_spelled() {
        for url in [
            "https://example.com/a?b",
            "http://EXAMPLE.com./",
            "https://www.example.com",
            "https://user:pw@example.com/",
        ] {
            assert_eq!(site_of(url).as_deref(), Some("example.com"), "{url}");
        }
        assert_eq!(
            site_of("https://example.com@evil.test/").as_deref(),
            Some("evil.test")
        );
        assert_eq!(
            site_of("https://b\u{fc}cher.example/").as_deref(),
            Some("xn--bcher-kva.example")
        );
        assert_eq!(
            normalize_pattern("B\u{fc}cher.example"),
            Some("xn--bcher-kva.example".into())
        );
        assert_eq!(
            site_of("http://localhost:3000/").as_deref(),
            Some("localhost:3000")
        );
        assert_eq!(site_of("about:blank"), None);
        assert_eq!(site_of("data:text/html,x"), None);
    }

    #[test]
    fn a_wildcard_covers_subdomains_and_blocking_is_broad() {
        assert!(covers("*.example.org", "example.org"));
        assert!(covers("*.example.org", "a.b.example.org"));
        assert!(!covers("*.example.org", "badexample.org"));
        assert!(!covers("docs.rs", "evil.docs.rs"));
        assert!(blocked("example.org", "a.example.org:8080"));
        assert!(!blocked("example.org", "example.org.evil.test"));
        assert_eq!(normalize_pattern("*"), None);
        assert_eq!(normalize_pattern("a.com/path"), None);
    }
}
