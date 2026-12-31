//! Read-only Outlook metadata provider (S1-S11).

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use mailherd_engine::{MailProvider, Metadata, Page, ProviderError};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub mod oauth;
pub use oauth::{AUTH_URI, GRAPH_ORIGIN, SCOPE, SCOPES, TOKEN_URI};
pub use oauth::{Authorization, Client, OAuthError, OutlookTokens, Secret};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
const MAX_RETRY_AFTER_MS: u64 = 60 * 60 * 1000;
/// 10,000 requests per 10 minutes is about one request every 60 ms.
const PACE_INTERVAL_MS: u64 = 60;
const MAX_ID_BYTES: usize = 2048;
const MAX_LINK_BYTES: usize = 8192;
const MAX_CURSOR_BYTES: usize = 16 * 1024;
const MAX_FOLDERS: usize = 10_000;
const MAX_FOLDER_DEPTH: usize = 32;
const MAX_FOLDER_PAGES: usize = MAX_FOLDERS + 64;
const MAX_PAGE_SIZE: usize = 500;
const CURSOR_VERSION: &str = "mh-outlook-v1";
const WELL_KNOWN_EXCLUDED: [&str; 5] = [
    "junkemail",
    "deleteditems",
    "outbox",
    "syncissues",
    "conversationhistory",
];
const FOLDER_SELECT: &str = "id,childFolderCount,isHidden";
const MESSAGE_SELECT: &str = "id,conversationId,from,receivedDateTime,isRead";
const FOLDER_SELECT_FIELDS: [&str; 3] = ["id", "childFolderCount", "isHidden"];
const MESSAGE_SELECT_FIELDS: [&str; 5] =
    ["id", "conversationId", "from", "receivedDateTime", "isRead"];

/// Access token provider.
pub trait TokenSource: Send {
    fn access_token(&mut self) -> Result<String, ProviderError>;
    fn refresh(&mut self) -> Result<String, ProviderError>;
}

/// Injectable monotonic clock and sleep for pacing.
pub trait Clock: Send {
    fn now_ms(&mut self) -> u64;
    fn sleep_ms(&mut self, ms: u64);
}

pub(crate) struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub(crate) fn new() -> Self {
        SystemClock {
            start: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    fn now_ms(&mut self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

#[derive(Clone, Copy)]
enum Origin {
    Production,
    #[cfg(test)]
    Test(std::net::SocketAddr),
}

impl Origin {
    fn scheme(self) -> &'static str {
        match self {
            Origin::Production => "https",
            #[cfg(test)]
            Origin::Test(_) => "http",
        }
    }

    fn authority(self) -> String {
        match self {
            Origin::Production => "graph.microsoft.com".to_string(),
            #[cfg(test)]
            Origin::Test(addr) => addr.to_string(),
        }
    }

    fn base_url(self) -> String {
        format!("{}://{}", self.scheme(), self.authority())
    }

    fn https_only(self) -> bool {
        match self {
            Origin::Production => true,
            #[cfg(test)]
            Origin::Test(_) => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestKind {
    FoldersRoot,
    WellKnown,
    ChildFolders,
    FolderDelta,
    Message,
}

impl RequestKind {
    fn is_message(self) -> bool {
        matches!(self, RequestKind::FolderDelta | RequestKind::Message)
    }
}

struct HttpResponse {
    status: u16,
    retry_after: Option<String>,
    body: Option<Vec<u8>>,
}

#[derive(Clone)]
struct Folder {
    id: String,
}

struct CursorData {
    folder_id: String,
    continuation: Option<String>,
}

pub struct OutlookProvider {
    tokens: Box<dyn TokenSource>,
    clock: Box<dyn Clock>,
    agent: ureq::Agent,
    origin: Origin,
    next_at: u64,
    cache: HashMap<String, Metadata>,
    folders: Option<Vec<Folder>>,
    page_limit: usize,
}

impl fmt::Debug for OutlookProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutlookProvider").finish_non_exhaustive()
    }
}

impl OutlookProvider {
    pub fn new(tokens: impl TokenSource + 'static) -> OutlookProvider {
        OutlookProvider::with_clock(tokens, Box::new(SystemClock::new()))
    }

    pub fn with_clock(
        tokens: impl TokenSource + 'static,
        clock: Box<dyn Clock>,
    ) -> OutlookProvider {
        OutlookProvider::with_parts(tokens, clock, Origin::Production)
    }

    #[cfg(test)]
    fn with_test_origin(
        tokens: impl TokenSource + 'static,
        addr: std::net::SocketAddr,
    ) -> OutlookProvider {
        OutlookProvider::with_test_origin_clock(tokens, addr, Box::new(SystemClock::new()))
    }

    #[cfg(test)]
    fn with_test_origin_clock(
        tokens: impl TokenSource + 'static,
        addr: std::net::SocketAddr,
        clock: Box<dyn Clock>,
    ) -> OutlookProvider {
        assert_eq!(
            addr.ip(),
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            "test origin must be 127.0.0.1"
        );
        OutlookProvider::with_parts(tokens, clock, Origin::Test(addr))
    }

    fn with_parts(
        tokens: impl TokenSource + 'static,
        clock: Box<dyn Clock>,
        origin: Origin,
    ) -> OutlookProvider {
        OutlookProvider {
            tokens: Box::new(tokens),
            clock,
            agent: build_agent(origin.https_only()),
            origin,
            next_at: 0,
            cache: HashMap::new(),
            folders: None,
            page_limit: MAX_PAGE_SIZE,
        }
    }

    fn pace(&mut self) {
        let now = self.clock.now_ms();
        let wait = self.next_at.saturating_sub(now);
        if wait > 0 {
            self.clock.sleep_ms(wait);
        }
        self.next_at = now.max(self.next_at) + PACE_INTERVAL_MS;
    }

    fn request(
        &mut self,
        url: &str,
        kind: RequestKind,
        limit: usize,
    ) -> Result<HttpResponse, ProviderError> {
        let token = self.tokens.access_token()?;
        let first = self.send_once(url, &token, kind, limit)?;
        if first.status != 401 {
            return classify(kind, first);
        }
        let refreshed = self.tokens.refresh()?;
        let second = self.send_once(url, &refreshed, kind, limit)?;
        if second.status == 401 {
            return Err(ProviderError::Revoked);
        }
        classify(kind, second)
    }

    fn send_once(
        &mut self,
        url: &str,
        token: &str,
        kind: RequestKind,
        limit: usize,
    ) -> Result<HttpResponse, ProviderError> {
        self.pace();
        let mut request = self
            .agent
            .get(url)
            .header("Authorization", format!("Bearer {token}"));
        if kind.is_message() {
            request = request.header(
                "Prefer",
                format!("IdType=\"ImmutableId\", odata.maxpagesize={limit}"),
            );
        }
        let mut response = match request.call() {
            Ok(response) => response,
            Err(error) => return Err(map_transport_error(error)),
        };
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = if matches!(status, 200 | 400 | 403 | 409 | 410) {
            match response
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE_BYTES)
                .read_to_vec()
            {
                Ok(body) => Some(body),
                Err(error) => return Err(map_transport_error(error)),
            }
        } else {
            None
        };
        Ok(HttpResponse {
            status,
            retry_after,
            body,
        })
    }

    fn load_folders(&mut self) -> Result<Vec<Folder>, ProviderError> {
        let mut excluded: HashSet<String> = HashSet::new();
        for name in WELL_KNOWN_EXCLUDED {
            let url = well_known_url(self.origin, name);
            match self.request(&url, RequestKind::WellKnown, self.page_limit) {
                Ok(response) => {
                    let body = response.body.as_deref().unwrap_or_default();
                    let value: Value =
                        serde_json::from_slice(body).map_err(|_| ProviderError::Malformed)?;
                    let entry = parse_folder_entry(&value)?;
                    excluded.insert(entry.id);
                }
                Err(ProviderError::NotFound) => continue,
                Err(error) => return Err(error),
            }
        }
        let mut folders = Vec::new();
        let mut seen = HashSet::new();
        let mut seen_links = HashSet::new();
        let mut pending: Vec<PendingFolder> = vec![PendingFolder {
            url: folders_root_url(self.origin),
            expected_path: folders_root_path().to_string(),
            depth: 0,
        }];
        let mut pages = 0usize;
        while let Some(current) = pending.pop() {
            let mut next_url = Some(current.url.clone());
            while let Some(url) = next_url.take() {
                pages += 1;
                if pages > MAX_FOLDER_PAGES {
                    return Err(ProviderError::Malformed);
                }
                let kind = if current.depth == 0 {
                    RequestKind::FoldersRoot
                } else {
                    RequestKind::ChildFolders
                };
                let response = match self.request(&url, kind, self.page_limit) {
                    Ok(response) => response,
                    Err(ProviderError::NotFound) if kind == RequestKind::ChildFolders => {
                        break;
                    }
                    Err(error) => return Err(error),
                };
                let body = response.body.as_deref().unwrap_or_default();
                let (entries, next) = parse_folder_list(body, self.origin, &current.expected_path)?;
                for entry in entries {
                    if excluded.contains(&entry.id) || entry.hidden || entry.search {
                        continue;
                    }
                    if !seen.insert(entry.id.clone()) {
                        continue;
                    }
                    folders.push(Folder {
                        id: entry.id.clone(),
                    });
                    if folders.len() > MAX_FOLDERS {
                        return Err(ProviderError::Malformed);
                    }
                    if entry.child_count > 0 {
                        if current.depth >= MAX_FOLDER_DEPTH {
                            return Err(ProviderError::Malformed);
                        }
                        pending.push(PendingFolder {
                            url: child_folders_url(self.origin, &entry.id),
                            expected_path: child_folders_path(&entry.id),
                            depth: current.depth + 1,
                        });
                    }
                }
                if let Some(link) = next {
                    if !seen_links.insert(link.clone()) {
                        return Err(ProviderError::Malformed);
                    }
                    next_url = Some(link);
                }
            }
        }
        folders.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(folders)
    }

    fn folders_list(&mut self) -> Result<Vec<Folder>, ProviderError> {
        if let Some(folders) = &self.folders {
            return Ok(folders.clone());
        }
        let folders = self.load_folders()?;
        self.folders = Some(folders.clone());
        Ok(folders)
    }

    fn next_folder_after(&mut self, after: Option<&str>) -> Result<Option<Folder>, ProviderError> {
        let folders = self.folders_list()?;
        Ok(folders
            .into_iter()
            .find(|folder| after.is_none_or(|after| folder.id.as_str() > after)))
    }

    fn list_page_attempt(
        &mut self,
        cursor: Option<CursorData>,
        limit: usize,
    ) -> Result<Page, ProviderError> {
        let mut after: Option<String> = None;
        let mut pending_link: Option<(String, String)> = None;
        if let Some(data) = cursor {
            if let Some(link) = data.continuation.as_deref() {
                let expected = delta_path(&data.folder_id);
                validate_link(self.origin, link, &expected, &MESSAGE_SELECT_FIELDS, true)
                    .map_err(|_| ProviderError::CursorExpired)?;
                let exists = self
                    .folders_list()?
                    .iter()
                    .any(|folder| folder.id == data.folder_id);
                if exists {
                    pending_link = Some((data.folder_id.clone(), link.to_string()));
                } else {
                    after = Some(data.folder_id);
                }
            } else {
                after = Some(data.folder_id);
            }
        }
        let mut guard = 0usize;
        loop {
            guard += 1;
            if guard > MAX_FOLDERS + 1 {
                return Err(ProviderError::Malformed);
            }
            let (folder_id, url) = if let Some((folder_id, link)) = pending_link.take() {
                (folder_id, link)
            } else {
                let Some(folder) = self.next_folder_after(after.as_deref())? else {
                    return Ok(Page {
                        ids: Vec::new(),
                        next: None,
                    });
                };
                let folder_id = folder.id.clone();
                let url = delta_url(self.origin, &folder_id);
                (folder_id, url)
            };
            let response = match self.request(&url, RequestKind::FolderDelta, limit) {
                Ok(response) => response,
                Err(ProviderError::NotFound) => {
                    after = Some(folder_id);
                    continue;
                }
                Err(error) => return Err(error),
            };
            let body = response.body.as_deref().unwrap_or_default();
            let expected = delta_path(&folder_id);
            let parsed = parse_delta_page(body, self.origin, &expected)?;
            for metadata in parsed.entries {
                self.cache.insert(metadata.id.clone(), metadata);
            }
            if let Some(next_link) = parsed.next {
                let cursor = encode_cursor(&CursorData {
                    folder_id,
                    continuation: Some(next_link),
                });
                return Ok(Page {
                    ids: parsed.ids,
                    next: Some(cursor),
                });
            }
            if !parsed.ids.is_empty() {
                let has_next = self.next_folder_after(Some(&folder_id))?.is_some();
                let next = if has_next {
                    Some(encode_cursor(&CursorData {
                        folder_id,
                        continuation: None,
                    }))
                } else {
                    None
                };
                return Ok(Page {
                    ids: parsed.ids,
                    next,
                });
            }
            after = Some(folder_id);
        }
    }

    fn get_metadata_uncached(&mut self, id: &str) -> Result<Metadata, ProviderError> {
        if !valid_id(id) {
            return Err(ProviderError::Malformed);
        }
        let url = message_url(self.origin, id);
        let response = self.request(&url, RequestKind::Message, self.page_limit)?;
        let body = response.body.as_deref().unwrap_or_default();
        let value: Value = serde_json::from_slice(body).map_err(|_| ProviderError::Malformed)?;
        let object = value.as_object().ok_or(ProviderError::Malformed)?;
        parse_message_object(object, Some(id))
    }
}

impl MailProvider for OutlookProvider {
    fn list_page(&mut self, cursor: Option<&str>, limit: usize) -> Result<Page, ProviderError> {
        self.cache.clear();
        let limit = limit.clamp(1, MAX_PAGE_SIZE);
        self.page_limit = limit;
        let decoded = match cursor {
            Some(cursor) => Some(decode_cursor(cursor).ok_or(ProviderError::CursorExpired)?),
            None => {
                self.folders = None;
                None
            }
        };
        self.list_page_attempt(decoded, limit)
    }

    fn get_metadata(&mut self, id: &str) -> Result<Metadata, ProviderError> {
        if let Some(metadata) = self.cache.get(id) {
            if metadata.id == id {
                return Ok(metadata.clone());
            }
            return Err(ProviderError::Malformed);
        }
        self.get_metadata_uncached(id)
    }
}

struct PendingFolder {
    url: String,
    expected_path: String,
    depth: usize,
}

struct FolderEntry {
    id: String,
    child_count: u32,
    hidden: bool,
    search: bool,
}

struct ParsedDelta {
    ids: Vec<String>,
    entries: Vec<Metadata>,
    next: Option<String>,
}

fn parse_folder_entry(value: &Value) -> Result<FolderEntry, ProviderError> {
    let object = value.as_object().ok_or(ProviderError::Malformed)?;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ProviderError::Malformed)?;
    if !valid_id(id) {
        return Err(ProviderError::Malformed);
    }
    let child_count = match object.get("childFolderCount") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or(ProviderError::Malformed)?,
        Some(_) => return Err(ProviderError::Malformed),
    };
    let hidden = match object.get("isHidden") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(ProviderError::Malformed),
    };
    let search = match object.get("@odata.type") {
        None | Some(Value::Null) => false,
        Some(Value::String(value)) => value.to_ascii_lowercase().contains("mailsearchfolder"),
        Some(_) => return Err(ProviderError::Malformed),
    };
    Ok(FolderEntry {
        id: id.to_string(),
        child_count,
        hidden,
        search,
    })
}

fn parse_folder_list(
    body: &[u8],
    origin: Origin,
    expected_path: &str,
) -> Result<(Vec<FolderEntry>, Option<String>), ProviderError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| ProviderError::Malformed)?;
    let object = value.as_object().ok_or(ProviderError::Malformed)?;
    let entries = object
        .get("value")
        .and_then(Value::as_array)
        .ok_or(ProviderError::Malformed)?;
    if entries.len() > MAX_FOLDERS + 1 {
        return Err(ProviderError::Malformed);
    }
    let mut parsed = Vec::with_capacity(entries.len());
    for entry in entries {
        parsed.push(parse_folder_entry(entry)?);
    }
    let next = parse_next_link(object, origin, expected_path, &FOLDER_SELECT_FIELDS, false)?;
    Ok((parsed, next))
}

fn parse_delta_page(
    body: &[u8],
    origin: Origin,
    expected_path: &str,
) -> Result<ParsedDelta, ProviderError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| ProviderError::Malformed)?;
    let object = value.as_object().ok_or(ProviderError::Malformed)?;
    let entries = object
        .get("value")
        .and_then(Value::as_array)
        .ok_or(ProviderError::Malformed)?;
    let mut ids = Vec::new();
    let mut metadata_entries = Vec::new();
    for entry in entries {
        let entry_object = entry.as_object().ok_or(ProviderError::Malformed)?;
        if entry_object.contains_key("@removed") {
            continue;
        }
        let metadata = parse_message_object(entry_object, None)?;
        ids.push(metadata.id.clone());
        metadata_entries.push(metadata);
    }
    let next = parse_next_link(object, origin, expected_path, &MESSAGE_SELECT_FIELDS, true)?;
    if next.is_none() {
        match object.get("@odata.deltaLink") {
            // Never followed or stored: only its presence says the folder ended.
            Some(Value::String(link)) if !link.is_empty() => {}
            _ => return Err(ProviderError::Malformed),
        }
    }
    Ok(ParsedDelta {
        ids,
        entries: metadata_entries,
        next,
    })
}

fn parse_next_link(
    object: &Map<String, Value>,
    origin: Origin,
    expected_path: &str,
    allowed_select: &[&str],
    allow_delta: bool,
) -> Result<Option<String>, ProviderError> {
    match object.get("@odata.nextLink") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(link)) if link.is_empty() => Ok(None),
        Some(Value::String(link)) => {
            validate_link(origin, link, expected_path, allowed_select, allow_delta)
                .map_err(|_| ProviderError::Malformed)?;
            Ok(Some(link.clone()))
        }
        Some(_) => Err(ProviderError::Malformed),
    }
}

fn parse_message_object(
    object: &Map<String, Value>,
    requested_id: Option<&str>,
) -> Result<Metadata, ProviderError> {
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ProviderError::Malformed)?;
    if !valid_id(id) {
        return Err(ProviderError::Malformed);
    }
    if let Some(requested) = requested_id
        && id != requested
    {
        return Err(ProviderError::Malformed);
    }
    let thread = match object.get("conversationId") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if value.len() <= MAX_ID_BYTES => Some(value.clone()),
        Some(_) => return Err(ProviderError::Malformed),
    };
    let sender = match object.get("from") {
        None | Some(Value::Null) => None,
        Some(Value::Object(from)) => match from.get("emailAddress") {
            None | Some(Value::Null) => None,
            Some(Value::Object(address_object)) => match address_object.get("address") {
                None | Some(Value::Null) => None,
                Some(Value::String(address)) => normalize_address(address),
                Some(_) => return Err(ProviderError::Malformed),
            },
            Some(_) => return Err(ProviderError::Malformed),
        },
        Some(_) => return Err(ProviderError::Malformed),
    };
    let received = match object.get("receivedDateTime") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => {
            Some(parse_iso_utc_ms(value).ok_or(ProviderError::Malformed)?)
        }
        Some(_) => return Err(ProviderError::Malformed),
    };
    let unread = match object.get("isRead") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(value)) => Some(!value),
        Some(_) => return Err(ProviderError::Malformed),
    };
    Ok(Metadata {
        id: id.to_string(),
        thread,
        sender,
        received,
        unread,
        estimated_bytes: None,
    })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_BYTES && id.bytes().all(|byte| byte.is_ascii_graphic())
}

fn folders_root_path() -> &'static str {
    "/v1.0/me/mailFolders"
}

fn well_known_path(name: &str) -> String {
    format!("/v1.0/me/mailFolders/{name}")
}

fn child_folders_path(id: &str) -> String {
    format!("/v1.0/me/mailFolders/{}/childFolders", percent_encode(id))
}

fn delta_path(id: &str) -> String {
    format!("/v1.0/me/mailFolders/{}/messages/delta", percent_encode(id))
}

fn folders_root_url(origin: Origin) -> String {
    format!(
        "{}{}?$select={FOLDER_SELECT}",
        origin.base_url(),
        folders_root_path()
    )
}

fn well_known_url(origin: Origin, name: &str) -> String {
    format!(
        "{}{}?$select={FOLDER_SELECT}",
        origin.base_url(),
        well_known_path(name)
    )
}

fn child_folders_url(origin: Origin, id: &str) -> String {
    format!(
        "{}{}?$select={FOLDER_SELECT}",
        origin.base_url(),
        child_folders_path(id)
    )
}

fn delta_url(origin: Origin, id: &str) -> String {
    format!(
        "{}{}?$select={MESSAGE_SELECT}",
        origin.base_url(),
        delta_path(id)
    )
}

fn message_url(origin: Origin, id: &str) -> String {
    format!(
        "{}/v1.0/me/messages/{}?$select={MESSAGE_SELECT}",
        origin.base_url(),
        percent_encode(id)
    )
}

fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn percent_decode(value: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            out.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            out.push(byte);
        }
    }
    Some(out)
}

/// Graph names the same folder as `mailFolders/{id}` or `mailfolders('{id}')`.
/// Fixed names compare without case; the folder id compares exactly.
fn same_resource(path: &str, expected: &str) -> bool {
    const FOLDER_ID: usize = 4;
    let mut found = Vec::new();
    for (index, segment) in path.split('/').enumerate() {
        match segment.split_once("('") {
            Some((name, rest)) if index + 1 == FOLDER_ID => {
                let Some(id) = rest.strip_suffix("')") else {
                    return false;
                };
                found.push(name);
                found.push(id);
            }
            _ => found.push(segment),
        }
    }
    let expected: Vec<&str> = expected.split('/').collect();
    found.len() == expected.len()
        && found
            .iter()
            .zip(&expected)
            .enumerate()
            .all(|(index, (found, expected))| {
                if index == FOLDER_ID {
                    percent_decode(found)
                        .is_some_and(|found| Some(found) == percent_decode(expected))
                } else {
                    found.eq_ignore_ascii_case(expected)
                }
            })
}

fn validate_link(
    origin: Origin,
    link: &str,
    expected_path: &str,
    allowed_select: &[&str],
    allow_delta: bool,
) -> Result<(), ()> {
    if link.is_empty()
        || link.len() > MAX_LINK_BYTES
        || !link.bytes().all(|byte| byte.is_ascii_graphic())
        || link.contains('#')
    {
        return Err(());
    }
    let Some(scheme_end) = link.find("://") else {
        return Err(());
    };
    let scheme = &link[..scheme_end];
    if scheme != origin.scheme() {
        return Err(());
    }
    let rest = &link[scheme_end + 3..];
    let (before_query, query) = match rest.split_once('?') {
        Some((before, query)) => (before, Some(query)),
        None => (rest, None),
    };
    let Some(slash) = before_query.find('/') else {
        return Err(());
    };
    let authority = &before_query[..slash];
    let path = &before_query[slash..];
    if authority != origin.authority() || !same_resource(path, expected_path) {
        return Err(());
    }
    let Some(query) = query else {
        return Err(());
    };
    // Graph keeps the initial $select inside the token, so it may be absent
    // here. When present it must still be ours.
    let mut has_position = false;
    let mut keys_seen: HashSet<String> = HashSet::new();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        let key = key.to_ascii_lowercase();
        if value.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
            return Err(());
        }
        match key.as_str() {
            "$select" => {
                let fields: Vec<&str> = value.split(',').map(str::trim).collect();
                let unique: HashSet<&str> = fields.iter().copied().collect();
                if fields.len() != allowed_select.len()
                    || unique.len() != fields.len()
                    || !fields.iter().all(|field| allowed_select.contains(field))
                {
                    return Err(());
                }
            }
            "$skiptoken" | "$skip" => has_position = true,
            "$deltatoken" if allow_delta => has_position = true,
            "$top" => {}
            _ => return Err(()),
        }
        if !keys_seen.insert(key) {
            return Err(());
        }
    }
    if has_position { Ok(()) } else { Err(()) }
}

fn encode_cursor(data: &CursorData) -> String {
    let folder = URL_SAFE_NO_PAD.encode(data.folder_id.as_bytes());
    let continuation =
        URL_SAFE_NO_PAD.encode(data.continuation.as_deref().unwrap_or("").as_bytes());
    format!("{CURSOR_VERSION}:{folder}:{continuation}")
}

fn decode_cursor(cursor: &str) -> Option<CursorData> {
    if cursor.is_empty() || cursor.len() > MAX_CURSOR_BYTES {
        return None;
    }
    let mut parts = cursor.split(':');
    let version = parts.next()?;
    let folder = parts.next()?;
    let continuation = parts.next()?;
    if parts.next().is_some() || version != CURSOR_VERSION {
        return None;
    }
    let folder_bytes = URL_SAFE_NO_PAD.decode(folder).ok()?;
    let folder_id = String::from_utf8(folder_bytes).ok()?;
    if !valid_id(&folder_id) {
        return None;
    }
    let continuation_bytes = URL_SAFE_NO_PAD.decode(continuation).ok()?;
    let continuation_raw = String::from_utf8(continuation_bytes).ok()?;
    let continuation = if continuation_raw.is_empty() {
        None
    } else {
        if continuation_raw.len() > MAX_LINK_BYTES
            || !continuation_raw.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return None;
        }
        Some(continuation_raw)
    };
    Some(CursorData {
        folder_id,
        continuation,
    })
}

fn classify(kind: RequestKind, response: HttpResponse) -> Result<HttpResponse, ProviderError> {
    let codes = collect_codes(response.body.as_deref());
    if response.status == 410 || codes.iter().any(|code| is_sync_expired(code)) {
        return Err(ProviderError::CursorExpired);
    }
    match response.status {
        200 => Ok(response),
        401 => Err(ProviderError::Revoked),
        429 | 503 | 504 => Err(ProviderError::Quota {
            retry_after: parse_retry_after(response.retry_after.as_deref()),
        }),
        403 => {
            if codes.iter().any(|code| is_throttling_code(code)) {
                Err(ProviderError::Quota {
                    retry_after: parse_retry_after(response.retry_after.as_deref()),
                })
            } else {
                Err(ProviderError::Revoked)
            }
        }
        404 => match kind {
            RequestKind::FoldersRoot => Err(ProviderError::Malformed),
            _ => Err(ProviderError::NotFound),
        },
        408 | 500 | 501 | 502 | 505..=599 => Err(ProviderError::Interrupted),
        _ => Err(ProviderError::Malformed),
    }
}

fn collect_codes(body: Option<&[u8]>) -> Vec<String> {
    let Some(body) = body else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let mut codes = Vec::new();
    collect_codes_from(&value, &mut codes);
    codes
}

fn collect_codes_from(value: &Value, codes: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if key.eq_ignore_ascii_case("code") {
                    if let Value::String(code) = child {
                        codes.push(code.clone());
                    }
                } else {
                    collect_codes_from(child, codes);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_codes_from(item, codes);
            }
        }
        _ => {}
    }
}

fn is_sync_expired(code: &str) -> bool {
    matches!(
        code.to_ascii_lowercase().as_str(),
        "syncstatenotfound" | "resyncrequired"
    )
}

fn is_throttling_code(code: &str) -> bool {
    matches!(
        code.to_ascii_lowercase().as_str(),
        "applicationthrottled"
            | "mailboxconcurrency"
            | "toomanyrequests"
            | "throttling"
            | "ratelimitexceeded"
            | "activitylimitreached"
    )
}

fn parse_retry_after(value: Option<&str>) -> Option<u64> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        let seconds: u64 = value.parse().ok()?;
        return Some(seconds.saturating_mul(1000).min(MAX_RETRY_AFTER_MS));
    }
    let when = httpdate::parse_http_date(value).ok()?;
    let delay_ms = match when.duration_since(SystemTime::now()) {
        Ok(delay) => u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
        Err(_) => 0,
    };
    Some(delay_ms.min(MAX_RETRY_AFTER_MS))
}

fn parse_iso_utc_ms(value: &str) -> Option<i64> {
    if !value.is_ascii() || value.len() < 20 {
        return None;
    }
    let bytes = value.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        std::str::from_utf8(&bytes[range]).ok()?.parse().ok()
    };
    let year = number(0..4)?;
    let month = number(5..7)?;
    let day = number(8..10)?;
    let hour = number(11..13)?;
    let minute = number(14..16)?;
    let second = number(17..19)?;
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let max_day = month_days[(month - 1) as usize];
    if !(1..=max_day).contains(&day) {
        return None;
    }
    let mut index = 19usize;
    let mut millis = 0i64;
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == start || index - start > 9 {
            return None;
        }
        let fraction = &bytes[start..index];
        let mut multiplier = 100i64;
        for byte in fraction.iter().take(3) {
            millis += i64::from(byte - b'0') * multiplier;
            multiplier /= 10;
        }
    }
    if index >= bytes.len() {
        return None;
    }
    let offset_seconds = match bytes[index] {
        b'Z' if index + 1 == bytes.len() => 0,
        b'+' | b'-' => {
            if index + 6 != bytes.len() || bytes[index + 3] != b':' {
                return None;
            }
            let offset_hour = number(index + 1..index + 3)?;
            let offset_minute = number(index + 4..index + 6)?;
            if offset_hour > 23 || offset_minute > 59 {
                return None;
            }
            let sign = if bytes[index] == b'+' { 1 } else { -1 };
            sign * (offset_hour * 3600 + offset_minute * 60)
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset_seconds;
    Some(seconds * 1000 + millis)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub(crate) fn normalize_address(address: &str) -> Option<String> {
    if address.is_empty() || address != address.trim() {
        return None;
    }
    if !address.is_ascii() || address.chars().any(|ch| ch.is_ascii_control()) {
        return None;
    }
    let mut in_quote = false;
    let mut escaped = false;
    let mut at = None;
    for (index, ch) in address.char_indices() {
        if in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quote = false;
            }
            continue;
        }
        match ch {
            '"' => in_quote = true,
            '@' => {
                if at.is_some() {
                    return None;
                }
                at = Some(index);
            }
            _ => {}
        }
    }
    if in_quote || escaped || address.len() > 254 {
        return None;
    }
    let at = at?;
    validate_local(&address[..at])?;
    validate_domain(&address[at + 1..])?;
    Some(address.to_ascii_lowercase())
}

fn validate_local(local: &str) -> Option<()> {
    if local.is_empty() || local.len() > 64 {
        return None;
    }
    if local.starts_with('"') {
        if local.len() < 2 || !local.ends_with('"') {
            return None;
        }
        let mut escaped = false;
        for ch in local[1..local.len() - 1].chars() {
            if escaped {
                if ch.is_ascii_control() {
                    return None;
                }
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => return None,
                ch if ch.is_ascii_control() => return None,
                _ => {}
            }
        }
        if escaped {
            return None;
        }
        Some(())
    } else {
        if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
            return None;
        }
        const ATEXT: &str = "!#$%&'*+-/=?^_`{|}~.";
        if local
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ATEXT.contains(ch))
        {
            Some(())
        } else {
            None
        }
    }
}

fn validate_domain(domain: &str) -> Option<()> {
    if domain.is_empty() || domain.len() > 255 {
        return None;
    }
    if domain.starts_with('[') && domain.ends_with(']') {
        let inner = &domain[1..domain.len() - 1];
        if inner.is_empty()
            || !inner
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b'[' && byte != b']')
        {
            return None;
        }
        return Some(());
    }
    for label in domain.split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return None;
        }
        if !label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return None;
        }
    }
    Some(())
}

pub(crate) fn build_agent(https_only: bool) -> ureq::Agent {
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(crypto))
        .build();
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .https_only(https_only)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(true)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_global(Some(TOTAL_TIMEOUT))
        .tls_config(tls)
        .build();
    ureq::Agent::new_with_config(config)
}

fn map_transport_error(error: ureq::Error) -> ProviderError {
    if transport_is_malformed(&error) {
        ProviderError::Malformed
    } else {
        ProviderError::Interrupted
    }
}

pub(crate) fn transport_is_malformed(error: &ureq::Error) -> bool {
    matches!(
        error,
        ureq::Error::Protocol(_)
            | ureq::Error::Http(_)
            | ureq::Error::BadUri(_)
            | ureq::Error::TooManyRedirects
            | ureq::Error::RedirectFailed
            | ureq::Error::BodyExceedsLimit(_)
    )
}

#[cfg(test)]
mod tests;
