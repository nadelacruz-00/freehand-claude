//! What Freehand's desktop shell decides without a window, kept apart so `cargo test` needs no GUI libraries.
pub mod cli;
pub mod devproxy;
pub mod updates;
pub mod wsl;
pub mod http;
pub mod notice;
pub mod recovery;
pub mod shortcuts;
pub mod state;
pub mod thumbnail;

use url::Url;

/// The page's address as `freehand web --background` prints it (first line, JSON with a local `url` and a token),
/// and whether a busy older build is still serving it (`stale`).
pub fn parse_server(stdout: &str) -> Option<(String, bool)> {
    let first = stdout.lines().next()?;
    let value: serde_json::Value = serde_json::from_str(first).ok()?;
    let url = Url::parse(value.get("url")?.as_str()?).ok()?;
    let token = url.query_pairs().any(|(key, value)| key == "token" && !value.is_empty());
    let stale = value.get("stale").and_then(serde_json::Value::as_bool) == Some(true);
    (url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && token).then(|| (url.to_string(), stale))
}

pub fn parse_address(stdout: &str) -> Option<String> {
    parse_server(stdout).map(|(address, _)| address)
}

/// `http://host:port` of an address, or "" for one that does not parse (which then matches nothing).
pub fn origin(address: &str) -> String {
    Url::parse(address).map(|url| url.origin().ascii_serialization()).unwrap_or_default()
}

pub fn token(address: &str) -> String {
    Url::parse(address).ok()
        .and_then(|url| url.query_pairs().find(|(key, _)| key == "token").map(|(_, value)| value.into_owned()))
        .unwrap_or_default()
}

/// Whether a page at *page* is the one the shell opened: same scheme, host and port, and not an opaque origin.
pub fn trusted(page: &str, allowed: Option<&str>) -> bool {
    match allowed {
        Some(allowed) if !allowed.is_empty() => {
            let page = origin(page);
            !page.is_empty() && page != "null" && page == allowed
        }
        _ => false,
    }
}

/// An HTML file's preview from the service (`html_preview.py`): its own loopback port, a grant of 32 URL-safe
/// characters, then the file. The page shows it in a sandboxed frame, whose loading the webview also asks about.
pub fn html_preview(address: &str) -> bool {
    let Ok(url) = url::Url::parse(address) else { return false };
    let mut parts = url.path().trim_start_matches('/').splitn(2, '/');
    let grant = parts.next().unwrap_or("");
    url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.port().is_some()
        && grant.len() == 32 && grant.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && parts.next().is_some_and(|file| !file.is_empty())
}

/// The `#...` of an address, which names the open session.
pub fn fragment(address: &str) -> String {
    Url::parse(address).ok().and_then(|url| url.fragment().map(|f| format!("#{f}"))).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_must_be_local_http_with_a_token() {
        let ok = "{\"url\": \"http://127.0.0.1:8123/?token=abc\"}\nmore";
        assert_eq!(parse_address(ok).as_deref(), Some("http://127.0.0.1:8123/?token=abc"));
        assert_eq!(parse_server(ok).unwrap().1, false);
        let stale = "{\"url\": \"http://127.0.0.1:8123/?token=abc\", \"stale\": true}";
        assert_eq!(parse_server(stale).unwrap().1, true, "a busy older build still serves the page");
        for bad in ["", "not json", "{\"url\": \"https://127.0.0.1:8123/?token=a\"}",
                    "{\"url\": \"http://example.com:8123/?token=a\"}", "{\"url\": \"http://127.0.0.1:8123/\"}",
                    "{\"url\": \"http://127.0.0.1:8123/?token=\"}", "{\"url\": 4}"] {
            assert_eq!(parse_address(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_the_opened_origin_is_trusted() {
        let allowed = origin("http://127.0.0.1:8123/?token=abc");
        assert_eq!(allowed, "http://127.0.0.1:8123");
        assert!(trusted("http://127.0.0.1:8123/#s1", Some(&allowed)));
        assert!(!trusted("http://127.0.0.1:8124/", Some(&allowed)));
        assert!(!trusted("https://elsewhere.example/", Some(&allowed)));
        assert!(!trusted("tauri://localhost/notice.html", Some(&allowed)));
        assert!(!trusted("data:text/html,hi", Some("null")));
        assert!(!trusted("http://127.0.0.1:8123/", None));
        assert_eq!(token("http://127.0.0.1:8123/?token=abc"), "abc");
        assert_eq!(fragment("http://127.0.0.1:8123/#s1"), "#s1");
        let grant = "AbCdEfGhIjKlMnOpQrStUvWxYz012-_9";
        assert!(html_preview(&format!("http://127.0.0.1:40123/{grant}/page.html")));
        assert!(!html_preview(&format!("http://127.0.0.1:40123/{grant}/")), "a file is named");
        assert!(!html_preview("http://127.0.0.1:40123/short/page.html"));
        assert!(!html_preview(&format!("https://example.com:40123/{grant}/page.html")));
        assert!(!html_preview(&format!("http://localhost:40123/{grant}/page.html")));
        assert_eq!(fragment("http://127.0.0.1:8123/"), "");
    }
}
