use super::*;
use mailherd_engine::{Engine, EngineConfig, ProviderError};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const SECRET: &str = "SENTINEL-PASSWORD-NEVER-LEAK";
const USER: &str = "user@example.org";
const HOST: &str = "mail.example.org";

// ---------------------------------------------------------------------------
// Local simulated TLS IMAP server (S10). No real account is used.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct FakeMessage {
    uid: u32,
    flags: Vec<String>,
    internaldate: String,
    header: Vec<u8>,
    size: u32,
}

impl FakeMessage {
    fn new(uid: u32, seen: bool, header: impl Into<Vec<u8>>) -> FakeMessage {
        FakeMessage {
            uid,
            flags: if seen {
                vec!["\\Seen".to_string()]
            } else {
                Vec::new()
            },
            internaldate: "17-Jul-1996 02:44:25 -0700".to_string(),
            header: header.into(),
            size: 1024,
        }
    }
}

#[derive(Clone, Debug)]
struct FakeFolder {
    name: Vec<u8>,
    attrs: Vec<String>,
    uidvalidity: u32,
    uidnext: u32,
    messages: Vec<FakeMessage>,
    /// When set, UIDs auto_start..=end exist with default metadata, without storing them.
    auto_count: Option<u32>,
    auto_start: u32,
    literal_name: bool,
}

impl FakeFolder {
    fn new(name: &str, uidvalidity: u32, messages: Vec<FakeMessage>) -> FakeFolder {
        let max_uid = messages.iter().map(|m| m.uid).max().unwrap_or(0);
        FakeFolder {
            name: name.as_bytes().to_vec(),
            attrs: Vec::new(),
            uidvalidity,
            uidnext: max_uid.saturating_add(1).max(1),
            messages,
            auto_count: None,
            auto_start: 1,
            literal_name: false,
        }
    }

    fn with_attrs(mut self, attrs: &[&str]) -> FakeFolder {
        self.attrs = attrs.iter().map(|s| s.to_string()).collect();
        self
    }

    fn with_uidnext(mut self, uidnext: u32) -> FakeFolder {
        self.uidnext = uidnext;
        self
    }

    fn auto(name: &str, count: u32) -> FakeFolder {
        FakeFolder::auto_range(name, 1, count)
    }

    fn auto_range(name: &str, start: u32, end: u32) -> FakeFolder {
        FakeFolder {
            name: name.as_bytes().to_vec(),
            attrs: Vec::new(),
            uidvalidity: 77,
            uidnext: end.saturating_add(1),
            messages: Vec::new(),
            auto_count: Some(end.saturating_sub(start).saturating_add(1)),
            auto_start: start,
            literal_name: false,
        }
    }

    fn with_auto_range(mut self, start: u32, end: u32) -> FakeFolder {
        self.auto_start = start;
        self.auto_count = Some(end.saturating_sub(start).saturating_add(1));
        self.uidnext = end.saturating_add(1);
        self
    }

    fn message(&self, uid: u32) -> Option<FakeMessage> {
        if let Some(message) = self.messages.iter().find(|m| m.uid == uid) {
            return Some(message.clone());
        }
        let count = self.auto_count?;
        let end = self.auto_start.saturating_add(count.saturating_sub(1));
        if (self.auto_start..=end).contains(&uid) {
            let mut message = FakeMessage::new(
                uid,
                uid % 2 == 0,
                format!("From: Auto {uid} <auto{uid}@example.org>\r\n\r\n"),
            );
            message.size = 100 + uid;
            return Some(message);
        }
        None
    }

    fn search(&self, lo: u32, hi: u32) -> Vec<u32> {
        let mut uids: Vec<u32> = self
            .messages
            .iter()
            .map(|m| m.uid)
            .filter(|uid| (lo..=hi).contains(uid))
            .collect();
        if let Some(count) = self.auto_count {
            let auto_end = self.auto_start.saturating_add(count.saturating_sub(1));
            let start = lo.max(self.auto_start);
            let end = hi.min(auto_end);
            if start <= end {
                uids.extend(start..=end);
            }
        }
        uids.sort_unstable();
        uids.dedup();
        uids
    }
}

#[derive(Clone)]
struct ServerState {
    folders: Vec<FakeFolder>,
    capabilities: String,
    username: String,
    password: String,
    login_fail: Option<String>,
    examine_readwrite: bool,
    list_alternate: bool,
    list_counter: u32,
    unsolicited_fetch: Vec<String>,
    search_fail: Option<String>,
    hang_on_search: bool,
    oversized_search: bool,
    malformed_search: bool,
    oversized_literal_list: bool,
    bye_on_fetch: bool,
    bye_on_search: bool,
    drop_after_fetch: u32,
    connections: u32,
    malformed_fetch: bool,
    bye_once_on_search: bool,
    incomplete_fetch_uid: Option<u32>,
    omit_fetch_uid: Option<u32>,
    capabilities_post_auth: Option<String>,
    endless_untagged_search: bool,
    drip_on_search: bool,
    endless_untagged_on_logout: bool,
    examine_inuse: bool,
    examine_denied: Vec<Vec<u8>>,
    special_use_roles: Vec<(Vec<u8>, String)>,
}

impl ServerState {
    fn new(folders: Vec<FakeFolder>) -> ServerState {
        ServerState {
            folders,
            capabilities: "IMAP4rev1 AUTH=PLAIN".to_string(),
            username: USER.to_string(),
            password: SECRET.to_string(),
            login_fail: None,
            examine_readwrite: false,
            list_alternate: false,
            list_counter: 0,
            unsolicited_fetch: Vec::new(),
            search_fail: None,
            hang_on_search: false,
            oversized_search: false,
            malformed_search: false,
            oversized_literal_list: false,
            bye_on_fetch: false,
            bye_on_search: false,
            drop_after_fetch: 0,
            connections: 0,
            malformed_fetch: false,
            bye_once_on_search: false,
            incomplete_fetch_uid: None,
            omit_fetch_uid: None,
            capabilities_post_auth: None,
            endless_untagged_search: false,
            drip_on_search: false,
            endless_untagged_on_logout: false,
            examine_inuse: false,
            examine_denied: Vec::new(),
            special_use_roles: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct RecordedCommand {
    line: String,
    continuation: Option<String>,
}

struct RecordingTcp {
    inner: TcpStream,
    raw: Arc<Mutex<Vec<u8>>>,
}

impl Read for RecordingTcp {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.raw.lock().unwrap().extend_from_slice(&buf[..n]);
        }
        Ok(n)
    }
}

impl Write for RecordingTcp {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

struct ServerWire {
    stream: rustls::StreamOwned<rustls::ServerConnection, RecordingTcp>,
    buf: Vec<u8>,
    pos: usize,
}

impl ServerWire {
    fn new(stream: rustls::StreamOwned<rustls::ServerConnection, RecordingTcp>) -> Self {
        ServerWire {
            stream,
            buf: Vec::new(),
            pos: 0,
        }
    }

    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.stream.write_all(bytes)?;
        self.stream.flush()
    }

    fn read_byte(&mut self, stop: &AtomicBool) -> Option<u8> {
        loop {
            if self.pos < self.buf.len() {
                let byte = self.buf[self.pos];
                self.pos += 1;
                return Some(byte);
            }
            self.buf.clear();
            self.pos = 0;
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            let mut tmp = [0u8; 4096];
            match self.stream.read(&mut tmp) {
                Ok(0) => return None,
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
    }

    fn read_line(&mut self, stop: &AtomicBool) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            let byte = self.read_byte(stop)?;
            if byte == b'\n' {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Some(line);
            }
            if byte != 0 {
                line.push(byte);
            }
            if line.len() > 128 * 1024 {
                return None;
            }
        }
    }
}

struct TestServer {
    addr: SocketAddr,
    cert_der: Vec<u8>,
    state: Arc<Mutex<ServerState>>,
    commands: Arc<Mutex<Vec<RecordedCommand>>>,
    raw: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start(folders: Vec<FakeFolder>) -> TestServer {
        TestServer::start_with_state(ServerState::new(folders), vec![HOST])
    }

    fn start_with_state(state: ServerState, sans: Vec<&str>) -> TestServer {
        let names: Vec<String> = sans.into_iter().map(str::to_string).collect();
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(names).expect("cert");
        let cert_der = cert.der().to_vec();
        let key_der = signing_key.serialize_der();
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let server_config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der)),
            )
            .expect("server cert");
        let server_config = Arc::new(server_config);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let state = Arc::new(Mutex::new(state));
        let commands = Arc::new(Mutex::new(Vec::new()));
        let raw = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let state_clone = state.clone();
        let commands_clone = commands.clone();
        let raw_clone = raw.clone();
        let stop_clone = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((tcp, _)) => {
                        let _ = tcp.set_nonblocking(false);
                        let _ = tcp.set_read_timeout(Some(Duration::from_millis(100)));
                        let _ = tcp.set_write_timeout(Some(Duration::from_millis(500)));
                        handle_connection(
                            tcp,
                            &server_config,
                            &state_clone,
                            &commands_clone,
                            &raw_clone,
                            &stop_clone,
                        );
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
            cert_der,
            state,
            commands,
            raw,
            stop,
            handle: Some(handle),
        }
    }

    fn commands(&self) -> Vec<RecordedCommand> {
        self.commands.lock().unwrap().clone()
    }

    fn raw_client_bytes(&self) -> Vec<u8> {
        self.raw.lock().unwrap().clone()
    }

    fn state(&self) -> Arc<Mutex<ServerState>> {
        self.state.clone()
    }

    fn remove_folder(&self, name: &str) {
        self.state
            .lock()
            .unwrap()
            .folders
            .retain(|folder| folder.name != name.as_bytes());
    }

    fn set_uidvalidity(&self, name: &str, uidvalidity: u32) {
        let mut state = self.state.lock().unwrap();
        let folder = state
            .folders
            .iter_mut()
            .find(|folder| folder.name == name.as_bytes())
            .expect("folder");
        folder.uidvalidity = uidvalidity;
    }

    fn add_message(&self, folder_name: &str, message: FakeMessage) {
        let mut state = self.state.lock().unwrap();
        let folder = state
            .folders
            .iter_mut()
            .find(|folder| folder.name == folder_name.as_bytes())
            .expect("folder");
        let uidnext = message.uid.saturating_add(1);
        folder.messages.push(message);
        if uidnext > folder.uidnext {
            folder.uidnext = uidnext;
        }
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

fn quote_arg(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    for &byte in bytes {
        if byte == b'"' || byte == b'\\' {
            out.push('\\');
        }
        out.push(byte as char);
    }
    out.push('"');
    out
}

fn split_space(bytes: &[u8]) -> (&[u8], &[u8]) {
    match bytes.iter().position(|b| *b == b' ') {
        Some(index) => (&bytes[..index], &bytes[index + 1..]),
        None => (bytes, &[]),
    }
}

fn trim_spaces(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && bytes[start] == b' ' {
        start += 1;
    }
    while end > start && bytes[end - 1] == b' ' {
        end -= 1;
    }
    &bytes[start..end]
}

fn parse_quoted(bytes: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let bytes = trim_spaces(bytes);
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut out = Vec::new();
    let mut index = 1;
    while index < bytes.len() {
        let byte = bytes[index];
        index += 1;
        if byte == b'"' {
            return Some((out, &bytes[index..]));
        }
        if byte == b'\\' {
            if index >= bytes.len() {
                return None;
            }
            let escaped = bytes[index];
            index += 1;
            if escaped != b'"' && escaped != b'\\' {
                return None;
            }
            out.push(escaped);
        } else if byte == b'\r' || byte == b'\n' || byte == 0 {
            return None;
        } else {
            out.push(byte);
        }
    }
    None
}

fn parse_quoted_pair(bytes: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (first, rest) = parse_quoted(bytes)?;
    let (second, rest) = parse_quoted(rest)?;
    if !trim_spaces(rest).is_empty() {
        return None;
    }
    Some((first, second))
}

fn send_tagged(wire: &mut ServerWire, tag: &[u8], rest: &str) {
    let mut out = Vec::new();
    out.extend_from_slice(tag);
    out.push(b' ');
    out.extend_from_slice(rest.as_bytes());
    out.extend_from_slice(b"\r\n");
    let _ = wire.write_all(&out);
}

fn send_data(wire: &mut ServerWire, line: &str) {
    let mut out = Vec::new();
    out.extend_from_slice(line.as_bytes());
    out.extend_from_slice(b"\r\n");
    let _ = wire.write_all(&out);
}

fn sleep_interruptible(stop: &AtomicBool, duration: Duration) {
    let start = Instant::now();
    while start.elapsed() < duration && !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(5));
    }
}

fn handle_connection(
    tcp: TcpStream,
    server_config: &Arc<rustls::ServerConfig>,
    state: &Arc<Mutex<ServerState>>,
    commands: &Arc<Mutex<Vec<RecordedCommand>>>,
    raw: &Arc<Mutex<Vec<u8>>>,
    stop: &Arc<AtomicBool>,
) {
    let mut tls = rustls::ServerConnection::new(server_config.clone()).expect("server conn");
    let mut tcp = RecordingTcp {
        inner: tcp,
        raw: raw.clone(),
    };
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match tls.complete_io(&mut tcp) {
            Ok(_) if !tls.is_handshaking() => break,
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(_) => return,
        }
    }
    let mut wire = ServerWire::new(rustls::StreamOwned::new(tls, tcp));
    {
        let mut st = state.lock().unwrap();
        st.connections += 1;
    }
    send_data(
        &mut wire,
        &format!("* OK [CAPABILITY {}] MailHerd test server ready", {
            state.lock().unwrap().capabilities.clone()
        }),
    );
    let mut selected: Option<Vec<u8>> = None;
    let mut authenticated = false;
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(line) = wire.read_line(stop) else {
            return;
        };
        if line.is_empty() {
            continue;
        }
        let rendered = String::from_utf8_lossy(&line).into_owned();
        commands.lock().unwrap().push(RecordedCommand {
            line: rendered.clone(),
            continuation: None,
        });
        let (tag, after_tag) = split_space(&line);
        let (verb, args) = split_space(after_tag);
        if verb.eq_ignore_ascii_case(b"CAPABILITY") {
            let capabilities = {
                let st = state.lock().unwrap();
                if authenticated {
                    st.capabilities_post_auth
                        .clone()
                        .unwrap_or_else(|| st.capabilities.clone())
                } else {
                    st.capabilities.clone()
                }
            };
            send_data(&mut wire, &format!("* CAPABILITY {capabilities}"));
            send_tagged(&mut wire, tag, "OK CAPABILITY completed");
        } else if verb.eq_ignore_ascii_case(b"LOGIN") {
            let Some((user, password)) = parse_quoted_pair(args) else {
                send_tagged(&mut wire, tag, "BAD malformed LOGIN");
                continue;
            };
            let (login_fail, expected_user, expected_password) = {
                let st = state.lock().unwrap();
                (
                    st.login_fail.clone(),
                    st.username.clone(),
                    st.password.clone(),
                )
            };
            if let Some(reply) = login_fail {
                send_tagged(&mut wire, tag, &reply);
            } else if user == expected_user.as_bytes() && password == expected_password.as_bytes() {
                authenticated = true;
                send_tagged(&mut wire, tag, "OK [CAPABILITY IMAP4rev1] LOGIN completed");
            } else {
                send_tagged(
                    &mut wire,
                    tag,
                    "NO [AUTHENTICATIONFAILED] Invalid credentials",
                );
            }
        } else if verb.eq_ignore_ascii_case(b"AUTHENTICATE") {
            if !trim_spaces(args).eq_ignore_ascii_case(b"PLAIN") {
                send_tagged(&mut wire, tag, "NO unsupported mechanism");
                continue;
            }
            send_data(&mut wire, "+ ");
            let Some(continuation) = wire.read_line(stop) else {
                return;
            };
            let rendered = String::from_utf8_lossy(&continuation).into_owned();
            if let Some(record) = commands.lock().unwrap().last_mut() {
                record.continuation = Some(rendered.clone());
            }
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(trim_spaces(&continuation))
                .ok();
            let expected = {
                let st = state.lock().unwrap();
                let mut bytes = Vec::new();
                bytes.push(0);
                bytes.extend_from_slice(st.username.as_bytes());
                bytes.push(0);
                bytes.extend_from_slice(st.password.as_bytes());
                bytes
            };
            let login_fail = state.lock().unwrap().login_fail.clone();
            if let Some(reply) = login_fail {
                send_tagged(&mut wire, tag, &reply);
            } else if decoded.as_deref() == Some(expected.as_slice()) {
                authenticated = true;
                send_tagged(&mut wire, tag, "OK AUTHENTICATE completed");
            } else {
                send_tagged(
                    &mut wire,
                    tag,
                    "NO [AUTHENTICATIONFAILED] Invalid credentials",
                );
            }
        } else if verb.eq_ignore_ascii_case(b"LIST") {
            let args_upper = String::from_utf8_lossy(args).to_ascii_uppercase();
            let extended = args_upper.contains("SPECIAL-USE");
            let oversized_literal;
            let alternate;
            let counter;
            let folders;
            let roles;
            {
                let mut st = state.lock().unwrap();
                oversized_literal = st.oversized_literal_list;
                alternate = st.list_alternate;
                st.list_counter += 1;
                counter = st.list_counter;
                folders = st.folders.clone();
                roles = st.special_use_roles.clone();
            }
            if oversized_literal {
                send_data(&mut wire, "* LIST () \"/\" {300000}");
                return;
            }
            let mut folders = folders;
            if alternate && counter % 2 == 0 {
                folders.reverse();
            }
            for folder in &folders {
                let mut all_attrs = folder.attrs.clone();
                if extended
                    && let Some((_, role)) = roles.iter().find(|(name, _)| name == &folder.name)
                {
                    all_attrs.push(role.clone());
                }
                let attrs = if all_attrs.is_empty() {
                    String::new()
                } else {
                    format!(" {}", all_attrs.join(" "))
                };
                let extended_data = if extended { " (SPECIAL-USE)" } else { "" };
                if folder.literal_name {
                    let mut out = Vec::new();
                    out.extend_from_slice(
                        format!("* LIST ({attrs}) \"/\" {{{}}}\r\n", folder.name.len()).as_bytes(),
                    );
                    out.extend_from_slice(&folder.name);
                    out.extend_from_slice(extended_data.as_bytes());
                    out.extend_from_slice(b"\r\n");
                    if wire.write_all(&out).is_err() {
                        return;
                    }
                } else {
                    let rendered = format!(
                        "* LIST ({attrs}) \"/\" {}{extended_data}",
                        quote_arg(&folder.name)
                    );
                    send_data(&mut wire, &rendered);
                }
            }
            send_tagged(&mut wire, tag, "OK LIST completed");
        } else if verb.eq_ignore_ascii_case(b"EXAMINE") {
            let Some((mailbox, rest)) = parse_quoted(args) else {
                send_tagged(&mut wire, tag, "BAD malformed EXAMINE");
                continue;
            };
            if !trim_spaces(rest).is_empty() {
                send_tagged(&mut wire, tag, "BAD trailing EXAMINE");
                continue;
            }
            {
                let st = state.lock().unwrap();
                if st.examine_inuse {
                    send_tagged(&mut wire, tag, "NO [INUSE] mailbox is in use");
                    continue;
                }
                if st.examine_denied.iter().any(|name| name == &mailbox) {
                    send_tagged(&mut wire, tag, "NO permission denied");
                    continue;
                }
            }
            let folder = {
                let st = state.lock().unwrap();
                st.folders
                    .iter()
                    .find(|folder| folder.name == mailbox)
                    .cloned()
            };
            let Some(folder) = folder else {
                send_tagged(&mut wire, tag, "NO [NONEXISTENT] no such mailbox");
                continue;
            };
            selected = Some(folder.name.clone());
            let exists = folder
                .auto_count
                .unwrap_or(folder.messages.len() as u32)
                .max(folder.messages.len() as u32);
            send_data(&mut wire, &format!("* {exists} EXISTS"));
            send_data(&mut wire, "* FLAGS (\\Seen \\Answered)");
            send_data(&mut wire, "* 0 RECENT");
            send_data(
                &mut wire,
                &format!("* OK [UIDVALIDITY {}] UIDs valid", folder.uidvalidity),
            );
            send_data(
                &mut wire,
                &format!("* OK [UIDNEXT {}] UIDs next", folder.uidnext),
            );
            let readwrite = state.lock().unwrap().examine_readwrite;
            if readwrite {
                send_tagged(&mut wire, tag, "OK [READ-WRITE] EXAMINE completed");
            } else {
                send_tagged(&mut wire, tag, "OK [READ-ONLY] EXAMINE completed");
            }
        } else if verb.eq_ignore_ascii_case(b"UID") {
            let (sub, sub_args) = split_space(args);
            if sub.eq_ignore_ascii_case(b"SEARCH") {
                let (bye, bye_once, hang, oversized, malformed, search_fail, folder, endless, drip) = {
                    let mut st = state.lock().unwrap();
                    let bye_once = st.bye_once_on_search;
                    if bye_once {
                        st.bye_once_on_search = false;
                    }
                    (
                        st.bye_on_search,
                        bye_once,
                        st.hang_on_search,
                        st.oversized_search,
                        st.malformed_search,
                        st.search_fail.clone(),
                        selected.as_ref().and_then(|name| {
                            st.folders
                                .iter()
                                .find(|folder| &folder.name == name)
                                .cloned()
                        }),
                        st.endless_untagged_search,
                        st.drip_on_search,
                    )
                };
                if bye {
                    send_data(&mut wire, "* BYE server closing");
                    return;
                }
                if bye_once {
                    send_data(&mut wire, "* BYE autologout");
                    return;
                }
                if endless {
                    loop {
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        if wire.write_all(b"* OK keepalive\r\n").is_err() {
                            return;
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                if drip {
                    if wire.write_all(b"* OK ").is_err() {
                        return;
                    }
                    loop {
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        if wire.write_all(b"a").is_err() {
                            return;
                        }
                        thread::sleep(Duration::from_millis(3));
                    }
                }
                if hang {
                    sleep_interruptible(stop, Duration::from_millis(1000));
                    send_tagged(&mut wire, tag, "NO timed out");
                    continue;
                }
                if oversized {
                    let mut out = String::from("* SEARCH");
                    while out.len() < 4_500_000 {
                        out.push_str(" 1");
                    }
                    out.push_str("\r\n");
                    let _ = wire.write_all(out.as_bytes());
                    return;
                }
                if malformed {
                    send_data(&mut wire, "* SEARCH 1 nope");
                    send_tagged(&mut wire, tag, "OK SEARCH completed");
                    continue;
                }
                if let Some(reply) = search_fail {
                    send_tagged(&mut wire, tag, &reply);
                    continue;
                }
                let Some(folder) = folder else {
                    send_tagged(&mut wire, tag, "NO [NONEXISTENT] no such mailbox");
                    continue;
                };
                let rest = trim_spaces(sub_args);
                let range = if rest
                    .get(..4)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"UID "))
                {
                    trim_spaces(&rest[4..])
                } else {
                    send_tagged(&mut wire, tag, "BAD missing UID criterion");
                    continue;
                };
                let range = String::from_utf8_lossy(range);
                let mut parts = range.splitn(2, ':');
                let lo: u32 = match parts.next().and_then(|v| v.parse().ok()) {
                    Some(v) => v,
                    None => {
                        send_tagged(&mut wire, tag, "BAD bad range");
                        continue;
                    }
                };
                let hi: u32 = match parts.next().and_then(|v| v.parse().ok()) {
                    Some(v) => v,
                    None => {
                        send_tagged(&mut wire, tag, "BAD bad range");
                        continue;
                    }
                };
                let uids = folder.search(lo.min(hi), hi.max(lo));
                let mut line = String::from("* SEARCH");
                for uid in &uids {
                    let _ = write!(line, " {uid}");
                }
                line.push_str("\r\n");
                if wire.write_all(line.as_bytes()).is_err() {
                    return;
                }
                send_tagged(&mut wire, tag, "OK SEARCH completed");
            } else if sub.eq_ignore_ascii_case(b"FETCH") {
                let (bye, unsolicited, malformed_fetch, incomplete_uid, omit_uid) = {
                    let st = state.lock().unwrap();
                    (
                        st.bye_on_fetch,
                        st.unsolicited_fetch.clone(),
                        st.malformed_fetch,
                        st.incomplete_fetch_uid,
                        st.omit_fetch_uid,
                    )
                };
                if bye {
                    send_data(&mut wire, "* BYE server closing");
                    return;
                }
                if malformed_fetch {
                    send_data(&mut wire, "* 1 FETCH (UID nope)");
                    send_tagged(&mut wire, tag, "OK FETCH completed");
                    continue;
                }
                let (set_bytes, rest) = split_space(trim_spaces(sub_args));
                if rest.is_empty() {
                    send_tagged(&mut wire, tag, "BAD malformed FETCH");
                    continue;
                }
                let (folder, drop_after) = {
                    let mut st = state.lock().unwrap();
                    let folder = selected.as_ref().and_then(|name| {
                        st.folders
                            .iter()
                            .find(|folder| &folder.name == name)
                            .cloned()
                    });
                    let drop = if st.drop_after_fetch > 0 {
                        st.drop_after_fetch -= 1;
                        true
                    } else {
                        false
                    };
                    (folder, drop)
                };
                let Some(folder) = folder else {
                    send_tagged(&mut wire, tag, "NO [NONEXISTENT] no such mailbox");
                    continue;
                };
                let mut uids = Vec::new();
                for part in set_bytes.split(|b| *b == b',') {
                    let text = String::from_utf8_lossy(part);
                    if let Some((lo, hi)) = text.split_once(':') {
                        if let (Ok(lo), Ok(hi)) = (lo.parse::<u32>(), hi.parse::<u32>()) {
                            let end = hi.min(lo.saturating_add(2000));
                            for uid in lo..=end {
                                uids.push(uid);
                            }
                        }
                    } else if let Ok(uid) = text.parse::<u32>() {
                        uids.push(uid);
                    }
                }
                let mut out = Vec::new();
                let mut seq = 17u32;
                for uid in uids {
                    if omit_uid == Some(uid) {
                        continue;
                    }
                    if incomplete_uid == Some(uid) {
                        let head = format!("* {seq} FETCH (UID {uid} FLAGS (\\Seen))\r\n");
                        out.extend_from_slice(head.as_bytes());
                        seq += 1;
                        continue;
                    }
                    let Some(message) = folder.message(uid) else {
                        continue;
                    };
                    let flags = message.flags.join(" ");
                    let date = if message.internaldate == "NIL" {
                        "NIL".to_string()
                    } else {
                        format!("\"{}\"", message.internaldate)
                    };
                    let head = format!(
                        "* {seq} FETCH (UID {uid} FLAGS ({flags}) INTERNALDATE {date} RFC822.SIZE {} BODY[HEADER.FIELDS (FROM)] {{{}}}\r\n",
                        message.size,
                        message.header.len()
                    );
                    out.extend_from_slice(head.as_bytes());
                    out.extend_from_slice(&message.header);
                    out.extend_from_slice(b")\r\n");
                    seq += 1;
                }
                for line in &unsolicited {
                    out.extend_from_slice(line.as_bytes());
                    out.extend_from_slice(b"\r\n");
                }
                if wire.write_all(&out).is_err() {
                    return;
                }
                send_tagged(&mut wire, tag, "OK FETCH completed");
                if drop_after {
                    return;
                }
            } else {
                send_tagged(&mut wire, tag, "BAD unknown UID subcommand");
            }
        } else if verb.eq_ignore_ascii_case(b"NOOP") {
            send_tagged(&mut wire, tag, "OK NOOP completed");
        } else if verb.eq_ignore_ascii_case(b"LOGOUT") {
            let endless = state.lock().unwrap().endless_untagged_on_logout;
            if endless {
                loop {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if wire.write_all(b"* OK keepalive\r\n").is_err() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            }
            send_data(&mut wire, "* BYE Logging out");
            send_tagged(&mut wire, tag, "OK LOGOUT completed");
            return;
        } else {
            send_tagged(&mut wire, tag, "BAD unsupported command");
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers.
// ---------------------------------------------------------------------------

fn account_with(host: &str, password: &str) -> ImapAccount {
    ImapAccount::new(host, USER, password).expect("account")
}

fn account() -> ImapAccount {
    account_with(HOST, SECRET)
}

fn provider_for(server: &TestServer) -> ImapProvider {
    ImapProvider::with_test_endpoint(
        account(),
        server.addr,
        vec![server.cert_der.clone()],
        Duration::from_secs(2),
    )
}

fn provider_for_timeout(server: &TestServer, timeout: Duration) -> ImapProvider {
    ImapProvider::with_test_endpoint(
        account(),
        server.addr,
        vec![server.cert_der.clone()],
        timeout,
    )
}

fn check_for(server: &TestServer) -> Result<(), ConnectError> {
    check_with_test_endpoint(
        &account(),
        server.addr,
        vec![server.cert_der.clone()],
        Duration::from_secs(2),
    )
}

fn inbox(messages: Vec<FakeMessage>) -> Vec<FakeFolder> {
    vec![FakeFolder::new("INBOX", 11, messages)]
}

fn allowed_command(line: &str) -> bool {
    let mut words = line.split_whitespace();
    let Some(_tag) = words.next() else {
        return false;
    };
    let Some(verb) = words.next() else {
        return false;
    };
    match verb.to_ascii_uppercase().as_str() {
        "CAPABILITY" | "LOGIN" | "AUTHENTICATE" | "LIST" | "EXAMINE" | "NOOP" | "LOGOUT" => true,
        "UID" => matches!(
            words.next().map(|word| word.to_ascii_uppercase()),
            Some(word) if word == "FETCH" || word == "SEARCH"
        ),
        _ => false,
    }
}

fn assert_only_allowed_commands(server: &TestServer) {
    for command in server.commands() {
        assert!(
            allowed_command(&command.line),
            "disallowed command recorded: {:?}",
            command.line
        );
        let upper = command.line.to_ascii_uppercase();
        assert!(!upper.contains("SELECT "), "SELECT must never be written");
        assert!(
            !upper.contains("BODY.PEEK[]") && !upper.contains("BODY[]"),
            "only the From header section may be requested: {upper}"
        );
        if upper.contains("UID FETCH") {
            assert!(
                upper.contains(
                    "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM)])"
                ),
                "unexpected FETCH attributes: {}",
                command.line
            );
        }
    }
}

fn collect_ids(provider: &mut ImapProvider, limit: usize) -> (Vec<String>, usize) {
    let mut cursor = None;
    let mut ids = Vec::new();
    let mut calls = 0;
    loop {
        calls += 1;
        assert!(calls < 1000, "traversal did not terminate");
        let page = provider.list_page(cursor.as_deref(), limit).expect("list");
        assert!(page.ids.len() <= limit);
        for id in &page.ids {
            let metadata = provider.get_metadata(id).expect("metadata");
            assert_eq!(&metadata.id, id);
        }
        ids.extend(page.ids);
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    (ids, calls)
}

// ---------------------------------------------------------------------------
// S1, S2, S3, S5, S6, S10 tests.
// ---------------------------------------------------------------------------

#[test]
fn input_with_crlf_nul_is_rejected_before_writing() {
    for bad in ["a\rb", "a\nb", "a\0b"] {
        assert_eq!(
            ImapAccount::new(bad, USER, SECRET).unwrap_err(),
            ConnectError::InvalidInput
        );
        assert_eq!(
            ImapAccount::new(HOST, bad, SECRET).unwrap_err(),
            ConnectError::InvalidInput
        );
        assert_eq!(
            ImapAccount::new(HOST, USER, bad).unwrap_err(),
            ConnectError::InvalidInput
        );
    }
    assert_eq!(
        ImapAccount::new("bad host", USER, SECRET).unwrap_err(),
        ConnectError::InvalidInput
    );
    let server = TestServer::start(inbox(vec![FakeMessage::new(
        1,
        false,
        b"From: a@example.org\r\n\r\n",
    )]));
    let mut provider = provider_for(&server);
    assert_eq!(
        provider
            .list_page(Some("mh-imap-v1:not-base64:0:0:0"), 10)
            .unwrap_err(),
        ProviderError::CursorExpired
    );
    assert_eq!(
        provider.get_metadata("id\r\nSELECT \"INBOX\"").unwrap_err(),
        ProviderError::Malformed
    );
    assert!(
        server.commands().is_empty(),
        "nothing may be sent for malformed input"
    );
}

#[test]
fn password_never_in_debug_or_errors() {
    let account = account();
    let rendered = format!("{account:?}");
    assert!(!rendered.contains(SECRET));
    assert!(rendered.contains("redacted"));
    let provider = ImapProvider::new(account);
    let rendered = format!("{provider:?}");
    assert!(!rendered.contains(SECRET));
    assert!(!rendered.contains("SENTINEL"));
    let server = TestServer::start(inbox(vec![]));
    {
        server.state().lock().unwrap().login_fail =
            Some(format!("NO [AUTHENTICATIONFAILED] LEAK-MARKER {SECRET}"));
    }
    let error = check_for(&server).unwrap_err();
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains(SECRET));
    assert!(!rendered.contains("LEAK-MARKER"));
    let mut provider = provider_for(&server);
    let error = provider.list_page(None, 10).unwrap_err();
    assert_eq!(error, ProviderError::Revoked);
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains(SECRET));
    assert!(!rendered.contains("LEAK-MARKER"));
}

#[test]
fn check_succeeds_read_only_and_logs_out_with_only_allowed_commands() {
    let server = TestServer::start(inbox(vec![]));
    check_for(&server).expect("check");
    let commands = server.commands();
    assert!(!commands.is_empty());
    assert_only_allowed_commands(&server);
    assert!(
        commands.iter().any(|c| c.line.contains("EXAMINE")),
        "check opens INBOX read-only"
    );
    assert!(
        commands.iter().any(|c| c.line.contains("LOGOUT")),
        "check logs out"
    );
    for command in &commands {
        assert!(
            !command.line.contains("SELECT"),
            "SELECT is never written: {}",
            command.line
        );
    }
}

#[test]
fn check_rejects_untrusted_certificate_and_wrong_host_before_credentials() {
    let server = TestServer::start(inbox(vec![]));
    // Untrusted: empty roots.
    let error =
        check_with_test_endpoint(&account(), server.addr, Vec::new(), Duration::from_secs(2))
            .unwrap_err();
    assert_eq!(error, ConnectError::CertificateRejected);
    assert!(server.commands().is_empty());
    let raw = server.raw_client_bytes();
    assert!(
        !raw.windows(SECRET.len())
            .any(|window| window == SECRET.as_bytes()),
        "password must not be written before certificate verification"
    );
    // Wrong host name: certificate is for mail.example.org, account says other.
    let wrong = ImapAccount::new("other.example.org", USER, SECRET).expect("account");
    let error = check_with_test_endpoint(
        &wrong,
        server.addr,
        vec![server.cert_der.clone()],
        Duration::from_secs(2),
    )
    .unwrap_err();
    assert_eq!(error, ConnectError::CertificateRejected);
    assert!(server.commands().is_empty());
    // Provider reports the same permanent failure as Malformed, still no login.
    let mut provider = ImapProvider::with_test_endpoint(
        wrong,
        server.addr,
        vec![server.cert_der.clone()],
        Duration::from_secs(2),
    );
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Malformed
    );
    assert!(server.commands().is_empty());
}

#[test]
fn login_rejection_maps_to_revoked_and_temporary_codes_to_quota() {
    let server = TestServer::start(inbox(vec![]));
    server.state().lock().unwrap().login_fail =
        Some("NO [AUTHENTICATIONFAILED] invalid credentials".to_string());
    assert_eq!(check_for(&server).unwrap_err(), ConnectError::LoginRejected);
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Revoked
    );

    for temporary in [
        "NO [UNAVAILABLE] temporary failure",
        "NO [LIMIT] too many logins",
        "NO service try later",
    ] {
        let server = TestServer::start(inbox(vec![]));
        server.state().lock().unwrap().login_fail = Some(temporary.to_string());
        let mut provider = provider_for(&server);
        assert_eq!(
            provider.list_page(None, 10).unwrap_err(),
            ProviderError::Quota { retry_after: None },
            "temporary login failure: {temporary}"
        );
        assert_ne!(check_for(&server).unwrap_err(), ConnectError::LoginRejected);
    }

    let server = TestServer::start(inbox(vec![]));
    server.state().lock().unwrap().login_fail = Some("NO plain rejection".to_string());
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Revoked
    );
}

#[test]
fn logindisabled_without_auth_plain_is_unsupported_and_plain_uses_continuation() {
    let server = TestServer::start(inbox(vec![]));
    server.state().lock().unwrap().capabilities = "IMAP4rev1 LOGINDISABLED".to_string();
    assert_eq!(check_for(&server).unwrap_err(), ConnectError::Unsupported);
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Malformed
    );

    let server = TestServer::start(inbox(vec![]));
    {
        let shared = server.state();
        let mut state = shared.lock().unwrap();
        state.capabilities = "IMAP4rev1 LOGINDISABLED AUTH=PLAIN".to_string();
    }
    check_for(&server).expect("AUTHENTICATE PLAIN");
    let commands = server.commands();
    assert!(
        commands
            .iter()
            .any(|c| c.line.contains("AUTHENTICATE PLAIN"))
    );
    assert!(!commands.iter().any(|c| c.line.contains("LOGIN ")));
    let auth = commands
        .iter()
        .find(|c| c.line.contains("AUTHENTICATE PLAIN"))
        .expect("auth");
    assert!(
        !auth.line.contains('{'),
        "password must not use a non-synchronising literal: {}",
        auth.line
    );
    let expected = base64::engine::general_purpose::STANDARD.encode(format!("\0{USER}\0{SECRET}"));
    assert_eq!(auth.continuation.as_deref(), Some(expected.as_str()));
}

#[test]
fn examine_read_write_stops_the_provider() {
    let server = TestServer::start(inbox(vec![FakeMessage::new(
        1,
        false,
        b"From: a@example.org\r\n\r\n",
    )]));
    server.state().lock().unwrap().examine_readwrite = true;
    assert_eq!(check_for(&server).unwrap_err(), ConnectError::NotReadOnly);
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn list_page_batches_metadata_and_caches_only_current_page() {
    let messages = vec![
        FakeMessage::new(10, false, b"From: Alice <Alice@Example.COM>\r\n\r\n"),
        FakeMessage::new(20, true, b"From: Bob <bob@example.org>\r\n\r\n"),
        FakeMessage::new(30, false, b"From: Carol <carol@example.org>\r\n\r\n"),
        FakeMessage::new(40, true, b"From: Dan <dan@example.org>\r\n\r\n"),
        FakeMessage::new(50, false, b"From: Eve <eve@example.org>\r\n\r\n"),
    ];
    let server = TestServer::start(inbox(messages));
    let mut provider = provider_for(&server);
    let page = provider.list_page(None, 3).expect("page");
    assert_eq!(page.ids.len(), 3);
    assert!(page.next.is_some());
    let fetch_count = server
        .commands()
        .iter()
        .filter(|c| c.line.contains("UID FETCH"))
        .count();
    assert_eq!(fetch_count, 1, "metadata for a page is one UID FETCH");
    let commands_before = server.commands().len();
    let meta = provider.get_metadata(&page.ids[0]).expect("meta");
    assert_eq!(meta.sender.as_deref(), Some("alice@example.com"));
    assert_eq!(meta.unread, Some(true));
    assert_eq!(meta.received, Some(837_596_665_000));
    assert_eq!(meta.estimated_bytes, Some(1024));
    assert_eq!(meta.thread, None);
    assert!(page.ids[0].starts_with("mh-imap-v1:"));
    assert!(page.ids[0].contains(":11:10"));
    let meta2 = provider.get_metadata(&page.ids[1]).expect("meta2");
    assert_eq!(meta2.unread, Some(false));
    assert_eq!(
        server.commands().len(),
        commands_before,
        "current page metadata comes from cache without round trips"
    );
    // Current-page cache is replaced by the next page.
    let page2 = provider.list_page(page.next.as_deref(), 2).expect("page2");
    assert_eq!(page2.ids.len(), 2);
    let before = server.commands().len();
    provider
        .get_metadata(&page.ids[0])
        .expect("uncached individual fetch");
    assert!(server.commands().len() > before);
}

#[test]
fn uncached_metadata_checks_uidvalidity_and_reports_not_found() {
    let server = TestServer::start(inbox(vec![
        FakeMessage::new(10, false, b"From: a@example.org\r\n\r\n"),
        FakeMessage::new(20, false, b"From: b@example.org\r\n\r\n"),
    ]));
    let folder_name = "INBOX";
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(folder_name);
    let missing_id = format!("mh-imap-v1:{encoded}:11:999");
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.get_metadata(&missing_id).unwrap_err(),
        ProviderError::NotFound
    );
    let commands = server.commands();
    assert!(commands.iter().any(|c| c.line.contains("EXAMINE")));
    assert!(commands.iter().any(|c| c.line.contains("UID FETCH 999")));
    server.set_uidvalidity(folder_name, 12);
    let changed_id = format!("mh-imap-v1:{encoded}:11:10");
    assert_eq!(
        provider.get_metadata(&changed_id).unwrap_err(),
        ProviderError::CursorExpired
    );
    for bad in [
        "",
        "mh-imap-v2:x:1:2",
        "mh-imap-v1:bad!:1:2:3",
        "mh-imap-v1:eA:1:0",
    ] {
        assert_eq!(
            provider.get_metadata(bad).unwrap_err(),
            ProviderError::Malformed
        );
    }
}

#[test]
fn uid_identity_uses_folder_validity_and_uid_and_cursor_survives_restart() {
    let archive = FakeFolder::new(
        "Archive",
        22,
        vec![FakeMessage::new(
            10,
            false,
            b"From: copy@example.org\r\n\r\n",
        )],
    );
    let server = TestServer::start(vec![
        FakeFolder::new(
            "INBOX",
            11,
            vec![
                FakeMessage::new(1, false, b"From: one@example.org\r\n\r\n"),
                FakeMessage::new(2, false, b"From: two@example.org\r\n\r\n"),
                FakeMessage::new(3, false, b"From: three@example.org\r\n\r\n"),
            ],
        ),
        archive,
    ]);
    let mut provider1 = provider_for(&server);
    let page1 = provider1.list_page(None, 1).expect("page1");
    assert_eq!(page1.ids.len(), 1);
    let cursor = page1.next.clone().expect("continuation");
    assert!(cursor.starts_with("mh-imap-v1:"));
    let first_id = page1.ids[0].clone();
    drop(provider1);

    let mut provider2 = provider_for(&server);
    let mut ids = vec![first_id.clone()];
    let mut cursor = Some(cursor);
    let mut calls = 0;
    while let Some(next) = cursor.take() {
        calls += 1;
        assert!(calls < 100);
        let page = provider2.list_page(Some(&next), 1).expect("page");
        ids.extend(page.ids.clone());
        for id in &page.ids {
            let meta = provider2.get_metadata(id).expect("meta");
            assert_eq!(&meta.id, id);
        }
        cursor = page.next;
    }
    assert_eq!(ids.len(), 4, "three in INBOX plus one in Archive");
    let unique: HashSet<&String> = ids.iter().collect();
    assert_eq!(unique.len(), 4, "ids never repeat");
    assert!(
        ids.iter().any(|id| id.contains(":11:1")),
        "INBOX validity and uid appear in id"
    );
    assert!(
        ids.iter().any(|id| id.contains(":22:10")),
        "same UID in another folder is a distinct id"
    );
    assert_only_allowed_commands(&server);
}

#[test]
fn sparse_uids_finish_in_few_roundtrips() {
    let messages = vec![
        FakeMessage::new(1, false, b"From: one@example.org\r\n\r\n"),
        FakeMessage::new(4_000_000_000, false, b"From: huge@example.org\r\n\r\n"),
    ];
    let folder = FakeFolder::new("INBOX", 11, messages).with_uidnext(4_000_000_001);
    let server = TestServer::start(vec![folder]);
    let mut provider = provider_for(&server);
    let page = provider.list_page(None, 10).expect("sparse page");
    let mut ids = page.ids.clone();
    let mut cursor = page.next;
    let mut calls = 0;
    while let Some(next) = cursor {
        calls += 1;
        assert!(calls < 20, "sparse traversal must not spin");
        let page = provider.list_page(Some(&next), 10).expect("next");
        ids.extend(page.ids);
        cursor = page.next;
    }
    assert_eq!(ids.len(), 2);
    assert!(ids.iter().any(|id| id.ends_with(":1")));
    assert!(ids.iter().any(|id| id.ends_with(":4000000000")));
    let searches = server
        .commands()
        .iter()
        .filter(|c| c.line.contains("UID SEARCH"))
        .count();
    assert!(searches <= 12, "huge UID gap took {searches} searches");
    assert_only_allowed_commands(&server);
}

#[test]
fn search_answer_for_200k_messages_is_accepted_but_bounded() {
    let server = TestServer::start(vec![FakeFolder::auto("INBOX", 200_000)]);
    let mut provider = provider_for(&server);
    let page = provider.list_page(None, 50).expect("large folder page");
    assert_eq!(page.ids.len(), 50);
    assert!(page.ids[0].ends_with(":1"));
    assert!(page.ids[49].ends_with(":50"));

    let server = TestServer::start(vec![FakeFolder::auto("INBOX", 200_000)]);
    server.state().lock().unwrap().oversized_search = true;
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 50).unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn oversized_line_and_literal_are_malformed() {
    let server = TestServer::start(inbox(vec![]));
    server.state().lock().unwrap().oversized_literal_list = true;
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Malformed
    );

    let server = TestServer::start(vec![FakeFolder::auto("INBOX", 100)]);
    server.state().lock().unwrap().malformed_search = true;
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn folder_filtering_order_and_special_names() {
    let special_name = b"Projects \"Q\" \\ &AOk- Space".to_vec();
    let special = FakeFolder {
        name: special_name.clone(),
        attrs: Vec::new(),
        uidvalidity: 33,
        uidnext: 2,
        messages: vec![FakeMessage::new(
            1,
            false,
            b"From: special@example.org\r\n\r\n",
        )],
        auto_count: None,
        auto_start: 1,
        literal_name: true,
    };
    let folders = vec![
        FakeFolder::new(
            "INBOX",
            11,
            vec![FakeMessage::new(
                1,
                false,
                b"From: inbox@example.org\r\n\r\n",
            )],
        ),
        FakeFolder::new(
            "Archive",
            22,
            vec![FakeMessage::new(
                1,
                false,
                b"From: archive@example.org\r\n\r\n",
            )],
        ),
        special,
        FakeFolder::new(
            "SkipNoSelect",
            44,
            vec![FakeMessage::new(
                1,
                false,
                b"From: skip@example.org\r\n\r\n",
            )],
        )
        .with_attrs(&["\\Noselect"]),
        FakeFolder::new(
            "SkipNonExistent",
            45,
            vec![FakeMessage::new(
                1,
                false,
                b"From: skip@example.org\r\n\r\n",
            )],
        )
        .with_attrs(&["\\NonExistent"]),
        FakeFolder::new(
            "SkipAll",
            46,
            vec![FakeMessage::new(
                1,
                false,
                b"From: skip@example.org\r\n\r\n",
            )],
        )
        .with_attrs(&["\\All"]),
        FakeFolder::new(
            "SkipFlagged",
            47,
            vec![FakeMessage::new(
                1,
                false,
                b"From: skip@example.org\r\n\r\n",
            )],
        )
        .with_attrs(&["\\Flagged"]),
        FakeFolder::new(
            "SkipJunk",
            48,
            vec![FakeMessage::new(
                1,
                false,
                b"From: skip@example.org\r\n\r\n",
            )],
        )
        .with_attrs(&["\\Junk"]),
        FakeFolder::new(
            "SkipTrash",
            49,
            vec![FakeMessage::new(
                1,
                false,
                b"From: skip@example.org\r\n\r\n",
            )],
        )
        .with_attrs(&["\\Trash"]),
        FakeFolder::new(
            "Spam",
            50,
            vec![FakeMessage::new(
                1,
                false,
                b"From: spam@example.org\r\n\r\n",
            )],
        ),
    ];
    let server = TestServer::start_with_state(ServerState::new(folders), vec![HOST]);
    server.state().lock().unwrap().list_alternate = true;
    let mut provider = provider_for(&server);
    let (ids, _) = collect_ids(&mut provider, 1);
    // INBOX, Archive, Projects..., Spam(no special-use flag) count. Six special-use
    // folders are skipped. Order is deterministic: INBOX first, then raw bytes.
    assert_eq!(ids.len(), 4, "unexpected ids: {ids:?}");
    let commands = server.commands();
    for skipped in [
        "SkipNoSelect",
        "SkipNonExistent",
        "SkipAll",
        "SkipFlagged",
        "SkipJunk",
        "SkipTrash",
    ] {
        assert!(
            !commands.iter().any(|c| c.line.contains(skipped)),
            "{skipped} must be skipped"
        );
    }
    assert!(
        commands
            .iter()
            .any(|c| c.line.contains("EXAMINE \"INBOX\""))
    );
    let special_line = commands
        .iter()
        .find(|c| c.line.contains("Projects"))
        .expect("special folder command");
    assert!(
        special_line
            .line
            .contains("Projects \\\"Q\\\" \\\\ &AOk- Space"),
        "quotes and backslashes must be escaped: {}",
        special_line.line
    );
    let mut examine_order: Vec<String> = Vec::new();
    for command in commands.iter().filter(|c| c.line.contains("EXAMINE")) {
        let folder = command
            .line
            .split_once("EXAMINE ")
            .map(|(_, rest)| rest.to_string())
            .unwrap_or_default();
        if examine_order.last() != Some(&folder) {
            examine_order.push(folder);
        }
    }
    // INBOX -> Archive -> Projects... -> Spam is the sorted order.
    assert!(examine_order[0].contains("\"INBOX\""));
    assert!(examine_order[1].contains("\"Archive\""));
    assert!(examine_order[2].contains("Projects"));
    assert!(examine_order[3].contains("\"Spam\""));

    // Reconnect with reversed LIST order still traverses in the same order.
    let server2 = TestServer::start(vec![
        FakeFolder::new(
            "INBOX",
            11,
            vec![FakeMessage::new(
                1,
                false,
                b"From: inbox@example.org\r\n\r\n",
            )],
        ),
        FakeFolder::new(
            "Archive",
            22,
            vec![FakeMessage::new(
                1,
                false,
                b"From: archive@example.org\r\n\r\n",
            )],
        ),
    ]);
    server2.state().lock().unwrap().list_alternate = true;
    let mut p = provider_for(&server2);
    let page = p.list_page(None, 1).expect("p1");
    assert!(page.ids[0].contains(":11:1"));
    drop(p);
    let mut p = provider_for(&server2);
    let mut cursor = page.next;
    let mut ids = page.ids;
    while let Some(next) = cursor {
        let page = p.list_page(Some(&next), 1).expect("p2");
        ids.extend(page.ids);
        for id in &ids {
            p.get_metadata(id).expect("meta");
        }
        cursor = page.next;
    }
    assert_eq!(ids.len(), 2);
    assert!(ids[1].contains(":22:1"));
    assert_only_allowed_commands(&server2);
}

#[test]
fn removed_folder_is_skipped_without_loop_and_uidvalidity_change_expires() {
    let server = TestServer::start(vec![
        FakeFolder::new("INBOX", 11, vec![]),
        FakeFolder::new(
            "Archive",
            22,
            vec![
                FakeMessage::new(1, false, b"From: a1@example.org\r\n\r\n"),
                FakeMessage::new(2, false, b"From: a2@example.org\r\n\r\n"),
            ],
        ),
        FakeFolder::new(
            "Later",
            33,
            vec![FakeMessage::new(
                1,
                false,
                b"From: later@example.org\r\n\r\n",
            )],
        ),
    ]);
    let mut provider = provider_for(&server);
    let page1 = provider.list_page(None, 1).expect("page1");
    assert_eq!(page1.ids.len(), 1);
    assert!(page1.ids[0].contains(":22:1"));
    server.remove_folder("Archive");
    let page2 = provider
        .list_page(page1.next.as_deref(), 1)
        .expect("after removal");
    assert!(page2.ids.iter().any(|id| id.contains(":33:1")));
    let mut cursor = page2.next;
    let mut calls = 0;
    while let Some(next) = cursor {
        calls += 1;
        assert!(calls < 10, "removed folder must not loop");
        let page = provider.list_page(Some(&next), 1).expect("rest");
        cursor = page.next;
    }
    // UIDVALIDITY change expires the cursor.
    let server = TestServer::start(inbox(vec![
        FakeMessage::new(1, false, b"From: a@example.org\r\n\r\n"),
        FakeMessage::new(2, false, b"From: b@example.org\r\n\r\n"),
    ]));
    let mut provider = provider_for(&server);
    let page = provider.list_page(None, 1).expect("page");
    server.set_uidvalidity("INBOX", 12);
    assert_eq!(
        provider.list_page(page.next.as_deref(), 1).unwrap_err(),
        ProviderError::CursorExpired
    );
}

#[test]
fn new_messages_and_new_folders_during_run_do_not_loop() {
    let server = TestServer::start(vec![
        FakeFolder::new(
            "INBOX",
            11,
            vec![FakeMessage::new(1, false, b"From: a@example.org\r\n\r\n")],
        )
        .with_uidnext(2),
        FakeFolder::new(
            "Archive",
            22,
            vec![FakeMessage::new(1, false, b"From: b@example.org\r\n\r\n")],
        ),
    ]);
    let mut provider = provider_for(&server);
    let page1 = provider.list_page(None, 10).expect("first folder");
    assert_eq!(page1.ids.len(), 1);
    // New message arrives with a UID above the fixed round bound; new folder appears.
    server.add_message(
        "INBOX",
        FakeMessage::new(2, false, b"From: new@example.org\r\n\r\n"),
    );
    {
        let shared = server.state();
        let mut state = shared.lock().unwrap();
        state.folders.push(FakeFolder::new(
            "Zeta",
            44,
            vec![FakeMessage::new(1, false, b"From: z@example.org\r\n\r\n")],
        ));
    }
    let mut cursor = page1.next;
    let mut ids = page1.ids;
    let mut calls = 0;
    while let Some(next) = cursor {
        calls += 1;
        assert!(calls < 20);
        let page = provider.list_page(Some(&next), 10).expect("rest");
        ids.extend(page.ids);
        cursor = page.next;
    }
    assert!(
        !ids.iter().any(|id| id.ends_with(":11:2")),
        "a message above the fixed UIDNEXT bound is not part of this round"
    );
    assert!(ids.iter().any(|id| id.contains(":22:1")));
    assert!(ids.iter().any(|id| id.contains(":44:1")));
    assert_eq!(ids.len(), 3);
}

#[test]
fn unsolicited_responses_do_not_corrupt_metadata() {
    let server = TestServer::start(inbox(vec![
        FakeMessage::new(10, false, b"From: Real <real@example.org>\r\n\r\n"),
        FakeMessage::new(20, true, b"From: Seen <seen@example.org>\r\n\r\n"),
    ]));
    server.state().lock().unwrap().unsolicited_fetch = vec![
        "* 9 EXISTS".to_string(),
        "* 1 EXPUNGE".to_string(),
        "* 4 FETCH (FLAGS (\\Seen))".to_string(),
        "* 5 FETCH (UID 999 FLAGS (\\Seen))".to_string(),
    ];
    let mut provider = provider_for(&server);
    let page = provider.list_page(None, 10).expect("page");
    assert_eq!(page.ids.len(), 2);
    let first = provider.get_metadata(&page.ids[0]).expect("first");
    assert_eq!(first.sender.as_deref(), Some("real@example.org"));
    assert_eq!(first.unread, Some(true));
    let second = provider.get_metadata(&page.ids[1]).expect("second");
    assert_eq!(second.sender.as_deref(), Some("seen@example.org"));
    assert_eq!(second.unread, Some(false));
}

#[test]
fn internaldate_timezone_and_unread_flags_and_size() {
    let mut m1 = FakeMessage::new(1, false, b"From: a@example.org\r\n\r\n");
    m1.internaldate = "01-Jan-2026 00:00:00 +0200".to_string();
    m1.size = 4096;
    let mut m2 = FakeMessage::new(2, true, b"From: b@example.org\r\n\r\n");
    m2.internaldate = "30-Dec-2025 15:00:00 -0700".to_string();
    m2.size = 123;
    let mut m3 = FakeMessage::new(3, false, b"From: c@example.org\r\n\r\n");
    m3.internaldate = "01-Jan-1970 00:00:00 +0000".to_string();
    let server = TestServer::start(inbox(vec![m1, m2, m3]));
    let mut provider = provider_for(&server);
    let page = provider.list_page(None, 10).expect("page");
    assert_eq!(page.ids.len(), 3);
    let first = provider.get_metadata(&page.ids[0]).expect("first");
    assert_eq!(first.received, Some(1_767_218_400_000));
    assert_eq!(first.unread, Some(true));
    assert_eq!(first.estimated_bytes, Some(4096));
    let second = provider.get_metadata(&page.ids[1]).expect("second");
    assert_eq!(second.received, Some(1_767_132_000_000));
    assert_eq!(second.unread, Some(false));
    assert_eq!(second.estimated_bytes, Some(123));
    let third = provider.get_metadata(&page.ids[2]).expect("third");
    assert_eq!(third.received, Some(0));
    assert_eq!(third.unread, Some(true));
}

#[test]
fn from_header_rules_match_gmail() {
    let folded = b"From: \"Doe, Jane\" <Jane.Doe@Example.COM>\r\n\r\n";
    let folded_mid = b"From: Jane\r\n <jane@example.com>\r\n\r\n";
    let invalid_utf8 = b"From: \xff\xfe <bad@example.org>\r\n\r\n";
    let multiple = b"From: a@example.org\r\nFrom: b@example.org\r\n\r\n";
    let mut messages = vec![
        FakeMessage::new(1, false, folded.as_slice()),
        FakeMessage::new(2, false, folded_mid.as_slice()),
        FakeMessage::new(3, false, invalid_utf8.as_slice()),
        FakeMessage::new(4, false, multiple.as_slice()),
    ];
    messages.push(FakeMessage::new(
        5,
        false,
        b"From: Doe, Jane <jane@example.com>\r\n\r\n".as_slice(),
    ));
    messages.push(FakeMessage::new(
        6,
        false,
        b"From: \"unterminated <jane@example.com>\r\n\r\n".as_slice(),
    ));
    messages.push(FakeMessage::new(
        7,
        false,
        b"From: jane@example.com trailing\r\n\r\n".as_slice(),
    ));
    let server = TestServer::start(inbox(messages));
    let mut provider = provider_for(&server);
    let page = provider.list_page(None, 10).expect("page");
    let expected = [
        Some("jane.doe@example.com"),
        Some("jane@example.com"),
        None,
        None,
        Some("jane@example.com"),
        None,
        None,
    ];
    for (id, expected) in page.ids.iter().zip(expected) {
        let meta = provider.get_metadata(id).expect("meta");
        assert_eq!(meta.sender.as_deref(), expected, "id {id}");
    }
}

#[test]
fn provider_errors_map_to_s6_categories() {
    for (reply, expected) in [
        (
            "NO [LIMIT] too many requests",
            ProviderError::Quota { retry_after: None },
        ),
        (
            "NO [UNAVAILABLE] temporary",
            ProviderError::Quota { retry_after: None },
        ),
        (
            "NO please try later",
            ProviderError::Quota { retry_after: None },
        ),
        ("BAD malformed search", ProviderError::Malformed),
        ("NO [NONEXISTENT] gone", ProviderError::Malformed),
    ] {
        let server = TestServer::start(inbox(vec![FakeMessage::new(
            1,
            false,
            b"From: a@example.org\r\n\r\n",
        )]));
        server.state().lock().unwrap().search_fail = Some(reply.to_string());
        let mut provider = provider_for(&server);
        assert_eq!(
            provider.list_page(None, 10).unwrap_err(),
            expected,
            "reply {reply}"
        );
    }
    let server = TestServer::start(inbox(vec![FakeMessage::new(
        1,
        false,
        b"From: a@example.org\r\n\r\n",
    )]));
    server.state().lock().unwrap().bye_on_search = true;
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Interrupted
    );

    let server = TestServer::start(inbox(vec![FakeMessage::new(
        1,
        false,
        b"From: a@example.org\r\n\r\n",
    )]));
    server.state().lock().unwrap().bye_on_fetch = true;
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Interrupted
    );

    let server = TestServer::start(inbox(vec![FakeMessage::new(
        1,
        false,
        b"From: a@example.org\r\n\r\n",
    )]));
    server.state().lock().unwrap().hang_on_search = true;
    let mut provider = provider_for_timeout(&server, Duration::from_millis(120));
    let started = Instant::now();
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Interrupted
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "timeout must be short"
    );
}

#[test]
fn network_failure_maps_to_interrupted_and_check_unreachable() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let addr = listener.local_addr().expect("addr");
    drop(listener);
    let mut provider =
        ImapProvider::with_test_endpoint(account(), addr, vec![], Duration::from_millis(200));
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Interrupted
    );
    assert_eq!(
        check_with_test_endpoint(&account(), addr, vec![], Duration::from_millis(200)).unwrap_err(),
        ConnectError::Unreachable
    );
}

#[test]
fn reconnect_after_drop_continues_on_next_call() {
    let server = TestServer::start(inbox(vec![
        FakeMessage::new(1, false, b"From: one@example.org\r\n\r\n"),
        FakeMessage::new(2, false, b"From: two@example.org\r\n\r\n"),
        FakeMessage::new(3, false, b"From: three@example.org\r\n\r\n"),
    ]));
    server.state().lock().unwrap().drop_after_fetch = 1;
    let mut provider = provider_for(&server);
    let page1 = provider.list_page(None, 1).expect("page1");
    assert_eq!(page1.ids.len(), 1);
    let page2 = provider
        .list_page(page1.next.as_deref(), 1)
        .expect("reconnected page");
    assert_eq!(page2.ids.len(), 1);
    assert_ne!(page1.ids[0], page2.ids[0]);
    assert!(server.state().lock().unwrap().connections >= 2);
    assert_only_allowed_commands(&server);
}

#[test]
fn production_endpoint_is_fixed_and_test_endpoint_is_loopback_only() {
    let provider = ImapProvider::new(account());
    assert!(matches!(provider.endpoint, Endpoint::Production));
    assert_eq!(PRODUCTION_PORT, 993);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ImapProvider::with_test_endpoint(
            account(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)), 143),
            vec![],
            Duration::from_millis(10),
        )
    }));
    assert!(result.is_err(), "test endpoint must be loopback only");
}

#[test]
fn full_engine_run_counts_several_folders_and_copies() {
    let copied = FakeMessage::new(1, false, b"From: Copy <copy@example.org>\r\n\r\n");
    let mut seen = FakeMessage::new(2, true, b"From: Seen <seen@example.org>\r\n\r\n");
    seen.size = 2048;
    let folders = vec![
        FakeFolder::new("INBOX", 11, vec![copied.clone(), seen]),
        FakeFolder::new(
            "Archive",
            22,
            vec![
                FakeMessage::new(7, false, b"From: Copy <copy@example.org>\r\n\r\n"),
                FakeMessage::new(8, false, b"From: Archive <archive@example.org>\r\n\r\n"),
            ],
        ),
        FakeFolder::new(
            "Trash",
            33,
            vec![FakeMessage::new(
                1,
                false,
                b"From: trash@example.org\r\n\r\n",
            )],
        )
        .with_attrs(&["\\Trash"]),
        FakeFolder::new(
            "All",
            44,
            vec![FakeMessage::new(1, false, b"From: all@example.org\r\n\r\n")],
        )
        .with_attrs(&["\\All"]),
        FakeFolder::new(
            "Junk",
            55,
            vec![FakeMessage::new(
                1,
                false,
                b"From: junk@example.org\r\n\r\n",
            )],
        )
        .with_attrs(&["\\Junk"]),
        FakeFolder::new(
            "FolderTree",
            66,
            vec![FakeMessage::new(
                1,
                false,
                b"From: tree@example.org\r\n\r\n",
            )],
        )
        .with_attrs(&["\\Noselect"]),
        FakeFolder::new(
            "Spam",
            77,
            vec![FakeMessage::new(
                1,
                false,
                b"From: spam@example.org\r\n\r\n",
            )],
        ),
    ];
    let server = TestServer::start_with_state(ServerState::new(folders), vec![HOST]);
    let dir = std::env::temp_dir().join(format!(
        "mailherd-imap-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db = dir.join("engine.sqlite");
    let engine = Engine::open_with_config(
        &db,
        EngineConfig {
            page_size: 2,
            max_retries: 1,
            retry_waits_ms: vec![10],
            reservation_ttl_ms: 120_000,
        },
    )
    .expect("engine");
    engine
        .add_account("imap", "IMAP", "imap", None)
        .expect("add");
    engine.authorize("imap", None).expect("authorize");
    engine
        .start_inventory("imap", "req", 1_800_000_000_000)
        .expect("start");
    let mut provider = provider_for(&server);
    let mut steps = 0;
    loop {
        steps += 1;
        assert!(steps < 100, "engine run did not finish");
        let report = engine.step("imap", &mut provider, 1_000_000).expect("step");
        if report.complete {
            assert_eq!(report.processed, 5, "INBOX 2 + Archive 2 + Spam(no flag) 1");
            assert_eq!(report.unread, 4);
            assert_eq!(report.read, 1);
            assert_eq!(report.unknown_read, 0);
            assert_eq!(report.senders.get("copy@example.org"), Some(&2));
            assert_eq!(report.threads, 0, "IMAP has no threads");
            assert_eq!(report.excluded_after_cutoff, 0);
            break;
        }
    }
    let report = engine
        .published(&engine.owner_access(), "imap")
        .expect("published")
        .expect("some");
    assert_eq!(report.processed, 5);
    assert_only_allowed_commands(&server);
    drop(provider);
    drop(engine);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Review defect regression tests.
// ---------------------------------------------------------------------------

#[test]
fn malformed_response_drops_session_and_next_call_reconnects() {
    let server = TestServer::start(inbox(vec![
        FakeMessage::new(1, false, b"From: one@example.org\r\n\r\n"),
        FakeMessage::new(2, false, b"From: two@example.org\r\n\r\n"),
        FakeMessage::new(3, false, b"From: three@example.org\r\n\r\n"),
    ]));
    server.state().lock().unwrap().malformed_search = true;
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Malformed
    );
    let after_error = server.commands().len();
    server.state().lock().unwrap().malformed_search = false;
    let page = provider.list_page(None, 2).expect("next call reconnects");
    assert_eq!(page.ids.len(), 2);
    assert!(
        server.state().lock().unwrap().connections >= 2,
        "malformed response must drop the old session"
    );
    assert!(server.commands().len() > after_error);

    // The same invalidation rule applies to get_metadata.
    let folder = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("INBOX");
    let uncached = format!("mh-imap-v1:{folder}:11:3");
    server.state().lock().unwrap().malformed_fetch = true;
    assert_eq!(
        provider.get_metadata(&uncached).unwrap_err(),
        ProviderError::Malformed
    );
    let connections_after_error = server.state().lock().unwrap().connections;
    server.state().lock().unwrap().malformed_fetch = false;
    let metadata = provider
        .get_metadata(&uncached)
        .expect("next metadata call reconnects");
    assert_eq!(metadata.id, uncached);
    assert!(server.state().lock().unwrap().connections > connections_after_error);
}

#[test]
fn incomplete_fetch_answer_for_requested_uid_is_malformed() {
    let server = TestServer::start(inbox(vec![
        FakeMessage::new(1, false, b"From: one@example.org\r\n\r\n"),
        FakeMessage::new(2, false, b"From: two@example.org\r\n\r\n"),
    ]));
    server.state().lock().unwrap().incomplete_fetch_uid = Some(2);
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Malformed
    );

    // A requested UID with no FETCH answer at all is treated as deleted/omitted.
    let server = TestServer::start(inbox(vec![
        FakeMessage::new(1, false, b"From: one@example.org\r\n\r\n"),
        FakeMessage::new(2, false, b"From: two@example.org\r\n\r\n"),
    ]));
    server.state().lock().unwrap().omit_fetch_uid = Some(2);
    let mut provider = provider_for(&server);
    let page = provider
        .list_page(None, 10)
        .expect("missing answer omitted");
    assert_eq!(page.ids.len(), 1);
    assert!(page.ids[0].ends_with(":1"));

    // A complete answer plus an unsolicited extra FETCH (UID n FLAGS ...) is valid.
    let server = TestServer::start(inbox(vec![
        FakeMessage::new(1, false, b"From: one@example.org\r\n\r\n"),
        FakeMessage::new(2, false, b"From: two@example.org\r\n\r\n"),
    ]));
    server.state().lock().unwrap().unsolicited_fetch =
        vec!["* 18 FETCH (UID 1 FLAGS (\\Seen))".to_string()];
    let mut provider = provider_for(&server);
    let page = provider.list_page(None, 10).expect("complete plus extra");
    assert_eq!(page.ids.len(), 2);
    let first = provider.get_metadata(&page.ids[0]).expect("meta");
    assert_eq!(first.unread, Some(true));
}

#[test]
fn unreadable_internaldate_sets_received_none_for_that_message() {
    let mut bad_date = FakeMessage::new(1, false, b"From: bad@example.org\r\n\r\n");
    bad_date.internaldate = "not-a-date".to_string();
    let mut nil_date = FakeMessage::new(2, false, b"From: nil@example.org\r\n\r\n");
    nil_date.internaldate = "NIL".to_string();
    let good_date = FakeMessage::new(3, false, b"From: good@example.org\r\n\r\n");
    let server = TestServer::start(inbox(vec![bad_date, nil_date, good_date]));
    let mut provider = provider_for(&server);
    let page = provider
        .list_page(None, 10)
        .expect("unreadable dates do not fail page");
    assert_eq!(page.ids.len(), 3);
    let first = provider.get_metadata(&page.ids[0]).expect("first");
    assert_eq!(first.received, None);
    assert_eq!(first.sender.as_deref(), Some("bad@example.org"));
    assert_eq!(first.estimated_bytes, Some(1024));
    let second = provider.get_metadata(&page.ids[1]).expect("second");
    assert_eq!(second.received, None);
    assert_eq!(second.sender.as_deref(), Some("nil@example.org"));
    let third = provider.get_metadata(&page.ids[2]).expect("third");
    assert_eq!(third.received, Some(837_596_665_000));
}

#[test]
fn imap4rev2_only_is_unsupported() {
    let server = TestServer::start(inbox(vec![]));
    server.state().lock().unwrap().capabilities = "IMAP4rev2 AUTH=PLAIN ESEARCH".to_string();
    assert_eq!(check_for(&server).unwrap_err(), ConnectError::Unsupported);
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Malformed
    );
}

#[test]
fn command_deadline_stops_endless_untagged_and_drip_and_bounds_logout() {
    let server = TestServer::start(inbox(vec![FakeMessage::new(
        1,
        false,
        b"From: one@example.org\r\n\r\n",
    )]));
    server.state().lock().unwrap().endless_untagged_search = true;
    let mut provider = provider_for_timeout(&server, Duration::from_millis(50));
    let started = Instant::now();
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Interrupted
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "endless untagged answers must hit the command deadline"
    );

    let server = TestServer::start(inbox(vec![FakeMessage::new(
        1,
        false,
        b"From: one@example.org\r\n\r\n",
    )]));
    server.state().lock().unwrap().drip_on_search = true;
    let mut provider = provider_for_timeout(&server, Duration::from_millis(50));
    let started = Instant::now();
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Interrupted
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "dripping bytes must hit the command deadline"
    );

    let server = TestServer::start(inbox(vec![]));
    server.state().lock().unwrap().endless_untagged_on_logout = true;
    let started = Instant::now();
    check_with_test_endpoint(
        &account(),
        server.addr,
        vec![server.cert_der.clone()],
        Duration::from_millis(200),
    )
    .expect("logout deadline is best effort");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "logout must have a shorter bounded deadline"
    );
    assert!(server.commands().iter().any(|c| c.line.contains("LOGOUT")));
}

#[test]
fn one_list_per_list_page_with_many_empty_folders() {
    let mut folders = vec![FakeFolder::new("INBOX", 11, vec![]).with_uidnext(1)];
    for index in 0..49 {
        folders.push(
            FakeFolder::new(&format!("Empty{index:02}"), 100 + index, vec![]).with_uidnext(1),
        );
    }
    let server = TestServer::start(folders);
    let mut provider = provider_for(&server);
    let page = provider.list_page(None, 10).expect("empty traversal");
    assert!(page.ids.is_empty());
    assert_eq!(page.next, None);
    let list_calls = server
        .commands()
        .iter()
        .filter(|command| command.line.contains(" LIST "))
        .count();
    assert_eq!(list_calls, 1, "LIST must happen at most once per list_page");
}

#[test]
fn inbox_unopenable_is_an_error_inuse_is_interrupted_and_denied_folder_is_skipped() {
    // INBOX absent: never skipped to later folders.
    let server = TestServer::start(vec![FakeFolder::new(
        "Archive",
        22,
        vec![FakeMessage::new(
            1,
            false,
            b"From: archive@example.org\r\n\r\n",
        )],
    )]);
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Malformed
    );

    // EXAMINE NO [INUSE] is transient, not Missing.
    let server = TestServer::start(inbox(vec![FakeMessage::new(
        1,
        false,
        b"From: inbox@example.org\r\n\r\n",
    )]));
    server.state().lock().unwrap().examine_inuse = true;
    let mut provider = provider_for(&server);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Interrupted
    );

    // Another listed folder refused by EXAMINE is left out; INBOX still counts.
    let server = TestServer::start(vec![
        FakeFolder::new(
            "INBOX",
            11,
            vec![FakeMessage::new(
                1,
                false,
                b"From: inbox@example.org\r\n\r\n",
            )],
        ),
        FakeFolder::new(
            "Shared",
            22,
            vec![FakeMessage::new(
                1,
                false,
                b"From: shared@example.org\r\n\r\n",
            )],
        ),
    ]);
    server
        .state()
        .lock()
        .unwrap()
        .examine_denied
        .push(b"Shared".to_vec());
    let mut provider = provider_for(&server);
    let (ids, _) = collect_ids(&mut provider, 10);
    assert_eq!(ids.len(), 1);
    assert!(ids[0].contains(":11:1"));
}

#[test]
fn special_use_extended_list_is_requested_and_parsed() {
    let server = TestServer::start(vec![
        FakeFolder::new(
            "INBOX",
            11,
            vec![FakeMessage::new(
                1,
                false,
                b"From: inbox@example.org\r\n\r\n",
            )],
        ),
        FakeFolder::new(
            "Spam",
            22,
            vec![FakeMessage::new(
                1,
                false,
                b"From: spam@example.org\r\n\r\n",
            )],
        ),
    ]);
    {
        let shared = server.state();
        let mut state = shared.lock().unwrap();
        state.capabilities_post_auth =
            Some("IMAP4rev1 LIST-EXTENDED SPECIAL-USE AUTH=PLAIN".to_string());
        state
            .special_use_roles
            .push((b"Spam".to_vec(), "\\Junk".to_string()));
    }
    let mut provider = provider_for(&server);
    let (ids, _) = collect_ids(&mut provider, 10);
    assert_eq!(ids.len(), 1, "Spam must be skipped via SPECIAL-USE");
    assert!(ids[0].contains(":11:1"));
    let commands = server.commands();
    let capability_count = commands
        .iter()
        .filter(|command| command.line.contains(" CAPABILITY"))
        .count();
    assert!(
        capability_count >= 2,
        "CAPABILITY must be asked again after login"
    );
    assert!(
        commands.iter().any(|command| {
            command
                .line
                .contains("LIST \"\" \"*\" RETURN (SPECIAL-USE)")
        }),
        "extended LIST must request SPECIAL-USE"
    );
}

#[test]
fn login_non_ascii_uses_authenticate_plain_and_login_text_retry_rules() {
    let server = TestServer::start(inbox(vec![]));
    {
        let shared = server.state();
        let mut state = shared.lock().unwrap();
        state.username = "usér@example.org".to_string();
        state.password = "clavé-ñ".to_string();
    }
    let non_ascii = ImapAccount::new(HOST, "usér@example.org", "clavé-ñ").expect("account");
    check_with_test_endpoint(
        &non_ascii,
        server.addr,
        vec![server.cert_der.clone()],
        Duration::from_secs(2),
    )
    .expect("non-ascii login via AUTHENTICATE PLAIN");
    let commands = server.commands();
    assert!(
        commands
            .iter()
            .any(|c| c.line.contains("AUTHENTICATE PLAIN"))
    );
    assert!(!commands.iter().any(|c| c.line.contains(" LOGIN ")));

    let server = TestServer::start(inbox(vec![]));
    server.state().lock().unwrap().capabilities = "IMAP4rev1".to_string();
    let error = check_with_test_endpoint(
        &non_ascii,
        server.addr,
        vec![server.cert_der.clone()],
        Duration::from_secs(2),
    )
    .unwrap_err();
    assert_eq!(error, ConnectError::Unsupported);

    for (reply, expected) in [
        (
            "NO Temporarily overloaded",
            ProviderError::Quota { retry_after: None },
        ),
        (
            "NO SIMULTANEOUS session limit",
            ProviderError::Quota { retry_after: None },
        ),
        ("NO too many failed login attempts", ProviderError::Revoked),
    ] {
        let server = TestServer::start(inbox(vec![]));
        server.state().lock().unwrap().login_fail = Some(reply.to_string());
        let mut provider = provider_for(&server);
        assert_eq!(
            provider.list_page(None, 10).unwrap_err(),
            expected,
            "reply {reply}"
        );
    }
}

#[test]
fn tls_alert_during_handshake_is_unsupported() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = thread::spawn(move || {
        if let Ok((mut sock, _)) = listener.accept() {
            let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
            let mut greeting = [0u8; 2048];
            let _ = sock.read(&mut greeting);
            // TLS fatal alert record: handshake_failure (40).
            let _ = sock.write_all(&[0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28]);
            let _ = sock.flush();
        }
    });
    let error =
        check_with_test_endpoint(&account(), addr, Vec::new(), Duration::from_secs(2)).unwrap_err();
    let _ = handle.join();
    assert_eq!(error, ConnectError::Unsupported);
}

// ---------------------------------------------------------------------------
// Advisory regression tests.
// ---------------------------------------------------------------------------

fn start_dripping_handshake_server(drip_for: Duration) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = thread::spawn(move || {
        if let Ok((mut sock, _)) = listener.accept() {
            let _ = sock.set_write_timeout(Some(Duration::from_millis(100)));
            // Complete-looking TLS handshake record header claiming 512 payload bytes,
            // then drip payload bytes too slowly for the record to finish.
            let _ = sock.write_all(&[0x16, 0x03, 0x03, 0x02, 0x00]);
            let _ = sock.flush();
            let start = Instant::now();
            while start.elapsed() < drip_for {
                if sock.write_all(&[0]).is_err() {
                    break;
                }
                let _ = sock.flush();
                thread::sleep(Duration::from_millis(5));
            }
        }
    });
    (addr, handle)
}

#[test]
fn handshake_dripping_bytes_hit_overall_deadline() {
    let server = TestServer::start(inbox(vec![]));
    let (addr, handle) = start_dripping_handshake_server(Duration::from_millis(700));
    let started = Instant::now();
    let mut provider =
        ImapProvider::with_test_endpoint(account(), addr, Vec::new(), Duration::from_millis(50));
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Interrupted
    );
    let elapsed = started.elapsed();
    let _ = handle.join();
    assert!(
        elapsed < Duration::from_millis(500),
        "handshake deadline should fire early, took {elapsed:?}"
    );
    drop(server);

    let (addr, handle) = start_dripping_handshake_server(Duration::from_millis(700));
    let started = Instant::now();
    let error = check_with_test_endpoint(&account(), addr, Vec::new(), Duration::from_millis(50))
        .unwrap_err();
    let elapsed = started.elapsed();
    let _ = handle.join();
    assert_eq!(error, ConnectError::Unreachable);
    assert!(
        elapsed < Duration::from_millis(500),
        "check handshake deadline should fire early, took {elapsed:?}"
    );
}

#[test]
fn bye_autologout_on_existing_session_is_retried_once_transparently() {
    let server = TestServer::start(inbox(vec![
        FakeMessage::new(1, false, b"From: one@example.org\r\n\r\n"),
        FakeMessage::new(2, false, b"From: two@example.org\r\n\r\n"),
    ]));
    let mut provider = provider_for(&server);
    let page1 = provider.list_page(None, 1).expect("page1");
    assert_eq!(page1.ids.len(), 1);
    server.state().lock().unwrap().bye_once_on_search = true;
    let page2 = provider
        .list_page(page1.next.as_deref(), 1)
        .expect("autologout retried");
    assert_eq!(page2.ids.len(), 1);
    assert!(page2.ids[0].ends_with(":2"));
    assert!(server.state().lock().unwrap().connections >= 2);

    let fresh = TestServer::start(inbox(vec![FakeMessage::new(
        1,
        false,
        b"From: one@example.org\r\n\r\n",
    )]));
    fresh.state().lock().unwrap().bye_on_search = true;
    let mut provider = provider_for(&fresh);
    assert_eq!(
        provider.list_page(None, 10).unwrap_err(),
        ProviderError::Interrupted
    );
    assert_eq!(
        fresh.state().lock().unwrap().connections,
        1,
        "BYE on a fresh connection must not loop"
    );
}

#[test]
fn dense_range_after_gap_recovers_with_capped_windows() {
    let folder = FakeFolder::new(
        "INBOX",
        11,
        vec![FakeMessage::new(1, false, b"From: one@example.org\r\n\r\n")],
    )
    .with_uidnext(3_260_001)
    .with_auto_range(3_000_000, 3_260_000);
    let server = TestServer::start(vec![folder]);
    let mut provider = provider_for(&server);
    let page1 = provider.list_page(None, 1).expect("page1");
    assert_eq!(page1.ids.len(), 1);
    assert!(page1.ids[0].ends_with(":1"));
    // The next search window grows over the gap and hits more than the search
    // result limit; the provider must reconnect, re-EXAMINE, and cap windows.
    let page2 = provider
        .list_page(page1.next.as_deref(), 1)
        .expect("page after dense recovery");
    assert_eq!(page2.ids.len(), 1);
    assert!(
        page2.ids[0].ends_with(":3000000"),
        "unexpected id {}",
        page2.ids[0]
    );
    assert!(server.state().lock().unwrap().connections >= 2);
    assert_only_allowed_commands(&server);
}
