//! Outlook consumer OAuth with PKCE and id_token address validation.

use crate::{
    Clock, SystemClock, TokenSource, build_agent, normalize_address, transport_is_malformed,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use mailherd_engine::ProviderError;
use mailherd_oauth::{Loopback, LoopbackHost, constant_time_eq, random_secret};
pub use mailherd_oauth::{OAuthError, Secret};
use serde_json::{Map, Value};
use std::fmt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroize;

pub const AUTH_URI: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize";
pub const TOKEN_URI: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
pub const GRAPH_ORIGIN: &str = "https://graph.microsoft.com";
pub const SCOPES: &str = "openid email offline_access https://graph.microsoft.com/Mail.ReadBasic";
pub const SCOPE: &str = SCOPES;

const MAX_OAUTH_RESPONSE_BYTES: u64 = 64 * 1024;
const MAX_ID_TOKEN_BYTES: usize = 64 * 1024;
const RENEW_MARGIN_MS: u64 = 60_000;
const GRAPH_PREFIX: &str = "https://graph.microsoft.com/";
const ISSUER_HOST: &str = "login.microsoftonline.com";

#[derive(Clone, Copy)]
pub(crate) enum Origin {
    Production,
    #[cfg(test)]
    Test(std::net::SocketAddr),
}

impl Origin {
    fn endpoint(self) -> String {
        match self {
            Origin::Production => TOKEN_URI.to_string(),
            #[cfg(test)]
            Origin::Test(addr) => format!("http://{addr}/token"),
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

#[derive(Clone)]
pub struct Client {
    pub(crate) client_id: String,
    pub(crate) agent: ureq::Agent,
    pub(crate) origin: Origin,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    pub fn new(client_id: impl Into<String>) -> Client {
        Client {
            client_id: client_id.into(),
            agent: build_agent(Origin::Production.https_only()),
            origin: Origin::Production,
        }
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    #[cfg(test)]
    pub(crate) fn with_test_origin(self, addr: std::net::SocketAddr) -> Client {
        assert_eq!(
            addr.ip(),
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            "test origin must be 127.0.0.1"
        );
        let mut client = self;
        client.origin = Origin::Test(addr);
        client.agent = build_agent(false);
        client
    }

    fn post_form(&self, form: &[(&str, &str)]) -> Result<OAuthResponse, OAuthError> {
        let url = self.origin.endpoint();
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
        nonce: &Secret,
    ) -> Result<OutlookTokens, OAuthError> {
        let response = self.post_form(&[
            ("code", code),
            ("client_id", &self.client_id),
            ("redirect_uri", redirect_uri),
            ("grant_type", "authorization_code"),
            ("code_verifier", verifier),
            ("scope", SCOPES),
        ])?;
        let body = classify_token_response(response)?;
        let mut parsed = parse_token_body(&body)?;
        let refresh = parsed.refresh.take().ok_or(OAuthError::Malformed)?;
        let id_raw = parsed.id_token.take().ok_or(OAuthError::Malformed)?;
        let mut id_raw = id_raw;
        let address = validate_id_token(&id_raw, &self.client_id, Some(nonce));
        id_raw.zeroize();
        let address = address?;
        let unexpected = match classify_scope(parsed.renewed_scope.as_deref()) {
            ScopeState::MissingBasic => return Err(OAuthError::ScopeMismatch { revoked: false }),
            ScopeState::Unexpected => true,
            ScopeState::Ok => false,
        };
        let mut tokens =
            OutlookTokens::with_clock(self.clone(), refresh, Box::new(SystemClock::new()));
        let now = tokens.clock.now_ms();
        tokens.expires_at_ms = now.saturating_add(parsed.expires_in.saturating_mul(1000));
        tokens.access_token = Some(parsed.access);
        tokens.address = Some(address);
        tokens.unexpected_scope = unexpected;
        Ok(tokens)
    }
}

struct OAuthResponse {
    status: u16,
    body: Vec<u8>,
}

pub struct Authorization {
    loopback: Loopback,
    client: Client,
    nonce: Secret,
}

impl fmt::Debug for Authorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Authorization").finish_non_exhaustive()
    }
}

impl Authorization {
    pub fn start(client: Client) -> Result<(Authorization, String), OAuthError> {
        let loopback = Loopback::bind(LoopbackHost::Localhost)?;
        let redirect_uri = loopback.redirect_uri();
        let challenge = loopback.challenge();
        let nonce = random_secret()?;
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", client.client_id())
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_mode", "query")
            .append_pair("scope", SCOPES)
            .append_pair("state", loopback.state().expose_secret())
            .append_pair("nonce", nonce.expose_secret())
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("prompt", "select_account")
            .finish();
        let url = format!("{AUTH_URI}?{query}");
        Ok((
            Authorization {
                loopback,
                client,
                nonce,
            },
            url,
        ))
    }

    pub fn wait<F>(self, timeout: Duration, cancel: F) -> Result<OutlookTokens, OAuthError>
    where
        F: FnMut() -> bool,
    {
        let Authorization {
            loopback,
            client,
            nonce,
        } = self;
        let redirect_uri = loopback.redirect_uri();
        let verifier = loopback.verifier().clone();
        let deadline = Instant::now().checked_add(timeout);
        let mut cancel = cancel;
        let code = loopback.wait(timeout, &mut cancel)?;
        if cancel() {
            return Err(OAuthError::Cancelled);
        }
        let expired = || deadline.is_some_and(|deadline| Instant::now() >= deadline);
        if expired() {
            return Err(OAuthError::TimedOut);
        }
        match client.exchange_code(
            code.expose_secret(),
            verifier.expose_secret(),
            &redirect_uri,
            &nonce,
        ) {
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
}

pub struct OutlookTokens {
    client: Client,
    refresh_token: Secret,
    access_token: Option<Secret>,
    expires_at_ms: u64,
    clock: Box<dyn Clock>,
    address: Option<String>,
    unexpected_scope: bool,
}

impl fmt::Debug for OutlookTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutlookTokens").finish_non_exhaustive()
    }
}

impl OutlookTokens {
    pub fn new(client: Client, refresh_token: Secret) -> OutlookTokens {
        OutlookTokens::with_clock(client, refresh_token, Box::new(SystemClock::new()))
    }

    pub fn with_clock(
        client: Client,
        refresh_token: Secret,
        clock: Box<dyn Clock>,
    ) -> OutlookTokens {
        OutlookTokens {
            client,
            refresh_token,
            access_token: None,
            expires_at_ms: 0,
            clock,
            address: None,
            unexpected_scope: false,
        }
    }

    pub fn refresh_token(&self) -> &Secret {
        &self.refresh_token
    }

    pub fn address(&self) -> Result<&str, OAuthError> {
        self.address.as_deref().ok_or(OAuthError::Malformed)
    }

    pub fn has_unexpected_scope(&self) -> bool {
        self.unexpected_scope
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
        let response = self.client.post_form(&[
            ("grant_type", "refresh_token"),
            ("client_id", &self.client.client_id),
            ("refresh_token", self.refresh_token.expose_secret()),
            ("scope", SCOPES),
        ])?;
        let body = classify_token_response(response)?;
        let mut parsed = parse_token_body(&body)?;
        if let Some(scope) = parsed.renewed_scope.as_deref() {
            if classify_scope(Some(scope)) != ScopeState::Ok {
                return Err(OAuthError::ScopeMismatch { revoked: false });
            }
        } else {
            return Err(OAuthError::ScopeMismatch { revoked: false });
        }
        let address = match parsed.id_token.take() {
            Some(mut raw) => {
                let result = validate_id_token(&raw, &self.client.client_id, None);
                raw.zeroize();
                result?
            }
            None => match &self.address {
                Some(address) => address.clone(),
                None => return Err(OAuthError::Malformed),
            },
        };
        let now = self.clock.now_ms();
        self.expires_at_ms = now.saturating_add(parsed.expires_in.saturating_mul(1000));
        let result = parsed.access.expose_secret().to_string();
        self.access_token = Some(parsed.access);
        if let Some(rotated) = parsed.refresh {
            self.refresh_token = rotated;
        }
        self.address = Some(address);
        self.unexpected_scope = false;
        Ok(result)
    }
}

impl TokenSource for OutlookTokens {
    fn access_token(&mut self) -> Result<String, ProviderError> {
        self.access_token_checked().map_err(map_oauth_to_provider)
    }

    fn refresh(&mut self) -> Result<String, ProviderError> {
        self.refresh_checked().map_err(map_oauth_to_provider)
    }
}

struct ParsedToken {
    access: Secret,
    refresh: Option<Secret>,
    expires_in: u64,
    renewed_scope: Option<String>,
    id_token: Option<String>,
}

fn parse_token_body(body: &[u8]) -> Result<ParsedToken, OAuthError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| OAuthError::Malformed)?;
    let object = value.as_object().ok_or(OAuthError::Malformed)?;
    let access = required_string(object, "access_token").ok_or(OAuthError::Malformed)?;
    let token_type = required_string(object, "token_type").ok_or(OAuthError::Malformed)?;
    if !token_type.eq_ignore_ascii_case("Bearer") {
        return Err(OAuthError::Malformed);
    }
    let expires_in = object
        .get("expires_in")
        .and_then(Value::as_u64)
        .ok_or(OAuthError::Malformed)?;
    let refresh = match object.get("refresh_token") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if !value.is_empty() => Some(Secret::new(value.clone())),
        Some(_) => return Err(OAuthError::Malformed),
    };
    let renewed_scope = match object.get("scope") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => return Err(OAuthError::Malformed),
    };
    let id_token = match object.get("id_token") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        Some(_) => return Err(OAuthError::Malformed),
    };
    Ok(ParsedToken {
        access: Secret::new(access.to_string()),
        refresh,
        expires_in,
        renewed_scope,
        id_token,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeState {
    Ok,
    MissingBasic,
    Unexpected,
}

fn classify_scope(scope: Option<&str>) -> ScopeState {
    let Some(scope) = scope else {
        return ScopeState::MissingBasic;
    };
    let mut has_basic = false;
    let mut unexpected = false;
    for token in scope.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        let normalized = lower.strip_prefix(GRAPH_PREFIX).unwrap_or(&lower);
        if matches!(
            normalized,
            "openid" | "email" | "profile" | "offline_access"
        ) {
            continue;
        }
        if normalized == "mail.readbasic" {
            has_basic = true;
        } else {
            unexpected = true;
        }
    }
    if !has_basic {
        ScopeState::MissingBasic
    } else if unexpected {
        ScopeState::Unexpected
    } else {
        ScopeState::Ok
    }
}

fn validate_id_token(
    raw: &str,
    client_id: &str,
    expected_nonce: Option<&Secret>,
) -> Result<String, OAuthError> {
    if raw.is_empty() || raw.len() > MAX_ID_TOKEN_BYTES {
        return Err(OAuthError::Malformed);
    }
    let mut parts = raw.split('.');
    let header = parts.next().ok_or(OAuthError::Malformed)?;
    let payload = parts.next().ok_or(OAuthError::Malformed)?;
    let signature = parts.next().ok_or(OAuthError::Malformed)?;
    if parts.next().is_some() || header.is_empty() || payload.is_empty() || signature.is_empty() {
        return Err(OAuthError::Malformed);
    }
    let header_bytes = URL_SAFE_NO_PAD
        .decode(header)
        .map_err(|_| OAuthError::Malformed)?;
    let header_value: Value =
        serde_json::from_slice(&header_bytes).map_err(|_| OAuthError::Malformed)?;
    if !header_value.is_object() {
        return Err(OAuthError::Malformed);
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| OAuthError::Malformed)?;
    let value: Value = serde_json::from_slice(&payload_bytes).map_err(|_| OAuthError::Malformed)?;
    let object = value.as_object().ok_or(OAuthError::Malformed)?;
    if object.get("aud").and_then(Value::as_str) != Some(client_id) {
        return Err(OAuthError::Malformed);
    }
    if let Some(expected_nonce) = expected_nonce {
        let nonce = object
            .get("nonce")
            .and_then(Value::as_str)
            .ok_or(OAuthError::Malformed)?;
        if !constant_time_eq(nonce.as_bytes(), expected_nonce.expose_secret().as_bytes()) {
            return Err(OAuthError::Malformed);
        }
    }
    let exp = object
        .get("exp")
        .and_then(Value::as_u64)
        .ok_or(OAuthError::Malformed)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    if exp <= now {
        return Err(OAuthError::Malformed);
    }
    let issuer = object
        .get("iss")
        .and_then(Value::as_str)
        .ok_or(OAuthError::Malformed)?;
    if !issuer_host_ok(issuer) {
        return Err(OAuthError::Malformed);
    }
    let email = object
        .get("email")
        .and_then(Value::as_str)
        .ok_or(OAuthError::Malformed)?;
    normalize_address(email).ok_or(OAuthError::Malformed)
}

fn issuer_host_ok(issuer: &str) -> bool {
    let Some(rest) = issuer.strip_prefix("https://") else {
        return false;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    !authority.is_empty()
        && !authority.contains('@')
        && !authority.contains(':')
        && authority.eq_ignore_ascii_case(ISSUER_HOST)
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
            Some("invalid_grant" | "interaction_required") => Err(OAuthError::Revoked),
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
