//! Bounded parser for the subset of IMAP responses this connector uses.
//!
//! A small tokenizer is used instead of `imap-proto`: the latter needs a fully
//! assembled logical response, decodes mailbox names through lossy UTF-8 (which
//! would corrupt opaque modified UTF-7 bytes), and has panic paths on crafted
//! input (for example `INTERNALDATE NIL` and non-UTF-8 METADATA literals).
//! The tokenizer here only accepts the fields requested by this connector,
//! preserves mailbox names as raw bytes, and enforces every size limit before
//! allocating.

use crate::{MAX_FOLDER_NAME_BYTES, MAX_LITERAL_BYTES, MAX_SEARCH_RESULTS, WireError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    No,
    Bad,
    PreAuth,
    Bye,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodeKind {
    ReadOnly,
    ReadWrite,
    UidValidity,
    UidNext,
    AuthenticationFailed,
    PrivacyRequired,
    AuthorizationFailed,
    NonExistent,
    TryCreate,
    Limit,
    Unavailable,
    OverQuota,
    ServerBug,
    InUse,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RespCode {
    pub kind: Option<CodeKind>,
    pub number: Option<u32>,
}

#[derive(Debug)]
pub(crate) struct Tagged {
    pub tag: Vec<u8>,
    pub status: Status,
    pub code: RespCode,
    pub try_later: bool,
}

#[derive(Debug)]
pub(crate) struct FolderListing {
    pub attrs: Vec<Vec<u8>>,
    pub name: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct Fetched {
    pub uid: u32,
    pub seen: bool,
    pub received: Option<i64>,
    pub size: u64,
    pub header: Option<Vec<u8>>,
}

#[derive(Debug)]
pub(crate) struct FetchRecord {
    pub uid: Option<u32>,
    pub complete: Option<Fetched>,
}

#[derive(Debug)]
pub(crate) enum ParsedResponse {
    Tagged(Tagged),
    Continue,
    UntaggedStatus { status: Status, code: RespCode },
    Capability(Vec<Vec<u8>>),
    List(FolderListing),
    Search(Vec<u32>),
    Fetch(FetchRecord),
    Ignore,
}

pub(crate) fn parse_response(raw: &[u8]) -> Result<ParsedResponse, WireError> {
    if raw.first() == Some(&b'+') {
        if !raw.ends_with(b"\r\n") {
            return Err(WireError::Malformed);
        }
        return Ok(ParsedResponse::Continue);
    }
    if let Some(rest) = raw.strip_prefix(b"* ") {
        if starts_with_word(rest, b"CAPABILITY") {
            return parse_capability(raw).map(ParsedResponse::Capability);
        }
        if starts_with_word(rest, b"LIST") {
            return parse_list(raw).map(ParsedResponse::List);
        }
        if starts_with_word(rest, b"SEARCH") {
            return parse_search(raw).map(ParsedResponse::Search);
        }
        // message-data: "* <n> FETCH ..."
        if rest.first().is_some_and(u8::is_ascii_digit) {
            let mut reader = Reader::new(rest);
            let _seq = reader.parse_u32()?;
            reader.skip_spaces();
            if starts_with_word(reader.rest(), b"FETCH") {
                return parse_fetch(raw).map(ParsedResponse::Fetch);
            }
            return Ok(ParsedResponse::Ignore);
        }
        if starts_with_word(rest, b"OK")
            || starts_with_word(rest, b"NO")
            || starts_with_word(rest, b"BAD")
            || starts_with_word(rest, b"PREAUTH")
            || starts_with_word(rest, b"BYE")
        {
            let body = strip_crlf(raw)?;
            let mut reader = Reader::new(body);
            reader.expect_bytes(b"*")?;
            reader.skip_spaces();
            let status = reader.parse_status()?;
            let (code, _try_later) = reader.parse_rest_code()?;
            return Ok(ParsedResponse::UntaggedStatus { status, code });
        }
        return Ok(ParsedResponse::Ignore);
    }
    // tagged response
    let body = strip_crlf(raw)?;
    let mut reader = Reader::new(body);
    let tag = reader.parse_until(b" ")?.to_vec();
    if tag.is_empty() {
        return Err(WireError::Malformed);
    }
    reader.skip_spaces();
    let status = reader.parse_status()?;
    let (code, try_later) = reader.parse_rest_code()?;
    Ok(ParsedResponse::Tagged(Tagged {
        tag,
        status,
        code,
        try_later,
    }))
}

fn strip_crlf(raw: &[u8]) -> Result<&[u8], WireError> {
    if !raw.ends_with(b"\r\n") {
        return Err(WireError::Malformed);
    }
    Ok(&raw[..raw.len() - 2])
}

fn starts_with_word(bytes: &[u8], word: &[u8]) -> bool {
    bytes.len() >= word.len()
        && bytes[..word.len()].eq_ignore_ascii_case(word)
        && bytes
            .get(word.len())
            .is_none_or(|byte| *byte == b' ' || *byte == b'\r' || *byte == b'\n')
}

fn contains_needle_ci(bytes: &[u8], needle: &[u8]) -> bool {
    if bytes.len() < needle.len() || needle.is_empty() {
        return false;
    }
    bytes.windows(needle.len()).any(|window| {
        window
            .iter()
            .zip(needle)
            .all(|(byte, expected)| byte.to_ascii_lowercase() == *expected)
    })
}

fn contains_retryable_text(bytes: &[u8]) -> bool {
    contains_needle_ci(bytes, b"try later")
        || contains_needle_ci(bytes, b"temporar")
        || contains_needle_ci(bytes, b"simultaneous")
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    fn rest(&self) -> &'a [u8] {
        &self.buf[self.pos.min(self.buf.len())..]
    }

    fn peek(&self) -> Option<u8> {
        self.buf.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        Some(byte)
    }

    fn skip_spaces(&mut self) {
        while self.peek() == Some(b' ') {
            self.pos += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), WireError> {
        if self.bump() == Some(byte) {
            Ok(())
        } else {
            Err(WireError::Malformed)
        }
    }

    fn expect_crlf(&mut self) -> Result<(), WireError> {
        if self.rest().starts_with(b"\r\n") {
            self.pos += 2;
            Ok(())
        } else {
            Err(WireError::Malformed)
        }
    }

    fn expect_ci_word(&mut self, word: &[u8]) -> Result<(), WireError> {
        let rest = self.rest();
        if rest.len() < word.len() || !rest[..word.len()].eq_ignore_ascii_case(word) {
            return Err(WireError::Malformed);
        }
        self.pos += word.len();
        Ok(())
    }

    fn expect_bytes(&mut self, bytes: &[u8]) -> Result<(), WireError> {
        if self.rest().starts_with(bytes) {
            self.pos += bytes.len();
            Ok(())
        } else {
            Err(WireError::Malformed)
        }
    }

    fn parse_until(&mut self, delimiters: &[u8]) -> Result<&'a [u8], WireError> {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if delimiters.contains(&byte) {
                break;
            }
            if byte == b'\r' || byte == b'\n' || byte == 0 {
                return Err(WireError::Malformed);
            }
            self.pos += 1;
        }
        if self.pos == start {
            return Err(WireError::Malformed);
        }
        Ok(&self.buf[start..self.pos])
    }

    fn parse_u32(&mut self) -> Result<u32, WireError> {
        let start = self.pos;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start || self.pos - start > 10 {
            return Err(WireError::Malformed);
        }
        let text =
            std::str::from_utf8(&self.buf[start..self.pos]).map_err(|_| WireError::Malformed)?;
        text.parse::<u32>().map_err(|_| WireError::Malformed)
    }

    fn parse_status(&mut self) -> Result<Status, WireError> {
        let status = if self.consume_word_ci(b"OK") {
            Status::Ok
        } else if self.consume_word_ci(b"NO") {
            Status::No
        } else if self.consume_word_ci(b"BAD") {
            Status::Bad
        } else if self.consume_word_ci(b"PREAUTH") {
            Status::PreAuth
        } else if self.consume_word_ci(b"BYE") {
            Status::Bye
        } else {
            return Err(WireError::Malformed);
        };
        Ok(status)
    }

    fn consume_word_ci(&mut self, word: &[u8]) -> bool {
        let rest = self.rest();
        if rest.len() < word.len() || !rest[..word.len()].eq_ignore_ascii_case(word) {
            return false;
        }
        let next = rest.get(word.len()).copied();
        if next.is_some() && next != Some(b' ') && next != Some(b'\r') {
            return false;
        }
        self.pos += word.len();
        true
    }

    fn parse_rest_code(&mut self) -> Result<(RespCode, bool), WireError> {
        self.skip_spaces();
        let rest = self.rest();
        let (code, text) = if let Some(after_open) = rest.strip_prefix(b"[") {
            let close = after_open
                .iter()
                .position(|byte| *byte == b']')
                .ok_or(WireError::Malformed)?;
            let content = &after_open[..close];
            let text = &after_open[close + 1..];
            (parse_code(content), text)
        } else {
            (RespCode::default(), rest)
        };
        Ok((code, contains_retryable_text(text)))
    }

    fn parse_nstring(&mut self) -> Result<Option<Vec<u8>>, WireError> {
        self.skip_spaces();
        let rest = self.rest();
        if rest.len() >= 3 && rest[..3].eq_ignore_ascii_case(b"NIL") {
            let next = rest.get(3).copied();
            if next.is_none() || matches!(next, Some(b' ') | Some(b')') | Some(b'\r') | Some(b'\n'))
            {
                self.pos += 3;
                return Ok(None);
            }
        }
        match self.peek() {
            Some(b'"') => self.parse_quoted().map(Some),
            Some(b'{') => self.parse_literal().map(Some),
            _ => Err(WireError::Malformed),
        }
    }

    fn parse_quoted(&mut self) -> Result<Vec<u8>, WireError> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        while let Some(byte) = self.bump() {
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escaped = self.bump().ok_or(WireError::Malformed)?;
                    if escaped != b'"' && escaped != b'\\' {
                        return Err(WireError::Malformed);
                    }
                    out.push(escaped);
                }
                b'\r' | b'\n' | 0 => return Err(WireError::Malformed),
                other => out.push(other),
            }
            if out.len() > MAX_LITERAL_BYTES {
                return Err(WireError::Malformed);
            }
        }
        Err(WireError::Malformed)
    }

    fn parse_literal(&mut self) -> Result<Vec<u8>, WireError> {
        self.expect(b'{')?;
        let start = self.pos;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start || self.pos - start > 10 {
            return Err(WireError::Malformed);
        }
        let text =
            std::str::from_utf8(&self.buf[start..self.pos]).map_err(|_| WireError::Malformed)?;
        let length: usize = text.parse().map_err(|_| WireError::Malformed)?;
        if self.peek() == Some(b'+') {
            return Err(WireError::Malformed);
        }
        self.expect(b'}')?;
        self.expect_bytes(b"\r\n")?;
        if length > MAX_LITERAL_BYTES || self.pos + length > self.buf.len() {
            return Err(WireError::Malformed);
        }
        let value = self.buf[self.pos..self.pos + length].to_vec();
        self.pos += length;
        Ok(value)
    }

    fn parse_mailbox(&mut self) -> Result<Vec<u8>, WireError> {
        self.skip_spaces();
        let name = match self.peek() {
            Some(b'"') => self.parse_quoted()?,
            Some(b'{') => self.parse_literal()?,
            Some(_) => self.parse_until(b" \r\n")?.to_vec(),
            None => return Err(WireError::Malformed),
        };
        validate_mailbox(&name)?;
        Ok(name)
    }
}

fn validate_mailbox(name: &[u8]) -> Result<(), WireError> {
    if name.is_empty()
        || name.len() > MAX_FOLDER_NAME_BYTES
        || name
            .iter()
            .any(|byte| *byte == 0 || *byte == b'\r' || *byte == b'\n')
    {
        return Err(WireError::Malformed);
    }
    Ok(())
}

fn parse_code(content: &[u8]) -> RespCode {
    let mut reader = Reader::new(content);
    reader.skip_spaces();
    let Ok(name) = reader.parse_until(b" \r\n") else {
        return RespCode::default();
    };
    let kind = if name.eq_ignore_ascii_case(b"READ-ONLY") {
        Some(CodeKind::ReadOnly)
    } else if name.eq_ignore_ascii_case(b"READ-WRITE") {
        Some(CodeKind::ReadWrite)
    } else if name.eq_ignore_ascii_case(b"UIDVALIDITY") {
        Some(CodeKind::UidValidity)
    } else if name.eq_ignore_ascii_case(b"UIDNEXT") {
        Some(CodeKind::UidNext)
    } else if name.eq_ignore_ascii_case(b"AUTHENTICATIONFAILED") {
        Some(CodeKind::AuthenticationFailed)
    } else if name.eq_ignore_ascii_case(b"PRIVACYREQUIRED") {
        Some(CodeKind::PrivacyRequired)
    } else if name.eq_ignore_ascii_case(b"AUTHORIZATIONFAILED") {
        Some(CodeKind::AuthorizationFailed)
    } else if name.eq_ignore_ascii_case(b"NONEXISTENT") {
        Some(CodeKind::NonExistent)
    } else if name.eq_ignore_ascii_case(b"TRYCREATE") {
        Some(CodeKind::TryCreate)
    } else if name.eq_ignore_ascii_case(b"LIMIT") {
        Some(CodeKind::Limit)
    } else if name.eq_ignore_ascii_case(b"UNAVAILABLE") {
        Some(CodeKind::Unavailable)
    } else if name.eq_ignore_ascii_case(b"OVERQUOTA") {
        Some(CodeKind::OverQuota)
    } else if name.eq_ignore_ascii_case(b"SERVERBUG") {
        Some(CodeKind::ServerBug)
    } else if name.eq_ignore_ascii_case(b"INUSE") {
        Some(CodeKind::InUse)
    } else {
        None
    };
    reader.skip_spaces();
    let number = reader.parse_u32().ok();
    RespCode { kind, number }
}

fn parse_capability(raw: &[u8]) -> Result<Vec<Vec<u8>>, WireError> {
    let body = strip_crlf(raw)?;
    let mut reader = Reader::new(body);
    reader.expect_bytes(b"*")?;
    reader.skip_spaces();
    reader.expect_ci_word(b"CAPABILITY")?;
    let mut caps = Vec::new();
    loop {
        reader.skip_spaces();
        if reader.peek().is_none() {
            break;
        }
        let token = reader.parse_until(b" \r\n")?;
        if token.len() > 128 || caps.len() >= 256 {
            return Err(WireError::Malformed);
        }
        caps.push(token.to_vec());
    }
    Ok(caps)
}

fn parse_list(raw: &[u8]) -> Result<FolderListing, WireError> {
    let mut reader = Reader::new(raw);
    reader.expect_bytes(b"*")?;
    reader.skip_spaces();
    reader.expect_ci_word(b"LIST")?;
    reader.skip_spaces();
    reader.expect(b'(')?;
    let mut attrs = Vec::new();
    loop {
        reader.skip_spaces();
        if reader.peek() == Some(b')') {
            reader.bump();
            break;
        }
        let attr = reader.parse_until(b" )\r\n")?;
        if attr.len() > 64 || attrs.len() >= 64 {
            return Err(WireError::Malformed);
        }
        attrs.push(attr.to_vec());
    }
    reader.skip_spaces();
    let _delimiter = reader.parse_nstring()?;
    reader.skip_spaces();
    let name = reader.parse_mailbox()?;
    reader.skip_spaces();
    if reader.rest().starts_with(b"\r\n") {
        reader.expect_crlf()?;
    } else {
        skip_list_extended(&mut reader)?;
    }
    if !reader.rest().is_empty() {
        return Err(WireError::Malformed);
    }
    Ok(FolderListing { attrs, name })
}

fn skip_list_extended(reader: &mut Reader<'_>) -> Result<(), WireError> {
    loop {
        reader.skip_spaces();
        match reader.peek() {
            Some(b'\r') => {
                reader.expect_crlf()?;
                return Ok(());
            }
            None | Some(0) | Some(b'\n') => return Err(WireError::Malformed),
            Some(b'(') => {
                reader.bump();
                let mut depth = 1usize;
                loop {
                    reader.skip_spaces();
                    match reader.peek() {
                        Some(b')') => {
                            reader.bump();
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        Some(b'(') => {
                            reader.bump();
                            depth += 1;
                            if depth > 16 {
                                return Err(WireError::Malformed);
                            }
                        }
                        Some(b'"') | Some(b'{') => {
                            let _ = reader.parse_nstring()?;
                        }
                        Some(b'\r') | Some(0) | None => return Err(WireError::Malformed),
                        Some(_) => {
                            let _ = reader.parse_until(b" )\r\n")?;
                        }
                    }
                }
            }
            Some(b'"') | Some(b'{') => {
                let _ = reader.parse_nstring()?;
            }
            Some(_) => {
                let _ = reader.parse_until(b" \r\n")?;
            }
        }
    }
}

fn parse_search(raw: &[u8]) -> Result<Vec<u32>, WireError> {
    let mut reader = Reader::new(raw);
    reader.expect_bytes(b"*")?;
    reader.skip_spaces();
    reader.expect_ci_word(b"SEARCH")?;
    let mut results = Vec::new();
    loop {
        reader.skip_spaces();
        if reader.rest().starts_with(b"\r\n") {
            reader.pos += 2;
            break;
        }
        let uid = reader.parse_u32()?;
        if uid == 0 || results.len() >= MAX_SEARCH_RESULTS {
            return Err(WireError::Malformed);
        }
        results.push(uid);
    }
    if !reader.rest().is_empty() {
        return Err(WireError::Malformed);
    }
    Ok(results)
}

fn parse_fetch(raw: &[u8]) -> Result<FetchRecord, WireError> {
    let mut reader = Reader::new(raw);
    reader.expect_bytes(b"*")?;
    reader.skip_spaces();
    let _seq = reader.parse_u32()?;
    reader.skip_spaces();
    reader.expect_ci_word(b"FETCH")?;
    reader.skip_spaces();
    reader.expect(b'(')?;
    let mut uid: Option<u32> = None;
    let mut seen: Option<bool> = None;
    let mut received: Option<Option<i64>> = None;
    let mut size: Option<u64> = None;
    let mut header: Option<Option<Vec<u8>>> = None;
    loop {
        reader.skip_spaces();
        if reader.peek() == Some(b')') {
            reader.bump();
            break;
        }
        if starts_with_ci(reader.rest(), b"BODY[") {
            reader.pos += 4;
            let start = reader.pos;
            while let Some(byte) = reader.peek() {
                if byte == b']' {
                    break;
                }
                if byte == b'\r' || byte == b'\n' || byte == 0 {
                    return Err(WireError::Malformed);
                }
                reader.pos += 1;
            }
            if reader.pos == start || reader.peek() != Some(b']') {
                return Err(WireError::Malformed);
            }
            reader.bump();
            // Optional partial origin <n>.
            if reader.peek() == Some(b'<') {
                reader.bump();
                let _ = reader.parse_u32()?;
                reader.expect(b'>')?;
            }
            reader.skip_spaces();
            let data = reader.parse_nstring()?;
            header = Some(data);
        } else {
            let name = reader.parse_until(b" )\r\n")?.to_vec();
            reader.skip_spaces();
            if name.eq_ignore_ascii_case(b"UID") {
                uid = Some(reader.parse_u32()?);
            } else if name.eq_ignore_ascii_case(b"FLAGS") {
                reader.expect(b'(')?;
                let mut is_seen = false;
                let mut count = 0usize;
                loop {
                    reader.skip_spaces();
                    if reader.peek() == Some(b')') {
                        reader.bump();
                        break;
                    }
                    let flag = reader.parse_until(b" )\r\n")?;
                    if flag.len() > 64 || count >= 128 {
                        return Err(WireError::Malformed);
                    }
                    if flag.eq_ignore_ascii_case(b"\\Seen") {
                        is_seen = true;
                    }
                    count += 1;
                }
                seen = Some(is_seen);
            } else if name.eq_ignore_ascii_case(b"INTERNALDATE") {
                let value = reader.parse_nstring()?;
                let parsed = value
                    .as_deref()
                    .and_then(|bytes| parse_internaldate(bytes).ok());
                received = Some(parsed);
            } else if name.eq_ignore_ascii_case(b"RFC822.SIZE") {
                size = Some(u64::from(reader.parse_u32()?));
            } else {
                skip_unknown_value(&mut reader)?;
            }
        }
    }
    reader.skip_spaces();
    reader.expect_crlf()?;
    if !reader.rest().is_empty() {
        return Err(WireError::Malformed);
    }
    let complete = match (uid, seen, received, size, header) {
        (Some(uid), Some(seen), Some(received), Some(size), Some(header)) => Some(Fetched {
            uid,
            seen,
            received,
            size,
            header,
        }),
        _ => None,
    };
    Ok(FetchRecord { uid, complete })
}

fn starts_with_ci(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn skip_unknown_value(reader: &mut Reader<'_>) -> Result<(), WireError> {
    reader.skip_spaces();
    match reader.peek() {
        Some(b'(') => {
            reader.bump();
            let mut depth = 1usize;
            while let Some(byte) = reader.bump() {
                match byte {
                    b'(' => {
                        depth += 1;
                        if depth > 16 {
                            return Err(WireError::Malformed);
                        }
                    }
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            return Ok(());
                        }
                    }
                    b'\r' | b'\n' | 0 => return Err(WireError::Malformed),
                    _ => {}
                }
            }
            Err(WireError::Malformed)
        }
        Some(b'"') | Some(b'{') => {
            let _ = reader.parse_nstring()?;
            Ok(())
        }
        Some(_) => {
            let _ = reader.parse_until(b" )\r\n")?;
            Ok(())
        }
        None => Err(WireError::Malformed),
    }
}

fn parse_internaldate(bytes: &[u8]) -> Result<i64, WireError> {
    let text = std::str::from_utf8(bytes).map_err(|_| WireError::Malformed)?;
    let mut parts = text.split_ascii_whitespace();
    let date = parts.next().ok_or(WireError::Malformed)?;
    let time = parts.next().ok_or(WireError::Malformed)?;
    let zone = parts.next().ok_or(WireError::Malformed)?;
    if parts.next().is_some() {
        return Err(WireError::Malformed);
    }
    let mut date_parts = date.split('-');
    let day_text = date_parts.next().ok_or(WireError::Malformed)?;
    let month_text = date_parts.next().ok_or(WireError::Malformed)?;
    let year_text = date_parts.next().ok_or(WireError::Malformed)?;
    if date_parts.next().is_some()
        || day_text.is_empty()
        || day_text.len() > 2
        || !day_text.bytes().all(|b| b.is_ascii_digit())
        || month_text.len() != 3
        || year_text.len() != 4
        || !year_text.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(WireError::Malformed);
    }
    let day: i64 = day_text.parse().map_err(|_| WireError::Malformed)?;
    let month = match month_text.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return Err(WireError::Malformed),
    };
    let year: i64 = year_text.parse().map_err(|_| WireError::Malformed)?;
    let mut time_parts = time.split(':');
    let hour_text = time_parts.next().ok_or(WireError::Malformed)?;
    let minute_text = time_parts.next().ok_or(WireError::Malformed)?;
    let second_text = time_parts.next().ok_or(WireError::Malformed)?;
    if time_parts.next().is_some()
        || hour_text.len() != 2
        || minute_text.len() != 2
        || second_text.len() != 2
        || !hour_text.bytes().all(|b| b.is_ascii_digit())
        || !minute_text.bytes().all(|b| b.is_ascii_digit())
        || !second_text.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(WireError::Malformed);
    }
    let hour: i64 = hour_text.parse().map_err(|_| WireError::Malformed)?;
    let minute: i64 = minute_text.parse().map_err(|_| WireError::Malformed)?;
    let second: i64 = second_text.parse().map_err(|_| WireError::Malformed)?;
    if !(1..=days_in_month(year, month)).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return Err(WireError::Malformed);
    }
    let zone_bytes = zone.as_bytes();
    if zone_bytes.len() != 5
        || !matches!(zone_bytes[0], b'+' | b'-')
        || !zone_bytes[1..].iter().all(|b| b.is_ascii_digit())
    {
        return Err(WireError::Malformed);
    }
    let zone_hours: i64 = zone[1..3].parse().map_err(|_| WireError::Malformed)?;
    let zone_minutes: i64 = zone[3..5].parse().map_err(|_| WireError::Malformed)?;
    if zone_hours > 23 || zone_minutes > 59 {
        return Err(WireError::Malformed);
    }
    let mut offset = zone_hours * 3600 + zone_minutes * 60;
    if zone_bytes[0] == b'-' {
        offset = -offset;
    }
    let local_seconds = days_from_civil(year, month, day)
        .checked_mul(86_400)
        .and_then(|seconds| seconds.checked_add(hour * 3600 + minute * 60 + second))
        .ok_or(WireError::Malformed)?;
    let utc_seconds = local_seconds
        .checked_sub(offset)
        .ok_or(WireError::Malformed)?;
    utc_seconds.checked_mul(1000).ok_or(WireError::Malformed)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-calendar algorithm (public domain).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
