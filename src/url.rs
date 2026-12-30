//! The check of the URL and of the key (`PROTOCOL.md`, section 2).

use std::net::{Ipv4Addr, Ipv6Addr};

const INVALID: &str = "The URL is not valid. Set MOTHTRAP_URL to the base URL of the server, for example \
                       https://errors.example.com.";

/// The scheme and the parts of the authority of a URL.
struct Parts<'a> {
    scheme: String,
    has_user: bool,
    /// With the brackets of an IPv6 address.
    host: &'a str,
}

fn parts(url: &str) -> Option<Parts<'_>> {
    let is_bad = |c: char| c.is_whitespace() || c.is_control() || c == '\\';
    if url.contains(is_bad) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (user, host) = authority
        .rsplit_once('@')
        .map_or((None, authority), |(user, host)| (Some(user), host));
    let (host, port) = if host.starts_with('[') {
        let end = host.find(']')? + 1;
        (host.get(..end)?, host.get(end..)?)
    } else {
        host.split_at(host.find(':').unwrap_or(host.len()))
    };
    let is_port = port.is_empty() || port.strip_prefix(':').is_some_and(|port| port.parse::<u16>().is_ok());
    let is_valid = is_port && !scheme.is_empty() && !host.is_empty() && !rest.contains(['?', '#']);
    is_valid.then(|| Parts {
        scheme: scheme.to_ascii_lowercase(),
        has_user: user.is_some(),
        host,
    })
}

/// The reason why the SDK must not send to the URL, or `None` when the URL is safe.
///
/// The URL must start with `https://`, or with `http://` for an internal host. It must have no user info.
pub(crate) fn problem(url: &str) -> Option<&'static str> {
    let Some(parts) = parts(url) else {
        return Some(INVALID);
    };
    if parts.has_user {
        return Some("The URL has user info. Remove the user name and the password from MOTHTRAP_URL.");
    }
    match parts.scheme.as_str() {
        "https" => None,
        "http" if is_internal(parts.host) => None,
        _ => Some(
            "The URL must start with https://. The SDK accepts http:// only for an internal host: localhost, a name \
             with no dot, *.test, *.internal, *.local, *.localhost, or a loopback or private IP address.",
        ),
    }
}

/// The host of a URL for a log line, with no user info and no control character.
pub(crate) fn host(url: &str) -> String {
    let authority = url
        .split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next());
    let host = authority.map(|text| text.rsplit_once('@').map_or(text, |(_, host)| host));
    let name = host.map(|host| match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
        _ => host,
    });
    match name {
        Some(name) if !name.is_empty() => name.chars().filter(|c| !c.is_control()).take(255).collect(),
        _ if url.starts_with('/') => "the same host".to_owned(),
        _ => "an unknown host".to_owned(),
    }
}

/// True when the host is this computer.
pub(crate) fn is_loopback(url: &str) -> bool {
    parts(url).is_some_and(|parts| {
        let host = parts.host.trim_matches(['[', ']']);
        host.eq_ignore_ascii_case("localhost")
            || host.parse::<Ipv4Addr>().is_ok_and(|address| address.is_loopback())
            || host.parse::<Ipv6Addr>().is_ok_and(|address| address.is_loopback())
    })
}

/// True when the host is internal, so `http://` is safe for it. The check does no DNS lookup.
///
/// A link-local address (`169.254.0.0/16` and `fe80::/10`) is not internal, because the metadata services of the clouds
/// use it.
fn is_internal(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if let Some(address) = host.strip_prefix('[') {
        return address
            .strip_suffix(']')
            .and_then(|address| address.parse().ok())
            .is_some_and(is_internal_v6);
    }
    let (name, is_absolute) = host
        .strip_suffix('.')
        .map_or((host.as_str(), false), |name| (name, true));
    let last = name.rsplit('.').next().unwrap_or_default();
    let digits = last.strip_prefix("0x");
    let is_number = digits.map_or_else(
        || !last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit()),
        |digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()),
    );
    if is_number {
        // Some HTTP clients read `0x7f000001`, `2130706433` and `127.1` as an IPv4 address. So a host with a number
        // at its end must be an address in the usual form.
        return !is_absolute && name.parse().is_ok_and(is_internal_v4);
    }
    let is_letter = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    let is_name = name
        .split('.')
        .all(|label| !label.is_empty() && label.bytes().all(is_letter));
    if !is_name {
        return false;
    }
    if !name.contains('.') {
        // `ai.` is a public name, so a name with a dot only at its end is not internal.
        return name == "localhost" || !is_absolute;
    }
    matches!(last, "localhost" | "test" | "internal" | "local")
}

fn is_internal_v4(address: Ipv4Addr) -> bool {
    address.is_loopback() || address.is_private()
}

fn is_internal_v6(address: Ipv6Addr) -> bool {
    address.is_loopback() || address.is_unique_local() || address.to_ipv4_mapped().is_some_and(is_internal_v4)
}

/// False for a key with a control character, a space or a non-ASCII character. Such a key cannot go into a header.
pub(crate) fn is_key_safe(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_graphic())
}

/// A warning about the form of the key.
pub(crate) fn key_problem(key: &str) -> Option<&'static str> {
    let is_known = |prefixes: [&str; 2]| prefixes.iter().any(|prefix| key.starts_with(prefix));
    let is_long = key.get(4..).is_some_and(|rest| {
        rest.len() == 32
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    });
    if is_known(["mtp_", "rbp_"]) {
        return Some("The key is a browser key (mtp_). A Rust app must use the server key (mts_).");
    }
    (!is_long || !is_known(["mts_", "rbs_"]))
        .then_some("The key does not have the form mts_ plus 32 hex characters. The server will refuse it.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_is_safe_for_each_host_and_http_only_for_an_internal_one() {
        for url in [
            "https://errors.example.com",
            "https://errors.example.com:8443/base/",
            "HTTPS://203.0.113.7",
            "http://localhost:3000",
            "http://localhost.",
            "http://mothtrap:3000",
            "http://errors.test",
            "http://a.b.internal",
            "http://a.local",
            "http://a.localhost",
            "http://127.0.0.1:9",
            "http://10.1.2.3",
            "http://172.31.0.1",
            "http://192.168.1.1",
            "http://[::1]:3000",
            "http://[fd00::1]",
            "http://[::ffff:10.0.0.1]",
        ] {
            assert_eq!(problem(url), None, "{url}");
        }
        for url in [
            "http://errors.example.com",
            "http://ai.",
            "http://203.0.113.7",
            "http://172.32.0.1",
            "http://169.254.169.254",
            "http://[fe80::1]",
            "http://[2001:db8::1]",
            "http://[::ffff:203.0.113.7]",
            "http://0x7f000001",
            "http://2130706433",
            "http://127.1",
            "http://127.0.0.1.",
            "http://a..test",
            "http://-\u{e9}.test",
            "ftp://localhost",
        ] {
            assert!(problem(url).unwrap().starts_with("The URL must start"), "{url}");
        }
    }

    #[test]
    fn a_wrong_url_is_refused() {
        for url in [
            "",
            "errors.example.com",
            "https://",
            "https://a b",
            "https://a:port",
            "https://a\n.test",
            "https://a.test?x=1",
        ] {
            assert_eq!(problem(url), Some(INVALID), "{url}");
        }
        for url in [
            "https://ana:pass@a.test",
            "https://ana@a.test",
            "http://localhost@evil.example",
        ] {
            assert!(problem(url).unwrap().contains("user info"), "{url}");
        }
    }

    #[test]
    fn the_host_of_a_log_line_has_no_login() {
        assert_eq!(host("https://ana:hunter2@a.test:80/x?y"), "a.test");
        assert_eq!(host("http://[::1]:80/"), "[::1]");
        assert_eq!(host("/login"), "the same host");
        assert_eq!(host("x"), "an unknown host");
        assert!(is_loopback("http://127.0.0.1:1") && is_loopback("http://[::1]") && !is_loopback("http://a.test"));
    }

    #[test]
    fn the_form_of_the_key() {
        let hex = "0a".repeat(16);
        assert_eq!(key_problem(&format!("mts_{hex}")), None);
        assert_eq!(key_problem(&format!("rbs_{hex}")), None);
        assert!(key_problem(&format!("mtp_{hex}")).unwrap().contains("browser"));
        assert!(key_problem("abc").unwrap().contains("form"));
        assert!(is_key_safe("abc") && !is_key_safe("a b") && !is_key_safe("a\n") && !is_key_safe("\u{e9}"));
    }
}
