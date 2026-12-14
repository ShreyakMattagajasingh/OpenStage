//! Error types. No variant ever carries a token; server-provided text is
//! truncated and only ever comes from error bodies.

use std::fmt;

use crate::MANAGE_USAGE_URL;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("ChatGPT sign-in was cancelled")]
    Cancelled,
    #[error("ChatGPT sign-in timed out waiting for the browser")]
    TimedOut,
    #[error("another ChatGPT sign-in is already in progress")]
    SignInInProgress,
    #[error("ChatGPT sign-in was declined in the browser")]
    AccessDenied,
    #[error("ChatGPT sign-in failed: {0}")]
    Authorization(String),
    #[error(
        "the sign-in response did not belong to this attempt (state mismatch); please try again"
    )]
    StateMismatch,
    #[error("ChatGPT registration is incomplete: no client ID was issued; please try again")]
    RegistrationIncomplete,
    #[error("the sign-in returned a different client ID than this app registered")]
    ClientMismatch,
    #[error("signed in as a different ChatGPT account than the saved one; sign out and forget the account first")]
    AccountMismatch,
    #[error("the ChatGPT ID token was rejected: {0}")]
    IdToken(String),
    #[error("not signed in to ChatGPT")]
    NotSignedIn,
    #[error(
        "ChatGPT plan usage is not enabled for this sign-in; sign in again and allow plan usage"
    )]
    PlanUsageNotGranted,
    #[error("the ChatGPT session expired or was revoked; please sign in again")]
    SessionExpired,
    #[error("OpenAI rejected this app's client registration (invalid_client)")]
    InvalidClient,
    #[error("{0}")]
    Api(ApiError),
    #[error("the model declined the request: {0}")]
    Refusal(String),
    #[error("the response was cut short ({0})")]
    Incomplete(String),
    #[error("the assistant used all {0} tool steps without finishing")]
    ToolStepLimit(usize),
    #[error("network error talking to OpenAI: {0}")]
    Network(String),
    #[error("unexpected response from OpenAI: {0}")]
    Protocol(String),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("ChatGPT credential storage error: {0}")]
    Storage(String),
    #[error("could not open the browser: {0}")]
    Browser(String),
    #[error("could not start the local sign-in listener: {0}")]
    Listener(String),
}

impl Error {
    /// True for ChatGPT plan usage limits (pause plan-based requests and
    /// point the user at [`MANAGE_USAGE_URL`]).
    pub fn is_usage_limit(&self) -> bool {
        matches!(self, Error::Api(e) if e.kind() == ApiErrorKind::UsageLimitExceeded)
    }

    /// True when the server refused the `tools` field of the request.
    pub fn tools_unsupported(&self) -> bool {
        matches!(self, Error::Api(e) if e.kind() == ApiErrorKind::UnsupportedCapability
            && e.param.as_deref().is_some_and(|p| p.starts_with("tool")))
    }

    /// True when the user must run the sign-in flow again.
    pub fn needs_sign_in(&self) -> bool {
        matches!(
            self,
            Error::NotSignedIn | Error::SessionExpired | Error::PlanUsageNotGranted
        )
    }

    /// True for transient failures that may succeed later with backoff.
    pub fn is_transient(&self) -> bool {
        match self {
            Error::Network(_) => true,
            Error::Api(e) => matches!(
                e.kind(),
                ApiErrorKind::UsageUnavailable | ApiErrorKind::ServiceUnavailable
            ),
            _ => false,
        }
    }
}

/// Classification of Responses API errors from the SIWC errors guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiErrorKind {
    /// `subscription_sharing_usage_limit_exceeded` (429).
    UsageLimitExceeded,
    /// `subscription_sharing_usage_unavailable` (503).
    UsageUnavailable,
    /// `subscription_sharing_user_not_eligible` (403).
    NotEligible,
    /// `subscription_sharing_unsupported_capability` (400); see `param`.
    UnsupportedCapability,
    /// `subscription_sharing_invalid_user` (401).
    InvalidUser,
    /// `subscription_sharing_user_unavailable` / other 503.
    ServiceUnavailable,
    /// `subscription_sharing_route_not_supported`, `chatpass_v2_*`, other 403.
    NotPermitted,
    /// Any other 401.
    Unauthorized,
    Other,
}

/// An error returned by the Responses/models API, either as an HTTP error
/// body or inside a `response.failed` / `error` stream event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApiError {
    /// HTTP status, when the error came from a non-2xx response.
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: Option<String>,
    pub param: Option<String>,
}

impl ApiError {
    pub fn kind(&self) -> ApiErrorKind {
        match self.code.as_deref() {
            Some("subscription_sharing_usage_limit_exceeded") => ApiErrorKind::UsageLimitExceeded,
            Some("subscription_sharing_usage_unavailable") => ApiErrorKind::UsageUnavailable,
            Some("subscription_sharing_user_not_eligible") => ApiErrorKind::NotEligible,
            Some("subscription_sharing_unsupported_capability") => {
                ApiErrorKind::UnsupportedCapability
            }
            Some("subscription_sharing_invalid_user") => ApiErrorKind::InvalidUser,
            Some("subscription_sharing_user_unavailable") => ApiErrorKind::ServiceUnavailable,
            Some("subscription_sharing_route_not_supported")
            | Some("chatpass_v2_scope_not_authorized")
            | Some("chatpass_v2_invalid_authorization_context") => ApiErrorKind::NotPermitted,
            _ => match self.status {
                Some(401) => ApiErrorKind::Unauthorized,
                Some(403) => ApiErrorKind::NotPermitted,
                Some(503) => ApiErrorKind::ServiceUnavailable,
                _ => ApiErrorKind::Other,
            },
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind() {
            ApiErrorKind::UsageLimitExceeded => write!(
                f,
                "You've reached a ChatGPT plan usage limit for this app. Check your usage at {MANAGE_USAGE_URL}"
            ),
            ApiErrorKind::UsageUnavailable => write!(
                f,
                "ChatGPT plan usage couldn't be checked right now. Please try again shortly."
            ),
            ApiErrorKind::NotEligible => write!(
                f,
                "This ChatGPT account or workspace isn't eligible to use its plan in this app."
            ),
            ApiErrorKind::UnsupportedCapability => match &self.param {
                Some(p) => write!(
                    f,
                    "ChatGPT plan usage doesn't support part of this request ({p})."
                ),
                None => write!(
                    f,
                    "ChatGPT plan usage doesn't support part of this request."
                ),
            },
            ApiErrorKind::InvalidUser => write!(
                f,
                "OpenAI did not accept this ChatGPT session. If it keeps happening, sign in again."
            ),
            ApiErrorKind::ServiceUnavailable => write!(
                f,
                "ChatGPT plan usage is temporarily unavailable. Please try again shortly."
            ),
            ApiErrorKind::NotPermitted | ApiErrorKind::Unauthorized | ApiErrorKind::Other => {
                write!(f, "OpenAI request failed")?;
                if let Some(s) = self.status {
                    write!(f, " (HTTP {s})")?;
                }
                if let Some(c) = &self.code {
                    write!(f, " [{c}]")?;
                }
                if let Some(m) = &self.message {
                    write!(f, ": {m}")?;
                }
                Ok(())
            }
        }
    }
}

impl ApiError {
    /// Build from an error JSON value: `{"error":{...}}`, a bare error object
    /// `{"code","message","param"}`, or `{"detail":"..."}`.
    pub(crate) fn from_json(status: Option<u16>, v: &serde_json::Value) -> Self {
        let obj = match v.get("error") {
            Some(e) if e.is_object() => e,
            _ => v,
        };
        let s = |k: &str| {
            obj.get(k)
                .and_then(|x| x.as_str())
                .map(|x| crate::util::truncate(x, 300))
        };
        let mut e = ApiError {
            status,
            code: s("code").or_else(|| s("type").filter(|t| t != "error")),
            message: s("message"),
            param: s("param"),
        };
        if e.message.is_none() {
            e.message = v
                .get("detail")
                .and_then(|d| d.as_str())
                .map(|d| crate::util::truncate(d, 300));
        }
        if e.message.is_none() {
            if let Some(t) = v.get("error").and_then(|x| x.as_str()) {
                e.message = Some(crate::util::truncate(t, 300));
            }
        }
        e
    }

    pub(crate) fn from_body(status: u16, body: &str) -> Self {
        match serde_json::from_str::<serde_json::Value>(body) {
            Ok(v) => Self::from_json(Some(status), &v),
            Err(_) => ApiError {
                status: Some(status),
                message: (!body.trim().is_empty()).then(|| crate::util::truncate(body.trim(), 300)),
                ..Default::default()
            },
        }
    }
}
