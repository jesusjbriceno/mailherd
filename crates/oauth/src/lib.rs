//! Shared loopback OAuth helpers: PKCE, random values and the callback listener.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use std::fmt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};
use zeroize::Zeroize;

const MAX_CALLBACK_REQUEST_BYTES: usize = 8 * 1024;
const PER_CONNECTION_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_CALLBACK_HANDLERS: usize = 8;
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

pub fn random_secret() -> Result<Secret, OAuthError> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|_| OAuthError::Random)?;
    let encoded = URL_SAFE_NO_PAD.encode(bytes);
    bytes.zeroize();
    Ok(Secret::new(encoded))
}

pub fn pkce_challenge(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

#[derive(Clone, Copy)]
pub enum LoopbackHost {
    Ipv4Loopback,
    Localhost,
}

impl LoopbackHost {
    fn host(self) -> &'static str {
        match self {
            LoopbackHost::Ipv4Loopback => "127.0.0.1",
            LoopbackHost::Localhost => "localhost",
        }
    }

    fn redirect_uri(self, port: u16) -> String {
        match self {
            LoopbackHost::Ipv4Loopback => format!("http://127.0.0.1:{port}"),
            LoopbackHost::Localhost => format!("http://localhost:{port}/"),
        }
    }
}

pub struct Loopback {
    listener: Option<TcpListener>,
    state: Secret,
    verifier: Secret,
    port: u16,
    host: LoopbackHost,
}

impl fmt::Debug for Loopback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Loopback").finish_non_exhaustive()
    }
}

impl Loopback {
    pub fn bind(host: LoopbackHost) -> Result<Loopback, OAuthError> {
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
        Ok(Loopback {
            listener: Some(listener),
            state,
            verifier,
            port,
            host,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn state(&self) -> &Secret {
        &self.state
    }

    pub fn verifier(&self) -> &Secret {
        &self.verifier
    }

    pub fn challenge(&self) -> String {
        pkce_challenge(self.verifier.expose_secret())
    }

    pub fn redirect_uri(&self) -> String {
        self.host.redirect_uri(self.port)
    }

    pub fn expected_host(&self) -> String {
        format!("{}:{}", self.host.host(), self.port)
    }

    pub fn wait<F>(mut self, timeout: Duration, cancel: F) -> Result<Secret, OAuthError>
    where
        F: FnMut() -> bool,
    {
        let listener = self.listener.take().ok_or(OAuthError::Listener)?;
        let expected_host = self.expected_host();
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
                    let state = self.state.clone();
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
                    Err(OAuthError::Cancelled)
                } else if expired() {
                    Err(OAuthError::TimedOut)
                } else {
                    Ok(code)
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

pub fn spawn_callback_tracked<F, S>(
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

pub enum CallbackEvent {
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

pub fn handle_callback_connection(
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
