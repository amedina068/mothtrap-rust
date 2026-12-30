//! Chooses the proxy from the variables of the environment.

/// The proxy for a URL. `None` when the SDK must connect to the server itself.
///
/// It reads `HTTPS_PROXY` or `HTTP_PROXY` for the scheme of the URL, then `ALL_PROXY`, and obeys `NO_PROXY`. The
/// lowercase names win. A server on this computer never has a proxy.
pub(super) fn find(url: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let is_https = url.get(..6).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https:"));
    let host = crate::url::host(url).trim_matches(['[', ']']).to_ascii_lowercase();
    if crate::url::is_loopback(url) || is_direct(&host, &read(env, &["no_proxy", "NO_PROXY"])) {
        return None;
    }
    // In a CGI program, the client of the request sets `HTTP_PROXY` with the header `Proxy`.
    let is_cgi = env("REQUEST_METHOD").is_some();
    let names: &[&str] = match (is_https, is_cgi) {
        (true, _) => &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"],
        (false, true) => &["http_proxy", "all_proxy", "ALL_PROXY"],
        (false, false) => &["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"],
    };
    Some(read(env, names)).filter(|proxy| !proxy.is_empty())
}

/// The first variable with a value, or an empty text.
fn read(env: &dyn Fn(&str) -> Option<String>, names: &[&str]) -> String {
    let mut values = names
        .iter()
        .filter_map(|name| env(name))
        .map(|text| text.trim().to_owned());
    values.find(|text| !text.is_empty()).unwrap_or_default()
}

/// Compares the host with `NO_PROXY`: `*`, `example.com` or `.example.com`. A name also matches its children.
fn is_direct(host: &str, list: &str) -> bool {
    list.split([',', ' '])
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .any(|item| {
            let item = item.to_ascii_lowercase();
            // The port of an item, but not the end of an IPv6 address.
            let name = match item.rsplit_once(':') {
                Some((name, port)) if !name.contains(':') && port.bytes().all(|byte| byte.is_ascii_digit()) => name,
                _ => &item,
            };
            let name = name
                .trim_matches(['[', ']'])
                .trim_start_matches("*.")
                .trim_start_matches('.');
            name == "*"
                || name == host
                || host
                    .strip_suffix(name)
                    .is_some_and(|rest| rest.ends_with('.') && !name.is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy(url: &str, variables: &[(&str, &str)]) -> Option<String> {
        find(url, &|name| {
            let found = variables.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn the_scheme_of_the_url_chooses_the_variable() {
        let all = [
            ("HTTPS_PROXY", "http://s.test:1"),
            ("HTTP_PROXY", "http://h.test:2"),
            ("ALL_PROXY", "http://a.test:3"),
        ];
        assert_eq!(
            proxy("https://errors.example.com", &all).as_deref(),
            Some("http://s.test:1")
        );
        assert_eq!(proxy("http://mothtrap:3000", &all).as_deref(), Some("http://h.test:2"));
        assert_eq!(
            proxy("https://errors.example.com", &all[1..]).as_deref(),
            Some("http://a.test:3")
        );
        assert_eq!(proxy("https://errors.example.com", &all[1..2]), None);
        assert_eq!(proxy("https://errors.example.com", &[]), None);
        let lower = [("HTTPS_PROXY", "http://s.test:1"), ("https_proxy", "http://low.test:1")];
        assert_eq!(
            proxy("https://errors.example.com", &lower).as_deref(),
            Some("http://low.test:1")
        );
        assert_eq!(proxy("https://errors.example.com", &[("HTTPS_PROXY", " ")]), None);
    }

    #[test]
    fn a_request_header_does_not_set_the_proxy_of_a_cgi_program() {
        let cgi = [("HTTP_PROXY", "http://evil.test"), ("REQUEST_METHOD", "GET")];
        assert_eq!(proxy("http://mothtrap:3000", &cgi), None);
    }

    #[test]
    fn no_proxy_and_this_computer_have_no_proxy() {
        let with = |url: &str, list: &str| proxy(url, &[("ALL_PROXY", "http://a.test"), ("NO_PROXY", list)]).is_some();
        let url = "https://errors.example.com:8443/x";
        for list in [
            "*",
            "errors.example.com",
            "a.test, .example.com",
            "example.com:8443",
            "*.example.com",
            "EXAMPLE.com",
        ] {
            assert!(!with(url, list), "{list}");
        }
        for list in ["", "ample.com", "a.test", "errors.example.com.mx", "."] {
            assert!(with(url, list), "{list}");
        }
        assert!(!with("http://127.0.0.1:3000", "") && !with("http://localhost", "") && !with("http://[::1]:1", ""));
        assert!(!with("http://[fd00::1]:3000", "fd00::1"));
    }
}
