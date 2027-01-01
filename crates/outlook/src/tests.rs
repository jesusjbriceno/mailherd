use super::*;
use crate::oauth::{AUTH_URI, GRAPH_ORIGIN, SCOPES, TOKEN_URI};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use mailherd_engine::{
    Engine, EngineConfig, MailProvider, Metadata, ProviderError, SyntheticProvider,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CLIENT_ID: &str = "outlook-client-SENTINEL";
const ACCESS: &str = "graph-access-SENTINEL";
const REFRESH: &str = "refresh-SENTINEL-1";
const REFRESH_2: &str = "refresh-SENTINEL-2";
const ADDRESS: &str = "person@example.org";
const ISSUER: &str = "https://login.microsoftonline.com/9188040d-6c67-4c5b-b112-36a304b66dad/v2.0";
const WELL_KNOWN: [&str; 5] = [
    "junkemail",
    "deleteditems",
    "outbox",
    "syncissues",
    "conversationhistory",
];
const SELECT_FOLDERS: &str = "id,childFolderCount,isHidden";
const SELECT_MESSAGES: &str = "id,conversationId,from,receivedDateTime,isRead";

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_secs()
}

fn b64_json(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).expect("json"))
}

fn id_token(claims: Value) -> String {
    format!(
        "{}.{}.{}",
        b64_json(&json!({"alg": "RS256", "typ": "JWT"})),
        b64_json(&claims),
        URL_SAFE_NO_PAD.encode(b"signature")
    )
}

fn valid_claims(client_id: &str, nonce: Option<&str>, email: Option<&str>) -> Value {
    let mut claims = json!({
        "aud": client_id,
        "exp": now_secs() + 3600,
        "iss": ISSUER,
    });
    if let Some(nonce) = nonce {
        claims["nonce"] = json!(nonce);
    }
    if let Some(email) = email {
        claims["email"] = json!(email);
    }
    claims
}

fn valid_id_token(client_id: &str, nonce: Option<&str>, email: &str) -> String {
    id_token(valid_claims(client_id, nonce, Some(email)))
}

#[derive(Clone, Debug)]
struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    delay_ms: u64,
}

impl Response {
    fn new(status: u16) -> Self {
        Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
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

    fn query_pairs(&self) -> Vec<(String, String)> {
        form_urlencoded::parse(self.query.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    fn query_value(&self, key: &str) -> Option<String> {
        self.query_pairs()
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// The fields a message request asks for: its own $select, or the ones
    /// Graph keeps inside the token of a continuation link.
    fn asks_only_message_fields(&self) -> bool {
        match self.query_value("$select") {
            Some(fields) => fields == SELECT_MESSAGES,
            None => self.query_value("$skiptoken").is_some() && self.query_pairs().len() == 1,
        }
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

type Responder = Box<dyn FnMut(&Recorded, SocketAddr) -> Response + Send>;

struct ServerShared {
    requests: Vec<Recorded>,
    responses: VecDeque<Response>,
    responder: Option<Responder>,
}

struct TestServer {
    addr: SocketAddr,
    shared: Arc<Mutex<ServerShared>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start() -> Self {
        TestServer::start_with(None)
    }

    fn start_with_responder<F>(responder: F) -> Self
    where
        F: FnMut(&Recorded, SocketAddr) -> Response + Send + 'static,
    {
        TestServer::start_with(Some(Box::new(responder)))
    }

    fn start_with(responder: Option<Responder>) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let shared = Arc::new(Mutex::new(ServerShared {
            requests: Vec::new(),
            responses: VecDeque::new(),
            responder,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let shared_thread = shared.clone();
        let stop_thread = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let Some(recorded) = read_request(&mut stream) else {
                            continue;
                        };
                        let response = {
                            let mut guard = shared_thread.lock().unwrap();
                            guard.requests.push(recorded.clone());
                            match guard.responder.as_mut() {
                                Some(responder) => responder(&recorded, addr),
                                None => guard
                                    .responses
                                    .pop_front()
                                    .unwrap_or_else(|| Response::new(500)),
                            }
                        };
                        if response.delay_ms > 0 {
                            thread::sleep(Duration::from_millis(response.delay_ms));
                        }
                        write_response(&mut stream, &response);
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
            shared,
            stop,
            handle: Some(handle),
        }
    }

    fn enqueue(&self, responses: impl IntoIterator<Item = Response>) {
        self.shared.lock().unwrap().responses.extend(responses);
    }

    fn requests(&self) -> Vec<Recorded> {
        self.shared.lock().unwrap().requests.clone()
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
    // Graph writes folders as mailfolders('id') in its links and accepts both.
    let path = path
        .replace("/mailfolders('", "/mailFolders/")
        .replace("')/", "/");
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
        path,
        query: query.to_string(),
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn write_response(stream: &mut TcpStream, response: &Response) {
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    };
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason,
        response.body.len()
    );
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

// ---------------------------------------------------------------------------
// OAuth helpers
// ---------------------------------------------------------------------------

fn client_at(server: &TestServer) -> Client {
    Client::new(CLIENT_ID).with_test_origin(server.addr)
}

struct AuthUrl {
    port: u16,
    state: String,
    nonce: String,
    challenge: String,
    redirect_uri: String,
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
    assert_eq!(value("client_id"), CLIENT_ID);
    assert_eq!(value("response_type"), "code");
    assert_eq!(value("response_mode"), "query");
    assert_eq!(value("prompt"), "select_account");
    assert_eq!(value("scope"), SCOPES);
    assert_eq!(value("code_challenge_method"), "S256");
    assert!(!pairs.iter().any(|(k, _)| k == "client_secret"));
    let redirect_uri = value("redirect_uri");
    let port = redirect_uri
        .strip_prefix("http://localhost:")
        .and_then(|rest| rest.strip_suffix('/'))
        .expect("localhost loopback redirect with slash")
        .parse::<u16>()
        .expect("port");
    AuthUrl {
        port,
        state: value("state"),
        nonce: value("nonce"),
        challenge: value("code_challenge"),
        redirect_uri,
    }
}

fn callback_request(port: u16, state: &str, code: &str) -> String {
    format!(
        "GET /?code={code}&state={state} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"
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
    access: Option<&str>,
    refresh: Option<&str>,
    scope: Option<&str>,
    expires_in: Option<u64>,
    id_token: Option<&str>,
    token_type: &str,
) -> String {
    let mut value = json!({"token_type": token_type});
    if let Some(access) = access {
        value["access_token"] = json!(access);
    }
    if let Some(refresh) = refresh {
        value["refresh_token"] = json!(refresh);
    }
    if let Some(scope) = scope {
        value["scope"] = json!(scope);
    }
    if let Some(expires_in) = expires_in {
        value["expires_in"] = json!(expires_in);
    }
    if let Some(id_token) = id_token {
        value["id_token"] = json!(id_token);
    }
    value.to_string()
}

fn valid_token_for(auth: &AuthUrl, access: &str, refresh: &str) -> Response {
    Response::json(
        200,
        token_json(
            Some(access),
            Some(refresh),
            Some(SCOPES),
            Some(3600),
            Some(&valid_id_token(CLIENT_ID, Some(&auth.nonce), ADDRESS)),
            "Bearer",
        ),
    )
}

fn refresh_response(access: &str, refresh: Option<&str>, scope: Option<&str>) -> Response {
    Response::json(
        200,
        token_json(
            Some(access),
            refresh,
            scope,
            Some(3600),
            Some(&valid_id_token(CLIENT_ID, None, ADDRESS)),
            "Bearer",
        ),
    )
}

fn listener_closed(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
        Duration::from_millis(200),
    )
    .is_err()
}

// ---------------------------------------------------------------------------
// Provider helpers and fake Graph
// ---------------------------------------------------------------------------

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

fn provider_at(server: &TestServer, tokens: FakeTokens) -> OutlookProvider {
    OutlookProvider::with_test_origin(tokens, server.addr)
}

fn provider_at_clock(server: &TestServer, tokens: FakeTokens, clock: FakeClock) -> OutlookProvider {
    OutlookProvider::with_test_origin_clock(tokens, server.addr, Box::new(clock))
}

fn folder_json(id: &str, child_folder_count: u32, is_hidden: bool) -> Value {
    json!({
        "id": id,
        "childFolderCount": child_folder_count,
        "isHidden": is_hidden,
    })
}

fn discovery_responses(folders: &[Value]) -> Vec<Response> {
    let mut responses: Vec<Response> = WELL_KNOWN.iter().map(|_| Response::new(404)).collect();
    responses.push(Response::json(200, json!({"value": folders}).to_string()));
    responses
}

fn delta_entry(
    id: &str,
    conversation: Option<&str>,
    sender: Option<&str>,
    received: Option<&str>,
    is_read: Option<bool>,
) -> Value {
    let mut entry = json!({"id": id});
    if let Some(conversation) = conversation {
        entry["conversationId"] = json!(conversation);
    }
    if let Some(sender) = sender {
        entry["from"] = json!({"emailAddress": {"address": sender}});
    }
    if let Some(received) = received {
        entry["receivedDateTime"] = json!(received);
    }
    if let Some(is_read) = is_read {
        entry["isRead"] = json!(is_read);
    }
    entry
}

fn delta_response(entries: &[Value], next: Option<&str>, delta: Option<&str>) -> Response {
    let mut body = json!({"value": entries});
    if let Some(next) = next {
        body["@odata.nextLink"] = json!(next);
    }
    if let Some(delta) = delta {
        body["@odata.deltaLink"] = json!(delta);
    } else if next.is_none() {
        // The provider never follows it, only its presence ends the folder.
        body["@odata.deltaLink"] = json!("https://graph.microsoft.com/end");
    }
    Response::json(200, body.to_string())
}

#[derive(Clone)]
struct GraphMessage {
    id: String,
    conversation: Option<String>,
    sender: Option<String>,
    received: Option<String>,
    is_read: Option<bool>,
    removed: bool,
}

fn graph_msg(
    id: &str,
    thread: Option<&str>,
    sender: Option<&str>,
    received: &str,
    read: bool,
) -> GraphMessage {
    GraphMessage {
        id: id.to_string(),
        conversation: thread.map(str::to_string),
        sender: sender.map(str::to_string),
        received: Some(received.to_string()),
        is_read: Some(read),
        removed: false,
    }
}

fn graph_removed(id: &str) -> GraphMessage {
    GraphMessage {
        id: id.to_string(),
        conversation: None,
        sender: None,
        received: None,
        is_read: None,
        removed: true,
    }
}

#[derive(Clone)]
struct GraphFolder {
    id: String,
    child_count: u32,
    hidden: bool,
    search: bool,
    children: Vec<String>,
    pages: Vec<Vec<GraphMessage>>,
}

impl GraphFolder {
    fn new(id: &str, pages: Vec<Vec<GraphMessage>>) -> Self {
        GraphFolder {
            id: id.to_string(),
            child_count: 0,
            hidden: false,
            search: false,
            children: Vec::new(),
            pages,
        }
    }

    fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }

    fn search(mut self) -> Self {
        self.search = true;
        self
    }

    fn children(mut self, children: &[&str]) -> Self {
        self.children = children.iter().map(|s| s.to_string()).collect();
        self.child_count = children.len() as u32;
        self
    }
}

#[derive(Default)]
struct FakeGraph {
    top: Vec<String>,
    folders: HashMap<String, GraphFolder>,
    well_known: HashMap<String, String>,
}

impl FakeGraph {
    fn add_top(&mut self, folder: GraphFolder) -> &mut Self {
        self.top.push(folder.id.clone());
        self.folders.insert(folder.id.clone(), folder);
        self
    }

    fn add_child(&mut self, parent: &str, folder: GraphFolder) -> &mut Self {
        self.folders
            .entry(parent.to_string())
            .or_insert_with(|| GraphFolder::new(parent, vec![vec![]]));
        self.folders.insert(folder.id.clone(), folder);
        self
    }

    fn map_well_known(&mut self, name: &str, id: &str) -> &mut Self {
        self.well_known.insert(name.to_string(), id.to_string());
        self
    }

    fn remove_folder(&mut self, id: &str) {
        self.top.retain(|f| f != id);
        self.folders.remove(id);
        for folder in self.folders.values_mut() {
            folder.children.retain(|f| f != id);
        }
    }

    fn folder_entry(&self, id: &str) -> Option<Value> {
        let folder = self.folders.get(id)?;
        let mut entry = folder_json(&folder.id, folder.child_count, folder.hidden);
        if folder.search {
            entry["@odata.type"] = json!("#microsoft.graph.mailSearchFolder");
        }
        Some(entry)
    }

    fn message_entry(message: &GraphMessage) -> Value {
        if message.removed {
            return json!({"id": message.id, "@removed": {"reason": "deleted"}});
        }
        let mut entry = json!({"id": message.id});
        if let Some(conversation) = &message.conversation {
            entry["conversationId"] = json!(conversation);
        }
        if let Some(sender) = &message.sender {
            entry["from"] = json!({"emailAddress": {"address": sender}});
        }
        if let Some(received) = &message.received {
            entry["receivedDateTime"] = json!(received);
        }
        if let Some(is_read) = message.is_read {
            entry["isRead"] = json!(is_read);
        }
        entry
    }

    fn respond(&mut self, request: &Recorded, addr: SocketAddr) -> Response {
        if request.method != "GET" {
            return Response::new(405);
        }
        let path = request.path.as_str();
        let segments: Vec<&str> = path.split('/').collect();
        if path == "/v1.0/me/mailFolders" {
            let entries: Vec<Value> = self
                .top
                .iter()
                .filter_map(|id| self.folder_entry(id))
                .collect();
            return Response::json(200, json!({"value": entries}).to_string());
        }
        if segments.len() == 5
            && segments[1] == "v1.0"
            && segments[2] == "me"
            && segments[3] == "messages"
        {
            let id = segments[4];
            for folder in self.folders.values() {
                for page in &folder.pages {
                    for message in page {
                        if message.id == id && !message.removed {
                            return Response::json(200, Self::message_entry(message).to_string());
                        }
                    }
                }
            }
            return Response::new(404);
        }
        if segments.len() == 5 && segments[3] == "mailFolders" {
            let name = segments[4];
            if WELL_KNOWN.contains(&name) {
                if let Some(id) = self.well_known.get(name).cloned()
                    && let Some(entry) = self.folder_entry(&id)
                {
                    return Response::json(200, entry.to_string());
                }
                return Response::new(404);
            }
            return Response::new(404);
        }
        if segments.len() == 6 && segments[3] == "mailFolders" && segments[5] == "childFolders" {
            let id = segments[4];
            let Some(folder) = self.folders.get(id) else {
                return Response::new(404);
            };
            let entries: Vec<Value> = folder
                .children
                .iter()
                .filter_map(|child| self.folder_entry(child))
                .collect();
            return Response::json(200, json!({"value": entries}).to_string());
        }
        if segments.len() == 7
            && segments[3] == "mailFolders"
            && segments[5] == "messages"
            && segments[6] == "delta"
        {
            let id = segments[4];
            let Some(folder) = self.folders.get(id) else {
                return Response::new(404);
            };
            let pages = if folder.pages.is_empty() {
                vec![Vec::new()]
            } else {
                folder.pages.clone()
            };
            let page_index = request
                .query_value("$skiptoken")
                .and_then(|token| {
                    token
                        .strip_prefix('p')
                        .and_then(|n| n.parse::<usize>().ok())
                })
                .unwrap_or(0);
            let Some(page) = pages.get(page_index) else {
                return Response::new(404);
            };
            let entries: Vec<Value> = page.iter().map(Self::message_entry).collect();
            let mut body = json!({"value": entries});
            if page_index + 1 < pages.len() {
                body["@odata.nextLink"] = json!(format!(
                    "http://{addr}/v1.0/me/mailfolders('{id}')/messages/delta?$skiptoken=p{}",
                    page_index + 1
                ));
            } else {
                body["@odata.deltaLink"] = json!(format!(
                    "http://{addr}/v1.0/me/mailfolders('{id}')/messages/delta?$deltatoken=done"
                ));
            }
            return Response::json(200, body.to_string());
        }
        Response::new(404)
    }
}

fn graph_server(graph: Arc<Mutex<FakeGraph>>) -> TestServer {
    TestServer::start_with_responder(move |request, addr| {
        graph.lock().unwrap().respond(request, addr)
    })
}

// ---------------------------------------------------------------------------
// OAuth tests (S1-S4, S11, S14)
// ---------------------------------------------------------------------------

#[test]
fn oauth_constants_are_fixed_microsoft_endpoints_and_exact_scopes() {
    assert_eq!(
        AUTH_URI,
        "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize"
    );
    assert_eq!(
        TOKEN_URI,
        "https://login.microsoftonline.com/consumers/oauth2/v2.0/token"
    );
    assert_eq!(
        SCOPES,
        "openid email offline_access https://graph.microsoft.com/Mail.ReadBasic"
    );
    assert_eq!(GRAPH_ORIGIN, "https://graph.microsoft.com");
    for forbidden in ["Mail.Read ", "Mail.ReadWrite", "Mail.Send", "User.Read"] {
        if forbidden == "Mail.Read " {
            assert!(!SCOPES.contains("Mail.Read "));
        } else {
            assert!(!SCOPES.contains(forbidden));
        }
    }
}

#[test]
fn authorization_url_has_pkce_state_nonce_and_no_client_secret() {
    let client = Client::new(CLIENT_ID);
    let (first, first_url) = Authorization::start(client.clone()).expect("start");
    let first_parts = parse_auth_url(&first_url);
    let pairs: Vec<(String, String)> =
        form_urlencoded::parse(first_url.split_once('?').expect("query").1.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
    assert!(!pairs.iter().any(|(k, _)| k == "client_secret"));
    assert!(!first_url.contains("client_secret"));
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(&first_parts.state)
            .expect("state")
            .len(),
        32
    );
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(&first_parts.nonce)
            .expect("nonce")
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
    assert_eq!(
        first_parts.redirect_uri,
        format!("http://localhost:{}/", first_parts.port)
    );
    let probe = TcpStream::connect((Ipv4Addr::LOCALHOST, first_parts.port));
    assert!(probe.is_ok(), "listener bound on 127.0.0.1");

    let (second, second_url) = Authorization::start(client).expect("second start");
    let second_parts = parse_auth_url(&second_url);
    assert_ne!(first_parts.state, second_parts.state);
    assert_ne!(first_parts.nonce, second_parts.nonce);
    assert_ne!(first_parts.challenge, second_parts.challenge);
    drop(first);
    drop(second);
}

#[test]
fn wait_success_exchanges_pkce_without_client_secret_and_reads_id_token() {
    let server = TestServer::start();
    let (auth, url) = Authorization::start(client_at(&server)).expect("start");
    let parts = parse_auth_url(&url);
    server.enqueue([valid_token_for(&parts, ACCESS, REFRESH)]);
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
        ACCESS
    );
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH);
    assert_eq!(tokens.address().expect("address"), ADDRESS);
    assert!(!tokens.has_unexpected_scope());

    let requests = server.requests();
    assert_eq!(requests.len(), 1, "no extra request for fresh token");
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/token");
    assert_eq!(
        request.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert!(request.header("authorization").is_none());
    assert_eq!(request.form_value("code").as_deref(), Some(code));
    assert_eq!(request.form_value("client_id").as_deref(), Some(CLIENT_ID));
    assert_eq!(
        request.form_value("redirect_uri").as_deref(),
        Some(parts.redirect_uri.as_str())
    );
    assert_eq!(
        request.form_value("grant_type").as_deref(),
        Some("authorization_code")
    );
    assert_eq!(request.form_value("scope").as_deref(), Some(SCOPES));
    assert!(
        !request
            .form_pairs()
            .iter()
            .any(|(k, _)| k == "client_secret")
    );
    assert!(!request.body.contains("client_secret"));
    let verifier = request.form_value("code_verifier").expect("verifier");
    let verifier_bytes = URL_SAFE_NO_PAD.decode(&verifier).expect("verifier b64");
    assert_eq!(verifier_bytes.len(), 32);
    let expected_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    assert_eq!(expected_challenge, parts.challenge);
}

#[test]
fn wait_rejects_invalid_callbacks_without_ending_the_wait() {
    let server = TestServer::start();
    let (auth, url) = Authorization::start(client_at(&server)).expect("start");
    let parts = parse_auth_url(&url);
    server.enqueue([valid_token_for(&parts, ACCESS, REFRESH)]);
    let handle = thread::spawn(move || auth.wait(Duration::from_secs(3), || false));
    let host = format!("localhost:{}", parts.port);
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
            "GET /?code=x&state={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            parts.state, parts.port
        ),
        format!(
            "GET /?code=x&state={} HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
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
            "GET /?state={}&error=server_error HTTP/1.1\r\nHost: {host}\r\n\r\n",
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
    assert!((400..500).contains(&status_code(&oversized_reply)));
    assert!(!handle.is_finished(), "invalid callbacks must not end wait");
    let reply = send_callback(
        parts.port,
        &callback_request(parts.port, &parts.state, "CODE-OK"),
    )
    .expect("genuine callback");
    assert_eq!(status_code(&reply), 200);
    let mut tokens = handle
        .join()
        .expect("wait thread")
        .expect("genuine callback completes");
    assert_eq!(
        TokenSource::access_token(&mut tokens).expect("access"),
        ACCESS
    );
    assert_eq!(server.requests().len(), 1);
    assert!(listener_closed(parts.port));
}

#[test]
fn wait_denied_timeout_and_cancel_close_listener() {
    let server = TestServer::start();
    let (auth, url) = Authorization::start(client_at(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
    let request = format!(
        "GET /?error=access_denied&state={} HTTP/1.1\r\nHost: localhost:{}\r\n\r\n",
        parts.state, parts.port
    );
    let reply = send_callback(parts.port, &request).expect("reply");
    assert_eq!(status_code(&reply), 200);
    assert_eq!(
        handle.join().expect("wait thread").unwrap_err(),
        OAuthError::Denied
    );
    assert!(server.requests().is_empty());
    assert!(listener_closed(parts.port));

    let (auth, url) = Authorization::start(client_at(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let started = Instant::now();
    assert_eq!(
        auth.wait(Duration::from_millis(120), || false).unwrap_err(),
        OAuthError::TimedOut
    );
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(listener_closed(parts.port));

    let (auth, url) = Authorization::start(client_at(&server)).expect("start");
    let parts = parse_auth_url(&url);
    let cancel = Arc::new(AtomicBool::new(false));
    let trigger = cancel.clone();
    let thread_trigger = thread::spawn(move || {
        thread::sleep(Duration::from_millis(60));
        trigger.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let result = auth.wait(Duration::from_secs(5), || cancel.load(Ordering::Relaxed));
    thread_trigger.join().expect("trigger");
    assert_eq!(result.unwrap_err(), OAuthError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(listener_closed(parts.port));
}

#[test]
fn wait_caps_simultaneous_callback_handlers() {
    let server = TestServer::start();
    let (auth, url) = Authorization::start(client_at(&server)).expect("start");
    let parts = parse_auth_url(&url);
    server.enqueue([valid_token_for(&parts, ACCESS, REFRESH)]);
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
        ACCESS
    );
    assert!(listener_closed(parts.port));
}

#[test]
fn wait_cancel_and_deadline_during_exchange_still_return_tokens() {
    let server = TestServer::start();
    let (auth, url) = Authorization::start(client_at(&server)).expect("start");
    let parts = parse_auth_url(&url);
    server.enqueue([valid_token_for(&parts, ACCESS, REFRESH).delay_ms(100)]);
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
    let tokens = handle.join().expect("wait thread").expect("tokens");
    trigger_thread.join().expect("trigger");
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH);
    assert!(started.elapsed() < Duration::from_secs(1));

    let server = TestServer::start();
    let (auth, url) = Authorization::start(client_at(&server)).expect("start");
    let parts = parse_auth_url(&url);
    server.enqueue([valid_token_for(&parts, ACCESS, REFRESH).delay_ms(120)]);
    let handle = thread::spawn(move || auth.wait(Duration::from_millis(80), || false));
    let reply = send_callback(
        parts.port,
        &callback_request(parts.port, &parts.state, "CODE-LATE"),
    )
    .expect("callback");
    assert_eq!(status_code(&reply), 200);
    let started = Instant::now();
    let tokens = handle.join().expect("wait thread").expect("tokens");
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn exchange_token_response_and_id_token_checks_are_categorical() {
    let bad_responses: Vec<(&str, String)> = vec![
        (
            "missing access",
            token_json(
                None,
                Some(REFRESH),
                Some(SCOPES),
                Some(3600),
                Some(&valid_id_token(CLIENT_ID, Some("NONCE"), ADDRESS)),
                "Bearer",
            ),
        ),
        (
            "bad token type",
            token_json(
                Some(ACCESS),
                Some(REFRESH),
                Some(SCOPES),
                Some(3600),
                Some(&valid_id_token(CLIENT_ID, Some("NONCE"), ADDRESS)),
                "MAC",
            ),
        ),
        (
            "missing expires",
            token_json(
                Some(ACCESS),
                Some(REFRESH),
                Some(SCOPES),
                None,
                Some(&valid_id_token(CLIENT_ID, Some("NONCE"), ADDRESS)),
                "Bearer",
            ),
        ),
        (
            "missing refresh",
            token_json(
                Some(ACCESS),
                None,
                Some(SCOPES),
                Some(3600),
                Some(&valid_id_token(CLIENT_ID, Some("NONCE"), ADDRESS)),
                "Bearer",
            ),
        ),
        (
            "missing id_token",
            token_json(
                Some(ACCESS),
                Some(REFRESH),
                Some(SCOPES),
                Some(3600),
                None,
                "Bearer",
            ),
        ),
        (
            "plain id_token",
            token_json(
                Some(ACCESS),
                Some(REFRESH),
                Some(SCOPES),
                Some(3600),
                Some("not-a-jwt"),
                "Bearer",
            ),
        ),
        (
            "bad id_token json",
            token_json(
                Some(ACCESS),
                Some(REFRESH),
                Some(SCOPES),
                Some(3600),
                Some(&format!(
                    "{}.{}.{}",
                    b64_json(&json!({})),
                    URL_SAFE_NO_PAD.encode(b"not json"),
                    URL_SAFE_NO_PAD.encode(b"sig")
                )),
                "Bearer",
            ),
        ),
    ];
    for (name, body) in bad_responses {
        let server = TestServer::start();
        let (auth, url) = Authorization::start(client_at(&server)).expect("start");
        let parts = parse_auth_url(&url);
        server.enqueue([Response::json(200, body)]);
        let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
        let reply = send_callback(
            parts.port,
            &callback_request(parts.port, &parts.state, "CODE-X"),
        )
        .expect("callback");
        assert_eq!(status_code(&reply), 200, "{name}");
        let error = handle.join().expect("wait thread").unwrap_err();
        assert_eq!(error, OAuthError::Malformed, "{name}");
        assert!(!format!("{error:?} {error}").contains(ACCESS), "{name}");
        assert!(!format!("{error:?} {error}").contains(REFRESH), "{name}");
    }

    let bad_claims = [
        (
            "aud wrong",
            valid_claims("other-client", Some("NONCE"), Some(ADDRESS)),
        ),
        (
            "aud array",
            json!({"aud": [CLIENT_ID], "nonce": "NONCE", "exp": now_secs() + 3600, "iss": ISSUER, "email": ADDRESS}),
        ),
        (
            "nonce wrong",
            valid_claims(CLIENT_ID, Some("OTHER-NONCE"), Some(ADDRESS)),
        ),
        (
            "nonce missing",
            valid_claims(CLIENT_ID, None, Some(ADDRESS)),
        ),
        (
            "exp expired",
            json!({"aud": CLIENT_ID, "nonce": "NONCE", "exp": now_secs().saturating_sub(60), "iss": ISSUER, "email": ADDRESS}),
        ),
        (
            "exp missing",
            json!({"aud": CLIENT_ID, "nonce": "NONCE", "iss": ISSUER, "email": ADDRESS}),
        ),
        (
            "exp string",
            json!({"aud": CLIENT_ID, "nonce": "NONCE", "exp": "9999999999", "iss": ISSUER, "email": ADDRESS}),
        ),
        (
            "issuer wrong host",
            json!({"aud": CLIENT_ID, "nonce": "NONCE", "exp": now_secs() + 3600, "iss": "https://evil.example/v2.0", "email": ADDRESS}),
        ),
        (
            "issuer http",
            json!({"aud": CLIENT_ID, "nonce": "NONCE", "exp": now_secs() + 3600, "iss": "http://login.microsoftonline.com/v2.0", "email": ADDRESS}),
        ),
        (
            "issuer userinfo",
            json!({"aud": CLIENT_ID, "nonce": "NONCE", "exp": now_secs() + 3600, "iss": "https://evil@login.microsoftonline.com/v2.0", "email": ADDRESS}),
        ),
        (
            "issuer port",
            json!({"aud": CLIENT_ID, "nonce": "NONCE", "exp": now_secs() + 3600, "iss": "https://login.microsoftonline.com:444/v2.0", "email": ADDRESS}),
        ),
        (
            "issuer suffix",
            json!({"aud": CLIENT_ID, "nonce": "NONCE", "exp": now_secs() + 3600, "iss": "https://login.microsoftonline.com.evil.example/v2.0", "email": ADDRESS}),
        ),
        (
            "missing email",
            json!({"aud": CLIENT_ID, "nonce": "NONCE", "exp": now_secs() + 3600, "iss": ISSUER, "preferred_username": ADDRESS, "upn": ADDRESS}),
        ),
        (
            "empty email",
            valid_claims(CLIENT_ID, Some("NONCE"), Some("")),
        ),
        (
            "invalid email",
            valid_claims(CLIENT_ID, Some("NONCE"), Some("not an address")),
        ),
    ];
    for (name, claims) in bad_claims {
        let server = TestServer::start();
        let (auth, url) = Authorization::start(client_at(&server)).expect("start");
        let parts = parse_auth_url(&url);
        // Replace the placeholder nonce with the real one for the nonce-matching cases.
        let claims = if let Some(obj) = claims.as_object() {
            let mut obj = obj.clone();
            if obj.get("nonce") == Some(&json!("NONCE")) {
                obj.insert("nonce".into(), json!(parts.nonce));
            }
            Value::Object(obj)
        } else {
            claims
        };
        let id = id_token(claims);
        server.enqueue([Response::json(
            200,
            token_json(
                Some(ACCESS),
                Some(REFRESH),
                Some(SCOPES),
                Some(3600),
                Some(&id),
                "Bearer",
            ),
        )]);
        let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
        let reply = send_callback(
            parts.port,
            &callback_request(parts.port, &parts.state, "CODE-X"),
        )
        .expect("callback");
        assert_eq!(status_code(&reply), 200, "{name}");
        let error = handle.join().expect("wait thread").unwrap_err();
        assert_eq!(error, OAuthError::Malformed, "{name}");
        assert!(!format!("{error:?} {error}").contains(ACCESS), "{name}");
        assert!(!format!("{error:?} {error}").contains(ADDRESS), "{name}");
    }
}

#[test]
fn exchange_scope_handling_reports_extra_graph_scopes_and_rejects_missing_basic() {
    let accepted = [
        SCOPES.to_string(),
        "openid email offline_access Mail.ReadBasic".to_string(),
        "OPENID EMAIL OFFLINE_ACCESS https://GRAPH.microsoft.com/mail.readbasic".to_string(),
        format!("{SCOPES} profile"),
    ];
    for scope in accepted {
        let server = TestServer::start();
        let (auth, url) = Authorization::start(client_at(&server)).expect("start");
        let parts = parse_auth_url(&url);
        let id = valid_id_token(CLIENT_ID, Some(&parts.nonce), ADDRESS);
        server.enqueue([Response::json(
            200,
            token_json(
                Some(ACCESS),
                Some(REFRESH),
                Some(&scope),
                Some(3600),
                Some(&id),
                "Bearer",
            ),
        )]);
        let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
        let reply = send_callback(
            parts.port,
            &callback_request(parts.port, &parts.state, "CODE-X"),
        )
        .expect("callback");
        assert_eq!(status_code(&reply), 200);
        let tokens = handle.join().expect("wait thread").expect("tokens");
        assert!(!tokens.has_unexpected_scope(), "scope {scope}");
    }

    for extra in [
        "https://graph.microsoft.com/Mail.Read",
        "User.Read",
        "https://graph.microsoft.com/Mail.Send",
        "Mail.ReadWrite",
    ] {
        let scope = format!("{SCOPES} {extra}");
        let server = TestServer::start();
        let (auth, url) = Authorization::start(client_at(&server)).expect("start");
        let parts = parse_auth_url(&url);
        let id = valid_id_token(CLIENT_ID, Some(&parts.nonce), ADDRESS);
        server.enqueue([Response::json(
            200,
            token_json(
                Some(ACCESS),
                Some(REFRESH),
                Some(&scope),
                Some(3600),
                Some(&id),
                "Bearer",
            ),
        )]);
        let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
        let reply = send_callback(
            parts.port,
            &callback_request(parts.port, &parts.state, "CODE-X"),
        )
        .expect("callback");
        assert_eq!(status_code(&reply), 200);
        let tokens = handle.join().expect("wait thread").expect("tokens");
        assert!(tokens.has_unexpected_scope(), "extra scope {extra}");
    }

    let missing_cases: Vec<Option<&str>> = vec![
        None,
        Some("openid email offline_access"),
        Some("openid email offline_access https://graph.microsoft.com/Mail.Read"),
    ];
    for scope in missing_cases {
        let server = TestServer::start();
        let (auth, url) = Authorization::start(client_at(&server)).expect("start");
        let parts = parse_auth_url(&url);
        let id = valid_id_token(CLIENT_ID, Some(&parts.nonce), ADDRESS);
        server.enqueue([Response::json(
            200,
            token_json(
                Some(ACCESS),
                Some(REFRESH),
                scope,
                Some(3600),
                Some(&id),
                "Bearer",
            ),
        )]);
        let handle = thread::spawn(move || auth.wait(Duration::from_secs(2), || false));
        let reply = send_callback(
            parts.port,
            &callback_request(parts.port, &parts.state, "CODE-X"),
        )
        .expect("callback");
        assert_eq!(status_code(&reply), 200);
        let error = handle.join().expect("wait thread").unwrap_err();
        assert_eq!(error, OAuthError::ScopeMismatch { revoked: false });
    }
}

#[test]
fn refresh_rotates_refresh_token_expires_early_and_never_sends_client_secret() {
    let server = TestServer::start();
    let clock = FakeClock::new();
    let shared = clock.shared();
    server.enqueue([
        refresh_response("access-1", Some(REFRESH), Some(SCOPES)),
        refresh_response("access-2", Some(REFRESH_2), Some(SCOPES)),
        refresh_response("access-3", None, Some(SCOPES)),
    ]);
    let mut tokens = OutlookTokens::with_clock(
        client_at(&server),
        Secret::new("old-refresh"),
        Box::new(clock),
    );
    assert!(tokens.address().is_err(), "no id_token received yet");
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-1");
    assert_eq!(server.requests().len(), 1);
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH);
    assert_eq!(tokens.address().expect("address"), ADDRESS);
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-1");
    assert_eq!(server.requests().len(), 1, "cached in memory");
    *shared.now_ms.lock().unwrap() = 3_539_999;
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-1");
    assert_eq!(server.requests().len(), 1);
    *shared.now_ms.lock().unwrap() = 3_540_000;
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-2");
    assert_eq!(server.requests().len(), 2, "renewed 60 s before expiry");
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH_2);
    assert_eq!(TokenSource::refresh(&mut tokens).unwrap(), "access-3");
    assert_eq!(server.requests().len(), 3, "forced refresh");
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH_2);
    let requests = server.requests();
    for request in &requests {
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/token");
        assert!(
            !request
                .form_pairs()
                .iter()
                .any(|(k, _)| k == "client_secret")
        );
        assert!(!request.body.contains("client_secret"));
        assert_eq!(
            request.form_value("grant_type").as_deref(),
            Some("refresh_token")
        );
        assert_eq!(request.form_value("client_id").as_deref(), Some(CLIENT_ID));
        assert_eq!(request.form_value("scope").as_deref(), Some(SCOPES));
    }
    assert_eq!(
        requests[0].form_value("refresh_token").as_deref(),
        Some("old-refresh")
    );
    assert_eq!(
        requests[1].form_value("refresh_token").as_deref(),
        Some(REFRESH)
    );
    assert_eq!(
        requests[2].form_value("refresh_token").as_deref(),
        Some(REFRESH_2)
    );
    assert!(!requests.iter().any(|r| r.path == "/revoke"));
}

#[test]
fn refresh_maps_errors_and_has_no_revoke_endpoint() {
    let server = TestServer::start();
    let mut tokens = OutlookTokens::new(client_at(&server), Secret::new("old-refresh"));
    for (status, body, expected) in [
        (
            400,
            r#"{"error":"invalid_grant","error_description":"LEAK-GRANT-TEXT"}"#,
            OAuthError::Revoked,
        ),
        (
            400,
            r#"{"error":"interaction_required","error_description":"LEAK-INTERACTION"}"#,
            OAuthError::Revoked,
        ),
        (
            401,
            r#"{"error":"invalid_client","error_description":"LEAK-CLIENT-TEXT"}"#,
            OAuthError::InvalidClient,
        ),
        (400, r#"{"error":"invalid_request"}"#, OAuthError::Malformed),
    ] {
        server.enqueue([Response::json(status, body)]);
        let error = tokens.refresh_checked().unwrap_err();
        assert_eq!(error, expected);
        let rendered = format!("{error:?} {error}");
        assert!(!rendered.contains("LEAK-"));
    }
    for status in [408, 500, 502, 503, 429] {
        server.enqueue([Response::new(status)]);
        assert_eq!(
            TokenSource::refresh(&mut tokens).unwrap_err(),
            ProviderError::Interrupted,
            "status {status}"
        );
    }
    server.enqueue([Response::json(400, r#"{"error":"invalid_grant"}"#)]);
    assert_eq!(
        TokenSource::refresh(&mut tokens).unwrap_err(),
        ProviderError::Revoked
    );
    server.enqueue([Response::json(400, r#"{"error":"interaction_required"}"#)]);
    assert_eq!(
        TokenSource::refresh(&mut tokens).unwrap_err(),
        ProviderError::Revoked
    );
    server.enqueue([Response::json(401, r#"{"error":"invalid_client"}"#)]);
    assert_eq!(
        TokenSource::refresh(&mut tokens).unwrap_err(),
        ProviderError::Revoked
    );
    server.enqueue([Response::json(400, r#"{"error":"invalid_request"}"#)]);
    assert_eq!(
        TokenSource::refresh(&mut tokens).unwrap_err(),
        ProviderError::Malformed
    );

    server.enqueue([Response::new(302).header("Location", "http://127.0.0.1:9/stolen")]);
    assert_eq!(
        TokenSource::refresh(&mut tokens).unwrap_err(),
        ProviderError::Malformed,
        "redirects are never followed"
    );
    server.enqueue([Response::new(200).body(vec![b'x'; 70 * 1024])]);
    assert_eq!(
        tokens.refresh_checked().unwrap_err(),
        OAuthError::Malformed,
        "oversized token response"
    );

    let dead_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let dead = dead_listener.local_addr().expect("addr");
    drop(dead_listener);
    let mut offline = OutlookTokens::new(
        Client::new(CLIENT_ID).with_test_origin(dead),
        Secret::new("old-refresh"),
    );
    assert_eq!(
        TokenSource::refresh(&mut offline).unwrap_err(),
        ProviderError::Interrupted
    );
    assert!(server.requests().iter().all(|r| r.path == "/token"));
}

#[test]
fn refresh_scope_and_id_token_checks_keep_previous_state() {
    let server = TestServer::start();
    let mut tokens = OutlookTokens::new(client_at(&server), Secret::new("old-refresh"));
    server.enqueue([
        refresh_response("access-1", Some(REFRESH), Some(SCOPES)),
        refresh_response(
            "access-extra",
            Some("new-refresh"),
            Some(&format!("{SCOPES} https://graph.microsoft.com/Mail.Read")),
        ),
        Response::json(
            200,
            token_json(
                Some("access-missing-scope"),
                Some("new-refresh"),
                Some("openid email offline_access"),
                Some(3600),
                Some(&valid_id_token(CLIENT_ID, None, ADDRESS)),
                "Bearer",
            ),
        ),
        Response::json(
            200,
            token_json(
                Some("access-no-scope"),
                Some("new-refresh"),
                None,
                Some(3600),
                Some(&valid_id_token(CLIENT_ID, None, ADDRESS)),
                "Bearer",
            ),
        ),
    ]);
    assert_eq!(TokenSource::access_token(&mut tokens).unwrap(), "access-1");
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH);
    assert_eq!(
        tokens.refresh_checked().unwrap_err(),
        OAuthError::ScopeMismatch { revoked: false }
    );
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH);
    assert_eq!(
        tokens.refresh_checked().unwrap_err(),
        OAuthError::ScopeMismatch { revoked: false }
    );
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH);
    assert_eq!(
        tokens.refresh_checked().unwrap_err(),
        OAuthError::ScopeMismatch { revoked: false }
    );
    assert_eq!(tokens.refresh_token().expose_secret(), REFRESH);

    let bad_id_tokens = [
        id_token(valid_claims("other-client", None, Some(ADDRESS))),
        id_token(
            json!({"aud": CLIENT_ID, "exp": now_secs().saturating_sub(1), "iss": ISSUER, "email": ADDRESS}),
        ),
        id_token(
            json!({"aud": CLIENT_ID, "exp": now_secs() + 3600, "iss": "https://evil.example/v2", "email": ADDRESS}),
        ),
        id_token(valid_claims(CLIENT_ID, None, None)),
    ];
    for id in bad_id_tokens {
        server.enqueue([Response::json(
            200,
            token_json(
                Some("access-bad-id"),
                Some("new-refresh"),
                Some(SCOPES),
                Some(3600),
                Some(&id),
                "Bearer",
            ),
        )]);
        assert_eq!(tokens.refresh_checked().unwrap_err(), OAuthError::Malformed);
        assert_eq!(tokens.refresh_token().expose_secret(), REFRESH);
    }

    // A refresh without an id_token cannot invent an address.
    let mut fresh = OutlookTokens::new(client_at(&server), Secret::new("old-refresh"));
    server.enqueue([Response::json(
        200,
        token_json(
            Some("access-no-id"),
            Some("new-refresh"),
            Some(SCOPES),
            Some(3600),
            None,
            "Bearer",
        ),
    )]);
    assert_eq!(fresh.refresh_checked().unwrap_err(), OAuthError::Malformed);

    // With a previously validated address it is kept.
    let mut known = OutlookTokens::new(client_at(&server), Secret::new("old-refresh"));
    server.enqueue([refresh_response(
        "access-known",
        Some(REFRESH),
        Some(SCOPES),
    )]);
    assert_eq!(
        TokenSource::access_token(&mut known).unwrap(),
        "access-known"
    );
    assert_eq!(known.address().expect("address"), ADDRESS);
    server.enqueue([Response::json(
        200,
        token_json(
            Some("access-known-2"),
            Some(REFRESH_2),
            Some(SCOPES),
            Some(3600),
            None,
            "Bearer",
        ),
    )]);
    assert_eq!(TokenSource::refresh(&mut known).unwrap(), "access-known-2");
    assert_eq!(known.address().expect("address"), ADDRESS);
    assert_eq!(known.refresh_token().expose_secret(), REFRESH_2);
}

#[test]
fn secrets_never_appear_in_debug_or_errors() {
    use zeroize::Zeroize;
    let mut secret = Secret::new(REFRESH);
    assert_eq!(format!("{secret:?}"), "<redacted>");
    assert_eq!(format!("{secret:#?}"), "<redacted>");
    secret.zeroize();
    assert_eq!(secret.expose_secret(), "");

    let client = Client::new(CLIENT_ID);
    assert!(!format!("{client:?}").contains(CLIENT_ID));
    let (auth, url) = Authorization::start(client.clone()).expect("start");
    assert!(!format!("{auth:?}").contains(&url));
    let tokens = OutlookTokens::new(client, Secret::new(REFRESH));
    let debug = format!("{tokens:?}");
    assert!(!debug.contains(REFRESH));
    assert!(!debug.contains(ADDRESS));
    let provider = OutlookProvider::new(FakeTokens::new(ACCESS));
    assert!(!format!("{provider:?}").contains(ACCESS));
    for error in [
        OAuthError::Revoked,
        OAuthError::Malformed,
        OAuthError::Interrupted,
        OAuthError::ScopeMismatch { revoked: false },
    ] {
        let rendered = format!("{error:?} {error}");
        assert!(!rendered.contains(ACCESS));
        assert!(!rendered.contains(REFRESH));
        assert!(!rendered.contains(ADDRESS));
    }
}

#[test]
fn oauth_origin_is_fixed_https_no_proxy_no_redirect_and_loopback_tests_only() {
    let client = Client::new(CLIENT_ID);
    assert!(matches!(client.origin, crate::oauth::Origin::Production));
    let config = client.agent.config();
    #[allow(deprecated)]
    {
        assert!(config.https_only());
    }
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

// ---------------------------------------------------------------------------
// Provider tests (S5-S11, S14)
// ---------------------------------------------------------------------------

#[test]
fn provider_test_origin_is_loopback_only_and_production_is_fixed_https() {
    let server = TestServer::start();
    let provider = provider_at(&server, FakeTokens::new(ACCESS));
    let _ = provider;
    for bad in [
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 12345),
        SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 12345),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)), 12345),
    ] {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            OutlookProvider::with_test_origin(FakeTokens::new(ACCESS), bad)
        }));
        assert!(result.is_err(), "provider test origin must reject {bad}");
    }
    let production = OutlookProvider::new(FakeTokens::new(ACCESS));
    assert!(matches!(production.origin, Origin::Production));
    let config = production.agent.config();
    assert!(config.https_only());
    assert!(config.proxy().is_none());
    assert_eq!(config.max_redirects(), 0);
    assert!(config.timeouts().connect.unwrap() <= Duration::from_secs(15));
    assert!(config.timeouts().global.unwrap() <= Duration::from_secs(15));
}

#[test]
fn graph_requests_are_get_only_with_allowed_paths_select_and_both_preferences() {
    let mut graph = FakeGraph::default();
    graph.add_top(GraphFolder::new(
        "f1",
        vec![vec![graph_msg(
            "m1",
            Some("t1"),
            Some("Person@Example.org"),
            "2026-03-01T00:00:00Z",
            true,
        )]],
    ));
    let graph = Arc::new(Mutex::new(graph));
    let server = graph_server(graph);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    let page = provider.list_page(None, 5).expect("list");
    assert_eq!(page.ids, vec!["m1"]);
    let meta = provider.get_metadata("m1").expect("cached metadata");
    assert_eq!(meta.estimated_bytes, None);
    let requests = server.requests();
    assert!(!requests.is_empty());
    for request in &requests {
        assert_eq!(request.method, "GET");
        assert!(
            request.path == "/v1.0/me/mailFolders"
                || WELL_KNOWN
                    .iter()
                    .any(|wk| request.path == format!("/v1.0/me/mailFolders/{wk}"))
                || request.path.starts_with("/v1.0/me/mailFolders/f1/")
        );
        let query = format!("{}?{}", request.path, request.query);
        for forbidden in [
            "subject",
            "body",
            "bodyPreview",
            "attachments",
            "categories",
            "client_secret",
        ] {
            assert!(
                !query
                    .to_ascii_lowercase()
                    .contains(&forbidden.to_ascii_lowercase()),
                "forbidden {forbidden} in {query}"
            );
        }
        if request.path == "/v1.0/me/mailFolders"
            || request.path.ends_with("/childFolders")
            || WELL_KNOWN
                .iter()
                .any(|wk| request.path == format!("/v1.0/me/mailFolders/{wk}"))
        {
            assert_eq!(
                request.query_value("$select").as_deref(),
                Some(SELECT_FOLDERS)
            );
        } else {
            assert!(request.asks_only_message_fields(), "{}", request.query);
            let prefer = request.header("prefer").unwrap_or_default();
            assert!(prefer.contains("IdType=\"ImmutableId\""), "prefer {prefer}");
            assert!(prefer.contains("odata.maxpagesize=5"), "prefer {prefer}");
        }
        assert_eq!(
            request.header("authorization"),
            Some("Bearer graph-access-SENTINEL")
        );
    }
}

#[test]
fn metadata_normalization_cache_and_single_get_are_correct() {
    let server = TestServer::start();
    server.enqueue(discovery_responses(&[folder_json("f1", 0, false)]));
    let delta_link = format!(
        "http://{}/v1.0/me/mailFolders/f1/messages/delta?$select={SELECT_MESSAGES}&$deltatoken=done",
        server.addr
    );
    server.enqueue([Response::json(
        200,
        json!({
            "value": [
                delta_entry("m1", Some("t1"), Some("Store@Example.org"), Some("2026-03-01T00:00:00.250Z"), Some(false)),
                delta_entry("m2", None, None, None, None),
                {"id": "removed1", "@removed": {"reason": "deleted"}},
            ],
            "@odata.deltaLink": delta_link
        })
        .to_string(),
    )]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    let page = provider.list_page(None, 10).expect("list");
    assert_eq!(page.ids, vec!["m1", "m2"]);
    assert_eq!(page.next, None);
    let before = server.requests().len();
    let meta = provider.get_metadata("m1").expect("cached");
    assert_eq!(
        meta,
        Metadata {
            id: "m1".to_string(),
            thread: Some("t1".to_string()),
            sender: Some("store@example.org".to_string()),
            received: Some(1_772_323_200_250),
            unread: Some(true),
            estimated_bytes: None,
        }
    );
    assert_eq!(provider.get_metadata("m1").unwrap(), meta);
    assert_eq!(
        server.requests().len(),
        before,
        "metadata served from cache"
    );
    let meta2 = provider.get_metadata("m2").expect("cached optional fields");
    assert_eq!(
        meta2,
        Metadata {
            id: "m2".to_string(),
            thread: None,
            sender: None,
            received: None,
            unread: None,
            estimated_bytes: None,
        }
    );
    assert_eq!(server.requests().len(), before);

    // An id outside the cache is fetched with exactly one GET.
    server.enqueue([Response::json(
        200,
        json!({
            "id": "uncached",
            "conversationId": "t9",
            "from": {"emailAddress": {"address": "Other@Example.org"}},
            "receivedDateTime": "2026-03-01T00:00:00Z",
            "isRead": true
        })
        .to_string(),
    )]);
    let fetched = provider.get_metadata("uncached").expect("single GET");
    assert_eq!(fetched.sender.as_deref(), Some("other@example.org"));
    assert_eq!(fetched.received, Some(1_772_323_200_000));
    assert_eq!(fetched.unread, Some(false));
    assert_eq!(fetched.estimated_bytes, None);
    let requests = server.requests();
    assert_eq!(requests.len(), before + 1);
    let last = &requests[before];
    assert_eq!(last.method, "GET");
    assert_eq!(last.path, "/v1.0/me/messages/uncached");
    assert_eq!(
        last.query_value("$select").as_deref(),
        Some(SELECT_MESSAGES)
    );
    let prefer = last.header("prefer").unwrap_or_default();
    assert!(prefer.contains("IdType=\"ImmutableId\""));
    assert!(prefer.contains("odata.maxpagesize=10"));

    // Invalid metadata values are rejected as malformed.
    for bad in [
        r#"{"value": [{"id":"bad id","conversationId":"t","isRead":true}]}"#.to_string(),
        r#"{"value": [{"id":"m1","conversationId":7}]}"#.to_string(),
        r#"{"value": [{"id":"m1","isRead":"yes"}]}"#.to_string(),
        r#"{"value": [{"id":"m1","receivedDateTime":"yesterday"}]}"#.to_string(),
        r#"{"value": [{"id":"m1","from":"nope"}]}"#.to_string(),
        r#"{"value": {}}"#.to_string(),
    ] {
        let server = TestServer::start();
        server.enqueue(discovery_responses(&[folder_json("f1", 0, false)]));
        server.enqueue([Response::json(200, bad)]);
        let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
        assert_eq!(
            provider.list_page(None, 10).unwrap_err(),
            ProviderError::Malformed
        );
    }
    let server = TestServer::start();
    server.enqueue([Response::json(
        200,
        json!({"id": "different", "isRead": true}).to_string(),
    )]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.get_metadata("requested").unwrap_err(),
        ProviderError::Malformed,
        "returned id must match requested id"
    );
    let server = TestServer::start();
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    for bad in ["", "bad id", &"a".repeat(3000)] {
        assert_eq!(
            provider.get_metadata(bad).unwrap_err(),
            ProviderError::Malformed,
            "invalid id {bad:?}"
        );
    }
    assert!(server.requests().is_empty(), "invalid id sends nothing");
}

#[test]
fn delta_pages_empty_continuation_removed_entries_cursor_restart_and_preferences() {
    let graph = Arc::new(Mutex::new(FakeGraph::default()));
    {
        let mut g = graph.lock().unwrap();
        g.add_top(GraphFolder::new(
            "f1",
            vec![
                vec![
                    graph_msg(
                        "m1",
                        Some("t1"),
                        Some("a@example.org"),
                        "2026-03-01T00:00:00Z",
                        false,
                    ),
                    graph_msg(
                        "m2",
                        Some("t1"),
                        Some("b@example.org"),
                        "2026-03-01T00:00:01Z",
                        true,
                    ),
                ],
                vec![],
                vec![
                    graph_msg(
                        "m3",
                        Some("t2"),
                        Some("c@example.org"),
                        "2026-03-01T00:00:02Z",
                        false,
                    ),
                    graph_removed("removed1"),
                ],
            ],
        ));
    }
    let server = graph_server(graph.clone());
    let mut first = provider_at(&server, FakeTokens::new(ACCESS));
    let page1 = first.list_page(None, 2).expect("page 1");
    assert_eq!(page1.ids, vec!["m1", "m2"]);
    let cursor1 = page1.next.expect("continuation cursor");
    assert!(cursor1.starts_with("mh-outlook-v1:"));
    assert!(cursor1.len() <= 16 * 1024);
    assert!(!cursor1.contains(ACCESS));
    let meta1 = first.get_metadata("m1").expect("cached page metadata");
    assert_eq!(meta1.thread.as_deref(), Some("t1"));
    let deltas_before = server
        .requests()
        .iter()
        .filter(|r| r.path.ends_with("/messages/delta"))
        .count();
    assert_eq!(deltas_before, 1);

    let mut second = provider_at(&server, FakeTokens::new(ACCESS));
    let page2 = second
        .list_page(Some(&cursor1), 2)
        .expect("empty page with continuation");
    assert_eq!(page2.ids, Vec::<String>::new());
    let cursor2 = page2.next.expect("empty page is not the end");
    let requests_after_page2 = server.requests();
    assert_eq!(
        requests_after_page2
            .iter()
            .filter(|r| r.path.ends_with("/messages/delta"))
            .count(),
        deltas_before + 1
    );
    let last = requests_after_page2.last().expect("delta request");
    assert_eq!(last.query_value("$skiptoken").as_deref(), Some("p1"));

    let mut third = provider_at(&server, FakeTokens::new(ACCESS));
    let page3 = third.list_page(Some(&cursor2), 2).expect("final page");
    assert_eq!(page3.ids, vec!["m3"], "@removed skipped");
    assert_eq!(page3.next, None, "deltaLink ends the last folder");

    let requests = server.requests();
    let delta_requests: Vec<&Recorded> = requests
        .iter()
        .filter(|r| r.path.ends_with("/messages/delta"))
        .collect();
    assert_eq!(delta_requests.len(), 3);
    for request in delta_requests {
        let prefer = request.header("prefer").unwrap_or_default();
        assert!(prefer.contains("IdType=\"ImmutableId\""), "prefer {prefer}");
        assert!(prefer.contains("odata.maxpagesize=2"), "prefer {prefer}");
        assert!(request.asks_only_message_fields(), "{}", request.query);
        assert_eq!(
            request.header("authorization"),
            Some("Bearer graph-access-SENTINEL")
        );
    }
    assert!(requests.iter().all(|r| r.method == "GET"));
    assert!(requests.iter().all(|r| !r.path.ends_with("/revoke")));
}

#[test]
fn folders_exclude_junk_deleted_specials_hidden_search_and_never_request_them() {
    let graph = Arc::new(Mutex::new(FakeGraph::default()));
    {
        let mut g = graph.lock().unwrap();
        g.add_top(
            GraphFolder::new(
                "01-inbox",
                vec![vec![graph_msg(
                    "m1",
                    Some("t1"),
                    Some("a@example.org"),
                    "2026-03-01T00:00:00Z",
                    true,
                )]],
            )
            .children(&["01-child"]),
        );
        g.add_top(GraphFolder::new(
            "02-drafts",
            vec![vec![graph_msg(
                "m2",
                Some("t2"),
                Some("b@example.org"),
                "2026-03-01T00:00:00Z",
                false,
            )]],
        ));
        g.add_top(GraphFolder::new(
            "03-sent",
            vec![vec![graph_msg(
                "m3",
                Some("t3"),
                Some("c@example.org"),
                "2026-03-01T00:00:00Z",
                true,
            )]],
        ));
        g.add_top(
            GraphFolder::new(
                "junk-id",
                vec![vec![graph_msg(
                    "junk-msg",
                    None,
                    None,
                    "2026-03-01T00:00:00Z",
                    true,
                )]],
            )
            .children(&["junk-child"]),
        );
        g.add_top(
            GraphFolder::new(
                "deleted-id",
                vec![vec![graph_msg(
                    "deleted-msg",
                    None,
                    None,
                    "2026-03-01T00:00:00Z",
                    true,
                )]],
            )
            .children(&["deleted-child"]),
        );
        g.add_top(GraphFolder::new(
            "outbox-id",
            vec![vec![graph_msg(
                "outbox-msg",
                None,
                None,
                "2026-03-01T00:00:00Z",
                true,
            )]],
        ));
        g.add_top(GraphFolder::new(
            "sync-id",
            vec![vec![graph_msg(
                "sync-msg",
                None,
                None,
                "2026-03-01T00:00:00Z",
                true,
            )]],
        ));
        g.add_top(GraphFolder::new(
            "conv-id",
            vec![vec![graph_msg(
                "conv-msg",
                None,
                None,
                "2026-03-01T00:00:00Z",
                true,
            )]],
        ));
        g.add_top(
            GraphFolder::new(
                "hidden-id",
                vec![vec![graph_msg(
                    "hidden-msg",
                    None,
                    None,
                    "2026-03-01T00:00:00Z",
                    true,
                )]],
            )
            .hidden()
            .children(&["hidden-child"]),
        );
        g.add_top(
            GraphFolder::new(
                "search-id",
                vec![vec![graph_msg(
                    "search-msg",
                    None,
                    None,
                    "2026-03-01T00:00:00Z",
                    true,
                )]],
            )
            .search(),
        );
        g.add_child(
            "01-inbox",
            GraphFolder::new(
                "01-child",
                vec![vec![graph_msg(
                    "m4",
                    Some("t4"),
                    Some("d@example.org"),
                    "2026-03-01T00:00:00Z",
                    false,
                )]],
            ),
        );
        g.map_well_known("junkemail", "junk-id");
        g.map_well_known("deleteditems", "deleted-id");
        g.map_well_known("outbox", "outbox-id");
        g.map_well_known("syncissues", "sync-id");
        g.map_well_known("conversationhistory", "conv-id");
    }
    let server = graph_server(graph.clone());
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    let mut ids = Vec::new();
    let mut cursor = None;
    for _ in 0..10 {
        let page = provider.list_page(cursor.as_deref(), 2).expect("page");
        ids.extend(page.ids.clone());
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(cursor, None);
    assert_eq!(
        ids.iter().map(String::as_str).collect::<HashSet<_>>(),
        HashSet::from(["m1", "m2", "m3", "m4"])
    );
    let requests = server.requests();
    for (excluded,) in [
        "junk-id",
        "junk-child",
        "deleted-id",
        "deleted-child",
        "outbox-id",
        "sync-id",
        "conv-id",
        "hidden-id",
        "hidden-child",
        "search-id",
    ]
    .into_iter()
    .map(|id| (id,))
    {
        assert!(
            !requests.iter().any(|r| r.path
                == format!("/v1.0/me/mailFolders/{excluded}/messages/delta")
                || r.path == format!("/v1.0/me/mailFolders/{excluded}/childFolders")),
            "excluded folder {excluded} was requested"
        );
    }
    for name in WELL_KNOWN {
        assert!(
            requests
                .iter()
                .any(|r| r.path == format!("/v1.0/me/mailFolders/{name}")),
            "well-known {name} checked"
        );
    }
}

#[test]
fn order_is_deterministic_removed_folder_is_skipped_and_new_folders_do_not_loop() {
    let graph = Arc::new(Mutex::new(FakeGraph::default()));
    {
        let mut g = graph.lock().unwrap();
        g.add_top(GraphFolder::new(
            "b-folder",
            vec![vec![graph_msg(
                "b1",
                None,
                None,
                "2026-03-01T00:00:00Z",
                true,
            )]],
        ));
        g.add_top(GraphFolder::new(
            "a-folder",
            vec![vec![graph_msg(
                "a1",
                None,
                None,
                "2026-03-01T00:00:00Z",
                true,
            )]],
        ));
    }
    let server = graph_server(graph.clone());
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    let page1 = provider.list_page(None, 1).expect("first folder");
    assert_eq!(
        page1.ids,
        vec!["a1"],
        "sorted by folder id, not server order"
    );
    let cursor = page1.next.expect("next cursor");
    let delta_paths: Vec<String> = server
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("/messages/delta"))
        .map(|r| r.path)
        .collect();
    assert_eq!(
        delta_paths,
        vec!["/v1.0/me/mailFolders/a-folder/messages/delta"]
    );

    graph.lock().unwrap().add_top(GraphFolder::new(
        "c-folder",
        vec![vec![graph_msg(
            "c1",
            None,
            None,
            "2026-03-01T00:00:00Z",
            true,
        )]],
    ));
    let mut fresh = provider_at(&server, FakeTokens::new(ACCESS));
    let page2 = fresh.list_page(Some(&cursor), 1).expect("next folder");
    assert_eq!(page2.ids, vec!["b1"]);

    graph.lock().unwrap().remove_folder("c-folder");
    let mut fresh2 = provider_at(&server, FakeTokens::new(ACCESS));
    let page3 = fresh2
        .list_page(page2.next.as_deref(), 1)
        .expect("removed folder skipped");
    assert_eq!(page3.ids, Vec::<String>::new());
    assert_eq!(page3.next, None, "removed folder does not loop");

    // New folder during a run is never revisited; an old cursor starts after its folder.
    let mut p = provider_at(&server, FakeTokens::new(ACCESS));
    let first = p.list_page(None, 1).expect("first");
    let old_cursor = first.next.expect("cursor");
    graph.lock().unwrap().add_top(GraphFolder::new(
        "0-new",
        vec![vec![graph_msg(
            "n1",
            None,
            None,
            "2026-03-01T00:00:00Z",
            true,
        )]],
    ));
    let mut again = provider_at(&server, FakeTokens::new(ACCESS));
    let mut seen = Vec::new();
    let mut cursor = Some(old_cursor);
    for _ in 0..5 {
        let page = again.list_page(cursor.as_deref(), 1).expect("progress");
        seen.extend(page.ids);
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(
        seen,
        vec!["b1"],
        "only folders after the cursor are revisited"
    );
    assert_eq!(cursor, None);
}

#[test]
fn malformed_and_expired_cursors_are_rejected_before_network() {
    let server = TestServer::start();
    let bad_link_cursor = encode_cursor(&CursorData {
        folder_id: "f1".to_string(),
        continuation: Some("http://evil.example/steal".to_string()),
    });
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    for bad in [
        "",
        "garbage",
        "mh-outlook-v1:notbase64!:",
        "mh-outlook-v2:ZjE6:",
        "mh-outlook-v1:ZjE6:notbase64!",
        &"x".repeat(40_000),
        bad_link_cursor.as_str(),
    ] {
        assert_eq!(
            provider.list_page(Some(bad), 5).unwrap_err(),
            ProviderError::CursorExpired,
            "cursor {bad:?}"
        );
    }
    assert!(
        server.requests().is_empty(),
        "malformed cursor sends nothing"
    );

    // 410, syncStateNotFound and resyncRequired expire a live cursor.
    for response in [
        Response::new(410),
        Response::json(410, r#"{"error":{"code":"SyncStateNotFound"}}"#),
        Response::json(400, r#"{"error":{"code":"resyncRequired"}}"#),
    ] {
        let server = TestServer::start();
        server.enqueue(discovery_responses(&[folder_json("f1", 0, false)]));
        server.enqueue([response]);
        let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
        assert_eq!(
            provider.list_page(None, 5).unwrap_err(),
            ProviderError::CursorExpired
        );
    }
}

#[test]
fn production_link_validation_requires_https_graph_origin_and_exact_path() {
    let path = "/v1.0/me/mailFolders/f1/messages/delta";
    let good = format!("https://graph.microsoft.com{path}?$select={SELECT_MESSAGES}&$skiptoken=p1");
    assert_eq!(
        validate_link(
            Origin::Production,
            &good,
            path,
            &MESSAGE_SELECT_FIELDS,
            true
        ),
        Ok(())
    );
    let http = format!("http://graph.microsoft.com{path}?$select={SELECT_MESSAGES}&$skiptoken=p1");
    assert!(
        validate_link(
            Origin::Production,
            &http,
            path,
            &MESSAGE_SELECT_FIELDS,
            true
        )
        .is_err(),
        "plain http nextLink is rejected in production"
    );
    for bad in [
        format!("https://evil.example{path}?$select={SELECT_MESSAGES}&$skiptoken=p1"),
        format!("https://graph.microsoft.com:443{path}?$select={SELECT_MESSAGES}&$skiptoken=p1"),
        format!("https://user@graph.microsoft.com{path}?$select={SELECT_MESSAGES}&$skiptoken=p1"),
        format!("https://graph.microsoft.com{path}?$select={SELECT_MESSAGES}&$expand=attachments"),
        format!("https://graph.microsoft.com{path}?$select={SELECT_MESSAGES}"),
    ] {
        assert!(
            validate_link(Origin::Production, &bad, path, &MESSAGE_SELECT_FIELDS, true).is_err(),
            "bad link {bad}"
        );
    }
}

#[test]
fn hostile_next_links_are_malformed_and_never_receive_the_token() {
    let cases: Vec<(&str, String)> = vec![
        ("other host", "PLACEHOLDER_OTHER_HOST".to_string()),
        ("http scheme mismatch", "PLACEHOLDER_SCHEME".to_string()),
        ("other folder", "PLACEHOLDER_FOLDER".to_string()),
        ("other collection", "PLACEHOLDER_COLLECTION".to_string()),
        ("userinfo", "PLACEHOLDER_USERINFO".to_string()),
        ("other port", "PLACEHOLDER_PORT".to_string()),
        (
            "encoded slash path",
            "PLACEHOLDER_ENCODED_SLASH".to_string(),
        ),
        ("dot dot path", "PLACEHOLDER_DOTDOT".to_string()),
        ("double slash path", "PLACEHOLDER_DOUBLE".to_string()),
        ("forbidden select", "PLACEHOLDER_SELECT".to_string()),
    ];
    for (name, template) in cases {
        let server = TestServer::start();
        let evil = TestServer::start();
        let next = match name {
            "other host" => format!(
                "http://localhost:{}/v1.0/me/mailFolders/f1/messages/delta?$select={SELECT_MESSAGES}&$skiptoken=p1",
                server.addr.port()
            ),
            "http scheme mismatch" => format!(
                "https://127.0.0.1:{}/v1.0/me/mailFolders/f1/messages/delta?$select={SELECT_MESSAGES}&$skiptoken=p1",
                server.addr.port()
            ),
            "other folder" => format!(
                "http://{}/v1.0/me/mailFolders/f2/messages/delta?$select={SELECT_MESSAGES}&$skiptoken=p1",
                server.addr
            ),
            "other collection" => format!(
                "http://{}/v1.0/me/mailFolders/f1/messages?$select={SELECT_MESSAGES}&$skiptoken=p1",
                server.addr
            ),
            "userinfo" => format!(
                "http://user@127.0.0.1:{}/v1.0/me/mailFolders/f1/messages/delta?$select={SELECT_MESSAGES}&$skiptoken=p1",
                server.addr.port()
            ),
            "other port" => format!(
                "http://{}/v1.0/me/mailFolders/f1/messages/delta?$select={SELECT_MESSAGES}&$skiptoken=p1",
                evil.addr
            ),
            "encoded slash path" => format!(
                "http://{}/v1.0/me/mailFolders%2Ff1/messages/delta?$select={SELECT_MESSAGES}&$skiptoken=p1",
                server.addr
            ),
            "dot dot path" => format!(
                "http://{}/v1.0/me/mailFolders/f1/../f2/messages/delta?$select={SELECT_MESSAGES}&$skiptoken=p1",
                server.addr
            ),
            "double slash path" => format!(
                "http://{}/v1.0//me/mailFolders/f1/messages/delta?$select={SELECT_MESSAGES}&$skiptoken=p1",
                server.addr
            ),
            "forbidden select" => format!(
                "http://{}/v1.0/me/mailFolders/f1/messages/delta?$select=id,subject&$skiptoken=p1",
                server.addr
            ),
            _ => template,
        };
        server.enqueue(discovery_responses(&[folder_json("f1", 0, false)]));
        server.enqueue([delta_response(
            &[delta_entry("m1", None, None, None, Some(true))],
            Some(&next),
            None,
        )]);
        let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
        assert_eq!(
            provider.list_page(None, 5).unwrap_err(),
            ProviderError::Malformed,
            "hostile nextLink case {name}"
        );
        assert!(
            evil.requests().is_empty(),
            "case {name} never contacts another origin"
        );
        let requests = server.requests();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.path.ends_with("/messages/delta"))
                .count(),
            1,
            "case {name}: hostile link was not followed"
        );
        assert!(
            !format!("{:?}", ProviderError::Malformed).contains(&next),
            "link never in error debug"
        );
    }
}

#[test]
fn bounds_on_body_link_id_folder_count_and_depth_hold() {
    // Oversized response body.
    let server = TestServer::start();
    let mut huge = r#"{"value":[{"id":"m1"}],"pad":""#.to_string();
    huge.push_str(&"x".repeat(1024 * 1024 + 10));
    huge.push_str(r#""}"#);
    server.enqueue(discovery_responses(&[folder_json("f1", 0, false)]));
    server.enqueue([Response::json(200, huge)]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Malformed
    );

    // Oversized nextLink.
    let server = TestServer::start();
    let long_link = format!(
        "http://{}/v1.0/me/mailFolders/f1/messages/delta?$select={SELECT_MESSAGES}&$skiptoken={}",
        server.addr,
        "x".repeat(9000)
    );
    server.enqueue(discovery_responses(&[folder_json("f1", 0, false)]));
    server.enqueue([delta_response(&[], Some(&long_link), None)]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Malformed
    );

    // Oversized id in a folder and in a message.
    let long_id = "a".repeat(3000);
    let server = TestServer::start();
    server.enqueue(discovery_responses(&[folder_json(&long_id, 0, false)]));
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Malformed
    );
    let server = TestServer::start();
    server.enqueue(discovery_responses(&[folder_json("f1", 0, false)]));
    server.enqueue([delta_response(
        &[delta_entry(&long_id, None, None, None, Some(true))],
        None,
        None,
    )]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Malformed
    );

    // Folder count bound: a single response with too many folder entries.
    let server = TestServer::start();
    let many: Vec<Value> = (0..10_001)
        .map(|i| folder_json(&format!("f{i}"), 0, false))
        .collect();
    server.enqueue(discovery_responses(&many));
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Malformed
    );

    // Folder tree depth bound.
    let graph = Arc::new(Mutex::new(FakeGraph::default()));
    {
        let mut g = graph.lock().unwrap();
        for depth in 0..40 {
            let id = format!("d{depth:02}");
            let child = format!("d{:02}", depth + 1);
            let mut folder = GraphFolder::new(&id, vec![vec![]]);
            if depth < 39 {
                folder = folder.children(&[child.as_str()]);
            }
            if depth == 0 {
                g.add_top(folder);
            } else {
                g.add_child(&format!("d{:02}", depth - 1), folder);
            }
        }
    }
    let server = graph_server(graph);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn status_401_refreshes_once_retries_then_revokes_after_second_401() {
    let server = TestServer::start();
    let tokens = FakeTokens::new(ACCESS).refresh_to("graph-refreshed-SENTINEL");
    server.enqueue([Response::new(401)]);
    server.enqueue(discovery_responses(&[folder_json("f1", 0, false)]));
    server.enqueue([delta_response(&[], None, None)]);
    let mut provider = provider_at(&server, tokens.clone());
    let page = provider.list_page(None, 5).expect("retry after refresh");
    assert_eq!(page.ids, Vec::<String>::new());
    let requests = server.requests();
    assert_eq!(tokens.access_calls(), requests.len() - 1);
    assert_eq!(tokens.refresh_calls(), 1);
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer graph-access-SENTINEL")
    );
    assert_eq!(
        requests[1].header("authorization"),
        Some("Bearer graph-refreshed-SENTINEL")
    );

    let server = TestServer::start();
    let tokens = FakeTokens::new(ACCESS).refresh_to("graph-refreshed-SENTINEL");
    server.enqueue([Response::new(401), Response::new(401)]);
    let mut provider = provider_at(&server, tokens.clone());
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Revoked
    );
    assert_eq!(tokens.access_calls(), 1);
    assert_eq!(tokens.refresh_calls(), 1);
    assert_eq!(server.requests().len(), 2, "one forced refresh, one retry");
}

#[test]
fn status_403_throttling_vs_revoked_and_404_message_not_found() {
    let throttling = [
        "ApplicationThrottled",
        "MailboxConcurrency",
        "TooManyRequests",
        "mailboxconcurrency",
    ];
    for code in throttling {
        let server = TestServer::start();
        server.enqueue([Response::json(
            403,
            format!(r#"{{"error":{{"code":"{code}","message":"SERVER-TEXT-LEAK"}}}}"#),
        )
        .header("Retry-After", "120")]);
        let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
        assert_eq!(
            provider.list_page(None, 5).unwrap_err(),
            ProviderError::Quota {
                retry_after: Some(120_000)
            },
            "code {code}"
        );
    }
    let server = TestServer::start();
    server.enqueue([Response::json(
        403,
        r#"{"error":{"code":"ErrorAccessDenied","message":"SERVER-TEXT-LEAK"}}"#,
    )]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Revoked
    );
    let server = TestServer::start();
    server.enqueue([Response::new(403)]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Revoked
    );

    let server = TestServer::start();
    server.enqueue([Response::json(
        404,
        r#"{"error":{"code":"ErrorItemNotFound","message":"SERVER-TEXT-LEAK"}}"#,
    )]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.get_metadata("m-missing").unwrap_err(),
        ProviderError::NotFound
    );
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn quota_statuses_retry_after_seconds_dates_and_bounds_and_other_errors() {
    for status in [429, 503, 504] {
        let server = TestServer::start();
        server.enqueue([Response::new(status).header("Retry-After", "42")]);
        let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
        assert_eq!(
            provider.list_page(None, 5).unwrap_err(),
            ProviderError::Quota {
                retry_after: Some(42_000)
            },
            "status {status}"
        );
    }
    let server = TestServer::start();
    server.enqueue([Response::new(429).header("Retry-After", "99999999")]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Quota {
            retry_after: Some(3_600_000)
        }
    );
    let server = TestServer::start();
    let future = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(90));
    server.enqueue([Response::new(503).header("Retry-After", &future)]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    let ProviderError::Quota { retry_after } = provider.list_page(None, 5).unwrap_err() else {
        panic!("expected quota");
    };
    let retry_after = retry_after.expect("date hint");
    assert!((80_000..=91_000).contains(&retry_after), "{retry_after}");
    for response in [
        Response::new(429),
        Response::new(429).header("Retry-After", "not a date"),
        Response::new(503),
        Response::new(504),
    ] {
        let server = TestServer::start();
        server.enqueue([response]);
        let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
        assert_eq!(
            provider.list_page(None, 5).unwrap_err(),
            ProviderError::Quota { retry_after: None }
        );
    }

    for status in [408, 500, 501, 502] {
        let server = TestServer::start();
        server.enqueue([Response::new(status)]);
        let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
        assert_eq!(
            provider.list_page(None, 5).unwrap_err(),
            ProviderError::Interrupted,
            "status {status}"
        );
    }
    for status in [400, 405, 409, 418] {
        let server = TestServer::start();
        server.enqueue([Response::new(status)]);
        let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
        assert_eq!(
            provider.list_page(None, 5).unwrap_err(),
            ProviderError::Malformed,
            "status {status}"
        );
    }
    let server = TestServer::start();
    server.enqueue([Response::new(302).header("Location", "http://127.0.0.1:9/stolen")]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Malformed,
        "redirects are not followed"
    );
    assert_eq!(server.requests().len(), 1);

    let dead_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let dead = dead_listener.local_addr().expect("addr");
    drop(dead_listener);
    let mut offline = OutlookProvider::with_test_origin(FakeTokens::new(ACCESS), dead);
    assert_eq!(
        offline.list_page(None, 5).unwrap_err(),
        ProviderError::Interrupted
    );
}

#[test]
fn pacing_is_bounded_and_one_request_at_a_time() {
    let graph = Arc::new(Mutex::new(FakeGraph::default()));
    {
        let mut g = graph.lock().unwrap();
        g.add_top(GraphFolder::new(
            "f1",
            vec![vec![graph_msg(
                "m1",
                None,
                None,
                "2026-03-01T00:00:00Z",
                true,
            )]],
        ));
    }
    let server = graph_server(graph);
    let clock = FakeClock::new();
    let shared = clock.shared();
    let mut provider = provider_at_clock(&server, FakeTokens::new(ACCESS), clock);
    provider.list_page(None, 5).expect("list");
    let sleeps = shared.sleeps.lock().unwrap().clone();
    assert!(!sleeps.is_empty(), "requests are paced");
    assert!(
        sleeps.iter().all(|ms| (1..=200).contains(ms)),
        "bounded sleeps {sleeps:?}"
    );
    let total: u64 = sleeps.iter().sum();
    let requests = server.requests().len() as u64;
    assert!(total >= requests.saturating_sub(1), "one request at a time");
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("mailherd-outlook-test-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("temp dir");
        TempDir { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn full_engine_run_over_several_folders_uses_cache_dedups_and_completes() {
    let graph = Arc::new(Mutex::new(FakeGraph::default()));
    {
        let mut g = graph.lock().unwrap();
        g.add_top(
            GraphFolder::new(
                "01-inbox",
                vec![
                    vec![
                        graph_msg(
                            "m01",
                            Some("t01"),
                            Some("Store@Example.org"),
                            "2026-01-01T10:00:00Z",
                            false,
                        ),
                        graph_msg(
                            "m02",
                            Some("t02"),
                            Some("store@example.org"),
                            "2026-01-02T10:00:00Z",
                            true,
                        ),
                    ],
                    vec![
                        graph_msg(
                            "m03",
                            Some("t03"),
                            Some("build@example.org"),
                            "2026-01-03T10:00:00Z",
                            false,
                        ),
                        graph_msg(
                            "m04",
                            Some("t04"),
                            Some("build@example.org"),
                            "2026-01-04T10:00:00Z",
                            true,
                        ),
                    ],
                ],
            )
            .children(&["01-child"]),
        );
        g.add_child(
            "01-inbox",
            GraphFolder::new(
                "01-child",
                vec![vec![graph_msg(
                    "m05",
                    Some("t05"),
                    Some("news@example.org"),
                    "2026-01-05T10:00:00Z",
                    false,
                )]],
            ),
        );
        g.add_top(GraphFolder::new(
            "02-drafts",
            vec![vec![
                graph_msg(
                    "m06",
                    Some("t06"),
                    Some("news@example.org"),
                    "2026-01-06T10:00:00Z",
                    true,
                ),
                graph_msg(
                    "m07",
                    Some("t07"),
                    Some("news@example.org"),
                    "2026-01-07T10:00:00Z",
                    false,
                ),
            ]],
        ));
        g.add_top(GraphFolder::new(
            "03-sent",
            vec![vec![
                graph_msg(
                    "m08",
                    Some("t08"),
                    Some("news@example.org"),
                    "2026-02-01T10:00:00Z",
                    true,
                ),
                graph_msg(
                    "m09",
                    Some("t09"),
                    Some("news@example.org"),
                    "2026-02-02T10:00:00Z",
                    true,
                ),
                graph_msg(
                    "m07",
                    Some("t07"),
                    Some("news@example.org"),
                    "2026-01-07T10:00:00Z",
                    false,
                ),
            ]],
        ));
        g.add_top(GraphFolder::new(
            "04-archive",
            vec![vec![
                graph_msg(
                    "m10",
                    Some("t10"),
                    Some("news@example.org"),
                    "2026-02-03T10:00:00Z",
                    false,
                ),
                graph_msg(
                    "m11",
                    Some("t11"),
                    Some("news@example.org"),
                    "2026-02-04T10:00:00Z",
                    true,
                ),
                graph_msg(
                    "m12",
                    Some("t12"),
                    Some("news@example.org"),
                    "2026-02-05T10:00:00Z",
                    false,
                ),
            ]],
        ));
        g.add_top(
            GraphFolder::new(
                "junk-id",
                vec![vec![graph_msg(
                    "junk",
                    None,
                    None,
                    "2026-01-01T00:00:00Z",
                    true,
                )]],
            )
            .children(&["junk-child"]),
        );
        g.add_child(
            "junk-id",
            GraphFolder::new(
                "junk-child",
                vec![vec![graph_msg(
                    "junk-child-msg",
                    None,
                    None,
                    "2026-01-01T00:00:00Z",
                    true,
                )]],
            ),
        );
        g.map_well_known("junkemail", "junk-id");
    }
    let server = graph_server(graph.clone());
    let temp = TempDir::new();
    let db = temp.path.join("inventory.db");
    let config = EngineConfig {
        page_size: 4,
        ..EngineConfig::default()
    };
    let engine = Engine::open_with_config(&db, config).expect("engine");
    engine
        .add_account("A", "Cuenta A", "outlook", None)
        .expect("add");
    engine.authorize("A", None).expect("authorize");
    engine
        .start_inventory("A", "req-A", 1_772_323_200_000)
        .expect("start");
    let mut provider = provider_at_clock(&server, FakeTokens::new(ACCESS), FakeClock::new());
    let mut report = engine.step("A", &mut provider, 1_000_000).expect("step");
    let mut steps = 1;
    while !report.complete {
        report = engine.step("A", &mut provider, 1_000_000).expect("step");
        steps += 1;
        assert!(steps < 40, "run must finish without looping");
    }
    assert_eq!(report.status, "complete");
    assert_eq!(report.processed, 12, "duplicate moved id counted once");
    assert_eq!(report.threads, 12);
    assert_eq!(report.unread, 6);
    assert_eq!(report.read, 6);
    assert_eq!(report.unknown_read, 0);
    assert_eq!(
        report.estimated_bytes, 0,
        "size is unknown, never zero per message"
    );
    assert_eq!(report.missing, 12);
    assert_eq!(report.senders.get("store@example.org"), Some(&2));
    assert_eq!(report.senders.get("build@example.org"), Some(&2));
    assert_eq!(report.senders.get("news@example.org"), Some(&8));
    assert_eq!(report.periods.get("2026-01"), Some(&7));
    assert_eq!(report.periods.get("2026-02"), Some(&5));
    let requests = server.requests();
    assert!(!requests.is_empty());
    for request in &requests {
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.header("authorization"),
            Some("Bearer graph-access-SENTINEL")
        );
        if request.path.contains("/messages") {
            let prefer = request.header("prefer").unwrap_or_default();
            assert!(prefer.contains("IdType=\"ImmutableId\""), "prefer {prefer}");
            assert!(prefer.contains("odata.maxpagesize=4"), "prefer {prefer}");
            assert!(request.asks_only_message_fields(), "{}", request.query);
        }
        assert!(!request.path.contains("junk-child"));
        assert!(!request.path.starts_with("/v1.0/me/mailFolders/junk-id/"));
    }
    // Metadata cache means no per-message GETs.
    assert!(
        !requests
            .iter()
            .any(|r| r.path.starts_with("/v1.0/me/messages/"))
    );
}

#[test]
fn synthetic_provider_still_satisfies_mail_provider() {
    let mut provider = SyntheticProvider::csv("B");
    let page = provider.list_page(None, 6).expect("list");
    assert_eq!(page.ids, vec!["m01", "m02"]);
    let _: Metadata = provider.get_metadata("m01").expect("metadata");
}

#[test]
fn documented_link_shapes_are_accepted_for_the_same_folder_only() {
    // Shapes taken from the Microsoft Graph delta query and paging documentation.
    let id = "AQMk-ADNk_AAAgEMAAAA=";
    let path = delta_path(id);
    let delta = |link: &str| {
        validate_link(
            Origin::Production,
            link,
            &path,
            &MESSAGE_SELECT_FIELDS,
            true,
        )
    };
    for good in [
        format!("https://graph.microsoft.com/v1.0/me/mailfolders('{id}')/messages/delta?$skiptoken=Gw"),
        format!("https://graph.microsoft.com/v1.0/me/mailFolders('{id}')/messages/delta?%24skiptoken=Gw"),
        format!("https://graph.microsoft.com/v1.0/me/mailFolders/{id}/messages/delta?$skipToken=Gw"),
        "https://graph.microsoft.com/v1.0/me/mailFolders('AQMk-ADNk_AAAgEMAAAA%3D')/messages/delta?$deltatoken=Gw".to_string(),
    ] {
        assert_eq!(delta(&good), Ok(()), "documented link {good}");
    }
    for bad in [
        // Folder ids are case sensitive.
        format!(
            "https://graph.microsoft.com/v1.0/me/mailfolders('{}')/messages/delta?$skiptoken=Gw",
            id.to_lowercase()
        ),
        format!(
            "https://graph.microsoft.com/v1.0/me/mailfolders('{id}'/messages/delta?$skiptoken=Gw"
        ),
        format!(
            "https://graph.microsoft.com/v1.0/me/mailfolders('{id}')('x')/messages/delta?$skiptoken=Gw"
        ),
        format!(
            "https://graph.microsoft.com/v1.0/me/mailfolders('{id}%2Fx')/messages/delta?$skiptoken=Gw"
        ),
        format!(
            "https://graph.microsoft.com/v1.0/me/mailfolders('{id}%zz')/messages/delta?$skiptoken=Gw"
        ),
        format!(
            "https://graph.microsoft.com/v1.0/users('other')/mailfolders('{id}')/messages/delta?$skiptoken=Gw"
        ),
        format!("https://graph.microsoft.com/v1.0/me/mailfolders('{id}')/messages?$skiptoken=Gw"),
        format!(
            "https://graph.microsoft.com/v1.0/me/mailfolders('{id}')/messages/delta?$skiptoken=Gw&$SkipToken=Gx"
        ),
        format!(
            "https://graph.microsoft.com/v1.0/me/mailfolders('{id}')/messages/delta?$skiptoken=Gw&$SELECT=body"
        ),
        // A page link that carries no position would start the folder again.
        format!("https://graph.microsoft.com/v1.0/me/mailfolders('{id}')/messages/delta"),
    ] {
        assert!(delta(&bad).is_err(), "link {bad}");
    }
    let folders = |link: &str| {
        validate_link(
            Origin::Production,
            link,
            folders_root_path(),
            &FOLDER_SELECT_FIELDS,
            false,
        )
    };
    assert_eq!(
        folders(
            "https://graph.microsoft.com/v1.0/me/mailFolders?%24select=id%2cchildFolderCount%2cisHidden&%24skip=10"
        ),
        Ok(())
    );
    assert_eq!(
        folders("https://graph.microsoft.com/v1.0/me/mailFolders?$skip=10"),
        Ok(())
    );
}

#[test]
fn a_delta_page_without_any_link_is_not_a_finished_folder() {
    let server = TestServer::start();
    server.enqueue(discovery_responses(&[folder_json("f1", 0, false)]));
    server.enqueue([Response::json(200, json!({"value": []}).to_string())]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    assert_eq!(
        provider.list_page(None, 5).unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn an_empty_folder_leaves_a_cursor_so_a_failure_does_not_repeat_it() {
    let server = TestServer::start();
    server.enqueue(discovery_responses(&[
        folder_json("f1", 0, false),
        folder_json("f2", 0, false),
    ]));
    server.enqueue([
        delta_response(&[], None, None),
        Response::new(503),
        delta_response(
            &[delta_entry("m1", None, None, None, Some(true))],
            None,
            None,
        ),
    ]);
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    let first = provider.list_page(None, 5).expect("empty folder");
    assert!(first.ids.is_empty());
    let cursor = first.next.expect("position after the empty folder");
    assert!(provider.list_page(Some(&cursor), 5).is_err());
    let last = provider.list_page(Some(&cursor), 5).expect("retry");
    assert_eq!(last.ids, ["m1"]);
    assert_eq!(last.next, None);
    let visits = |id: &str| {
        let path = format!("/v1.0/me/mailFolders/{id}/messages/delta");
        server.requests().iter().filter(|r| r.path == path).count()
    };
    assert_eq!((visits("f1"), visits("f2")), (1, 2));
}

#[test]
fn folders_on_later_pages_are_read_too() {
    let server = TestServer::start();
    let origin = format!("http://{}/v1.0/me/mailFolders", server.addr);
    let page = |folders: &[Value], next: Option<String>| {
        let mut body = json!({"value": folders});
        if let Some(next) = next {
            body["@odata.nextLink"] = json!(next);
        }
        Response::json(200, body.to_string())
    };
    server.enqueue(WELL_KNOWN.iter().map(|_| Response::new(404)));
    server.enqueue([
        page(
            &[folder_json("a", 0, false)],
            Some(format!("{origin}?$skip=1")),
        ),
        page(&[folder_json("b", 2, false)], None),
        page(
            &[folder_json("c", 0, false)],
            Some(format!("{origin}('b')/childFolders?$skip=1")),
        ),
        page(&[folder_json("d", 0, false)], None),
    ]);
    server.enqueue(["a", "b", "c", "d"].map(|folder| {
        let id = format!("m-{folder}");
        delta_response(
            &[delta_entry(&id, None, None, None, Some(true))],
            None,
            None,
        )
    }));
    let mut provider = provider_at(&server, FakeTokens::new(ACCESS));
    let mut ids = Vec::new();
    let mut cursor = None;
    loop {
        let page = provider.list_page(cursor.as_deref(), 5).expect("page");
        ids.extend(page.ids);
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(ids, ["m-a", "m-b", "m-c", "m-d"]);
}
