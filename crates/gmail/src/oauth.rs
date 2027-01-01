//! Google desktop OAuth for Gmail metadata (T3, S1-S3, S11).

use crate::{Clock, SystemClock, TokenSource, build_agent, transport_is_malformed};
use mailherd_engine::ProviderError;
use mailherd_oauth::{Loopback, LoopbackHost};
pub use mailherd_oauth::{OAuthError, Secret};
#[cfg(test)]
pub(crate) use mailherd_oauth::{handle_callback_connection, spawn_callback_tracked};
use serde_json::{Map, Value};
use std::fmt;
use std::time::{Duration, Instant};

pub const AUTH_URI: &str = "https://accounts.google.com/o/oauth2/v2/auth";
/// Older address that the downloaded client files still state. Never opened.
const FILE_AUTH_URI: &str = "https://accounts.google.com/o/oauth2/auth";
pub const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
pub const REVOKE_URI: &str = "https://oauth2.googleapis.com/revoke";
pub const SCOPE: &str = "https://www.googleapis.com/auth/gmail.metadata";

const MAX_CLIENT_FILE_BYTES: usize = 64 * 1024;
const MAX_OAUTH_RESPONSE_BYTES: u64 = 64 * 1024;
const RENEW_MARGIN_MS: u64 = 60_000;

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
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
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
    loopback: Loopback,
    client: ClientConfig,
}

impl fmt::Debug for Authorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Authorization").finish_non_exhaustive()
    }
}

impl Authorization {
    pub fn start(client: ClientConfig) -> Result<(Authorization, String), OAuthError> {
        let loopback = Loopback::bind(LoopbackHost::Ipv4Loopback)?;
        let redirect_uri = loopback.redirect_uri();
        let challenge = loopback.challenge();
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", client.client_id())
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", SCOPE)
            .append_pair("state", loopback.state().expose_secret())
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent")
            .finish();
        let url = format!("{AUTH_URI}?{query}");
        Ok((Authorization { loopback, client }, url))
    }

    pub fn wait<F>(self, timeout: Duration, cancel: F) -> Result<OAuthTokens, OAuthError>
    where
        F: FnMut() -> bool,
    {
        let Authorization { loopback, client } = self;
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
