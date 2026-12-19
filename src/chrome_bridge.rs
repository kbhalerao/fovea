use std::{
    collections::{HashSet, VecDeque},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use gpui::SharedString;
use serde::{Deserialize, Serialize};

use crate::carousel::CarouselNode;

pub(crate) const CHROME_BRIDGE_ADDR: &str = "127.0.0.1:47821";
const BRIDGE_HEADER: &str = "x-fovea-bridge";

pub(crate) fn bridge_request_allowed(has_bridge_header: bool, origin: Option<&str>) -> bool {
    has_bridge_header && origin.is_none_or(|o| o.starts_with("chrome-extension://"))
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChromeTab {
    pub(crate) id: i64,
    #[serde(rename = "windowId")]
    pub(crate) window_id: i64,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) active: bool,
}

#[derive(Deserialize)]
pub(crate) struct ChromeTabsPayload {
    #[serde(default)]
    pub(crate) tabs: Vec<ChromeTab>,
}

#[derive(Serialize, Clone, Debug)]
pub(crate) struct ChromeCommand {
    pub(crate) action: &'static str,
    #[serde(rename = "tabId")]
    pub(crate) tab_id: i64,
    #[serde(rename = "windowId")]
    pub(crate) window_id: i64,
}

#[derive(Default)]
pub(crate) struct ChromeBridgeShared {
    pub(crate) tabs: Vec<ChromeTab>,
    pub(crate) last_seen: Option<Instant>,
    pub(crate) revision: u64,
    /// True once the extension has sent its tab list.
    pub(crate) tabs_received: bool,
}

pub(crate) type ChromeCmdQueue = Arc<(Mutex<VecDeque<ChromeCommand>>, Condvar)>;

pub(crate) fn apply_tabs_update(
    shared: &mut ChromeBridgeShared,
    tabs: Vec<ChromeTab>,
    now: Instant,
) -> bool {
    shared.last_seen = Some(now);
    shared.tabs_received = true;
    if shared.tabs == tabs {
        return false;
    }
    shared.tabs = tabs;
    shared.revision = shared.revision.wrapping_add(1);
    true
}

pub(crate) fn start_chrome_bridge() -> (Arc<Mutex<ChromeBridgeShared>>, ChromeCmdQueue) {
    let shared = Arc::new(Mutex::new(ChromeBridgeShared::default()));
    let queue: ChromeCmdQueue = Arc::new((Mutex::new(VecDeque::new()), Condvar::new()));

    let shared_bg = Arc::clone(&shared);
    let queue_bg = Arc::clone(&queue);

    std::thread::spawn(move || {
        let listener = match TcpListener::bind(CHROME_BRIDGE_ADDR) {
            Ok(l) => l,
            Err(err) => {
                eprintln!("chrome-bridge: unable to bind {CHROME_BRIDGE_ADDR}: {err}");
                return;
            }
        };

        for stream in listener.incoming().flatten() {
            let shared_c = Arc::clone(&shared_bg);
            let queue_c = Arc::clone(&queue_bg);
            std::thread::spawn(move || handle_bridge_conn(stream, shared_c, queue_c));
        }
    });

    (shared, queue)
}

pub(crate) fn handle_bridge_conn(
    mut stream: TcpStream,
    shared: Arc<Mutex<ChromeBridgeShared>>,
    queue: ChromeCmdQueue,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];

    // Read headers until "\r\n\r\n"
    let header_end = loop {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
                if buf.len() > 64 * 1024 {
                    return;
                }
            }
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut content_length: usize = 0;
    let mut has_bridge_header = false;
    let mut origin: Option<&str> = None;
    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k.eq_ignore_ascii_case("content-length") {
            content_length = v.parse().unwrap_or(0);
        } else if k.eq_ignore_ascii_case(BRIDGE_HEADER) {
            has_bridge_header = true;
        } else if k.eq_ignore_ascii_case("origin") {
            origin = Some(v);
        }
    }
    let content_length = content_length.min(4 * 1024 * 1024);

    // Web pages can reach this port too. A custom header cannot be sent cross-origin
    // without a CORS preflight, and the preflight below grants nothing, so only the
    // extension (which has host permission and skips CORS) passes.
    if !bridge_request_allowed(has_bridge_header, origin) {
        let _ = stream.write_all(
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        return;
    }

    while buf.len() < header_end + content_length {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    let body = &buf[header_end..(header_end + content_length).min(buf.len())];

    match (method, path) {
        ("POST", "/tabs") => {
            if let Ok(payload) = serde_json::from_slice::<ChromeTabsPayload>(body)
                && let Ok(mut guard) = shared.lock()
            {
                apply_tabs_update(&mut guard, payload.tabs, Instant::now());
            }
            write_http_response(&mut stream, "text/plain", b"ok");
        }
        ("GET", "/cmd") => {
            let mut tabs_received = true;
            if let Ok(mut guard) = shared.lock() {
                guard.last_seen = Some(Instant::now());
                tabs_received = guard.tabs_received;
            }
            let (lock, cvar) = &*queue;
            let cmd = if !tabs_received {
                // The extension sends its tabs after every command, so ask for them at once
                // instead of waiting for its next tab event or 30-second alarm.
                Some(ChromeCommand { action: "sync", tab_id: 0, window_id: 0 })
            } else if let Ok(mut guard) = lock.lock() {
                if guard.is_empty() {
                    guard = cvar
                        .wait_timeout_while(guard, Duration::from_millis(1200), |q| q.is_empty())
                        .map(|(g, _)| g)
                        .unwrap_or_else(|e| e.into_inner().0);
                }
                guard.pop_front()
            } else {
                None
            };
            let json = serde_json::to_vec(&cmd).unwrap_or_else(|_| b"null".to_vec());
            write_http_response(&mut stream, "application/json", &json);
        }
        _ => write_http_response(&mut stream, "text/plain", b"not found"),
    }
}

pub(crate) fn write_http_response(stream: &mut TcpStream, content_type: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
}

pub(crate) fn url_host(url: &str) -> String {
    let without_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    without_scheme
        .split('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("web")
        .to_string()
}

pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

pub(crate) fn match_related_tabs(
    node: &CarouselNode,
    screen: &str,
    tabs: &[ChromeTab],
) -> Vec<(ChromeTab, SharedString)> {
    if tabs.is_empty() {
        return Vec::new();
    }

    let ref_url = node
        .labels
        .get("ref_url")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let ref_title = node
        .labels
        .get("ref_title")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());

    // Extract URLs visible in the terminal buffer
    let screen_urls: Vec<String> = screen
        .split_whitespace()
        .filter_map(|tok| {
            let trimmed = tok.trim_matches(|c: char| {
                matches!(c, '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | '.')
            });
            (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                .then(|| trimmed.to_lowercase())
        })
        .collect();

    // Extract meaningful project/workspace/cwd tokens
    let user = std::env::var("USER").unwrap_or_default().to_lowercase();
    let mut stop: HashSet<&str> = HashSet::from([
        "home", "documents", "users", "code", "docs", "src", "main", "bash", "zsh",
        "shell", "local", "default", "claude", "pilot",
    ]);
    stop.insert(user.as_str());
    let mut tokens: Vec<String> = Vec::new();
    let mut push_tokens = |text: &str| {
        for raw in text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_') {
            let low = raw.to_lowercase();
            if low.len() >= 3 && !stop.contains(low.as_str()) && !tokens.contains(&low) {
                tokens.push(low);
            }
        }
    };
    push_tokens(node.label.as_ref());
    push_tokens(node.workspace.as_ref());
    for seg in node.cwd.as_ref().rsplit('/').take(2) {
        push_tokens(seg);
    }

    let mut scored: Vec<(i32, ChromeTab, SharedString)> = tabs
        .iter()
        .filter_map(|tab| {
            let url_low = tab.url.to_lowercase();
            let title_low = tab.title.to_lowercase();
            if url_low.starts_with("chrome://") || url_low.starts_with("chrome-extension://") {
                return None;
            }

            let mut score = 0;
            let mut reason: Option<String> = None;

            if let Some(ref ru) = ref_url
                && url_low.contains(ru.as_str())
            {
                score += 100;
                reason = Some("ref_url".to_string());
            }
            if let Some(ref rt) = ref_title
                && title_low.contains(rt.as_str())
            {
                score += 85;
                reason.get_or_insert_with(|| "ref_title".to_string());
            }
            if screen_urls.iter().any(|su| {
                let su_base = su.trim_end_matches('/');
                url_low.starts_with(su_base) || su_base.starts_with(url_low.trim_end_matches('/'))
            }) {
                score += 75;
                reason.get_or_insert_with(|| "terminal URL".to_string());
            }

            for tok in &tokens {
                if url_low.contains(tok.as_str()) || title_low.contains(tok.as_str()) {
                    score += 25;
                    reason.get_or_insert_with(|| format!("matches {tok}"));
                }
            }

            if score >= 25 {
                if url_low.starts_with("http://localhost") || url_low.starts_with("http://127.0.0.1")
                {
                    score += 10;
                }
                if tab.active {
                    score += 5;
                }
                Some((
                    score,
                    tab.clone(),
                    SharedString::from(reason.unwrap_or_else(|| "related".to_string())),
                ))
            } else {
                None
            }
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    scored
        .into_iter()
        .take(4)
        .map(|(_, tab, reason)| (tab, reason))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_requires_header_and_extension_origin() {
        assert!(bridge_request_allowed(true, None));
        assert!(bridge_request_allowed(true, Some("chrome-extension://abc")));
        assert!(!bridge_request_allowed(false, None));
        assert!(!bridge_request_allowed(false, Some("chrome-extension://abc")));
        assert!(!bridge_request_allowed(true, Some("https://evil.example")));
    }
    use std::collections::HashMap;
    use crate::herdr::HcTerminal;

    #[test]
    fn url_host_parses_scheme_and_fallback() {
        assert_eq!(url_host("https://github.com/kbhalerao/fovea"), "github.com");
        assert_eq!(url_host("http://localhost:3000/app"), "localhost:3000");
        assert_eq!(url_host(""), "web");
    }

    #[test]
    fn truncate_chars_handles_ascii_and_multibyte_utf8() {
        assert_eq!(truncate_chars("hello", 10), "hello");
        assert_eq!(truncate_chars("hello world", 5), "hello…");
        assert_eq!(truncate_chars("αβγδεζη", 3), "αβγ…");
    }

    #[test]
    fn match_related_tabs_scores_ref_url_terminal_url_and_workspace_uniquely() {
        let mut labels = HashMap::new();
        labels.insert("ref_url".to_string(), "http://localhost:3000".to_string());
        let node = CarouselNode::from_terminal(
            HcTerminal {
                address: "t17".to_string(),
                name: Some("fovea-ui".to_string()),
                agent: Some("claude".to_string()),
                cwd: Some("/home/user/Documents/fovea".to_string()),
                parent: None,
                status: Some("waiting".to_string()),
                turn: 1,
                where_field: None,
                labels,
            },
            0.0,
            1000.0,
        );

        let tabs = vec![
            ChromeTab {
                id: 1,
                window_id: 10,
                title: "Local Dev".to_string(),
                url: "http://localhost:3000/dashboard".to_string(),
                active: false,
            },
            ChromeTab {
                id: 2,
                window_id: 10,
                title: "Docs".to_string(),
                url: "https://gpui.rs/docs/getting-started".to_string(),
                active: false,
            },
            ChromeTab {
                id: 3,
                window_id: 10,
                title: "kbhalerao/fovea".to_string(),
                url: "https://github.com/kbhalerao/fovea".to_string(),
                active: false,
            },
            ChromeTab {
                id: 4,
                window_id: 10,
                title: "Extensions".to_string(),
                url: "chrome://extensions".to_string(),
                active: true,
            },
        ];

        let screen = "Listening on https://gpui.rs/docs/getting-started now";
        let matched = match_related_tabs(&node, screen, &tabs);

        let ids: Vec<i64> = matched.iter().map(|(t, _)| t.id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
        assert_eq!(matched[0].1.as_ref(), "ref_url");
        assert_eq!(matched[1].1.as_ref(), "terminal URL");
        assert!(matched[2].1.as_ref().contains("fovea"));
    }

    #[test]
    fn apply_tabs_update_only_bumps_revision_when_tabs_change() {
        let mut shared = ChromeBridgeShared::default();
        let tab1 = ChromeTab {
            id: 1,
            window_id: 10,
            title: "Fovea".to_string(),
            url: "http://localhost:3000".to_string(),
            active: true,
        };
        let t0 = Instant::now();
        assert!(apply_tabs_update(&mut shared, vec![tab1.clone()], t0));
        assert_eq!(shared.revision, 1);
        assert_eq!(shared.last_seen, Some(t0));

        let t1 = t0 + Duration::from_secs(5);
        assert!(!apply_tabs_update(&mut shared, vec![tab1.clone()], t1));
        assert_eq!(shared.revision, 1);
        assert_eq!(shared.last_seen, Some(t1));

        let mut tab2 = tab1;
        tab2.title = "Fovea Updated".to_string();
        let t2 = t1 + Duration::from_secs(5);
        assert!(apply_tabs_update(&mut shared, vec![tab2], t2));
        assert_eq!(shared.revision, 2);
        assert_eq!(shared.last_seen, Some(t2));
    }
}
