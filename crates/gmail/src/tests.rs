use super::*;
use crate::oauth::{AUTH_URI, REVOKE_URI, SCOPE, TOKEN_URI};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use mailherd_engine::{
    Engine, EngineConfig, MailProvider, Metadata, Page, ProviderError, SyntheticProvider,
};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const SECRET_TOKEN: &str = "ya29.SENTINEL-TOKEN-NEVER-LEAK";

#[derive(Clone, Default)]
struct TokenState {
    token: Arc<Mutex<String>>,
    refresh_to: Arc<Mutex<Option<String>>>,
    access_calls: Arc<AtomicUsize>,
    refresh_calls: Arc<AtomicUsize>,
}

struct FakeTokens {
    state: TokenState,
}

impl Clone for FakeTokens {
    fn clone(&self) -> Self {
        FakeTokens {
            state: self.state.clone(),
        }
    }
}

impl FakeTokens {
    fn new(token: &str) -> Self {
        FakeTokens {
            state: TokenState {
                token: Arc::new(Mutex::new(token.to_string())),
                ..TokenState::default()
            },
        }
    }

    fn refresh_to(self, next: &str) -> Self {
        *self.state.refresh_to.lock().unwrap() = Some(next.to_string());
        self
    }

    fn access_calls(&self) -> usize {
        self.state.access_calls.load(Ordering::Relaxed)
    }

    fn refresh_calls(&self) -> usize {
        self.state.refresh_calls.load(Ordering::Relaxed)
    }
}

impl TokenSource for FakeTokens {
    fn access_token(&mut self) -> Result<String, ProviderError> {
        self.state.access_calls.fetch_add(1, Ordering::Relaxed);
        Ok(self.state.token.lock().unwrap().clone())
    }

    fn refresh(&mut self) -> Result<String, ProviderError> {
        self.state.refresh_calls.fetch_add(1, Ordering::Relaxed);
        if let Some(next) = self.state.refresh_to.lock().unwrap().take() {
            *self.state.token.lock().unwrap() = next.clone();
            Ok(next)
        } else {
            Ok(self.state.token.lock().unwrap().clone())
        }
    }
}

#[derive(Clone)]
struct FakeClockState {
    now_ms: Arc<Mutex<u64>>,
    sleeps: Arc<Mutex<Vec<u64>>>,
}

struct FakeClock {
    state: FakeClockState,
}

impl FakeClock {
    fn new() -> Self {
        FakeClock {
            state: FakeClockState {
                now_ms: Arc::new(Mutex::new(0)),
                sleeps: Arc::new(Mutex::new(Vec::new())),
            },
        }
    }

    fn shared(&self) -> FakeClockState {
        self.state.clone()
    }
}

impl Clock for FakeClock {
    fn now_ms(&mut self) -> u64 {
        *self.state.now_ms.lock().unwrap()
    }

    fn sleep_ms(&mut self, ms: u64) {
        self.state.sleeps.lock().unwrap().push(ms);
        *self.state.now_ms.lock().unwrap() += ms;
    }
}

#[derive(Clone, Debug)]
struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    truncated: bool,
    delay_ms: u64,
}

impl Response {
    fn new(status: u16) -> Self {
        Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            truncated: false,
            delay_ms: 0,
        }
    }

    fn json(status: u16, body: impl Into<String>) -> Self {
        Response::new(status)
            .header("Content-Type", "application/json")
            .body(body.into())
    }

    fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    fn delay_ms(mut self, ms: u64) -> Self {
        self.delay_ms = ms;
        self
    }
}

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Recorded {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn has_query_key(&self, key: &str) -> bool {
        self.query
            .split('&')
            .filter(|p| !p.is_empty())
            .any(|p| p.split_once('=').map_or(p, |(k, _)| k) == key)
    }

    fn form_pairs(&self) -> Vec<(String, String)> {
        form_urlencoded::parse(self.body.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    fn form_value(&self, key: &str) -> Option<String> {
        self.form_pairs()
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }
}

struct TestServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<Recorded>>>,
    responses: Arc<Mutex<VecDeque<Response>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let responses = Arc::new(Mutex::new(VecDeque::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let req_clone = requests.clone();
        let resp_clone = responses.clone();
        let stop_clone = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let Some(recorded) = read_request(&mut stream) else {
                            continue;
                        };
                        req_clone.lock().unwrap().push(recorded);
                        let response = resp_clone
                            .lock()
                            .unwrap()
                            .pop_front()
                            .unwrap_or_else(|| Response::new(500));
                        if response.delay_ms > 0 {
                            thread::sleep(Duration::from_millis(response.delay_ms));
                        }
                        write_response(&mut stream, response);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        TestServer {
            addr,
            requests,
            responses,
            stop,
            handle: Some(handle),
        }
    }

    fn enqueue(&self, responses: impl IntoIterator<Item = Response>) {
        self.responses.lock().unwrap().extend(responses);
    }

    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Recorded> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let content_length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > 1024 * 1024 {
        return None;
    }
    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    Some(Recorded {
        method,
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}
fn write_response(stream: &mut TcpStream, response: Response) {
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason,
        response.body.len() + if response.truncated { 10 } else { 0 }
    );
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

fn provider_at(server: &TestServer, tokens: FakeTokens) -> GmailProvider {
    GmailProvider::with_test_origin(tokens, server.addr)
}

fn list_response(ids: &[&str], next: Option<&str>) -> Response {
    let messages: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| serde_json::json!({"id": id, "threadId": "ignored"}))
        .collect();
    let mut value = serde_json::json!({"messages": messages, "resultSizeEstimate": ids.len()});
    if let Some(token) = next {
        value["nextPageToken"] = serde_json::json!(token);
    }
    Response::json(200, value.to_string())
}

fn metadata_json(
    id: &str,
    from: Option<&str>,
    date: Option<&str>,
    size: Option<u64>,
    labels: Option<&[&str]>,
) -> String {
    let mut value = serde_json::json!({"id": id, "threadId": "t1"});
    if let Some(labels) = labels {
        value["labelIds"] = serde_json::json!(labels);
    }
    if let Some(from) = from {
        value["payload"] = serde_json::json!({
            "headers": [{"name": "From", "value": from}]
        });
    }
    if let Some(date) = date {
        value["internalDate"] = serde_json::json!(date);
    }
    if let Some(size) = size {
        value["sizeEstimate"] = serde_json::json!(size);
    }
    value.to_string()
}

fn metadata_response(id: &str) -> Response {
    Response::json(
        200,
        metadata_json(
            id,
            Some("Store <Store@Example.org>"),
            Some("1767268800000"),
            Some(1024),
            None,
        ),
    )
}

#[test]
fn token_never_appears_in_debug_or_errors() {
    let server = TestServer::start();
    server.enqueue([Response::json(
        403,
        format!(r#"{{"error":{{"message":"LEAK-MARKER {SECRET_TOKEN}"}}}}"#),
    )]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    let debug = format!("{provider:?}");
    assert!(!debug.contains(SECRET_TOKEN));
    assert!(!debug.contains("SENTINEL"));
    let error = provider.get_metadata("m1").unwrap_err();
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains(SECRET_TOKEN));
    assert!(!rendered.contains("LEAK-MARKER"));
}

#[test]
fn production_origin_is_fixed_https_without_proxy_and_bounded_timeouts() {
    let provider = GmailProvider::new(FakeTokens::new(SECRET_TOKEN));
    assert!(matches!(provider.origin, Origin::Production));
    assert_eq!(provider.origin.base_url(), GMAIL_ORIGIN);
    assert_eq!(GMAIL_ORIGIN, "https://gmail.googleapis.com");
    let config = provider.agent.config();
    assert!(config.https_only());
    assert!(
        config.proxy().is_none(),
        "system proxy environment is ignored"
    );
    assert_eq!(config.max_redirects(), 0);
    let timeouts = config.timeouts();
    let global = timeouts.global.expect("total timeout");
    let connect = timeouts.connect.expect("connect timeout");
    assert!(global <= Duration::from_secs(15));
    assert!(connect <= Duration::from_secs(15));
}

#[test]
fn test_origin_is_loopback_only_and_unreachable_from_public_constructors() {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345);
    let provider = GmailProvider::with_test_origin(FakeTokens::new(SECRET_TOKEN), addr);
    assert!(matches!(provider.origin, Origin::Test(a) if a == addr));
    assert!(!provider.agent.config().https_only());
    for bad in [
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 12345),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)), 12345),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)), 12345),
    ] {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            GmailProvider::with_test_origin(FakeTokens::new(SECRET_TOKEN), bad)
        }));
        assert!(result.is_err(), "test origin must reject {bad}");
    }
    let public_clock =
        GmailProvider::with_clock(FakeTokens::new(SECRET_TOKEN), Box::new(FakeClock::new()));
    assert!(matches!(public_clock.origin, Origin::Production));
    let public_new = GmailProvider::new(FakeTokens::new(SECRET_TOKEN));
    assert!(matches!(public_new.origin, Origin::Production));
}

#[test]
fn list_request_query_has_no_q_or_include_spam_trash_and_encodes_cursor() {
    let server = TestServer::start();
    server.enqueue([
        list_response(&["m1"], Some("next-token")),
        list_response(&["m2"], Some("")),
    ]);
    let tokens = FakeTokens::new(SECRET_TOKEN);
    let mut provider = provider_at(&server, tokens.clone());
    let page = provider.list_page(Some("p/+ &=?"), 7).expect("list");
    assert_eq!(
        page,
        Page {
            ids: vec!["m1".into()],
            next: Some("next-token".into())
        }
    );
    let empty_next = provider.list_page(None, 9).expect("list empty next");
    assert_eq!(empty_next.next, None);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let first = &requests[0];
    assert_eq!(first.method, "GET");
    assert_eq!(first.path, "/gmail/v1/users/me/messages");
    assert_eq!(
        first.query,
        "maxResults=7&pageToken=p%2F%2B%20%26%3D%3F&fields=messages/id,nextPageToken,resultSizeEstimate"
    );
    assert!(!first.has_query_key("q"));
    assert!(!first.has_query_key("includeSpamTrash"));
    assert_eq!(
        first.header("authorization"),
        Some("Bearer ya29.SENTINEL-TOKEN-NEVER-LEAK")
    );
    assert_eq!(
        requests[1].query,
        "maxResults=9&fields=messages/id,nextPageToken,resultSizeEstimate"
    );
    assert!(tokens.access_calls() >= 2);
}

#[test]
fn metadata_request_uses_metadata_format_and_from_header_only() {
    let server = TestServer::start();
    server.enqueue([metadata_response("msg_1-A")]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    provider.get_metadata("msg_1-A").expect("metadata");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/gmail/v1/users/me/messages/msg_1-A");
    assert_eq!(
        request.query,
        "format=metadata&metadataHeaders=From&fields=id,threadId,labelIds,internalDate,sizeEstimate,payload/headers"
    );
    assert!(!request.has_query_key("q"));
    assert_eq!(
        request.header("authorization"),
        Some("Bearer ya29.SENTINEL-TOKEN-NEVER-LEAK")
    );
}

#[test]
fn metadata_returned_id_must_equal_requested_id() {
    let server = TestServer::start();
    server.enqueue([metadata_response("other-id")]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.get_metadata("msg_1-A").unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn profile_uses_google_address_endpoint() {
    let server = TestServer::start();
    server.enqueue([
        Response::json(200, r#"{"emailAddress":"owner@example.com"}"#),
        Response::json(200, r#"{}"#),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.profile_email().expect("profile"),
        "owner@example.com"
    );
    assert_eq!(
        provider.profile_email().unwrap_err(),
        ProviderError::Malformed
    );
    let requests = server.requests();
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/gmail/v1/users/me/profile");
    assert_eq!(requests[0].query, "fields=emailAddress");
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer ya29.SENTINEL-TOKEN-NEVER-LEAK")
    );
}

#[test]
fn invalid_ids_are_rejected_before_any_request() {
    let server = TestServer::start();
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    for id in ["", "../x", "a b", "id.with.dot", "id/with/slash", "niño"] {
        assert_eq!(
            provider.get_metadata(id).unwrap_err(),
            ProviderError::Malformed
        );
    }
    assert!(server.requests().is_empty());
}

#[test]
fn list_rejects_invalid_ids_in_response() {
    let server = TestServer::start();
    server.enqueue([Response::json(200, r#"{"messages":[{"id":"../bad"}]}"#)]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.list_page(None, 6).unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn empty_mailbox_page_and_empty_next_token_are_valid() {
    let server = TestServer::start();
    server.enqueue([
        Response::json(200, r#"{}"#),
        Response::json(200, r#"{"messages":[],"nextPageToken":""}"#),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.list_page(None, 6).expect("empty mailbox"),
        Page {
            ids: vec![],
            next: None
        }
    );
    assert_eq!(
        provider.list_page(None, 6).expect("empty next"),
        Page {
            ids: vec![],
            next: None
        }
    );
}

#[test]
fn from_header_normalizes_single_address_and_ignores_display() {
    let cases = [
        (
            "Alice Example <Alice@Example.COM>",
            Some("alice@example.com"),
        ),
        (
            "\"Doe, John \\\"JJ\\\"\" <John.Doe@Example.COM>",
            Some("john.doe@example.com"),
        ),
        (
            "\"Jane\\r\\n Example\" <Jane@Example.com>",
            Some("jane@example.com"),
        ),
        ("Jane Doe <jane@example.com>", Some("jane@example.com")),
        ("<jane@example.com>", Some("jane@example.com")),
        // Common in real mail although not strictly valid.
        (
            "jane@example.com <jane@example.com>",
            Some("jane@example.com"),
        ),
        ("Doe, Jane <jane@example.com>", Some("jane@example.com")),
        ("jane@example.com", Some("jane@example.com")),
        (
            "  Jane (Work) <JANE@EXAMPLE.COM>  ",
            Some("jane@example.com"),
        ),
        (
            "=?UTF-8?Q?Jos=C3=A9?= <jose@example.com>",
            Some("jose@example.com"),
        ),
    ];
    let server = TestServer::start();
    for (raw, _) in &cases {
        let value = raw.replace("\\r", "\r").replace("\\n", "\n");
        server.enqueue([Response::json(
            200,
            metadata_json("m1", Some(&value), None, None, None),
        )]);
    }
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    for (raw, expected) in cases {
        let metadata = provider.get_metadata("m1").expect("metadata");
        assert_eq!(metadata.sender.as_deref(), expected, "From: {raw}");
        assert_eq!(metadata.unread, Some(false));
        assert_eq!(metadata.received, None);
        assert_eq!(metadata.estimated_bytes, None);
    }
}

#[test]
fn malformed_from_headers_map_to_none() {
    let cases = [
        "a@example.com, b@example.com",
        "not-an-address",
        "Jane <jane@>",
        "\"unterminated <jane@example.com>",
        "",
        "jane@example.com trailing",
        "jane@example.com, John <john@example.com>",
        "jane@example\r\n@example.com",
    ];
    let server = TestServer::start();
    for raw in cases {
        server.enqueue([Response::json(
            200,
            metadata_json("m1", Some(raw), None, None, None),
        )]);
    }
    server.enqueue([Response::json(
        200,
        r#"{"id":"m1","payload":{"headers":[{"name":"From","value":"a@example.com"},{"name":"From","value":"b@example.com"}]}}"#,
    )]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    for raw in cases {
        let metadata = provider.get_metadata("m1").expect("metadata");
        assert_eq!(metadata.sender, None, "From: {raw:?}");
    }
    assert_eq!(
        provider
            .get_metadata("m1")
            .expect("duplicate headers")
            .sender,
        None
    );
}

#[test]
fn internal_date_and_size_are_strict_and_optional() {
    let server = TestServer::start();
    server.enqueue([
        Response::json(
            200,
            metadata_json(
                "m1",
                Some("a@example.com"),
                Some("1767268800000"),
                Some(1024),
                Some(&["INBOX"]),
            ),
        ),
        Response::json(
            200,
            metadata_json("m1", Some("a@example.com"), None, None, None),
        ),
        Response::json(
            200,
            metadata_json("m1", Some("a@example.com"), Some("12x"), None, None),
        ),
        Response::json(
            200,
            metadata_json("m1", Some("a@example.com"), Some(" 12"), None, None),
        ),
        Response::json(
            200,
            metadata_json("m1", Some("a@example.com"), Some("+12"), None, None),
        ),
        Response::json(200, r#"{"id":"m1","internalDate":1767268800000}"#),
        Response::json(200, r#"{"id":"m1","sizeEstimate":"1024"}"#),
        Response::json(200, r#"{"id":"m1","sizeEstimate":-1}"#),
        Response::json(200, r#"{"id":"m1","sizeEstimate":1.5}"#),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    let ok = provider.get_metadata("m1").expect("valid metadata");
    assert_eq!(
        ok,
        Metadata {
            id: "m1".into(),
            thread: Some("t1".into()),
            sender: Some("a@example.com".into()),
            received: Some(1_767_268_800_000),
            unread: Some(false),
            estimated_bytes: Some(1024),
        }
    );
    let absent = provider.get_metadata("m1").expect("absent optional fields");
    assert_eq!(absent.received, None);
    assert_eq!(absent.estimated_bytes, None);
    for _ in 0..4 {
        assert_eq!(
            provider.get_metadata("m1").unwrap_err(),
            ProviderError::Malformed
        );
    }
    for _ in 0..3 {
        assert_eq!(
            provider.get_metadata("m1").unwrap_err(),
            ProviderError::Malformed
        );
    }
}

#[test]
fn unread_label_presence_maps_to_false_when_absent() {
    let server = TestServer::start();
    server.enqueue([
        Response::json(
            200,
            metadata_json("m1", None, None, None, Some(&["UNREAD", "INBOX"])),
        ),
        Response::json(200, metadata_json("m1", None, None, None, Some(&["INBOX"]))),
        Response::json(200, metadata_json("m1", None, None, None, None)),
        Response::json(200, metadata_json("m1", None, None, None, Some(&[]))),
        Response::json(200, r#"{"id":"m1","labelIds":"UNREAD"}"#),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(provider.get_metadata("m1").unwrap().unread, Some(true));
    assert_eq!(provider.get_metadata("m1").unwrap().unread, Some(false));
    assert_eq!(provider.get_metadata("m1").unwrap().unread, Some(false));
    assert_eq!(provider.get_metadata("m1").unwrap().unread, Some(false));
    assert_eq!(
        provider.get_metadata("m1").unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn bad_json_and_oversized_response_are_malformed() {
    let server = TestServer::start();
    server.enqueue([
        Response::json(200, "{not json"),
        Response::json(200, "[]".repeat(600 * 1024)),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.get_metadata("m1").unwrap_err(),
        ProviderError::Malformed
    );
    assert_eq!(
        provider.get_metadata("m1").unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn status_429_is_quota_with_retry_after_seconds() {
    let server = TestServer::start();
    server.enqueue([
        Response::new(429).header("Retry-After", "5"),
        Response::new(429),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.list_page(None, 6).unwrap_err(),
        ProviderError::Quota {
            retry_after: Some(5000)
        }
    );
    assert_eq!(
        provider.list_page(None, 6).unwrap_err(),
        ProviderError::Quota { retry_after: None }
    );
}

#[test]
fn status_403_rate_reasons_are_quota_with_retry_after() {
    let reasons = [
        "rateLimitExceeded",
        "userRateLimitExceeded",
        "quotaExceeded",
        "dailyLimitExceeded",
    ];
    let server = TestServer::start();
    for reason in reasons {
        let body = if reason == "dailyLimitExceeded" {
            format!(r#"{{"error":{{"details":[{{"reason":"{reason}"}}]}}}}"#)
        } else {
            format!(r#"{{"error":{{"errors":[{{"reason":"{reason}"}}]}}}}"#)
        };
        server.enqueue([Response::json(403, body).header("Retry-After", "2")]);
    }
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    for reason in reasons {
        assert_eq!(
            provider.list_page(None, 6).unwrap_err(),
            ProviderError::Quota {
                retry_after: Some(2000)
            },
            "reason {reason}"
        );
    }
}

#[test]
fn retry_after_accepts_http_date_and_is_bounded() {
    let date = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(90));
    let far = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(86_400 * 365));
    let server = TestServer::start();
    server.enqueue([
        Response::new(429).header("Retry-After", &date),
        Response::new(429).header("Retry-After", "999999999"),
        Response::new(429).header("Retry-After", &far),
        Response::new(429).header("Retry-After", "not-a-date"),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    let ProviderError::Quota { retry_after } = provider.list_page(None, 6).unwrap_err() else {
        panic!("expected quota");
    };
    let ms = retry_after.expect("http date delay");
    assert!((85_000..=95_000).contains(&ms), "http date ms: {ms}");
    let ProviderError::Quota { retry_after } = provider.list_page(None, 6).unwrap_err() else {
        panic!("expected quota");
    };
    assert!(retry_after.is_some());
    assert!(retry_after.unwrap() <= 60 * 60 * 1000, "bounded wait");
    let ProviderError::Quota { retry_after } = provider.list_page(None, 6).unwrap_err() else {
        panic!("expected quota");
    };
    assert!(retry_after.is_some());
    assert!(retry_after.unwrap() <= 60 * 60 * 1000, "bounded date wait");
    assert_eq!(
        provider.list_page(None, 6).unwrap_err(),
        ProviderError::Quota { retry_after: None }
    );
}

#[test]
fn status_403_disabled_is_api_disabled() {
    let bodies = [
        r#"{"error":{"errors":[{"reason":"accessNotConfigured"}]}}"#,
        r#"{"error":{"details":[{"reason":"SERVICE_DISABLED"}]}}"#,
    ];
    let server = TestServer::start();
    for body in bodies {
        server.enqueue([Response::json(403, body)]);
    }
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    for _ in bodies {
        assert_eq!(
            provider.list_page(None, 6).unwrap_err(),
            ProviderError::ApiDisabled
        );
    }
}

#[test]
fn status_403_other_is_revoked() {
    let server = TestServer::start();
    server.enqueue([
        Response::json(
            403,
            r#"{"error":{"errors":[{"reason":"insufficientPermissions"}]}}"#,
        ),
        Response::json(403, "not json"),
        Response::new(403),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    for _ in 0..3 {
        assert_eq!(
            provider.list_page(None, 6).unwrap_err(),
            ProviderError::Revoked
        );
    }
}

#[test]
fn status_401_refreshes_once_and_retries_once_then_revoked() {
    let server = TestServer::start();
    server.enqueue([
        Response::new(401),
        Response::new(401),
        Response::new(401),
        Response::new(401),
    ]);
    let tokens = FakeTokens::new("old-token").refresh_to("new-token");
    let state = tokens.clone();
    let mut provider = provider_at(&server, tokens);
    assert_eq!(
        provider.list_page(None, 6).unwrap_err(),
        ProviderError::Revoked
    );
    assert_eq!(state.refresh_calls(), 1, "refresh once per operation");
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "retry once only");
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer old-token")
    );
    assert_eq!(
        requests[1].header("authorization"),
        Some("Bearer new-token")
    );
}

#[test]
fn status_401_refresh_retry_succeeds() {
    let server = TestServer::start();
    server.enqueue([Response::new(401), list_response(&["m1"], None)]);
    let tokens = FakeTokens::new("old-token").refresh_to("new-token");
    let state = tokens.clone();
    let mut provider = provider_at(&server, tokens);
    assert_eq!(
        provider.list_page(None, 6).expect("after refresh"),
        Page {
            ids: vec!["m1".into()],
            next: None
        }
    );
    assert_eq!(state.refresh_calls(), 1);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer old-token")
    );
    assert_eq!(
        requests[1].header("authorization"),
        Some("Bearer new-token")
    );
}

#[test]
fn message_404_is_not_found() {
    let server = TestServer::start();
    server.enqueue([Response::new(404)]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.get_metadata("m1").unwrap_err(),
        ProviderError::NotFound
    );
}

#[test]
fn listing_400_or_404_with_page_token_is_cursor_expired() {
    let server = TestServer::start();
    server.enqueue([
        Response::new(400),
        Response::new(404),
        Response::new(400),
        Response::new(404),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    for _ in 0..2 {
        assert_eq!(
            provider.list_page(Some("cursor"), 6).unwrap_err(),
            ProviderError::CursorExpired
        );
    }
    for _ in 0..2 {
        assert_eq!(
            provider.list_page(None, 6).unwrap_err(),
            ProviderError::Malformed
        );
    }
}

#[test]
fn network_5xx_and_timeout_are_interrupted() {
    let server = TestServer::start();
    server.enqueue([Response::new(500), Response::new(503), Response::new(500)]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.list_page(None, 6).unwrap_err(),
        ProviderError::Interrupted
    );
    assert_eq!(
        provider.list_page(None, 6).unwrap_err(),
        ProviderError::Interrupted
    );
    assert_eq!(
        provider.get_metadata("m1").unwrap_err(),
        ProviderError::Interrupted
    );
    let timeout = map_transport_error(ureq::Error::Timeout(ureq::Timeout::Global));
    assert_eq!(timeout, ProviderError::Interrupted);
    let io = map_transport_error(ureq::Error::Io(std::io::Error::other("network")));
    assert_eq!(io, ProviderError::Interrupted);
    let redirect = map_transport_error(ureq::Error::TooManyRedirects);
    assert_eq!(redirect, ProviderError::Malformed);

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let dead = listener.local_addr().expect("addr");
    drop(listener);
    let mut offline = GmailProvider::with_test_origin(FakeTokens::new(SECRET_TOKEN), dead);
    assert_eq!(
        offline.list_page(None, 6).unwrap_err(),
        ProviderError::Interrupted
    );
}

#[test]
fn status_408_is_interrupted() {
    let server = TestServer::start();
    server.enqueue([Response::new(408), Response::new(408)]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.list_page(None, 6).unwrap_err(),
        ProviderError::Interrupted
    );
    assert_eq!(
        provider.get_metadata("m1").unwrap_err(),
        ProviderError::Interrupted
    );
}

#[test]
fn tls_and_transport_faults_are_interrupted_not_malformed() {
    for error in [
        ureq::Error::Tls("handshake failed"),
        ureq::Error::ConnectionFailed,
        ureq::Error::HostNotFound,
    ] {
        assert_eq!(map_transport_error(error), ProviderError::Interrupted);
    }
    assert_eq!(
        map_transport_error(ureq::Error::TooManyRedirects),
        ProviderError::Malformed
    );
}

#[test]
fn a_cut_403_is_interrupted_not_revoked() {
    let server = TestServer::start();
    let mut cut = Response::json(403, "{\"error\"");
    cut.truncated = true;
    server.enqueue([cut]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.get_metadata("m1").unwrap_err(),
        ProviderError::Interrupted
    );
}

#[test]
fn redirect_is_not_followed_and_token_is_not_sent_to_other_host() {
    let other = TestServer::start();
    let server = TestServer::start();
    let location = format!("http://{}/stolen", other.addr);
    server.enqueue([Response::new(302).header("Location", &location)]);
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    assert_eq!(
        provider.list_page(None, 6).unwrap_err(),
        ProviderError::Malformed
    );
    let first = server.requests();
    assert_eq!(first.len(), 1);
    assert_eq!(
        first[0].header("authorization"),
        Some("Bearer ya29.SENTINEL-TOKEN-NEVER-LEAK")
    );
    assert!(
        other.requests().is_empty(),
        "redirect target must never receive the token"
    );
}

#[test]
fn pacing_spreads_300_reads_per_minute_without_long_stalls() {
    let server = TestServer::start();
    let mut responses = Vec::new();
    for _ in 0..301 {
        responses.push(metadata_response("m1"));
    }
    server.enqueue(responses);
    let clock = FakeClock::new();
    let shared = clock.shared();
    let mut provider = GmailProvider::with_test_origin_clock(
        FakeTokens::new(SECRET_TOKEN),
        server.addr,
        Box::new(clock),
    );
    for _ in 0..301 {
        provider.get_metadata("m1").expect("read");
    }
    assert_eq!(server.requests().len(), 301);
    let sleeps = shared.sleeps.lock().unwrap().clone();
    assert_eq!(sleeps, vec![200; 300], "every read after the first waits");
    assert_eq!(*shared.now_ms.lock().unwrap(), 60_000);
}

static DB_SEQ: AtomicU32 = AtomicU32::new(0);

struct TempDb {
    dir: PathBuf,
    path: PathBuf,
}

impl TempDb {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mailherd-gmail-test-{}-{}",
            std::process::id(),
            DB_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("engine.sqlite");
        TempDb { dir, path }
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture_date_ms(month: u32, day: u32) -> i64 {
    let jan1 = 1_767_268_800_000i64;
    let feb1 = jan1 + 31 * 86_400_000;
    match month {
        1 => jan1 + i64::from(day - 1) * 86_400_000,
        2 => feb1 + i64::from(day - 1) * 86_400_000,
        _ => panic!("month"),
    }
}

#[test]
fn end_to_end_inventory_through_engine_has_12_message_shape() {
    let page1 = ["m01", "m02", "m03", "m04", "m05", "m06"];
    let page2 = ["m07", "m08", "m09", "m10", "m11", "m12"];
    let server = TestServer::start();
    let mut script = Vec::new();
    script.push(list_response(&page1, Some("page-2")));
    for (i, id) in page1.iter().enumerate() {
        let sender = match i {
            0 => "Store <Store@Example.org>",
            1 => "store@example.org",
            2 => "\"Store, Inc.\" <STORE@example.org>",
            3 => "store@example.org",
            4 => "build@example.org",
            _ => "Build Bot <build@example.org>",
        };
        let thread = match i {
            0 | 1 => "t01",
            2 => "t03",
            3 => "t04",
            4 => "t05",
            _ => "t06",
        };
        let body = MetadataFixture {
            id,
            thread,
            sender,
            date_ms: fixture_date_ms(1, (i + 1) as u32),
            size: Some(1024),
            unread: matches!(i, 2 | 5),
        };
        script.push(Response::json(200, body.to_json()));
    }
    script.push(list_response(&page2, None));
    let rest = [
        (
            "m07",
            "t07",
            "build@example.org",
            2,
            7,
            false,
            Some(1024u64),
        ),
        ("m08", "t08", "build@example.org", 2, 8, false, Some(1024)),
        ("m09", "t09", "news@example.org", 2, 9, true, Some(1024)),
        ("m10", "t10", "news@example.org", 2, 10, false, Some(1024)),
        ("m11", "t11", "news@example.org", 2, 11, false, Some(1024)),
        ("m12", "t12", "news@example.org", 2, 12, true, None),
    ];
    for (id, thread, sender, month, day, unread, size) in rest {
        let body = MetadataFixture {
            id,
            thread,
            sender,
            date_ms: fixture_date_ms(month, day),
            size,
            unread,
        };
        script.push(Response::json(200, body.to_json()));
    }
    server.enqueue(script);

    let db = TempDb::new();
    let config = EngineConfig {
        page_size: 6,
        ..EngineConfig::default()
    };
    let engine = Engine::open_with_config(&db.path, config).expect("engine");
    engine
        .add_account("A", "Cuenta A", "gmail", None)
        .expect("add");
    engine.authorize("A", None).expect("authorize");
    engine
        .start_inventory("A", "req-A", 1_772_323_200_000)
        .expect("start");
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    let first = engine.step("A", &mut provider, 1_000_000).expect("step 1");
    assert_eq!(first.processed, 6);
    let report = engine.step("A", &mut provider, 1_000_000).expect("step 2");
    assert_eq!(report.status, "complete");
    assert!(report.complete);
    assert_eq!(report.processed, 12);
    assert_eq!(report.threads, 11);
    assert_eq!(report.unread, 4);
    assert_eq!(report.read, 8);
    assert_eq!(report.unknown_read, 0);
    assert_eq!(report.known, 11);
    assert_eq!(report.missing, 1);
    assert_eq!(report.estimated_bytes, 11264);
    assert_eq!(report.senders.get("store@example.org"), Some(&4));
    assert_eq!(report.senders.get("build@example.org"), Some(&4));
    assert_eq!(report.senders.get("news@example.org"), Some(&4));
    assert_eq!(report.periods.get("2026-01"), Some(&6));
    assert_eq!(report.periods.get("2026-02"), Some(&5));
    assert_eq!(report.periods.get("unknown"), Some(&1));
    let requests = server.requests();
    assert_eq!(requests.len(), 14);
    assert!(requests.iter().all(|r| r.method == "GET"));
    assert!(requests.iter().all(|r| !r.has_query_key("q")));
    assert!(
        requests
            .iter()
            .all(|r| !r.has_query_key("includeSpamTrash"))
    );
    assert_eq!(
        requests[0].query,
        "maxResults=6&fields=messages/id,nextPageToken,resultSizeEstimate"
    );
    assert_eq!(
        requests[7].query,
        "maxResults=6&pageToken=page-2&fields=messages/id,nextPageToken,resultSizeEstimate"
    );
    assert!(
        requests.iter().all(|r| {
            r.header("authorization") == Some("Bearer ya29.SENTINEL-TOKEN-NEVER-LEAK")
        })
    );
}

struct MetadataFixture<'a> {
    id: &'a str,
    thread: &'a str,
    sender: &'a str,
    date_ms: i64,
    size: Option<u64>,
    unread: bool,
}

impl MetadataFixture<'_> {
    fn to_json(&self) -> String {
        let mut value = serde_json::json!({
            "id": self.id,
            "threadId": self.thread,
            "payload": {"headers": [{"name": "From", "value": self.sender}]}
        });
        if self.id != "m12" {
            value["internalDate"] = serde_json::json!(self.date_ms.to_string());
        }
        if let Some(size) = self.size {
            value["sizeEstimate"] = serde_json::json!(size);
        }
        if self.unread {
            value["labelIds"] = serde_json::json!(["UNREAD", "INBOX"]);
        } else {
            value["labelIds"] = serde_json::json!(["INBOX"]);
        }
        value.to_string()
    }
}

#[test]
fn engine_handles_api_disabled_with_gmail_provider() {
    let server = TestServer::start();
    server.enqueue([
        Response::json(
            403,
            r#"{"error":{"errors":[{"reason":"accessNotConfigured"}]}}"#,
        ),
        list_response(&["m1"], None),
        metadata_response("m1"),
    ]);
    let db = TempDb::new();
    let engine = Engine::open(&db.path).expect("engine");
    engine
        .add_account("A", "Cuenta A", "gmail", None)
        .expect("add");
    let generation = engine.authorize("A", None).expect("authorize");
    engine
        .start_inventory("A", "req-A", 1_772_323_200_000)
        .expect("start");
    let mut provider = provider_at(&server, FakeTokens::new(SECRET_TOKEN));
    let report = engine.step("A", &mut provider, 1_000_000).expect("step");
    assert_eq!(report.status, "paused");
    assert_eq!(report.cause.as_deref(), Some("api-disabled"));
    let owner = engine.owner_access();
    let account = &engine.accounts(&owner).expect("accounts")[0];
    assert_eq!(account.generation, generation);
    assert_eq!(account.state, "connected");
    let report = engine.resume("A").expect("resume after enabling API");
    assert_eq!(report.status, "pending");
    let report = engine.step("A", &mut provider, 1_000_000).expect("step");
    assert!(report.complete);
    assert_eq!(report.processed, 1);
}

#[test]
fn synthetic_provider_still_satisfies_mail_provider() {
    let mut provider = SyntheticProvider::csv("B");
    let page = provider.list_page(None, 6).expect("list");
    assert_eq!(page.ids, vec!["m01", "m02"]);
    let _: Metadata = provider.get_metadata("m01").expect("metadata");
}

const OAUTH_CLIENT_ID: &str = "desktop-client-id.apps.googleusercontent.com";
const OAUTH_CLIENT_SECRET: &str = "GOCSPX-SENTINEL-CLIENT-SECRET";
const OAUTH_ACCESS: &str = "ya29.OAUTH-ACCESS-SENTINEL";
const OAUTH_REFRESH: &str = "1//OAUTH-REFRESH-SENTINEL";

fn installed_json(extra: &str) -> String {
    format!(
        r#"{{"installed":{{"client_id":"{OAUTH_CLIENT_ID}","client_secret":"{OAUTH_CLIENT_SECRET}","auth_uri":"{AUTH_URI}","token_uri":"{TOKEN_URI}"{extra}}}}}"#
    )
}

fn client_config(server: &TestServer) -> ClientConfig {
    ClientConfig::from_json(installed_json("").as_bytes())
        .expect("client config")
        .with_test_origin(server.addr)
}

struct AuthUrl {
    port: u16,
    state: String,
    redirect_uri: String,
    challenge: String,
}

fn parse_auth_url(url: &str) -> AuthUrl {
    let prefix = format!("{AUTH_URI}?");
    assert!(url.starts_with(&prefix), "unexpected auth url: {url}");
    let query = &url[prefix.len()..];
    let pairs: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let value = |key: &str| -> String {
        let matches: Vec<&String> = pairs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v)
            .collect();
        assert_eq!(matches.len(), 1, "query parameter {key} in {url}");
        matches[0].clone()
    };
    let redirect_uri = value("redirect_uri");
    let port = redirect_uri
        .strip_prefix("http://127.0.0.1:")
        .expect("loopback redirect")
        .parse::<u16>()
        .expect("port");
    AuthUrl {
        port,
        state: value("state"),
        redirect_uri,
        challenge: value("code_challenge"),
    }
}

fn callback_request(port: u16, state: &str, code: &str) -> String {
    format!(
        "GET /?code={code}&state={state} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
}

fn send_callback(port: u16, request: &str) -> Option<String> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream.write_all(request.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    Some(response)
}

fn status_code(response: &str) -> u16 {
    response
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn token_json(
    access: &str,
    refresh: Option<&str>,
    scope: Option<&str>,
    expires_in: u64,
    token_type: &str,
) -> String {
    let mut value = serde_json::json!({
        "access_token": access,
        "token_type": token_type,
        "expires_in": expires_in,
    });
    if let Some(refresh) = refresh {
        value["refresh_token"] = serde_json::json!(refresh);
    }
    if let Some(scope) = scope {
        value["scope"] = serde_json::json!(scope);
    }
    value.to_string()
}

fn valid_token_response() -> Response {
    Response::json(
        200,
        token_json(
            OAUTH_ACCESS,
            Some(OAUTH_REFRESH),
            Some(SCOPE),
            3600,
            "Bearer",
        ),
    )
}

fn complete_exchange(
    server: &TestServer,
    responses: Vec<Response>,
) -> Result<OAuthTokens, OAuthError> {
    server.enqueue(responses);
    let (auth, url) = Authorization::start(client_config(server)).expect("start");
    let parts = parse_auth_url(&url);
    let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
    let reply = send_callback(
        parts.port,
        &callback_request(parts.port, &parts.state, "CODE-MARKER-123"),
    )
    .expect("callback");
    assert_eq!(status_code(&reply), 200, "reply: {reply}");
    handle.join().expect("wait thread")
}

fn listener_closed(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
        Duration::from_millis(200),
    )
    .is_err()
}

#[test]
fn oauth_constants_are_fixed_google_endpoints_and_metadata_scope() {
    assert_eq!(AUTH_URI, "https://accounts.google.com/o/oauth2/v2/auth");
    assert_eq!(TOKEN_URI, "https://oauth2.googleapis.com/token");
    assert_eq!(REVOKE_URI, "https://oauth2.googleapis.com/revoke");
    assert_eq!(SCOPE, "https://www.googleapis.com/auth/gmail.metadata");
}

#[test]
fn client_config_accepts_installed_clients_and_rejects_web_and_invalid_files() {
    let valid = ClientConfig::from_json(installed_json("").as_bytes()).expect("installed");
    assert_eq!(valid.client_id(), OAUTH_CLIENT_ID);
    assert_eq!(valid.client_secret().expose_secret(), OAUTH_CLIENT_SECRET);
    assert!(!format!("{valid:?}").contains(OAUTH_CLIENT_SECRET));

    let minimal = format!(
        r#"{{"installed":{{"client_id":"{OAUTH_CLIENT_ID}","client_secret":"{OAUTH_CLIENT_SECRET}"}}}}"#
    );
    ClientConfig::from_json(minimal.as_bytes()).expect("no uri fields");

    let web = format!(
        r#"{{"web":{{"client_id":"{OAUTH_CLIENT_ID}","client_secret":"{OAUTH_CLIENT_SECRET}"}}}}"#
    );
    assert_eq!(
        ClientConfig::from_json(web.as_bytes()).unwrap_err(),
        OAuthError::WebClient
    );

    let bad_files: Vec<Vec<u8>> = vec![
        b"not json".to_vec(),
        b"[]".to_vec(),
        b"{}".to_vec(),
        br#"{"installed":[]}"#.to_vec(),
        br#"{"installed":{}}"#.to_vec(),
        r#"{"installed":{"client_id":"id"}}"#.as_bytes().to_vec(),
        r#"{"installed":{"client_secret":"secret"}}"#.as_bytes().to_vec(),
        br#"{"installed":{"client_id":"","client_secret":"secret"}}"#.to_vec(),
        br#"{"installed":{"client_id":"id","client_secret":""}}"#.to_vec(),
        installed_json("")
            .replace(AUTH_URI, "https://evil.example/auth")
            .into_bytes(),
        installed_json("")
            .replace(TOKEN_URI, "https://evil.example/token")
            .into_bytes(),
        br#"{"installed":{"client_id":"id","client_secret":"secret","auth_uri":42}}"#.to_vec(),
        vec![b' '; 70 * 1024],
    ];
    for bytes in bad_files {
        assert_eq!(
            ClientConfig::from_json(&bytes).unwrap_err(),
            OAuthError::InvalidFile,
            "file: {:?}",
            String::from_utf8_lossy(&bytes[..bytes.len().min(80)])
        );
    }
}

#[test]
fn secret_debug_is_redacted_and_zeroize_clears_it() {
    use zeroize::Zeroize;
    let mut secret = Secret::new(OAUTH_CLIENT_SECRET);
    assert_eq!(format!("{secret:?}"), "<redacted>");
    assert_eq!(format!("{secret:#?}"), "<redacted>");
    secret.zeroize();
    assert_eq!(secret.expose_secret(), "");
}

#[test]
fn oauth_agent_is_fixed_https_no_proxy_no_redirect_and_loopback_tests_only() {
    let client = ClientConfig::from_json(installed_json("").as_bytes()).expect("client");
    assert!(matches!(client.origin, crate::oauth::Origin::Production));
    let config = client.agent.config();
    assert!(config.https_only());
    assert!(config.proxy().is_none());
    assert_eq!(config.max_redirects(), 0);
    assert!(config.timeouts().connect.unwrap() <= Duration::from_secs(15));
    assert!(config.timeouts().global.unwrap() <= Duration::from_secs(15));

    let server = TestServer::start();
    let test_client = client.clone().with_test_origin(server.addr);
    assert!(!test_client.agent.config().https_only());
    assert!(matches!(test_client.origin, crate::oauth::Origin::Test(a) if a == server.addr));
    for bad in [
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 12345),
        SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 12345),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)), 12345),
    ] {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            client.clone().with_test_origin(bad)
        }));
        assert!(result.is_err(), "test origin must reject {bad}");
    }
}

#[test]
fn authorization_start_builds_pkce_url_on_loopback_without_granted_scopes() {
    let client = ClientConfig::from_json(installed_json("").as_bytes()).expect("client");
    let (first, first_url) = Authorization::start(client.clone()).expect("start");
    let first_parts = parse_auth_url(&first_url);
    let pairs: Vec<(String, String)> =
        form_urlencoded::parse(first_url.split_once('?').expect("query").1.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
    let value = |key: &str| -> String {
        let matches: Vec<&String> = pairs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v)
            .collect();
        assert_eq!(matches.len(), 1, "parameter {key}");
        matches[0].clone()
    };
    assert_eq!(value("client_id"), OAUTH_CLIENT_ID);
    assert_eq!(value("response_type"), "code");
    assert_eq!(value("access_type"), "offline");
    assert_eq!(value("prompt"), "consent");
    assert_eq!(value("scope"), SCOPE);
    assert_eq!(value("code_challenge_method"), "S256");
    assert_eq!(
        first_parts.redirect_uri,
        format!("http://127.0.0.1:{}", first_parts.port)
    );
    assert!(!pairs.iter().any(|(k, _)| k == "include_granted_scopes"));
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(&first_parts.state)
            .expect("state")
            .len(),
        32
    );
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(&first_parts.challenge)
            .expect("challenge")
            .len(),
        32
    );
    let probe = TcpStream::connect((Ipv4Addr::LOCALHOST, first_parts.port));
    assert!(probe.is_ok(), "listener bound on loopback");

    let (second, second_url) = Authorization::start(client).expect("second start");
    let second_parts = parse_auth_url(&second_url);
    assert_ne!(first_parts.state, second_parts.state);
    assert_ne!(first_parts.challenge, second_parts.challenge);
    drop(first);
    drop(second);
}

#[test]
fn wait_success_replies_static_page_and_exchanges_pkce_code() {
    let server = TestServer::start();
    server.enqueue([valid_token_response()]);
    let (auth, url) = Authorization::start(client_config(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
    let code = "CODE-MARKER-123";
    let reply = send_callback(
        parts.port,
        &callback_request(parts.port, &parts.state, code),
    )
    .expect("callback");
    assert_eq!(status_code(&reply), 200);
    assert!(reply.contains("Ya puedes volver a MailHerd."));
    assert!(!reply.to_ascii_lowercase().contains("<script"));
    assert!(!reply.contains(code));
    assert!(!reply.contains(&parts.state));
    let lower = reply.to_ascii_lowercase();
    assert!(lower.contains("cache-control: no-store"));
    assert!(lower.contains("referrer-policy: no-referrer"));
    assert!(lower.contains("content-security-policy: default-src 'none'"));
    let mut tokens = handle.join().expect("wait thread").expect("tokens");
    assert!(listener_closed(parts.port), "listener closed after success");

    assert_eq!(
        TokenSource::access_token(&mut tokens).expect("access"),
        OAUTH_ACCESS
    );
    assert_eq!(tokens.refresh_token().expose_secret(), OAUTH_REFRESH);
    let requests = server.requests();
    assert_eq!(requests.len(), 1, "no refresh needed for fresh token");
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/token");
    assert_eq!(
        request.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(request.form_value("code").as_deref(), Some(code));
    assert_eq!(
        request.form_value("client_id").as_deref(),
        Some(OAUTH_CLIENT_ID)
    );
    assert_eq!(
        request.form_value("client_secret").as_deref(),
        Some(OAUTH_CLIENT_SECRET)
    );
    assert_eq!(
        request.form_value("redirect_uri").as_deref(),
        Some(parts.redirect_uri.as_str())
    );
    assert_eq!(
        request.form_value("grant_type").as_deref(),
        Some("authorization_code")
    );
    let verifier = request.form_value("code_verifier").expect("verifier");
    let verifier_bytes = URL_SAFE_NO_PAD.decode(&verifier).expect("verifier b64");
    assert_eq!(verifier_bytes.len(), 32);
    let expected_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    assert_eq!(expected_challenge, parts.challenge);
}

#[test]
fn wait_rejects_invalid_callbacks_without_ending_the_wait() {
    let server = TestServer::start();
    server.enqueue([valid_token_response()]);
    let (auth, url) = Authorization::start(client_config(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let handle = thread::spawn(move || auth.wait(Duration::from_secs(3), || false));

    let host = format!("127.0.0.1:{}", parts.port);
    let invalid_requests = vec![
        format!(
            "POST /?code=x&state={} HTTP/1.1\r\nHost: {host}\r\n\r\n",
            parts.state
        ),
        format!(
            "GET /other?code=x&state={} HTTP/1.1\r\nHost: {host}\r\n\r\n",
            parts.state
        ),
        format!(
            "GET /?code=x&state={} HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
            parts.state, parts.port
        ),
        format!(
            "GET /?code=x&state={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            parts.state,
            parts.port + 1
        ),
        format!(
            "GET /?code=x&state={} HTTP/1.1\r\nHost: {host}\r\nHost: {host}\r\n\r\n",
            parts.state
        ),
        format!("GET /?code=x&state=wrong HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!(
            "GET /?code=x&state={0}&state={0} HTTP/1.1\r\nHost: {host}\r\n\r\n",
            parts.state
        ),
        format!(
            "GET /?state={} HTTP/1.1\r\nHost: {host}\r\n\r\n",
            parts.state
        ),
        format!(
            "GET /?state={}&error=server_error HTTP/1.1\r\nHost: {host}\r\n\r\n",
            parts.state
        ),
        format!(
            "GET /?state={}&code=a&code=b HTTP/1.1\r\nHost: {host}\r\n\r\n",
            parts.state
        ),
        format!(
            "GET /?state={}&code= HTTP/1.1\r\nHost: {host}\r\n\r\n",
            parts.state
        ),
    ];
    for request in invalid_requests {
        let reply = send_callback(parts.port, &request).expect("response");
        let code = status_code(&reply);
        assert!((400..500).contains(&code), "status {code} for {request:?}");
    }
    let oversized = format!(
        "GET /?code=x&state={} HTTP/1.1\r\nHost: {host}\r\nX-Junk: {}\r\n\r\n",
        parts.state,
        "a".repeat(9000)
    );
    let oversized_reply = send_callback(parts.port, &oversized).expect("oversized response");
    let code = status_code(&oversized_reply);
    assert!((400..500).contains(&code));
    assert!(!handle.is_finished(), "invalid callbacks must not end wait");

    let reply = send_callback(
        parts.port,
        &callback_request(parts.port, &parts.state, "CODE-OK"),
    )
    .expect("genuine callback");
    assert_eq!(status_code(&reply), 200);
    let tokens = handle
        .join()
        .expect("wait thread")
        .expect("genuine callback completes");
    let mut tokens = tokens;
    assert_eq!(
        TokenSource::access_token(&mut tokens).expect("access"),
        OAUTH_ACCESS
    );
    assert_eq!(server.requests().len(), 1);
    assert!(listener_closed(parts.port));
}

#[test]
fn wait_denied_on_matching_state_access_denied() {
    let server = TestServer::start();
    let (auth, url) = Authorization::start(client_config(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
    let request = format!(
        "GET /?error=access_denied&state={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        parts.state, parts.port
    );
    let reply = send_callback(parts.port, &request).expect("reply");
    assert_eq!(status_code(&reply), 200);
    assert_eq!(
        handle.join().expect("wait thread").unwrap_err(),
        OAuthError::Denied
    );
    assert!(server.requests().is_empty(), "denied does not exchange");
    assert!(listener_closed(parts.port));
}

#[test]
fn wait_timeout_is_bounded_and_closes_listener() {
    let server = TestServer::start();
    let (auth, url) = Authorization::start(client_config(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let started = Instant::now();
    let result = auth.wait(Duration::from_millis(120), || false);
    let elapsed = started.elapsed();
    assert_eq!(result.unwrap_err(), OAuthError::TimedOut);
    assert!(elapsed >= Duration::from_millis(100), "elapsed {elapsed:?}");
    assert!(elapsed < Duration::from_secs(2), "bounded wait {elapsed:?}");
    assert!(listener_closed(parts.port));
}

#[test]
fn wait_is_cancellable_and_closes_listener() {
    let server = TestServer::start();
    let (auth, url) = Authorization::start(client_config(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let cancel = Arc::new(AtomicBool::new(false));
    let trigger = cancel.clone();
    let tr = thread::spawn(move || {
        thread::sleep(Duration::from_millis(60));
        trigger.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let result = auth.wait(Duration::from_secs(5), || cancel.load(Ordering::Relaxed));
    let elapsed = started.elapsed();
    tr.join().expect("trigger");
    assert_eq!(result.unwrap_err(), OAuthError::Cancelled);
    assert!(elapsed < Duration::from_secs(1), "cancel delay {elapsed:?}");
    assert!(listener_closed(parts.port));
}

#[test]
fn wait_slow_or_silent_connection_does_not_block_genuine_return() {
    let server = TestServer::start();
    server.enqueue([valid_token_response()]);
    let (auth, url) = Authorization::start(client_config(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let silent = TcpStream::connect((Ipv4Addr::LOCALHOST, parts.port)).expect("silent connect");
    let mut slow = TcpStream::connect((Ipv4Addr::LOCALHOST, parts.port)).expect("slow connect");
    slow.write_all(b"GET /?state=partial HTTP/1.1\r\n")
        .expect("partial write");
    slow.flush().ok();
    let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
    let started = Instant::now();
    let reply = send_callback(
        parts.port,
        &callback_request(parts.port, &parts.state, "CODE-REAL"),
    )
    .expect("genuine callback");
    assert_eq!(status_code(&reply), 200);
    let tokens = handle.join().expect("wait thread").expect("tokens");
    assert!(started.elapsed() < Duration::from_secs(1));
    let mut tokens = tokens;
    assert_eq!(
        TokenSource::access_token(&mut tokens).expect("access"),
        OAUTH_ACCESS
    );
    assert!(listener_closed(parts.port));
    drop(silent);
    drop(slow);
}

#[test]
fn wait_caps_simultaneous_callback_handlers() {
    let server = TestServer::start();
    server.enqueue([valid_token_response()]);
    let (auth, url) = Authorization::start(client_config(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
    let mut silent = Vec::new();
    for _ in 0..8 {
        silent.push(TcpStream::connect((Ipv4Addr::LOCALHOST, parts.port)).expect("silent connect"));
    }
    thread::sleep(Duration::from_millis(120));
    let busy = send_callback(
        parts.port,
        &callback_request(parts.port, &parts.state, "CODE-OVER"),
    )
    .expect("busy reply");
    assert_eq!(status_code(&busy), 503, "reply: {busy}");
    assert!(
        !handle.is_finished(),
        "busy rejection must not end the wait"
    );
    for stream in silent {
        drop(stream);
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if let Some(reply) = send_callback(
            parts.port,
            &callback_request(parts.port, &parts.state, "CODE-OK"),
        ) && status_code(&reply) == 200
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "genuine callback after slots were freed"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let mut tokens = handle.join().expect("wait thread").expect("tokens");
    assert_eq!(
        TokenSource::access_token(&mut tokens).expect("access"),
        OAUTH_ACCESS
    );
    assert!(listener_closed(parts.port));
}

#[test]
fn wait_cancel_after_code_arrives_revokes_tokens() {
    let server = TestServer::start();
    server.enqueue([valid_token_response().delay_ms(100), Response::new(200)]);
    let (auth, url) = Authorization::start(client_config(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let cancel = Arc::new(AtomicBool::new(false));
    let wait_cancel = cancel.clone();
    let handle = thread::spawn(move || {
        auth.wait(Duration::from_secs(2), || {
            wait_cancel.load(Ordering::SeqCst)
        })
    });
    let reply = send_callback(
        parts.port,
        &callback_request(parts.port, &parts.state, "CODE-CANCEL"),
    )
    .expect("callback");
    assert_eq!(status_code(&reply), 200);
    let trigger = cancel.clone();
    let trigger_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        trigger.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let error = handle.join().expect("wait thread").unwrap_err();
    trigger_thread.join().expect("trigger");
    assert_eq!(error, OAuthError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(1));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/token");
    assert_eq!(requests[1].path, "/revoke");
    assert_eq!(
        requests[1].form_value("token").as_deref(),
        Some(OAUTH_REFRESH)
    );
    assert!(listener_closed(parts.port));
}

#[test]
fn wait_deadline_after_code_arrives_does_not_return_tokens() {
    let server = TestServer::start();
    server.enqueue([valid_token_response().delay_ms(120), Response::new(200)]);
    let (auth, url) = Authorization::start(client_config(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let handle = thread::spawn(move || auth.wait(Duration::from_millis(80), || false));
    let reply = send_callback(
        parts.port,
        &callback_request(parts.port, &parts.state, "CODE-LATE"),
    )
    .expect("callback");
    assert_eq!(status_code(&reply), 200);
    let started = Instant::now();
    let error = handle.join().expect("wait thread").unwrap_err();
    assert_eq!(error, OAuthError::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(1));
    let requests = server.requests();
    assert_eq!(requests[0].path, "/token");
    assert_eq!(requests[1].path, "/revoke");
    assert_eq!(
        requests[1].form_value("token").as_deref(),
        Some(OAUTH_REFRESH)
    );
    assert!(listener_closed(parts.port));
}

#[test]
fn exchange_requires_bearer_token_type_and_refresh_token() {
    let cases = [
        token_json(OAUTH_ACCESS, Some(OAUTH_REFRESH), Some(SCOPE), 3600, "MAC"),
        token_json(OAUTH_ACCESS, None, Some(SCOPE), 3600, "Bearer"),
        token_json(OAUTH_ACCESS, Some(""), Some(SCOPE), 3600, "Bearer"),
        token_json(
            OAUTH_ACCESS,
            Some(OAUTH_REFRESH),
            Some(SCOPE),
            3600,
            "Bearer",
        )
        .replace(r#""expires_in":3600"#, r#""expires_in":"3600""#),
    ];
    for body in cases {
        let server = TestServer::start();
        let error = complete_exchange(&server, vec![Response::json(200, body)]).unwrap_err();
        assert_eq!(error, OAuthError::Malformed);
        let rendered = format!("{error:?} {error}");
        assert!(!rendered.contains(OAUTH_ACCESS));
        assert!(!rendered.contains(OAUTH_REFRESH));
        assert!(!rendered.contains(OAUTH_CLIENT_SECRET));
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn exchange_scope_mismatch_revokes_obtained_token_best_effort() {
    let wider = format!("{SCOPE} https://mail.google.com/");
    let different = "https://www.googleapis.com/auth/gmail.readonly";
    let cases: Vec<(String, bool)> = vec![
        (
            token_json(
                "ya29.SCOPE-MISMATCH-SECRET",
                Some("1//SCOPE-REFRESH-SECRET"),
                Some(&wider),
                3600,
                "Bearer",
            ),
            false,
        ),
        (
            token_json(
                "ya29.SCOPE-MISMATCH-SECRET",
                Some("1//SCOPE-REFRESH-SECRET"),
                Some(different),
                3600,
                "Bearer",
            ),
            false,
        ),
        (
            token_json(
                "ya29.SCOPE-MISMATCH-SECRET",
                Some("1//SCOPE-REFRESH-SECRET"),
                None,
                3600,
                "Bearer",
            ),
            true,
        ),
    ];
    for (body, revoke_fails) in cases {
        let server = TestServer::start();
        let revoke_response = if revoke_fails {
            Response::new(500)
        } else {
            Response::new(200)
        };
        let error = complete_exchange(&server, vec![Response::json(200, body), revoke_response])
            .unwrap_err();
        assert_eq!(
            error,
            OAuthError::ScopeMismatch {
                revoked: !revoke_fails
            }
        );
        let rendered = format!("{error:?} {error}");
        assert!(!rendered.contains("SCOPE-MISMATCH-SECRET"));
        assert!(!rendered.contains("SCOPE-REFRESH-SECRET"));
        let requests = server.requests();
        assert_eq!(requests.len(), 2, "token exchange then best-effort revoke");
        assert_eq!(requests[0].path, "/token");
        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[1].path, "/revoke");
        assert_eq!(
            requests[1].form_value("token").as_deref(),
            Some("1//SCOPE-REFRESH-SECRET")
        );
    }
}

#[test]
fn oauth_tokens_refreshes_sixty_seconds_before_expiry_and_on_force() {
    let server = TestServer::start();
    server.enqueue([
        Response::json(
            200,
            token_json("access-1", None, Some(SCOPE), 3600, "Bearer"),
        ),
        Response::json(
            200,
            token_json("access-2", None, Some(SCOPE), 3600, "Bearer"),
        ),
        Response::json(
            200,
            token_json("access-3", None, Some(SCOPE), 3600, "Bearer"),
        ),
    ]);
    let clock = FakeClock::new();
    let shared = clock.shared();
    let mut tokens = OAuthTokens::with_clock(
        client_config(&server),
        Secret::new(OAUTH_REFRESH),
        Box::new(clock),
    );
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-1");
    assert_eq!(server.requests().len(), 1);
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-1");
    assert_eq!(server.requests().len(), 1, "cached in memory");
    *shared.now_ms.lock().unwrap() = 3_539_999;
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-1");
    assert_eq!(server.requests().len(), 1);
    *shared.now_ms.lock().unwrap() = 3_540_000;
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-2");
    assert_eq!(server.requests().len(), 2, "renewed 60 s before expiry");
    assert_eq!(TokenSource::refresh(&mut tokens).unwrap(), "access-3");
    assert_eq!(server.requests().len(), 3, "forced refresh");
    let request = &server.requests()[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/token");
    assert_eq!(
        request.form_value("grant_type").as_deref(),
        Some("refresh_token")
    );
    assert_eq!(
        request.form_value("client_id").as_deref(),
        Some(OAUTH_CLIENT_ID)
    );
    assert_eq!(
        request.form_value("client_secret").as_deref(),
        Some(OAUTH_CLIENT_SECRET)
    );
    assert_eq!(
        request.form_value("refresh_token").as_deref(),
        Some(OAUTH_REFRESH)
    );
}

#[test]
fn oauth_tokens_maps_revoked_invalid_client_and_interrupted() {
    let server = TestServer::start();
    let mut tokens = OAuthTokens::new(client_config(&server), Secret::new(OAUTH_REFRESH));

    server.enqueue([Response::json(
        400,
        r#"{"error":"invalid_grant","error_description":"LEAK-GRANT-TEXT"}"#,
    )]);
    let error = tokens.refresh_checked().unwrap_err();
    assert_eq!(error, OAuthError::Revoked);
    assert!(!format!("{error:?} {error}").contains("LEAK-GRANT-TEXT"));
    server.enqueue([Response::json(400, r#"{"error":"invalid_grant"}"#)]);
    assert_eq!(
        TokenSource::refresh(&mut tokens).unwrap_err(),
        ProviderError::Revoked
    );

    server.enqueue([Response::json(
        401,
        r#"{"error":"invalid_client","error_description":"LEAK-CLIENT-TEXT"}"#,
    )]);
    let error = tokens.refresh_checked().unwrap_err();
    assert_eq!(error, OAuthError::InvalidClient);
    assert!(!format!("{error:?} {error}").contains("LEAK-CLIENT-TEXT"));
    server.enqueue([Response::json(401, r#"{"error":"invalid_client"}"#)]);
    assert_eq!(
        TokenSource::refresh(&mut tokens).unwrap_err(),
        ProviderError::Revoked,
        "invalid_client maps to Revoked through TokenSource"
    );

    for response in [
        Response::new(500),
        Response::new(503),
        Response::new(408),
        Response::new(429),
    ] {
        server.enqueue([response]);
        assert_eq!(
            TokenSource::refresh(&mut tokens).unwrap_err(),
            ProviderError::Interrupted
        );
    }
    server.enqueue([Response::json(400, r#"{"error":"invalid_request"}"#)]);
    assert_eq!(tokens.refresh_checked().unwrap_err(), OAuthError::Malformed);

    let dead_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let dead = dead_listener.local_addr().expect("addr");
    drop(dead_listener);
    let dead_client = ClientConfig::from_json(installed_json("").as_bytes())
        .expect("client")
        .with_test_origin(dead);
    let mut offline = OAuthTokens::new(dead_client, Secret::new(OAUTH_REFRESH));
    assert_eq!(
        TokenSource::refresh(&mut offline).unwrap_err(),
        ProviderError::Interrupted
    );
}

#[test]
fn oauth_tokens_exposes_rotated_refresh_token_and_uses_it() {
    let server = TestServer::start();
    server.enqueue([
        Response::json(
            200,
            token_json(
                "access-1",
                Some("rotated-refresh"),
                Some(SCOPE),
                3600,
                "Bearer",
            ),
        ),
        Response::json(200, token_json("access-2", None, None, 3600, "Bearer")),
    ]);
    let mut tokens = OAuthTokens::new(client_config(&server), Secret::new("old-refresh"));
    assert_eq!(tokens.refresh_token().expose_secret(), "old-refresh");
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-1");
    assert_eq!(tokens.refresh_token().expose_secret(), "rotated-refresh");
    assert_eq!(TokenSource::refresh(&mut tokens).unwrap(), "access-2");
    let requests = server.requests();
    assert_eq!(
        requests[0].form_value("refresh_token").as_deref(),
        Some("old-refresh")
    );
    assert_eq!(
        requests[1].form_value("refresh_token").as_deref(),
        Some("rotated-refresh")
    );
    assert_eq!(
        tokens.refresh_token().expose_secret(),
        "rotated-refresh",
        "absent rotated token keeps the previous one"
    );
}

#[test]
fn oauth_tokens_rechecks_renewed_scope_and_revokes_mismatch() {
    let wider = format!("{SCOPE} https://mail.google.com/");
    let server = TestServer::start();
    server.enqueue([
        Response::json(
            200,
            token_json(
                "renewed-access-secret",
                Some("renewed-refresh-secret"),
                Some(&wider),
                3600,
                "Bearer",
            ),
        ),
        Response::new(200),
    ]);
    let mut tokens = OAuthTokens::new(client_config(&server), Secret::new("old-refresh"));
    let error = tokens.refresh_checked().unwrap_err();
    assert_eq!(error, OAuthError::ScopeMismatch { revoked: true });
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains("renewed-access-secret"));
    assert!(!rendered.contains("renewed-refresh-secret"));
    assert_eq!(tokens.refresh_token().expose_secret(), "old-refresh");
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/token");
    assert_eq!(requests[1].path, "/revoke");
    assert_eq!(
        requests[1].form_value("token").as_deref(),
        Some("renewed-refresh-secret")
    );

    let failing = TestServer::start();
    failing.enqueue([
        Response::json(
            200,
            token_json(
                "renewed-access-secret",
                Some("renewed-refresh-secret"),
                Some(&wider),
                3600,
                "Bearer",
            ),
        ),
        Response::new(500),
    ]);
    let mut tokens = OAuthTokens::new(client_config(&failing), Secret::new("old-refresh"));
    assert_eq!(
        tokens.refresh_checked().unwrap_err(),
        OAuthError::ScopeMismatch { revoked: false }
    );
    assert_eq!(tokens.refresh_token().expose_secret(), "old-refresh");
}

#[test]
fn callback_spawn_failure_releases_slot_without_panicking() {
    let active = Arc::new(AtomicUsize::new(0));
    let result = crate::oauth::spawn_callback_tracked(
        &active,
        |_work| Err(std::io::Error::other("no threads")),
        || {},
    );
    assert!(result.is_err());
    assert_eq!(active.load(Ordering::SeqCst), 0, "slot released on failure");
    let ran = Arc::new(AtomicBool::new(false));
    let flag = ran.clone();
    crate::oauth::spawn_callback_tracked(
        &active,
        |work| {
            thread::spawn(work);
            Ok(())
        },
        move || flag.store(true, Ordering::SeqCst),
    )
    .expect("spawn");
    let deadline = Instant::now() + Duration::from_secs(1);
    while active.load(Ordering::SeqCst) != 0 {
        assert!(Instant::now() < deadline, "handler slot never released");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(ran.load(Ordering::SeqCst));
}

#[test]
fn revoke_is_best_effort_and_invalid_token_counts_as_done() {
    let server = TestServer::start();
    server.enqueue([
        Response::new(200),
        Response::json(400, r#"{"error":"invalid_token"}"#),
        Response::json(400, r#"{"error":"invalid_grant"}"#),
        Response::new(500),
    ]);
    let client = client_config(&server);
    let token = Secret::new("revoke-refresh-secret");
    client.revoke(&token).expect("200 revoke");
    let request = &server.requests()[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/revoke");
    assert_eq!(
        request.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(
        request.form_value("token").as_deref(),
        Some("revoke-refresh-secret")
    );
    client.revoke(&token).expect("invalid_token counts as done");
    crate::oauth::revoke(&client, &token).expect("invalid_grant counts as done");
    assert_eq!(client.revoke(&token).unwrap_err(), OAuthError::Interrupted);

    let dead_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let dead = dead_listener.local_addr().expect("addr");
    drop(dead_listener);
    let dead_client = ClientConfig::from_json(installed_json("").as_bytes())
        .expect("client")
        .with_test_origin(dead);
    assert_eq!(
        dead_client.revoke(&token).unwrap_err(),
        OAuthError::Interrupted
    );
}

#[test]
fn oauth_rejects_redirects_without_following() {
    let other = TestServer::start();
    let server = TestServer::start();
    let location = format!("http://{}/stolen", other.addr);
    server.enqueue([Response::new(302).header("Location", &location)]);
    let mut tokens = OAuthTokens::new(client_config(&server), Secret::new(OAUTH_REFRESH));
    assert_eq!(
        TokenSource::refresh(&mut tokens).unwrap_err(),
        ProviderError::Malformed
    );
    assert_eq!(server.requests().len(), 1);
    assert!(other.requests().is_empty());
}

/// Windows hands the listener's non-blocking mode down to accepted sockets.
#[test]
fn callback_waits_for_data_on_a_non_blocking_socket() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let mut browser = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
    let (accepted, _) = listener.accept().expect("accept");
    accepted.set_nonblocking(true).expect("mode");
    let state = Secret::new("state");
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        crate::oauth::handle_callback_connection(accepted, &format!("127.0.0.1:{port}"), &state, tx)
    });
    std::thread::sleep(Duration::from_millis(100));
    let _ = browser.write_all(callback_request(port, "state", "code").as_bytes());
    worker.join().expect("worker");
    assert!(rx.try_recv().is_ok(), "the genuine return was dropped");
}

/// Shape of the file Google Cloud Console downloads, with invented values.
#[test]
fn client_config_accepts_the_file_google_downloads() {
    let file = br#"{"installed":{"client_id":"1-a.apps.googleusercontent.com","project_id":"p",
        "auth_uri":"https://accounts.google.com/o/oauth2/auth",
        "token_uri":"https://oauth2.googleapis.com/token",
        "auth_provider_x509_cert_url":"https://www.googleapis.com/oauth2/v1/certs",
        "client_secret":"invented","redirect_uris":["http://localhost"]}}"#;
    let client = ClientConfig::from_json(file).expect("genuine file");
    let (_authorization, url) = Authorization::start(client).expect("start");
    assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
}
