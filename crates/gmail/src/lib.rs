//! Read-only Gmail metadata provider (MH-P05, S1, S3-S5, S10).

use mailherd_engine::{MailProvider, Metadata, Page, ProviderError};
use serde_json::Value;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub mod oauth;
pub use oauth::{Authorization, ClientConfig, OAuthError, OAuthTokens, Secret};

/// Fixed production origin. Only the test constructor can use loopback HTTP.
pub const GMAIL_ORIGIN: &str = "https://gmail.googleapis.com";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
const MAX_RETRY_AFTER_MS: u64 = 60 * 60 * 1000;
/// 300 requests per minute, evenly spread so that no page stalls.
const PACE_INTERVAL_MS: u64 = 200;

/// Access token provider (OAuth is wired in T3).
pub trait TokenSource: Send {
    /// Current bearer token.
    fn access_token(&mut self) -> Result<String, ProviderError>;
    /// Forced refresh after a 401; returns the replacement bearer token.
    fn refresh(&mut self) -> Result<String, ProviderError>;
}

/// Injectable monotonic clock and sleep for pacing.
pub trait Clock: Send {
    fn now_ms(&mut self) -> u64;
    fn sleep_ms(&mut self, ms: u64);
}

struct SystemClock {
    start: Instant,
}

impl SystemClock {
    fn new() -> Self {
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
    fn base_url(self) -> String {
        match self {
            Origin::Production => GMAIL_ORIGIN.to_string(),
            #[cfg(test)]
            Origin::Test(addr) => format!("http://{addr}"),
        }
    }

    fn https_only(self) -> bool {
        match self {
            Origin::Production => true,
            #[cfg(test)]
            Origin::Test(_) => false,
        }
    }
}

pub struct GmailProvider {
    tokens: Box<dyn TokenSource>,
    clock: Box<dyn Clock>,
    agent: ureq::Agent,
    origin: Origin,
    next_at: u64,
}

impl fmt::Debug for GmailProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GmailProvider").finish_non_exhaustive()
    }
}

impl GmailProvider {
    pub fn new(tokens: impl TokenSource + 'static) -> GmailProvider {
        GmailProvider::with_clock(tokens, Box::new(SystemClock::new()))
    }

    pub fn with_clock(tokens: impl TokenSource + 'static, clock: Box<dyn Clock>) -> GmailProvider {
        GmailProvider::with_parts(tokens, clock, Origin::Production)
    }

    #[cfg(test)]
    fn with_test_origin(
        tokens: impl TokenSource + 'static,
        addr: std::net::SocketAddr,
    ) -> GmailProvider {
        GmailProvider::with_test_origin_clock(tokens, addr, Box::new(SystemClock::new()))
    }

    #[cfg(test)]
    fn with_test_origin_clock(
        tokens: impl TokenSource + 'static,
        addr: std::net::SocketAddr,
        clock: Box<dyn Clock>,
    ) -> GmailProvider {
        assert_eq!(
            addr.ip(),
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            "test origin must be 127.0.0.1"
        );
        GmailProvider::with_parts(tokens, clock, Origin::Test(addr))
    }

    fn with_parts(
        tokens: impl TokenSource + 'static,
        clock: Box<dyn Clock>,
        origin: Origin,
    ) -> GmailProvider {
        GmailProvider {
            tokens: Box::new(tokens),
            clock,
            agent: build_agent(origin.https_only()),
            origin,
            next_at: 0,
        }
    }

    /// Connected account address reported by Google (S10).
    pub fn profile_email(&mut self) -> Result<String, ProviderError> {
        let response = self.request(Endpoint::Profile)?;
        parse_profile(response.body.as_deref().unwrap_or_default())
    }

    /// At most 300 requests per minute per instance.
    fn pace(&mut self) {
        let now = self.clock.now_ms();
        let wait = self.next_at.saturating_sub(now);
        if wait > 0 {
            self.clock.sleep_ms(wait);
        }
        self.next_at = now.max(self.next_at) + PACE_INTERVAL_MS;
    }

    fn request(&mut self, endpoint: Endpoint<'_>) -> Result<HttpResponse, ProviderError> {
        // Validate the complete URL before touching credentials or the network (S3).
        let url = build_url(self.origin, endpoint)?;
        let token = self.tokens.access_token()?;
        let first = self.send_once(&url, &token)?;
        if first.status != 401 {
            return classify(endpoint, first);
        }
        let refreshed = self.tokens.refresh()?;
        let second = self.send_once(&url, &refreshed)?;
        if second.status == 401 {
            return Err(ProviderError::Revoked);
        }
        classify(endpoint, second)
    }

    fn send_once(&mut self, url: &str, token: &str) -> Result<HttpResponse, ProviderError> {
        self.pace();
        let response = self
            .agent
            .get(url)
            .header("Authorization", format!("Bearer {token}"))
            .call();
        let mut response = match response {
            Ok(response) => response,
            Err(error) => return Err(map_transport_error(error)),
        };
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = if status == 200 || status == 403 {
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

struct HttpResponse {
    status: u16,
    retry_after: Option<String>,
    body: Option<Vec<u8>>,
}

#[derive(Clone, Copy)]
enum Endpoint<'a> {
    List {
        cursor: Option<&'a str>,
        limit: usize,
    },
    Message {
        id: &'a str,
    },
    Profile,
}

fn build_url(origin: Origin, endpoint: Endpoint<'_>) -> Result<String, ProviderError> {
    let base = origin.base_url();
    match endpoint {
        Endpoint::List { cursor, limit } => {
            let mut url = format!("{base}/gmail/v1/users/me/messages?maxResults={limit}");
            if let Some(token) = cursor.filter(|token| !token.is_empty()) {
                url.push_str("&pageToken=");
                url.push_str(&percent_encode(token));
            }
            url.push_str("&fields=messages/id,nextPageToken,resultSizeEstimate");
            Ok(url)
        }
        Endpoint::Message { id } => {
            if !valid_id(id) {
                return Err(ProviderError::Malformed);
            }
            let encoded = percent_encode(id);
            Ok(format!(
                "{base}/gmail/v1/users/me/messages/{encoded}?format=metadata&metadataHeaders=From&fields=id,threadId,labelIds,internalDate,sizeEstimate,payload/headers"
            ))
        }
        Endpoint::Profile => Ok(format!(
            "{base}/gmail/v1/users/me/profile?fields=emailAddress"
        )),
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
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

fn classify(endpoint: Endpoint<'_>, response: HttpResponse) -> Result<HttpResponse, ProviderError> {
    let has_cursor = matches!(
        endpoint,
        Endpoint::List { cursor: Some(cursor), .. } if !cursor.is_empty()
    );
    match response.status {
        200 => Ok(response),
        429 => Err(ProviderError::Quota {
            retry_after: parse_retry_after(response.retry_after.as_deref()),
        }),
        403 => Err(classify_403(
            response.body.as_deref(),
            response.retry_after.as_deref(),
        )),
        400 if has_cursor => Err(ProviderError::CursorExpired),
        404 if matches!(endpoint, Endpoint::Message { .. }) => Err(ProviderError::NotFound),
        404 if has_cursor => Err(ProviderError::CursorExpired),
        408 | 500..=599 => Err(ProviderError::Interrupted),
        _ => Err(ProviderError::Malformed),
    }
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

fn classify_403(body: Option<&[u8]>, retry_after: Option<&str>) -> ProviderError {
    let reasons = body
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .map(|value| {
            let mut reasons = Vec::new();
            collect_reasons(&value, &mut reasons);
            reasons
        })
        .unwrap_or_default();
    if reasons.iter().any(|reason| {
        matches!(
            reason.as_str(),
            "rateLimitExceeded" | "userRateLimitExceeded" | "quotaExceeded" | "dailyLimitExceeded"
        )
    }) {
        ProviderError::Quota {
            retry_after: parse_retry_after(retry_after),
        }
    } else if reasons
        .iter()
        .any(|reason| matches!(reason.as_str(), "accessNotConfigured" | "SERVICE_DISABLED"))
    {
        ProviderError::ApiDisabled
    } else {
        ProviderError::Revoked
    }
}

fn collect_reasons(value: &Value, reasons: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if key == "reason" {
                    if let Value::String(reason) = child {
                        reasons.push(reason.clone());
                    }
                } else {
                    collect_reasons(child, reasons);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_reasons(item, reasons);
            }
        }
        _ => {}
    }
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

fn parse_page(body: &[u8]) -> Result<Page, ProviderError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| ProviderError::Malformed)?;
    let object = value.as_object().ok_or(ProviderError::Malformed)?;
    let mut ids = Vec::new();
    match object.get("messages") {
        None => {}
        Some(Value::Array(messages)) => {
            for message in messages {
                let id = message
                    .as_object()
                    .and_then(|object| object.get("id"))
                    .and_then(Value::as_str)
                    .ok_or(ProviderError::Malformed)?;
                if !valid_id(id) {
                    return Err(ProviderError::Malformed);
                }
                ids.push(id.to_string());
            }
        }
        Some(_) => return Err(ProviderError::Malformed),
    }
    let next = match object.get("nextPageToken") {
        None => None,
        Some(Value::String(token)) if token.is_empty() => None,
        Some(Value::String(token)) => Some(token.clone()),
        Some(_) => return Err(ProviderError::Malformed),
    };
    Ok(Page { ids, next })
}

fn parse_metadata(body: &[u8], requested_id: &str) -> Result<Metadata, ProviderError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| ProviderError::Malformed)?;
    let object = value.as_object().ok_or(ProviderError::Malformed)?;
    let id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or(ProviderError::Malformed)?;
    if id != requested_id {
        return Err(ProviderError::Malformed);
    }
    let thread = match object.get("threadId") {
        None => None,
        Some(Value::String(thread)) => Some(thread.clone()),
        Some(_) => return Err(ProviderError::Malformed),
    };
    let unread = match object.get("labelIds") {
        None => Some(false),
        Some(Value::Array(labels)) => {
            let mut unread = false;
            for label in labels {
                let label = label.as_str().ok_or(ProviderError::Malformed)?;
                if label == "UNREAD" {
                    unread = true;
                }
            }
            Some(unread)
        }
        Some(_) => return Err(ProviderError::Malformed),
    };
    let received = match object.get("internalDate") {
        None => None,
        Some(Value::String(date)) => Some(parse_strict_i64(date)?),
        Some(_) => return Err(ProviderError::Malformed),
    };
    let estimated_bytes = match object.get("sizeEstimate") {
        None => None,
        Some(Value::Number(number)) => Some(number.as_u64().ok_or(ProviderError::Malformed)?),
        Some(_) => return Err(ProviderError::Malformed),
    };
    let sender = match object.get("payload") {
        None => None,
        Some(payload) => parse_from_header(payload)?,
    };
    Ok(Metadata {
        id: id.to_string(),
        thread,
        sender,
        received,
        unread,
        estimated_bytes,
    })
}

fn parse_strict_i64(value: &str) -> Result<i64, ProviderError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ProviderError::Malformed);
    }
    value.parse::<i64>().map_err(|_| ProviderError::Malformed)
}

fn parse_from_header(payload: &Value) -> Result<Option<String>, ProviderError> {
    let object = payload.as_object().ok_or(ProviderError::Malformed)?;
    let Some(headers) = object.get("headers") else {
        return Ok(None);
    };
    let headers = headers.as_array().ok_or(ProviderError::Malformed)?;
    let mut from = None;
    let mut count = 0usize;
    for header in headers {
        let header = header.as_object().ok_or(ProviderError::Malformed)?;
        let name = header
            .get("name")
            .and_then(Value::as_str)
            .ok_or(ProviderError::Malformed)?;
        let value = header
            .get("value")
            .and_then(Value::as_str)
            .ok_or(ProviderError::Malformed)?;
        if name.eq_ignore_ascii_case("From") {
            count += 1;
            if count == 1 {
                from = Some(value);
            }
        }
    }
    if count != 1 {
        return Ok(None);
    }
    Ok(from.and_then(parse_sender))
}

fn parse_sender(raw: &str) -> Option<String> {
    let unfolded = unfold(raw)?;
    let cleaned = strip_comments(&unfolded)?;
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut in_quote = false;
    let mut escaped = false;
    let mut angle_start = None;
    let mut angle_end = None;
    let mut comma = false;
    for (index, ch) in trimmed.char_indices() {
        if in_quote {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => in_quote = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_quote = true,
            ',' => comma = true,
            '<' => {
                if angle_start.is_some() || angle_end.is_some() {
                    return None;
                }
                angle_start = Some(index);
            }
            '>' => {
                if angle_start.is_none() || angle_end.is_some() {
                    return None;
                }
                angle_end = Some(index);
            }
            _ => {}
        }
    }
    if in_quote || escaped {
        return None;
    }
    let addr = match (angle_start, angle_end) {
        (Some(start), Some(end)) if start < end => {
            let after = &trimmed[end + 1..];
            if !after.trim().is_empty() {
                return None;
            }
            // "Doe, Jane <a>" is one sender; "a@x, Jane <b>" is two.
            if comma && display_has_unquoted_at(&trimmed[..start]) {
                return None;
            }
            trimmed[start + 1..end].trim()
        }
        (None, None) if !comma => trimmed,
        _ => return None,
    };
    parse_addr_spec(addr)
}

fn display_has_unquoted_at(display: &str) -> bool {
    let mut in_quote = false;
    let mut escaped = false;
    for ch in display.chars() {
        if in_quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quote = false;
            }
        } else if ch == '"' {
            in_quote = true;
        } else if ch == '@' {
            return true;
        }
    }
    false
}

fn unfold(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            match chars.peek() {
                Some(' ') | Some('\t') => {}
                _ => return None,
            }
        } else if ch.is_control() && ch != '\t' {
            return None;
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

fn strip_comments(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let mut in_quote = false;
    let mut escaped = false;
    let mut depth = 0usize;
    for ch in input.chars() {
        if in_quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quote = false;
            }
            continue;
        }
        if depth > 0 {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        out.push(' ');
                    }
                }
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => {
                in_quote = true;
                out.push(ch);
            }
            '(' => depth = 1,
            ')' => return None,
            _ => out.push(ch),
        }
    }
    if depth != 0 || in_quote {
        return None;
    }
    Some(out)
}

fn parse_addr_spec(addr: &str) -> Option<String> {
    if addr.is_empty() || addr != addr.trim() {
        return None;
    }
    if !addr.is_ascii() || addr.chars().any(|ch| ch.is_ascii_control()) {
        return None;
    }
    let mut in_quote = false;
    let mut escaped = false;
    let mut at = None;
    for (index, ch) in addr.char_indices() {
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
    if in_quote || escaped || addr.len() > 254 {
        return None;
    }
    let at = at?;
    validate_local(&addr[..at])?;
    validate_domain(&addr[at + 1..])?;
    Some(addr.to_ascii_lowercase())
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

fn parse_profile(body: &[u8]) -> Result<String, ProviderError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| ProviderError::Malformed)?;
    let object = value.as_object().ok_or(ProviderError::Malformed)?;
    let address = object
        .get("emailAddress")
        .and_then(Value::as_str)
        .ok_or(ProviderError::Malformed)?;
    if parse_addr_spec(address).is_none() {
        return Err(ProviderError::Malformed);
    }
    Ok(address.to_string())
}

impl MailProvider for GmailProvider {
    fn list_page(&mut self, cursor: Option<&str>, limit: usize) -> Result<Page, ProviderError> {
        let response = self.request(Endpoint::List { cursor, limit })?;
        parse_page(response.body.as_deref().unwrap_or_default())
    }

    fn get_metadata(&mut self, id: &str) -> Result<Metadata, ProviderError> {
        let response = self.request(Endpoint::Message { id })?;
        parse_metadata(response.body.as_deref().unwrap_or_default(), id)
    }
}

#[cfg(test)]
mod tests;
