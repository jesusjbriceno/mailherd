use super::*;
use mailherd_engine::{
    Engine, EngineConfig, MailProvider, Metadata, Page, ProviderError, SyntheticProvider,
};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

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
}

impl Response {
    fn new(status: u16) -> Self {
        Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            truncated: false,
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
}

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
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
    loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    }
    let head = String::from_utf8_lossy(&buf);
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
    Some(Recorded {
        method,
        path: path.to_string(),
        query: query.to_string(),
        headers,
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
        429 => "Too Many Requests",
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
