//! Keeps web pages out of the local API.
//!
//! The API listens on `127.0.0.1` only, but a page open in the user's browser can still *send* requests to
//! it, and a hostile DNS name can point at the PC ("DNS rebinding").  Programs on the PC are not affected:
//! they send no `Origin` and talk to `127.0.0.1` directly.  So every request must pass two checks, whatever
//! its route: the `Host` header names this very server, and if the browser says where the request comes
//! from (`Origin` / `Sec-Fetch-Site`), that is the panel itself, never another site.

/// The `Host` values that address this server.
pub fn allowed_hosts(port: u16) -> [String; 3] {
    [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ]
}

/// Checks the three relevant header values (missing headers are `None` or empty).
/// Returns `None` when the request may proceed, otherwise the reason it is refused.
pub fn check_values(
    host: Option<&str>,
    origin: Option<&str>,
    sec_fetch_site: Option<&str>,
    port: u16,
) -> Option<String> {
    let hosts = allowed_hosts(port);
    let host = host.unwrap_or("").trim().to_lowercase();
    if !host.is_empty() && !hosts.contains(&host) {
        return Some(
            "Unexpected Host header: the Rubber Ring API only answers requests addressed to the local loopback address."
                .to_string(),
        );
    }
    let origin = origin.unwrap_or("").trim().to_lowercase();
    if !origin.is_empty() && !hosts.iter().any(|h| origin == format!("http://{h}")) {
        return Some("Requests from other web sites are not allowed.".to_string());
    }
    let site = sec_fetch_site.unwrap_or("").trim().to_lowercase();
    if !matches!(site.as_str(), "" | "same-origin" | "none") {
        return Some("Requests from other web sites are not allowed.".to_string());
    }
    None
}

/// Like [`check_values`] with a header lookup closure (`header("Host")` etc.; case handling is the
/// closure's business).
pub fn check_request<F: Fn(&str) -> Option<String>>(header: F, port: u16) -> Option<String> {
    let host = header("Host");
    let origin = header("Origin");
    let site = header("Sec-Fetch-Site");
    check_values(host.as_deref(), origin.as_deref(), site.as_deref(), port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn headers(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_lowercase(), (*v).to_string()))
            .collect();
        move |name: &str| map.get(&name.to_lowercase()).cloned()
    }

    #[test]
    fn programs_and_the_panel_pass() {
        assert_eq!(
            check_request(headers(&[("Host", "127.0.0.1:8765")]), 8765),
            None
        );
        assert_eq!(
            check_request(
                headers(&[
                    ("Host", "localhost:8765"),
                    ("Origin", "http://localhost:8765"),
                    ("Sec-Fetch-Site", "same-origin")
                ]),
                8765
            ),
            None
        );
        assert_eq!(check_request(headers(&[]), 8765), None);
        assert_eq!(
            check_request(
                headers(&[
                    ("Host", "[::1]:8765"),
                    ("Origin", "http://[::1]:8765"),
                    ("Sec-Fetch-Site", "none")
                ]),
                8765
            ),
            None
        );
        assert_eq!(
            check_request(headers(&[("Host", "  LOCALHOST:8765 ")]), 8765),
            None
        );
        assert_eq!(check_values(Some(""), Some(""), Some(""), 1), None);
    }

    #[test]
    fn other_sites_and_hosts_are_refused() {
        let host = ("Host", "127.0.0.1:8765");
        for extra in [
            vec![host, ("Origin", "https://evil.example")],
            vec![host, ("Origin", "null")],
            vec![host, ("Origin", "http://127.0.0.1:9999")],
            vec![host, ("Origin", "https://127.0.0.1:8765")],
            vec![host, ("Sec-Fetch-Site", "cross-site")],
            vec![host, ("Sec-Fetch-Site", "same-site")],
            vec![("Host", "rebind.evil.example:8765")],
            vec![("Host", "127.0.0.1:1234")],
            vec![("Host", "127.0.0.1")],
            vec![("Host", "127.0.0.1:8765.evil.example")],
        ] {
            assert!(check_request(headers(&extra), 8765).is_some(), "{extra:?}");
        }
    }

    #[test]
    fn reasons_match_the_documented_texts() {
        assert_eq!(
            check_values(Some("evil:8765"), None, None, 8765).unwrap(),
            "Unexpected Host header: the Rubber Ring API only answers requests addressed to the local loopback address."
        );
        assert_eq!(
            check_values(None, Some("https://evil"), None, 8765).unwrap(),
            "Requests from other web sites are not allowed."
        );
        assert_eq!(
            check_values(None, None, Some("cross-site"), 8765).unwrap(),
            "Requests from other web sites are not allowed."
        );
        assert_eq!(
            allowed_hosts(80),
            ["127.0.0.1:80", "localhost:80", "[::1]:80"]
        );
    }
}
