//! Google desktop OAuth for Gmail metadata (T3, S1-S3, S11).

use crate::{Clock, SystemClock, TokenSource, build_agent, transport_is_malformed};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use mailherd_engine::ProviderError;
use serde_json::{Map, Value};
use std::fmt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};
use zeroize::Zeroize;

pub const AUTH_URI: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// Older address that the downloaded client files still state. Never opened.
const FILE_AUTH_URI: &str = "https://accounts.google.com/o/oauth2/auth";
pub const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
pub const REVOKE_URI: &str = "https://oauth2.googleapis.com/revoke";
pub const SCOPE: &str = "https://www.googleapis.com/auth/gmail.metadata";

const MAX_CLIENT_FILE_BYTES: usize = 64 * 1024;
const MAX_OAUTH_RESPONSE_BYTES: u64 = 64 * 1024;
const MAX_CALLBACK_REQUEST_BYTES: usize = 8 * 1024;
const PER_CONNECTION_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_CALLBACK_HANDLERS: usize = 8;
const RENEW_MARGIN_MS: u64 = 60_000;
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(5);
const REPLY_HTML: &str = "<!doctype html><html lang=\"es\"><head><meta charset=\"utf-8\"><title>MailHerd</title></head><body><p>Ya puedes volver a MailHerd.</p></body></html>";
const BAD_REQUEST_BODY: &str = "Solicitud no válida.";

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    pub fn expose(&self) -> &str {
        self.expose_secret()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<redacted>")
    }
}

impl Zeroize for Secret {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl AsRef<str> for Secret {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl PartialEq<str> for Secret {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Secret {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OAuthError {
    #[error("web client is not supported")]
    WebClient,
    #[error("invalid client file")]
    InvalidFile,
    #[error("authorization denied")]
    Denied,
    #[error("authorization timed out")]
    TimedOut,
    #[error("authorization cancelled")]
    Cancelled,
    #[error("scope mismatch")]
    ScopeMismatch { revoked: bool },
    #[error("access revoked")]
    Revoked,
    #[error("oauth client rejected")]
    InvalidClient,
    #[error("oauth interrupted")]
    Interrupted,
    #[error("invalid oauth response")]
    Malformed,
    #[error("loopback listener failed")]
    Listener,
    #[error("random generation failed")]
    Random,
}

#[derive(Clone, Copy)]
pub(crate) enum Origin {
    Production,
    #[cfg(test)]
    Test(std::net::SocketAddr),
}

impl Origin {
    fn https_only(self) -> bool {
        match self {
            Origin::Production => true,
            #[cfg(test)]
            Origin::Test(_) => false,
        }
    }

    fn endpoint(self, endpoint: OAuthEndpoint) -> String {
        match self {
            Origin::Production => endpoint.production_uri().to_string(),
            #[cfg(test)]
            Origin::Test(addr) => format!("http://{addr}{}", endpoint.path()),
        }
    }
}

#[derive(Clone, Copy)]
enum OAuthEndpoint {
    Token,
    Revoke,
}

impl OAuthEndpoint {
    fn production_uri(self) -> &'static str {
        match self {
            OAuthEndpoint::Token => TOKEN_URI,
            OAuthEndpoint::Revoke => REVOKE_URI,
        }
    }

    #[cfg(test)]
    fn path(self) -> &'static str {
        match self {
            OAuthEndpoint::Token => "/token",
            OAuthEndpoint::Revoke => "/revoke",
        }
    }
}

#[derive(Clone)]
pub struct ClientConfig {
    pub(crate) client_id: String,
    pub(crate) client_secret: Secret,
    pub(crate) agent: ureq::Agent,
    pub(crate) origin: Origin,
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConfig")
            .field("client_secret", &self.client_secret)
            .finish_non_exhaustive()
    }
}

impl ClientConfig {
    pub fn from_json(bytes: &[u8]) -> Result<ClientConfig, OAuthError> {
        if bytes.len() > MAX_CLIENT_FILE_BYTES {
            return Err(OAuthError::InvalidFile);
        }
        let value: Value = serde_json::from_slice(bytes).map_err(|_| OAuthError::InvalidFile)?;
        let object = value.as_object().ok_or(OAuthError::InvalidFile)?;
        let installed = match object.get("installed") {
            Some(value) => value.as_object().ok_or(OAuthError::InvalidFile)?,
            None if object.contains_key("web") => return Err(OAuthError::WebClient),
            None => return Err(OAuthError::InvalidFile),
        };
        let client_id = installed
            .get("client_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or(OAuthError::InvalidFile)?;
        let client_secret = installed
            .get("client_secret")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or(OAuthError::InvalidFile)?;
        for (key, expected) in [
            ("auth_uri", &[AUTH_URI, FILE_AUTH_URI][..]),
            ("token_uri", &[TOKEN_URI][..]),
        ] {
            if let Some(value) = installed.get(key) {
                let uri = value.as_str().ok_or(OAuthError::InvalidFile)?;
                if !expected.contains(&uri) {
                    return Err(OAuthError::InvalidFile);
                }
            }
        }
        Ok(ClientConfig {
            client_id: client_id.to_string(),
            client_secret: Secret::new(client_secret.to_string()),
            agent: build_agent(Origin::Production.https_only()),
            origin: Origin::Production,
        })
    }

    #[cfg(test)]
    pub(crate) fn with_test_origin(self, addr: std::net::SocketAddr) -> ClientConfig {
        assert_eq!(
            addr.ip(),
            std::net::IpAddr::V4(Ipv4Addr::LOCALHOST),
            "test origin must be 127.0.0.1"
        );
        let mut client = self;
        client.origin = Origin::Test(addr);
        client.agent = build_agent(false);
        client
    }

    /// Builds a production client from stored credential fields.
    pub fn from_parts(
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
    ) -> ClientConfig {
        ClientConfig {
            client_id: client_id.into(),
            client_secret: Secret::new(client_secret),
            agent: build_agent(true),
            origin: Origin::Production,
        }
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn client_secret(&self) -> &Secret {
        &self.client_secret
    }

    pub fn revoke(&self, refresh_token: impl AsRef<str>) -> Result<(), OAuthError> {
        let response =
            self.post_form(OAuthEndpoint::Revoke, &[("token", refresh_token.as_ref())])?;
        match response.status {
            200 => Ok(()),
            408 | 429 | 500..=599 => Err(OAuthError::Interrupted),
            _ => match parse_error_code(&response.body).as_deref() {
                Some("invalid_token" | "invalid_grant") => Ok(()),
                Some("invalid_client") => Err(OAuthError::InvalidClient),
                _ => Err(OAuthError::Malformed),
            },
        }
    }

    fn revoke_best_effort(&self, token: &Secret) -> bool {
        self.revoke(token).is_ok()
    }

    fn post_form(
        &self,
        endpoint: OAuthEndpoint,
        form: &[(&str, &str)],
    ) -> Result<OAuthResponse, OAuthError> {
        let url = self.origin.endpoint(endpoint);
        let response = self.agent.post(&url).send_form(form.iter().copied());
        let mut response = match response {
            Ok(response) => response,
            Err(error) => return Err(map_transport_error(error)),
        };
        let status = response.status().as_u16();
        let body = match response
            .body_mut()
            .with_config()
            .limit(MAX_OAUTH_RESPONSE_BYTES)
            .read_to_vec()
        {
            Ok(body) => body,
            Err(error) => return Err(map_transport_error(error)),
        };
        Ok(OAuthResponse { status, body })
    }

    fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<OAuthTokens, OAuthError> {
        let response = self.post_form(
            OAuthEndpoint::Token,
            &[
                ("code", code),
                ("client_id", &self.client_id),
                ("client_secret", self.client_secret.expose_secret()),
                ("redirect_uri", redirect_uri),
                ("grant_type", "authorization_code"),
                ("code_verifier", verifier),
            ],
        )?;
        let body = classify_token_response(response)?;
        let value: Value = serde_json::from_slice(&body).map_err(|_| OAuthError::Malformed)?;
        let object = value.as_object().ok_or(OAuthError::Malformed)?;
        let access_raw = required_string(object, "access_token").ok_or(OAuthError::Malformed)?;
        let token_type = required_string(object, "token_type").ok_or(OAuthError::Malformed)?;
        if !token_type.eq_ignore_ascii_case("Bearer") {
            return Err(OAuthError::Malformed);
        }
        let access = Secret::new(access_raw.to_string());
        let refresh_candidate = match object.get("refresh_token") {
            Some(Value::String(value)) if !value.is_empty() => Some(Secret::new(value.clone())),
            _ => None,
        };
        if object.get("scope").and_then(Value::as_str) != Some(SCOPE) {
            // The caller gives it up: only it knows who shares this grant.
            let token = refresh_candidate.unwrap_or(access);
            let mut tokens =
                OAuthTokens::with_clock(self.clone(), token, Box::new(SystemClock::new()));
            tokens.unexpected_scope = true;
            return Ok(tokens);
        }
        let refresh = refresh_candidate.ok_or(OAuthError::Malformed)?;
        let expires_in = object
            .get("expires_in")
            .and_then(Value::as_u64)
            .ok_or(OAuthError::Malformed)?;
        let mut tokens =
            OAuthTokens::with_clock(self.clone(), refresh, Box::new(SystemClock::new()));
        let now = tokens.clock.now_ms();
        tokens.expires_at_ms = now.saturating_add(expires_in.saturating_mul(1000));
        tokens.access_token = Some(access);
        Ok(tokens)
    }
}

struct OAuthResponse {
    status: u16,
    body: Vec<u8>,
}

pub struct Authorization {
    listener: Option<TcpListener>,
    client: ClientConfig,
    state: Secret,
    verifier: Secret,
    port: u16,
}

impl fmt::Debug for Authorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Authorization").finish_non_exhaustive()
    }
}

impl Authorization {
    pub fn start(client: ClientConfig) -> Result<(Authorization, String), OAuthError> {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| OAuthError::Listener)?;
        let port = listener
            .local_addr()
            .map_err(|_| OAuthError::Listener)?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|_| OAuthError::Listener)?;
        let state = random_secret()?;
        let verifier = random_secret()?;
        let challenge = pkce_challenge(verifier.expose_secret());
        let redirect_uri = format!("http://127.0.0.1:{port}");
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", client.client_id())
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", SCOPE)
            .append_pair("state", state.expose_secret())
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent")
            .finish();
        let url = format!("{AUTH_URI}?{query}");
        Ok((
            Authorization {
                listener: Some(listener),
                client,
                state,
                verifier,
                port,
            },
            url,
        ))
    }

    pub fn wait<F>(self, timeout: Duration, cancel: F) -> Result<OAuthTokens, OAuthError>
    where
        F: FnMut() -> bool,
    {
        let Authorization {
            listener,
            client,
            state,
            verifier,
            port,
        } = self;
        let listener = listener.ok_or(OAuthError::Listener)?;
        let expected_host = format!("127.0.0.1:{port}");
        let redirect_uri = format!("http://127.0.0.1:{port}");
        let deadline = Instant::now().checked_add(timeout);
        let (tx, rx) = mpsc::channel::<CallbackEvent>();
        let active = Arc::new(AtomicUsize::new(0));
        let mut cancel = cancel;
        let outcome = loop {
            if cancel() {
                break WaitOutcome::Cancelled;
            }
            match rx.try_recv() {
                Ok(CallbackEvent::Code(code)) => break WaitOutcome::Code(code),
                Ok(CallbackEvent::Denied) => break WaitOutcome::Denied,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => {}
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                break WaitOutcome::TimedOut;
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if active.load(Ordering::SeqCst) >= MAX_CALLBACK_HANDLERS {
                        reject_callback(&mut stream);
                        continue;
                    }
                    let tx = tx.clone();
                    let state = state.clone();
                    let expected_host = expected_host.clone();
                    let builder =
                        thread::Builder::new().name("mailherd-oauth-callback".to_string());
                    let _ = spawn_callback_tracked(
                        &active,
                        move |work| builder.spawn(work).map(|_| ()),
                        move || {
                            handle_callback_connection(stream, &expected_host, &state, tx);
                        },
                    );
                }
                // Nothing yet, or a client that vanished: only the deadline ends it.
                Err(_) => thread::sleep(WAIT_POLL_INTERVAL),
            }
        };
        // The listener is closed before any code exchange and on every exit.
        drop(listener);
        let expired = || deadline.is_some_and(|deadline| Instant::now() >= deadline);
        match outcome {
            WaitOutcome::Code(code) => {
                if cancel() {
                    return Err(OAuthError::Cancelled);
                }
                if expired() {
                    return Err(OAuthError::TimedOut);
                }
                match client.exchange_code(
                    code.expose_secret(),
                    verifier.expose_secret(),
                    &redirect_uri,
                ) {
                    // Even when cancelled or late: only the caller knows whether
                    // a working account shares this grant and must keep it.
                    Ok(tokens) => Ok(tokens),
                    Err(error) => {
                        if cancel() {
                            Err(OAuthError::Cancelled)
                        } else if expired() {
                            Err(OAuthError::TimedOut)
                        } else {
                            Err(error)
                        }
                    }
                }
            }
            WaitOutcome::Denied => Err(OAuthError::Denied),
            WaitOutcome::TimedOut => Err(OAuthError::TimedOut),
            WaitOutcome::Cancelled => Err(OAuthError::Cancelled),
        }
    }
}

enum WaitOutcome {
    Code(Secret),
    Denied,
    TimedOut,
    Cancelled,
}

struct ActiveHandler(Arc<AtomicUsize>);

impl Drop for ActiveHandler {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) fn spawn_callback_tracked<F, S>(
    active: &Arc<AtomicUsize>,
    spawn: S,
    work: F,
) -> std::io::Result<()>
where
    F: FnOnce() + Send + 'static,
    S: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>,
{
    active.fetch_add(1, Ordering::SeqCst);
    let counter = Arc::clone(active);
    let boxed: Box<dyn FnOnce() + Send + 'static> = Box::new(move || {
        let _guard = ActiveHandler(counter);
        work();
    });
    let result = spawn(boxed);
    if result.is_err() {
        active.fetch_sub(1, Ordering::SeqCst);
    }
    result
}

fn reject_callback(stream: &mut TcpStream) {
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    // Drain a pending request briefly so closing does not reset the 503 reply.
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let mut buf = [0u8; 1024];
    let _ = stream.read(&mut buf);
    let _ = stream.set_write_timeout(Some(PER_CONNECTION_TIMEOUT));
    write_reply(
        stream,
        503,
        "Service Unavailable",
        "text/plain; charset=utf-8",
        "Demasiadas conexiones.",
    );
}

pub(crate) enum CallbackEvent {
    Code(Secret),
    Denied,
}

struct CallbackRequest {
    method: String,
    path: String,
    query: String,
    host: String,
}

enum CallbackQuery {
    Code(Secret),
    Denied,
    Invalid,
}

pub(crate) fn handle_callback_connection(
    mut stream: TcpStream,
    expected_host: &str,
    state: &Secret,
    tx: mpsc::Sender<CallbackEvent>,
) {
    // Windows accepts sockets in the listener's non-blocking mode.
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(PER_CONNECTION_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PER_CONNECTION_TIMEOUT));
    let Some(raw) = read_callback_request(&mut stream) else {
        write_bad_request(&mut stream);
        return;
    };
    let Some(request) = parse_callback_request(&raw) else {
        write_bad_request(&mut stream);
        return;
    };
    if request.method != "GET" || request.path != "/" || request.host != expected_host {
        write_bad_request(&mut stream);
        return;
    }
    match parse_callback_query(&request.query, state) {
        CallbackQuery::Code(code) => {
            write_html_page(&mut stream, 200, REPLY_HTML);
            let _ = tx.send(CallbackEvent::Code(code));
        }
        CallbackQuery::Denied => {
            write_html_page(&mut stream, 200, REPLY_HTML);
            let _ = tx.send(CallbackEvent::Denied);
        }
        CallbackQuery::Invalid => write_bad_request(&mut stream),
    }
}

fn read_callback_request(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let deadline = Instant::now() + PER_CONNECTION_TIMEOUT;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        stream.set_read_timeout(Some(deadline - now)).ok()?;
        let n = match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if buf.len() + n > MAX_CALLBACK_REQUEST_BYTES {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|window| window == b"\r\n\r\n") {
            return Some(buf);
        }
    }
}

fn parse_callback_request(raw: &[u8]) -> Option<CallbackRequest> {
    let text = std::str::from_utf8(raw).ok()?;
    let mut lines = text.split("\r\n");
    let mut parts = lines.next()?.split(' ');
    let method = parts.next()?;
    let target = parts.next()?;
    let version = parts.next()?;
    if method.is_empty()
        || target.is_empty()
        || !version.starts_with("HTTP/1.")
        || parts.next().is_some()
    {
        return None;
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut host_count = 0usize;
    let mut host = String::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            return None;
        }
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("host") {
            host_count += 1;
            if host_count == 1 {
                host = value.trim().to_string();
            }
        }
    }
    if host_count != 1 {
        return None;
    }
    Some(CallbackRequest {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        host,
    })
}

fn parse_callback_query(query: &str, expected_state: &Secret) -> CallbackQuery {
    let mut state_count = 0usize;
    let mut state_ok = false;
    let mut code_count = 0usize;
    let mut code = None;
    let mut error_count = 0usize;
    let mut error = None;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" => {
                state_count += 1;
                if state_count == 1 {
                    state_ok = constant_time_eq(
                        value.as_bytes(),
                        expected_state.expose_secret().as_bytes(),
                    );
                }
            }
            "code" => {
                code_count += 1;
                if code_count == 1 {
                    code = Some(value.into_owned());
                }
            }
            "error" => {
                error_count += 1;
                if error_count == 1 {
                    error = Some(value.into_owned());
                }
            }
            _ => {}
        }
    }
    if state_count != 1 || !state_ok {
        return CallbackQuery::Invalid;
    }
    if error_count == 1 && error.as_deref() == Some("access_denied") {
        return CallbackQuery::Denied;
    }
    if code_count == 1
        && let Some(code) = code
        && !code.is_empty()
    {
        return CallbackQuery::Code(Secret::new(code));
    }
    CallbackQuery::Invalid
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

fn write_html_page(stream: &mut TcpStream, status: u16, body: &str) {
    write_reply(stream, status, "OK", "text/html; charset=utf-8", body);
}

fn write_bad_request(stream: &mut TcpStream) {
    write_reply(
        stream,
        400,
        "Bad Request",
        "text/plain; charset=utf-8",
        BAD_REQUEST_BODY,
    );
}

fn write_reply(stream: &mut TcpStream, status: u16, reason: &str, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn random_secret() -> Result<Secret, OAuthError> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| OAuthError::Random)?;
    let encoded = URL_SAFE_NO_PAD.encode(bytes);
    bytes.zeroize();
    Ok(Secret::new(encoded))
}

fn pkce_challenge(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

pub struct OAuthTokens {
    client: ClientConfig,
    refresh_token: Secret,
    access_token: Option<Secret>,
    expires_at_ms: u64,
    clock: Box<dyn Clock>,
    unexpected_scope: bool,
}

impl fmt::Debug for OAuthTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthTokens").finish_non_exhaustive()
    }
}

impl OAuthTokens {
    pub fn new(client: ClientConfig, refresh_token: Secret) -> OAuthTokens {
        OAuthTokens::with_clock(client, refresh_token, Box::new(SystemClock::new()))
    }

    pub fn with_clock(
        client: ClientConfig,
        refresh_token: Secret,
        clock: Box<dyn Clock>,
    ) -> OAuthTokens {
        OAuthTokens {
            unexpected_scope: false,
            client,
            refresh_token,
            access_token: None,
            expires_at_ms: 0,
            clock,
        }
    }

    pub fn refresh_token(&self) -> &Secret {
        &self.refresh_token
    }

    /// Google granted something else than asked: revoke it and never use it.
    pub fn has_unexpected_scope(&self) -> bool {
        self.unexpected_scope
    }

    pub fn revoke(&self) -> Result<(), OAuthError> {
        self.client.revoke(&self.refresh_token)
    }

    pub fn access_token_checked(&mut self) -> Result<String, OAuthError> {
        let now = self.clock.now_ms();
        if let Some(token) = &self.access_token
            && self.expires_at_ms.saturating_sub(now) > RENEW_MARGIN_MS
        {
            return Ok(token.expose_secret().to_string());
        }
        self.refresh_checked()
    }

    pub fn refresh_checked(&mut self) -> Result<String, OAuthError> {
        let response = self.client.post_form(
            OAuthEndpoint::Token,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &self.client.client_id),
                ("client_secret", self.client.client_secret.expose_secret()),
                ("refresh_token", self.refresh_token.expose_secret()),
            ],
        )?;
        let body = classify_token_response(response)?;
        let value: Value = serde_json::from_slice(&body).map_err(|_| OAuthError::Malformed)?;
        let object = value.as_object().ok_or(OAuthError::Malformed)?;
        let access_raw = required_string(object, "access_token").ok_or(OAuthError::Malformed)?;
        let token_type = required_string(object, "token_type").ok_or(OAuthError::Malformed)?;
        if !token_type.eq_ignore_ascii_case("Bearer") {
            return Err(OAuthError::Malformed);
        }
        let expires_in = object
            .get("expires_in")
            .and_then(Value::as_u64)
            .ok_or(OAuthError::Malformed)?;
        let rotated = match object.get("refresh_token") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) if !value.is_empty() => Some(Secret::new(value.clone())),
            Some(_) => return Err(OAuthError::Malformed),
        };
        let renewed_scope = match object.get("scope") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.as_str()),
            Some(_) => return Err(OAuthError::Malformed),
        };
        let access = Secret::new(access_raw.to_string());
        if let Some(scope) = renewed_scope
            && scope != SCOPE
        {
            let token = rotated.as_ref().unwrap_or(&access);
            let revoked = self.client.revoke_best_effort(token);
            return Err(OAuthError::ScopeMismatch { revoked });
        }
        let now = self.clock.now_ms();
        self.expires_at_ms = now.saturating_add(expires_in.saturating_mul(1000));
        let result = access.expose_secret().to_string();
        self.access_token = Some(access);
        if let Some(rotated) = rotated {
            self.refresh_token = rotated;
        }
        Ok(result)
    }
}

impl TokenSource for OAuthTokens {
    fn access_token(&mut self) -> Result<String, ProviderError> {
        self.access_token_checked().map_err(map_oauth_to_provider)
    }

    fn refresh(&mut self) -> Result<String, ProviderError> {
        self.refresh_checked().map_err(map_oauth_to_provider)
    }
}

pub fn revoke(client: &ClientConfig, refresh_token: impl AsRef<str>) -> Result<(), OAuthError> {
    client.revoke(refresh_token)
}

fn map_oauth_to_provider(error: OAuthError) -> ProviderError {
    match error {
        OAuthError::Revoked | OAuthError::InvalidClient | OAuthError::ScopeMismatch { .. } => {
            ProviderError::Revoked
        }
        OAuthError::Interrupted => ProviderError::Interrupted,
        _ => ProviderError::Malformed,
    }
}

fn required_string<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn parse_error_code(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    value
        .as_object()?
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn classify_token_response(response: OAuthResponse) -> Result<Vec<u8>, OAuthError> {
    match response.status {
        200 => Ok(response.body),
        408 | 429 | 500..=599 => Err(OAuthError::Interrupted),
        _ => match parse_error_code(&response.body).as_deref() {
            Some("invalid_grant") => Err(OAuthError::Revoked),
            Some("invalid_client") => Err(OAuthError::InvalidClient),
            _ => Err(OAuthError::Malformed),
        },
    }
}

fn map_transport_error(error: ureq::Error) -> OAuthError {
    if transport_is_malformed(&error) {
        OAuthError::Malformed
    } else {
        OAuthError::Interrupted
    }
}
