//! OAuth pieces: PKCE attempt values, the authorize URL, callback parsing,
//! and token-endpoint calls (code exchange, refresh, revoke).

use std::fmt;

use serde::Deserialize;
use serde_json::Value;

use crate::http::Http;
use crate::util::{b64url, ct_eq, random_token, sha256, truncate};
use crate::{Endpoints, Error, DYNAMIC_CLIENT_ID, SCOPES};

/// Values for one authorization attempt. Kept in memory only.
pub(crate) struct Attempt {
    pub state: String,
    pub nonce: String,
    pub verifier: String,
    pub redirect_uri: String,
    /// Issued client ID for reauthorization; `None` registers a new client.
    pub client_id: Option<String>,
}

impl fmt::Debug for Attempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attempt")
            .field("redirect_uri", &self.redirect_uri)
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

impl Attempt {
    pub fn new(redirect_uri: String, client_id: Option<String>) -> Result<Self, Error> {
        Ok(Self {
            state: random_token(32)?,
            nonce: random_token(32)?,
            // 64 random bytes -> 86 base64url chars (RFC 7636: 43..=128).
            verifier: random_token(64)?,
            redirect_uri,
            client_id,
        })
    }

    pub fn challenge(&self) -> String {
        b64url(&sha256(self.verifier.as_bytes()))
    }

    pub fn authorize_url(
        &self,
        ep: &Endpoints,
        host_id: &str,
        app_name: &str,
        login_hint: Option<&str>,
    ) -> Result<String, Error> {
        let mut url = url::Url::parse(&ep.authorize)
            .map_err(|e| Error::InvalidRequest(format!("authorize endpoint: {e}")))?;
        {
            let mut q = url.query_pairs_mut();
            match &self.client_id {
                Some(id) => {
                    q.append_pair("client_id", id);
                }
                None => {
                    q.append_pair("client_id", DYNAMIC_CLIENT_ID);
                    q.append_pair("agent_name_hint", app_name);
                }
            }
            q.append_pair("ext_agent_host_id", host_id);
            if let (Some(_), Some(hint)) = (&self.client_id, login_hint) {
                q.append_pair("login_hint", hint);
            }
            q.append_pair("response_type", "code");
            q.append_pair("redirect_uri", &self.redirect_uri);
            q.append_pair("scope", SCOPES);
            q.append_pair("resource", &ep.resource);
            q.append_pair("state", &self.state);
            q.append_pair("nonce", &self.nonce);
            q.append_pair("code_challenge", &self.challenge());
            q.append_pair("code_challenge_method", "S256");
        }
        Ok(url.into())
    }
}

/// A successful callback (state already verified).
#[derive(Debug)]
pub(crate) struct CallbackOk {
    pub code: String,
    pub scope: Option<String>,
    pub client_id: Option<String>,
}

/// Parse the loopback callback query and check `state`.
pub(crate) fn parse_callback(query: &str, expected_state: &str) -> Result<CallbackOk, Error> {
    let mut code = None;
    let mut state = None;
    let mut error = None;
    let mut error_description = None;
    let mut scope = None;
    let mut client_id = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        let v = v.into_owned();
        match k.as_ref() {
            "code" => code = Some(v),
            "state" => state = Some(v),
            "error" => error = Some(v),
            "error_description" => error_description = Some(v),
            "scope" => scope = Some(v),
            "client_id" => client_id = Some(v),
            _ => {}
        }
    }
    let state_ok = state
        .as_deref()
        .is_some_and(|s| ct_eq(s.as_bytes(), expected_state.as_bytes()));
    if let Some(err) = error {
        if state.is_some() && !state_ok {
            return Err(Error::StateMismatch);
        }
        if err == "access_denied" {
            return Err(Error::AccessDenied);
        }
        let mut msg = truncate(&err, 80);
        if let Some(d) = error_description {
            msg.push_str(": ");
            msg.push_str(&truncate(&d, 200));
        }
        return Err(Error::Authorization(msg));
    }
    if !state_ok {
        return Err(Error::StateMismatch);
    }
    let code = code
        .filter(|c| !c.is_empty())
        .ok_or_else(|| Error::Authorization("the callback had no authorization code".into()))?;
    Ok(CallbackOk {
        code,
        scope,
        client_id: client_id.filter(|c| !c.is_empty()),
    })
}

/// Token endpoint success body. `Debug` is deliberately not derived.
#[derive(Deserialize)]
pub(crate) struct TokenResponse {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    pub token_type: Option<String>,
    pub expires_in: Option<u64>,
    pub scope: Option<String>,
    pub earliest_refresh_at: Option<Value>,
}

impl TokenResponse {
    /// `earliest_refresh_at` is undocumented beyond its name; accept Unix
    /// seconds as a number or numeric string, ignore anything else.
    pub fn earliest_refresh_at(&self) -> Option<u64> {
        match self.earliest_refresh_at.as_ref()? {
            Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
    }
}

/// Token endpoint failure, from `{"error": "...", "error_description": ...}`
/// (or an `{"error": {"code", "message"}}` object).
#[derive(Debug)]
pub(crate) struct TokenError {
    pub status: u16,
    pub code: Option<String>,
    pub description: Option<String>,
}

impl TokenError {
    fn from_body(status: u16, body: &str) -> Self {
        let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let (code, description) = match v.get("error") {
            Some(Value::String(c)) => (
                Some(c.clone()),
                v.get("error_description")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            ),
            Some(o @ Value::Object(_)) => (
                o.get("code").and_then(Value::as_str).map(str::to_owned),
                o.get("message").and_then(Value::as_str).map(str::to_owned),
            ),
            _ => (None, None),
        };
        Self {
            status,
            code: code.map(|c| truncate(&c, 80)),
            description: description.map(|d| truncate(&d, 200)),
        }
    }

    /// Refresh-token errors that mean "sign in again" (errors guide).
    pub fn is_terminal_refresh(&self) -> bool {
        const TERMINAL: &[&str] = &[
            "invalid_grant",
            "invalid_refresh_token",
            "token_expired",
            "refresh_token_expired",
            "refresh_token_invalidated",
            "refresh_token_reused",
        ];
        let code_hit = self.code.as_deref().is_some_and(|c| TERMINAL.contains(&c));
        let desc_hit = self
            .description
            .as_deref()
            .is_some_and(|d| TERMINAL.iter().any(|t| d.contains(t)));
        code_hit || desc_hit
    }

    pub fn is_invalid_client(&self) -> bool {
        self.code.as_deref() == Some("invalid_client")
    }

    pub fn into_error(self) -> Error {
        if self.is_invalid_client() {
            return Error::InvalidClient;
        }
        let mut msg = format!("token endpoint returned HTTP {}", self.status);
        if let Some(c) = &self.code {
            msg.push_str(&format!(" [{c}]"));
        }
        if let Some(d) = &self.description {
            msg.push_str(&format!(": {d}"));
        }
        if self.status >= 500 {
            Error::Network(msg)
        } else {
            Error::Authorization(msg)
        }
    }
}

pub(crate) enum TokenOutcome {
    Ok(TokenResponse),
    Err(TokenError),
}

fn token_call(http: &Http, url: &str, form: &[(&str, &str)]) -> Result<TokenOutcome, Error> {
    let reply = http.post_form(url, form)?;
    if reply.status == 200 {
        let parsed: TokenResponse = serde_json::from_str(&reply.body).map_err(|_| {
            Error::Protocol("the token endpoint returned an unreadable success response".into())
        })?;
        if parsed.access_token.is_empty() {
            return Err(Error::Protocol(
                "the token endpoint returned no access token".into(),
            ));
        }
        Ok(TokenOutcome::Ok(parsed))
    } else {
        Ok(TokenOutcome::Err(TokenError::from_body(
            reply.status,
            &reply.body,
        )))
    }
}

pub(crate) fn exchange_code(
    http: &Http,
    ep: &Endpoints,
    client_id: &str,
    code: &str,
    attempt: &Attempt,
) -> Result<TokenOutcome, Error> {
    token_call(
        http,
        &ep.token,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("code", code),
            ("code_verifier", &attempt.verifier),
            ("redirect_uri", &attempt.redirect_uri),
            ("resource", &ep.resource),
        ],
    )
}

pub(crate) fn refresh(
    http: &Http,
    ep: &Endpoints,
    client_id: &str,
    refresh_token: &str,
) -> Result<TokenOutcome, Error> {
    // `scope` omitted on purpose: keeps the existing grant.
    token_call(
        http,
        &ep.token,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token),
            ("resource", &ep.resource),
        ],
    )
}

/// Revoke a refresh token. `Ok(true)` only on HTTP 200 (also returned for an
/// already-invalid token). Retries network errors / 5xx with backoff.
pub(crate) fn revoke(http: &Http, ep: &Endpoints, client_id: &str, refresh_token: &str) -> bool {
    let mut delay = std::time::Duration::from_millis(250);
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(delay);
            delay *= 2;
        }
        match http.post_form(
            &ep.revoke,
            &[
                ("token", refresh_token),
                ("token_type_hint", "refresh_token"),
                ("client_id", client_id),
            ],
        ) {
            Ok(r) if r.status == 200 => return true,
            Ok(r) if r.status >= 500 => continue,
            Ok(_) => return false,
            Err(_) => continue,
        }
    }
    false
}
