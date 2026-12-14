//! Sign in with ChatGPT, for a locally run app: requests are billed to the
//! signed-in user's ChatGPT plan, so no API keys are needed.
//!
//! Follows the OpenAI developer docs under
//! <https://developers.openai.com/siwc/token-sharing-open-source>:
//!
//! * OAuth 2.0 authorization code + PKCE (S256) in the system browser, with a
//!   loopback redirect `http://127.0.0.1:<port>/auth/callback`.
//! * First sign-in registers a client with `client_id=dynamic_agent_client`;
//!   the callback returns the issued `client_id`, which is persisted and
//!   reused for every later sign-in and refresh.
//! * The ID token is validated (RS256 via JWKS, `iss`, `aud`, `nonce`, `exp`,
//!   `iat`), and plan usage is only treated as granted when the token response
//!   includes the `chatgpt.tokens.use.direct` scope.
//! * Rotating refresh tokens are refreshed under a process-local mutex plus a
//!   cross-process lock file and persisted atomically.
//! * Inference uses `POST /v1/responses` with `store:false, stream:true`;
//!   success only on `response.completed`.
//! * [`ChatGpt::respond_with_tools`] adds Responses function tools: it sends
//!   `tools`, runs each `function_call` the model streams through a caller
//!   closure, sends the `function_call_output` items back and repeats until
//!   the model answers in text (with a step limit and cancellation).
//!
//! Everything is blocking and meant to run on a worker `std::thread`. A
//! [`ChatGpt`] is `Send + Sync`; wrap it in an `Arc` to share it.
//!
//! Secrets (access, refresh and ID tokens) never appear in `Debug` output,
//! error messages, or URLs. On Windows they are stored encrypted with DPAPI.

mod browser;
mod client;
mod error;
mod http;
mod jwt;
mod listener;
mod oauth;
mod responses;
mod sse;
mod store;
mod util;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub use browser::open_system_browser;
pub use client::{Account, ChatGpt, SignOutReport, ToolRun};
pub use error::{ApiError, ApiErrorKind, Error};
pub use responses::{default_model, ChatMessage, Model, Role};
pub use sse::FunctionCall;

/// `client_id` sent on the first sign-in, before OpenAI issues a real one.
pub const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";

/// Scopes requested at sign-in: identity (`openid profile email`) plus plan
/// usage (`offline_access resource.invoke chatgpt.tokens.use.direct`).
pub const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

/// The scope that must be granted before any inference call.
pub const PLAN_USAGE_SCOPE: &str = "chatgpt.tokens.use.direct";

/// Where users manage ChatGPT plan usage (link this from usage-limit UI).
pub const MANAGE_USAGE_URL: &str = "https://chatgpt.com/settings/usage";

/// Callback path on the loopback listener. Only the port may vary between
/// sign-ins; scheme, host and path stay fixed.
pub const CALLBACK_PATH: &str = "/auth/callback";

/// OpenAI endpoints. [`Endpoints::default`] returns production values; tests
/// point every field at a local mock server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoints {
    /// `https://auth.openai.com/api/accounts/authorize`
    pub authorize: String,
    /// `https://auth.openai.com/api/accounts/oauth/token`
    pub token: String,
    /// `https://auth.openai.com/api/accounts/oauth/revoke`
    pub revoke: String,
    /// `https://auth.openai.com/.well-known/jwks.json`
    pub jwks: String,
    /// Expected ID token `iss`: `https://auth.openai.com`
    pub issuer: String,
    /// Base for `/models` and `/responses`: `https://api.openai.com/v1`
    pub api_base: String,
    /// OAuth `resource` parameter: `https://api.openai.com/v1`
    pub resource: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            authorize: "https://auth.openai.com/api/accounts/authorize".into(),
            token: "https://auth.openai.com/api/accounts/oauth/token".into(),
            revoke: "https://auth.openai.com/api/accounts/oauth/revoke".into(),
            jwks: "https://auth.openai.com/.well-known/jwks.json".into(),
            issuer: "https://auth.openai.com".into(),
            api_base: "https://api.openai.com/v1".into(),
            resource: "https://api.openai.com/v1".into(),
        }
    }
}

/// Configuration for [`ChatGpt::open`].
#[derive(Clone, Debug)]
pub struct Config {
    /// Sent once as `agent_name_hint` on the first (registering) sign-in.
    pub app_name: String,
    /// Directory for the host ID and the protected session file. Created if
    /// missing. Use a per-user app-data directory, not the repo.
    pub storage_dir: PathBuf,
    pub endpoints: Endpoints,
    /// Preferred loopback port (default 1455). If busy, an OS-chosen port is
    /// used. `0` always uses an OS-chosen port.
    pub callback_port: u16,
    /// How long [`ChatGpt::sign_in`] waits for the browser callback.
    pub sign_in_timeout: Duration,
    /// Connect timeout for HTTP requests.
    pub connect_timeout: Duration,
    /// Per-read inactivity timeout (also bounds silent gaps in a stream).
    pub read_timeout: Duration,
    /// Refresh the access token when it expires within this window.
    pub refresh_skew: Duration,
}

impl Config {
    pub fn new(app_name: impl Into<String>, storage_dir: impl Into<PathBuf>) -> Self {
        Self {
            app_name: app_name.into(),
            storage_dir: storage_dir.into(),
            endpoints: Endpoints::default(),
            callback_port: 1455,
            sign_in_timeout: Duration::from_secs(300),
            connect_timeout: Duration::from_secs(20),
            read_timeout: Duration::from_secs(180),
            refresh_skew: Duration::from_secs(120),
        }
    }
}

/// Cooperative cancellation for [`ChatGpt::sign_in`] and streaming calls.
/// Clone it, hand one copy to the worker, call [`CancelToken::cancel`] from
/// the UI thread.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}
