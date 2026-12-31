//! TLS transport, command construction and bounded response framing.
//!
//! Only the commands represented by [`Command`] can be encoded; this is how
//! the read-only wire surface (S1) is enforced by construction.

use crate::parse::{
    CodeKind, Fetched, FolderListing, ParsedResponse, RespCode, Status, Tagged, parse_response,
};
use crate::{
    Endpoint, ImapAccount, MAX_FOLDERS, MAX_LITERAL_BYTES, MAX_RESPONSE_BYTES, MAX_SEARCH_RESULTS,
    PRODUCTION_PORT, WireError,
};
use base64::Engine as _;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(90);
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_COMMAND_BYTES: usize = 64 * 1024;
const MAX_LINE_BYTES: usize = MAX_RESPONSE_BYTES;

pub(crate) struct ExamineInfo {
    pub uidvalidity: u32,
    pub uidnext: u32,
}

pub(crate) enum ExamineOutcome {
    ReadOnly(ExamineInfo),
    ReadWrite,
    Missing,
}

pub(crate) struct Session {
    stream: rustls::StreamOwned<rustls::ClientConnection, TcpStream>,
    buf: Vec<u8>,
    pos: usize,
    next_tag: u32,
    command_timeout: Duration,
    logout_timeout: Duration,
    deadline: Option<Instant>,
    list_special_use: bool,
}

enum Command<'a> {
    Capability,
    Login { user: &'a str, password: &'a str },
    AuthenticatePlain,
    List { special_use: bool },
    Examine(&'a [u8]),
    UidFetch(&'a str),
    UidSearch(u32, u32),
    Logout,
}

fn push_quoted(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), WireError> {
    if bytes.len() > 4096 {
        return Err(WireError::InvalidInput);
    }
    out.push(b'"');
    for &byte in bytes {
        match byte {
            0 | b'\r' | b'\n' => return Err(WireError::InvalidInput),
            b'"' | b'\\' => {
                out.push(b'\\');
                out.push(byte);
            }
            other => out.push(other),
        }
    }
    out.push(b'"');
    Ok(())
}

fn encode_command(tag: &str, command: &Command<'_>) -> Result<Vec<u8>, WireError> {
    let mut out = Vec::new();
    out.extend_from_slice(tag.as_bytes());
    out.push(b' ');
    match command {
        Command::Capability => out.extend_from_slice(b"CAPABILITY"),
        Command::Login { user, password } => {
            out.extend_from_slice(b"LOGIN ");
            push_quoted(&mut out, user.as_bytes())?;
            out.push(b' ');
            push_quoted(&mut out, password.as_bytes())?;
        }
        Command::AuthenticatePlain => out.extend_from_slice(b"AUTHENTICATE PLAIN"),
        Command::List { special_use } => {
            if *special_use {
                out.extend_from_slice(b"LIST \"\" \"*\" RETURN (SPECIAL-USE)");
            } else {
                out.extend_from_slice(b"LIST \"\" \"*\"");
            }
        }
        Command::Examine(folder) => {
            out.extend_from_slice(b"EXAMINE ");
            push_quoted(&mut out, folder)?;
        }
        Command::UidFetch(set) => {
            out.extend_from_slice(b"UID FETCH ");
            out.extend_from_slice(set.as_bytes());
            out.extend_from_slice(
                b" (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM)])",
            );
        }
        Command::UidSearch(lo, hi) => {
            out.extend_from_slice(format!("UID SEARCH UID {lo}:{hi}").as_bytes());
        }
        Command::Logout => out.extend_from_slice(b"LOGOUT"),
    }
    out.extend_from_slice(b"\r\n");
    if out.len() > MAX_COMMAND_BYTES {
        return Err(WireError::Malformed);
    }
    Ok(out)
}

fn map_runtime_io(error: std::io::Error) -> WireError {
    match error.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => WireError::Interrupted,
        std::io::ErrorKind::UnexpectedEof
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::BrokenPipe
        | std::io::ErrorKind::NotConnected => WireError::ConnectionClosed,
        _ => WireError::Interrupted,
    }
}

fn map_connect_io(error: std::io::Error) -> WireError {
    if let Some(inner) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        return match inner {
            rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented => {
                WireError::CertificateRejected
            }
            rustls::Error::AlertReceived(_) => WireError::Unsupported,
            _ => WireError::Malformed,
        };
    }
    WireError::Unreachable
}

impl Session {
    fn connect(account: &ImapAccount, endpoint: &Endpoint) -> Result<Session, WireError> {
        let timeout;
        let command_timeout;
        let logout_timeout;
        let addresses: Vec<SocketAddr>;
        let roots = match endpoint {
            Endpoint::Production => {
                timeout = IO_TIMEOUT;
                command_timeout = COMMAND_TIMEOUT;
                logout_timeout = LOGOUT_TIMEOUT;
                let resolved = (account.host(), PRODUCTION_PORT)
                    .to_socket_addrs()
                    .map_err(|_| WireError::Unreachable)?;
                addresses = resolved.take(8).collect();
                if addresses.is_empty() {
                    return Err(WireError::Unreachable);
                }
                rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
            }
            #[cfg(test)]
            Endpoint::Test {
                addr,
                roots,
                timeout: test_timeout,
            } => {
                timeout = *test_timeout;
                command_timeout = test_timeout
                    .saturating_mul(4)
                    .max(Duration::from_millis(100));
                logout_timeout = test_timeout
                    .saturating_mul(2)
                    .min(Duration::from_millis(300))
                    .max(Duration::from_millis(50));
                addresses = vec![*addr];
                let mut store = rustls::RootCertStore::empty();
                for der in roots {
                    store
                        .add(rustls::pki_types::CertificateDer::from(der.clone()))
                        .map_err(|_| WireError::CertificateRejected)?;
                }
                store
            }
        };
        let connect_timeout = if matches!(endpoint, Endpoint::Production) {
            CONNECT_TIMEOUT
        } else {
            timeout
        };
        let mut tcp = None;
        for address in addresses {
            if let Ok(stream) = TcpStream::connect_timeout(&address, connect_timeout) {
                tcp = Some(stream);
                break;
            }
        }
        let tcp = tcp.ok_or(WireError::Unreachable)?;
        let _ = tcp.set_read_timeout(Some(timeout));
        let _ = tcp.set_write_timeout(Some(timeout));
        let _ = tcp.set_nodelay(true);
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .map_err(|_| WireError::Malformed)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let server_name = rustls::pki_types::ServerName::try_from(account.host().to_string())
            .map_err(|_| WireError::InvalidInput)?;
        let mut connection = rustls::ClientConnection::new(Arc::new(config), server_name)
            .map_err(|_| WireError::CertificateRejected)?;
        connection.set_buffer_limit(Some(MAX_RESPONSE_BYTES + 128 * 1024));
        let mut tcp = tcp;
        loop {
            match connection.complete_io(&mut tcp) {
                Ok(_) if !connection.is_handshaking() => break,
                Ok(_) => {}
                Err(error) => return Err(map_connect_io(error)),
            }
        }
        Ok(Session {
            stream: rustls::StreamOwned::new(connection, tcp),
            buf: Vec::new(),
            pos: 0,
            next_tag: 0,
            command_timeout,
            logout_timeout,
            deadline: None,
            list_special_use: false,
        })
    }

    fn map_rustls_read(error: std::io::Error) -> WireError {
        if let Some(inner) = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        {
            return match inner {
                rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented => {
                    WireError::CertificateRejected
                }
                _ => WireError::Malformed,
            };
        }
        map_runtime_io(error)
    }

    fn check_deadline(&self) -> Result<(), WireError> {
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            Err(WireError::Interrupted)
        } else {
            Ok(())
        }
    }

    fn set_deadline(&mut self, timeout: Duration) {
        self.deadline = Some(Instant::now() + timeout);
    }

    fn read_byte(&mut self) -> Result<u8, WireError> {
        loop {
            self.check_deadline()?;
            if self.pos < self.buf.len() {
                let byte = self.buf[self.pos];
                self.pos += 1;
                return Ok(byte);
            }
            self.buf.clear();
            self.pos = 0;
            let mut tmp = [0u8; 8192];
            match self.stream.read(&mut tmp) {
                Ok(0) => return Err(WireError::ConnectionClosed),
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Err(WireError::Interrupted);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(Self::map_rustls_read(error)),
            }
        }
    }

    fn trailing_literal_len(line: &[u8]) -> Result<Option<usize>, WireError> {
        if line.last() != Some(&b'}') {
            return Ok(None);
        }
        let Some(open) = line.iter().rposition(|byte| *byte == b'{') else {
            return Ok(None);
        };
        let content = &line[open + 1..line.len() - 1];
        if content.is_empty() || !content.iter().all(|byte| byte.is_ascii_digit()) {
            return Ok(None);
        }
        let text = std::str::from_utf8(content).map_err(|_| WireError::Malformed)?;
        let length: usize = text.parse().map_err(|_| WireError::Malformed)?;
        Ok(Some(length))
    }

    fn read_response(&mut self) -> Result<Vec<u8>, WireError> {
        self.check_deadline()?;
        let mut out = Vec::new();
        let mut segment_start = 0usize;
        loop {
            loop {
                let byte = self.read_byte()?;
                out.push(byte);
                let segment_len = out.len().saturating_sub(segment_start);
                if segment_len > MAX_LINE_BYTES || out.len() > MAX_RESPONSE_BYTES {
                    return Err(WireError::Malformed);
                }
                if byte == b'\n' {
                    if out.len() < segment_start + 2 || out[out.len() - 2] != b'\r' {
                        return Err(WireError::Malformed);
                    }
                    let line_end = out.len() - 2;
                    let line = &out[segment_start..line_end];
                    match Self::trailing_literal_len(line)? {
                        Some(length) => {
                            if length > MAX_LITERAL_BYTES
                                || out.len().saturating_add(length) > MAX_RESPONSE_BYTES
                            {
                                return Err(WireError::Malformed);
                            }
                            for _ in 0..length {
                                let literal = self.read_byte()?;
                                out.push(literal);
                            }
                            segment_start = out.len();
                            break;
                        }
                        None => return Ok(out),
                    }
                }
            }
        }
    }

    fn write_line(&mut self, bytes: &[u8]) -> Result<(), WireError> {
        self.stream.write_all(bytes).map_err(map_runtime_io)?;
        self.stream.flush().map_err(map_runtime_io)?;
        Ok(())
    }

    fn next_tag(&mut self) -> String {
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        format!("A{:04}", self.next_tag)
    }

    fn send_command_with_timeout(
        &mut self,
        command: Command<'_>,
        timeout: Duration,
    ) -> Result<String, WireError> {
        let tag = self.next_tag();
        let encoded = Zeroizing::new(encode_command(&tag, &command)?);
        self.set_deadline(timeout);
        self.write_line(&encoded)?;
        Ok(tag)
    }

    fn send_command(&mut self, command: Command<'_>) -> Result<String, WireError> {
        self.send_command_with_timeout(command, self.command_timeout)
    }

    fn read_tagged<F>(&mut self, tag: &str, mut on_untagged: F) -> Result<Tagged, WireError>
    where
        F: FnMut(ParsedResponse) -> Result<(), WireError>,
    {
        loop {
            let raw = self.read_response()?;
            match parse_response(&raw)? {
                ParsedResponse::Tagged(tagged) => {
                    if tagged.tag != tag.as_bytes() {
                        return Err(WireError::Malformed);
                    }
                    return Ok(tagged);
                }
                ParsedResponse::Continue => return Err(WireError::Malformed),
                ParsedResponse::UntaggedStatus {
                    status: Status::Bye,
                    ..
                } => return Err(WireError::Interrupted),
                other => on_untagged(other)?,
            }
        }
    }

    pub(crate) fn read_greeting(&mut self) -> Result<bool, WireError> {
        self.set_deadline(self.command_timeout);
        self.set_deadline(self.command_timeout);
        let raw = self.read_response()?;
        match parse_response(&raw)? {
            ParsedResponse::UntaggedStatus {
                status: Status::Ok, ..
            } => Ok(false),
            ParsedResponse::UntaggedStatus {
                status: Status::PreAuth,
                ..
            } => Ok(true),
            ParsedResponse::UntaggedStatus {
                status: Status::Bye,
                ..
            } => Err(WireError::Interrupted),
            _ => Err(WireError::Malformed),
        }
    }

    pub(crate) fn capability(&mut self) -> Result<Vec<Vec<u8>>, WireError> {
        let tag = self.send_command(Command::Capability)?;
        let mut caps = Vec::new();
        let tagged = self.read_tagged(&tag, |response| {
            if let ParsedResponse::Capability(mut tokens) = response {
                if caps.len().saturating_add(tokens.len()) > 256 {
                    return Err(WireError::Malformed);
                }
                caps.append(&mut tokens);
            }
            Ok(())
        })?;
        check_tagged(tagged, false)?;
        Ok(caps)
    }

    pub(crate) fn login(&mut self, user: &str, password: &str) -> Result<(), WireError> {
        let tag = self.send_command(Command::Login { user, password })?;
        let tagged = self.read_tagged(&tag, |_| Ok(()))?;
        check_tagged(tagged, true)
    }

    pub(crate) fn authenticate_plain(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<(), WireError> {
        let tag = self.send_command(Command::AuthenticatePlain)?;
        // Wait for the synchronising continuation before sending the SASL payload.
        loop {
            let raw = self.read_response()?;
            match parse_response(&raw)? {
                ParsedResponse::Continue => break,
                ParsedResponse::Tagged(tagged) => {
                    if tagged.tag != tag.as_bytes() {
                        return Err(WireError::Malformed);
                    }
                    return check_tagged(tagged, true);
                }
                ParsedResponse::UntaggedStatus {
                    status: Status::Bye,
                    ..
                } => return Err(WireError::Interrupted),
                _ => {}
            }
        }
        let mut payload = Zeroizing::new(Vec::new());
        payload.push(0);
        payload.extend_from_slice(user.as_bytes());
        payload.push(0);
        payload.extend_from_slice(password.as_bytes());
        let encoded = zeroize::Zeroizing::new(
            base64::engine::general_purpose::STANDARD
                .encode(&payload)
                .into_bytes(),
        );
        let mut line = Zeroizing::new(encoded.to_vec());
        line.extend_from_slice(b"\r\n");
        self.write_line(&line)?;
        let tagged = self.read_tagged(&tag, |_| Ok(()))?;
        check_tagged(tagged, true)
    }

    pub(crate) fn list(&mut self) -> Result<Vec<FolderListing>, WireError> {
        let special_use = self.list_special_use;
        let tag = self.send_command(Command::List { special_use })?;
        let mut folders = Vec::new();
        let tagged = self.read_tagged(&tag, |response| {
            if let ParsedResponse::List(listing) = response {
                if folders.len() >= MAX_FOLDERS {
                    return Err(WireError::Malformed);
                }
                folders.push(listing);
            }
            Ok(())
        })?;
        check_tagged(tagged, false)?;
        Ok(folders)
    }

    pub(crate) fn examine(&mut self, folder: &[u8]) -> Result<ExamineOutcome, WireError> {
        let tag = self.send_command(Command::Examine(folder))?;
        let mut uidvalidity = None;
        let mut uidnext = None;
        let mut read_only = false;
        let mut read_write = false;
        let tagged = self.read_tagged(&tag, |response| {
            if let ParsedResponse::UntaggedStatus { code, .. } = response {
                record_examine_code(
                    code,
                    &mut uidvalidity,
                    &mut uidnext,
                    &mut read_only,
                    &mut read_write,
                );
            }
            Ok(())
        })?;
        record_examine_code(
            tagged.code,
            &mut uidvalidity,
            &mut uidnext,
            &mut read_only,
            &mut read_write,
        );
        if tagged.status == Status::Ok {
            if read_write || !read_only {
                return Ok(ExamineOutcome::ReadWrite);
            }
            let uidvalidity = uidvalidity.ok_or(WireError::Malformed)?;
            let uidnext = uidnext.ok_or(WireError::Malformed)?;
            if uidvalidity == 0 {
                return Err(WireError::Malformed);
            }
            return Ok(ExamineOutcome::ReadOnly(ExamineInfo {
                uidvalidity,
                uidnext,
            }));
        }
        if tagged.status == Status::No {
            if matches!(
                tagged.code.kind,
                Some(
                    CodeKind::Limit
                        | CodeKind::Unavailable
                        | CodeKind::OverQuota
                        | CodeKind::InUse
                        | CodeKind::AuthenticationFailed
                        | CodeKind::PrivacyRequired
                        | CodeKind::AuthorizationFailed
                )
            ) || tagged.try_later
            {
                check_tagged(tagged, false)?;
                return Err(WireError::Malformed);
            }
            if matches!(tagged.code.kind, Some(CodeKind::ServerBug)) {
                return Err(WireError::Malformed);
            }
            return Ok(ExamineOutcome::Missing);
        }
        check_tagged(tagged, false)?;
        Err(WireError::Malformed)
    }

    pub(crate) fn uid_search(&mut self, lo: u32, hi: u32) -> Result<Vec<u32>, WireError> {
        let tag = self.send_command(Command::UidSearch(lo, hi))?;
        let mut results = Vec::new();
        let tagged = self.read_tagged(&tag, |response| {
            if let ParsedResponse::Search(mut list) = response {
                if results.len().saturating_add(list.len()) > MAX_SEARCH_RESULTS {
                    return Err(WireError::Malformed);
                }
                results.append(&mut list);
            }
            Ok(())
        })?;
        check_tagged(tagged, false)?;
        results.sort_unstable();
        results.dedup();
        Ok(results)
    }

    pub(crate) fn uid_fetch(
        &mut self,
        set: &str,
        requested: &[u32],
    ) -> Result<Vec<Fetched>, WireError> {
        let tag = self.send_command(Command::UidFetch(set))?;
        let mut records = Vec::new();
        let mut answered: HashSet<u32> = HashSet::new();
        let mut completed: HashSet<u32> = HashSet::new();
        let tagged = self.read_tagged(&tag, |response| {
            if let ParsedResponse::Fetch(record) = response
                && let Some(uid) = record.uid
                && requested.contains(&uid)
            {
                answered.insert(uid);
                if let Some(complete) = record.complete {
                    completed.insert(uid);
                    records.push(complete);
                }
            }
            Ok(())
        })?;
        check_tagged(tagged, false)?;
        for uid in requested {
            if answered.contains(uid) && !completed.contains(uid) {
                return Err(WireError::Malformed);
            }
        }
        Ok(records)
    }

    pub(crate) fn logout(&mut self) {
        let timeout = self.logout_timeout;
        let Ok(tag) = self.send_command_with_timeout(Command::Logout, timeout) else {
            return;
        };
        while let Ok(raw) = self.read_response() {
            match parse_response(&raw) {
                Ok(ParsedResponse::Tagged(tagged)) if tagged.tag == tag.as_bytes() => break,
                Ok(ParsedResponse::UntaggedStatus {
                    status: Status::Bye,
                    ..
                }) => continue,
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        self.deadline = None;
    }
}

fn record_examine_code(
    code: RespCode,
    uidvalidity: &mut Option<u32>,
    uidnext: &mut Option<u32>,
    read_only: &mut bool,
    read_write: &mut bool,
) {
    match code.kind {
        Some(CodeKind::ReadOnly) => *read_only = true,
        Some(CodeKind::ReadWrite) => *read_write = true,
        Some(CodeKind::UidValidity) => {
            if let Some(number) = code.number {
                *uidvalidity = Some(number);
            }
        }
        Some(CodeKind::UidNext) => {
            if let Some(number) = code.number {
                *uidnext = Some(number);
            }
        }
        _ => {}
    }
}

fn check_tagged(tagged: Tagged, login: bool) -> Result<(), WireError> {
    match tagged.status {
        Status::Ok => Ok(()),
        Status::No | Status::Bad => {
            if matches!(tagged.code.kind, Some(CodeKind::InUse)) {
                return Err(WireError::Interrupted);
            }
            if matches!(
                tagged.code.kind,
                Some(CodeKind::Limit | CodeKind::Unavailable | CodeKind::OverQuota)
            ) || tagged.try_later
            {
                return Err(WireError::Quota);
            }
            if matches!(
                tagged.code.kind,
                Some(
                    CodeKind::AuthenticationFailed
                        | CodeKind::PrivacyRequired
                        | CodeKind::AuthorizationFailed
                )
            ) {
                return Err(WireError::LoginRejected);
            }
            if login && tagged.status == Status::No {
                return Err(WireError::LoginRejected);
            }
            if matches!(
                tagged.code.kind,
                Some(CodeKind::NonExistent) | Some(CodeKind::TryCreate)
            ) {
                return Err(WireError::FolderMissing);
            }
            Err(WireError::Malformed)
        }
        _ => Err(WireError::Malformed),
    }
}

fn has_capability(caps: &[Vec<u8>], wanted: &[u8]) -> bool {
    caps.iter().any(|cap| cap.eq_ignore_ascii_case(wanted))
}

pub(crate) fn connect_and_login(
    account: &ImapAccount,
    endpoint: &Endpoint,
) -> Result<Session, WireError> {
    let mut session = Session::connect(account, endpoint)?;
    let preauthenticated = session.read_greeting()?;
    let mut caps = session.capability()?;
    if !has_capability(&caps, b"IMAP4rev1") {
        return Err(WireError::Unsupported);
    }
    if !preauthenticated {
        let login_disabled = has_capability(&caps, b"LOGINDISABLED");
        let auth_plain = has_capability(&caps, b"AUTH=PLAIN");
        let non_ascii = !account.username().is_ascii() || !account.password.expose().is_ascii();
        if login_disabled || non_ascii {
            if !auth_plain {
                return Err(WireError::Unsupported);
            }
            session.authenticate_plain(account.username(), account.password.expose())?;
        } else {
            session.login(account.username(), account.password.expose())?;
        }
        caps = session.capability()?;
        if !has_capability(&caps, b"IMAP4rev1") {
            return Err(WireError::Unsupported);
        }
    }
    session.list_special_use =
        has_capability(&caps, b"LIST-EXTENDED") && has_capability(&caps, b"SPECIAL-USE");
    Ok(session)
}
