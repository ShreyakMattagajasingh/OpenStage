//! The blocking client: sign-in, session state, refresh, sign-out, models,
//! and Responses inference.

use std::io::BufReader;
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use crate::http::{Http, StreamReply};
use crate::jwt::{self, Expect, IdClaims, Jwks, JwtError};
use crate::listener::{respond_page, Loopback};
use crate::oauth::{self, Attempt, TokenOutcome, TokenResponse};
use crate::responses::{
    body_from_input, build_body, history_input, parse_models, ChatMessage, Model,
};
use crate::sse::{FunctionCall, TurnOutput};
use crate::store::{AccountRecord, Record, Store, Tokens, PROTECTED_AT_REST};
use crate::util::now_unix;
use crate::{sse, ApiError, CancelToken, Config, Error, DYNAMIC_CLIENT_ID, PLAN_USAGE_SCOPE};
use serde_json::{json, Value};

/// The signed-in ChatGPT account, as shown in the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// Display label: email, else name, else "ChatGPT account".
    pub label: String,
    pub email: Option<String>,
    /// True only if the ID token carried `email_verified: true`.
    pub email_verified: bool,
    pub name: Option<String>,
    /// `chatgpt.tokens.use.direct` was granted: inference is allowed.
    pub plan_usage: bool,
}

/// Result of [`ChatGpt::sign_out`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignOutReport {
    /// False if OpenAI did not confirm revocation (tokens were still cleared
    /// locally). Tell the user they can disconnect the app in ChatGPT
    /// settings.
    pub remote_revoked: bool,
}

/// The result of [`ChatGpt::respond_with_tools`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRun {
    /// What the assistant said, step by step, joined by blank lines.
    pub text: String,
    /// Requests made.
    pub steps: usize,
    /// Function calls run.
    pub tool_calls: usize,
}

/// Blocking Sign in with ChatGPT client. `Send + Sync`; share with `Arc`.
pub struct ChatGpt {
    cfg: Config,
    store: Store,
    http: Http,
    state: Mutex<Record>,
    jwks: Mutex<Option<Jwks>>,
    refresh_lock: Mutex<()>,
    sign_in_lock: Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn parse_scopes(s: Option<&str>) -> Vec<String> {
    let mut v: Vec<String> = s
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    v.sort();
    v.dedup();
    v
}

fn label_for(a: &AccountRecord) -> String {
    a.email
        .clone()
        .or_else(|| a.name.clone())
        .unwrap_or_else(|| "ChatGPT account".to_owned())
}

impl ChatGpt {
    /// Open the client and load any saved session from `config.storage_dir`.
    /// Creates the per-install host ID on first use. A session file that
    /// cannot be decrypted (e.g. copied from another Windows user) is moved
    /// aside to `chatgpt-session.bin.unreadable` and the client starts
    /// signed out.
    pub fn open(config: Config) -> Result<Self, Error> {
        let store = Store::new(&config.storage_dir)?;
        store.host_id()?;
        let record = match store.load() {
            Ok(r) => r,
            Err(_) => {
                let p = store.session_path();
                let _ = std::fs::rename(&p, p.with_extension("bin.unreadable"));
                Record::default()
            }
        };
        Ok(Self {
            http: Http::new(&config),
            cfg: config,
            store,
            state: Mutex::new(record),
            jwks: Mutex::new(None),
            refresh_lock: Mutex::new(()),
            sign_in_lock: Mutex::new(()),
        })
    }

    /// Whether tokens are encrypted at rest on this platform (DPAPI on
    /// Windows). Elsewhere the file is only permission-restricted (0600).
    pub fn storage_is_encrypted() -> bool {
        PROTECTED_AT_REST
    }

    /// The signed-in account, or `None` when signed out.
    pub fn account(&self) -> Option<Account> {
        let st = lock(&self.state);
        let (a, t) = (st.account.as_ref()?, st.tokens.as_ref()?);
        Some(Account {
            label: label_for(a),
            email: a.email.clone(),
            email_verified: a.email_verified,
            name: a.name.clone(),
            plan_usage: t.has_scope(PLAN_USAGE_SCOPE),
        })
    }

    pub fn is_signed_in(&self) -> bool {
        self.account().is_some()
    }

    /// True when signed in and `chatgpt.tokens.use.direct` was granted.
    pub fn plan_usage_granted(&self) -> bool {
        self.account().is_some_and(|a| a.plan_usage)
    }

    pub fn account_label(&self) -> Option<String> {
        self.account().map(|a| a.label)
    }

    // -----------------------------------------------------------------------
    // Sign-in

    /// Run the browser sign-in. Blocks until the loopback callback arrives,
    /// `cancel` is triggered, or `config.sign_in_timeout` passes. Call it on
    /// a worker thread.
    ///
    /// `open_browser` receives the authorization URL and must open it in
    /// the system browser (e.g. [`crate::open_system_browser`]). The URL
    /// contains no tokens, but do not log it anyway.
    ///
    /// The first sign-in registers a client (`dynamic_agent_client`); later
    /// sign-ins reuse the saved issued client ID and the same host ID.
    pub fn sign_in(
        &self,
        open_browser: &mut dyn FnMut(&str) -> Result<(), String>,
        cancel: &CancelToken,
    ) -> Result<Account, Error> {
        let _guard = match self.sign_in_lock.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return Err(Error::SignInInProgress),
        };
        let host_id = self.store.host_id()?;
        let (saved_client, saved_account) = {
            let st = lock(&self.state);
            (st.client_id.clone(), st.account.clone())
        };
        let listener = Loopback::bind(self.cfg.callback_port)?;
        let attempt = Attempt::new(listener.redirect_uri(), saved_client)?;
        let login_hint = saved_account.as_ref().and_then(|a| a.email.clone());
        let url = attempt.authorize_url(
            &self.cfg.endpoints,
            &host_id,
            &self.cfg.app_name,
            login_hint.as_deref(),
        )?;
        open_browser(&url).map_err(Error::Browser)?;
        let deadline = Instant::now() + self.cfg.sign_in_timeout;
        let cb = listener.wait(cancel, deadline)?;
        let result = self.finish_sign_in(&attempt, &cb.query, saved_account.as_ref());
        match &result {
            Ok(acc) => respond_page(cb.stream, true, &format!("Signed in as {}.", acc.label)),
            Err(e) => respond_page(cb.stream, false, &e.to_string()),
        }
        result
    }

    fn finish_sign_in(
        &self,
        attempt: &Attempt,
        query: &str,
        saved_account: Option<&AccountRecord>,
    ) -> Result<Account, Error> {
        let cb = oauth::parse_callback(query, &attempt.state)?;
        let client_id = match &attempt.client_id {
            None => {
                let id = cb
                    .client_id
                    .clone()
                    .filter(|id| id != DYNAMIC_CLIENT_ID)
                    .ok_or(Error::RegistrationIncomplete)?;
                // Persist before the exchange so a retry reuses it instead of
                // registering again.
                self.update(|r| r.client_id = Some(id.clone()))?;
                id
            }
            Some(saved) => {
                if cb.client_id.as_deref().is_some_and(|c| c != saved) {
                    return Err(Error::ClientMismatch);
                }
                saved.clone()
            }
        };
        let tr = match oauth::exchange_code(
            &self.http,
            &self.cfg.endpoints,
            &client_id,
            &cb.code,
            attempt,
        )? {
            TokenOutcome::Ok(t) => t,
            TokenOutcome::Err(e) => return Err(e.into_error()),
        };
        let id_token = tr
            .id_token
            .clone()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| Error::IdToken("the token response had no ID token".into()))?;
        let claims = self.validate_id_token(&id_token, &client_id, Some(&attempt.nonce))?;
        if let Some(prev) = saved_account {
            if prev.subject != claims.sub {
                return Err(Error::AccountMismatch);
            }
        }
        let scope_src = tr.scope.as_deref().or(cb.scope.as_deref());
        let tokens = make_tokens(&tr, id_token, parse_scopes(scope_src), None);
        let account = AccountRecord {
            subject: claims.sub,
            email: claims.email,
            email_verified: claims.email_verified,
            name: claims.name,
        };
        self.update(|r| {
            r.client_id = Some(client_id.clone());
            r.account = Some(account.clone());
            r.tokens = Some(tokens.clone());
        })?;
        self.account()
            .ok_or_else(|| Error::Storage("session was not saved".into()))
    }

    // -----------------------------------------------------------------------
    // Sign-out

    /// Revoke the refresh token at OpenAI (retrying transient failures) and
    /// clear tokens locally either way. The host ID is always kept. With
    /// `forget_account == false` the issued client ID and account identity
    /// are kept so the next sign-in reauthorizes the same registration;
    /// with `true` they are dropped and the next sign-in registers anew
    /// (use this to switch ChatGPT accounts/workspaces).
    pub fn sign_out(&self, forget_account: bool) -> Result<SignOutReport, Error> {
        let _refresh = lock(&self.refresh_lock);
        let rec = lock(&self.state).clone();
        let mut remote_revoked = true;
        if let (Some(t), Some(cid)) = (&rec.tokens, &rec.client_id) {
            if let Some(rt) = &t.refresh_token {
                remote_revoked = oauth::revoke(&self.http, &self.cfg.endpoints, cid, rt);
            }
        }
        self.update(|r| {
            r.tokens = None;
            if forget_account {
                r.client_id = None;
                r.account = None;
            }
        })?;
        Ok(SignOutReport { remote_revoked })
    }

    // -----------------------------------------------------------------------
    // Tokens

    /// Refresh the access token now if it is expired or about to expire.
    pub fn refresh_if_needed(&self) -> Result<(), Error> {
        self.access_token(None).map(|_| ())
    }

    fn needs_refresh(&self, t: &Tokens, now: u64) -> bool {
        if now >= t.expires_at {
            return true;
        }
        let within = now + self.cfg.refresh_skew.as_secs() >= t.expires_at;
        within && t.earliest_refresh_at.map_or(true, |e| now >= e)
    }

    /// A usable access token, refreshing first if needed. `rejected` is an
    /// access token the API just answered 401 for: force a refresh unless
    /// someone else already replaced it.
    fn access_token(&self, rejected: Option<&str>) -> Result<String, Error> {
        let now = now_unix();
        let stale =
            |t: &Tokens| rejected == Some(t.access_token.as_str()) || self.needs_refresh(t, now);
        let snap = lock(&self.state).tokens.clone().ok_or(Error::NotSignedIn)?;
        if !stale(&snap) {
            return Ok(snap.access_token);
        }

        // Serialize: one refresh per process, and across processes.
        let _local = lock(&self.refresh_lock);
        let _cross = self.store.lock_refresh(Duration::from_secs(30))?;
        // Another thread/process may have rotated the tokens meanwhile; the
        // file is the source of truth once we hold the lock.
        if let Ok(disk) = self.store.load() {
            *lock(&self.state) = disk;
        }
        let rec = lock(&self.state).clone();
        let cur = rec.tokens.clone().ok_or(Error::NotSignedIn)?;
        if !stale(&cur) {
            return Ok(cur.access_token);
        }
        let client_id = rec.client_id.clone().ok_or(Error::NotSignedIn)?;
        let Some(rt) = cur.refresh_token.clone() else {
            if now < cur.expires_at && rejected.is_none() {
                return Ok(cur.access_token);
            }
            self.update(|r| r.tokens = None)?;
            return Err(Error::SessionExpired);
        };
        match oauth::refresh(&self.http, &self.cfg.endpoints, &client_id, &rt)? {
            TokenOutcome::Ok(tr) => {
                // Keep the previous ID token/identity unless the new one
                // validates for the same subject.
                let mut account = rec.account.clone();
                let mut id_token = cur.id_token.clone();
                if let Some(new_id) = tr.id_token.clone().filter(|t| !t.is_empty()) {
                    if let Ok(c) = self.validate_id_token(&new_id, &client_id, None) {
                        if account.as_ref().is_some_and(|a| a.subject == c.sub) {
                            account = Some(AccountRecord {
                                subject: c.sub,
                                email: c.email,
                                email_verified: c.email_verified,
                                name: c.name,
                            });
                            id_token = new_id;
                        }
                    }
                }
                let scopes = match tr.scope.as_deref() {
                    Some(s) => parse_scopes(Some(s)),
                    None => cur.scopes.clone(),
                };
                let tokens = make_tokens(&tr, id_token, scopes, cur.refresh_token.clone());
                let access = tokens.access_token.clone();
                self.update(|r| {
                    r.tokens = Some(tokens.clone());
                    r.account = account.clone();
                })?;
                Ok(access)
            }
            TokenOutcome::Err(e) if e.is_terminal_refresh() => {
                // Keep client ID + identity so sign-in reauthorizes.
                self.update(|r| r.tokens = None)?;
                Err(Error::SessionExpired)
            }
            TokenOutcome::Err(e) => Err(e.into_error()),
        }
    }

    fn update(&self, f: impl FnOnce(&mut Record)) -> Result<(), Error> {
        let mut st = lock(&self.state);
        let mut next = st.clone();
        f(&mut next);
        self.store.save(&next)?;
        *st = next;
        Ok(())
    }

    fn fetch_jwks(&self) -> Result<Jwks, Error> {
        let r = self.http.get(&self.cfg.endpoints.jwks, None)?;
        if r.status != 200 {
            return Err(Error::Network(format!(
                "fetching signing keys returned HTTP {}",
                r.status
            )));
        }
        let jwks: Jwks = serde_json::from_str(&r.body)
            .map_err(|_| Error::Protocol("the signing key set was not valid JSON".into()))?;
        *lock(&self.jwks) = Some(jwks.clone());
        Ok(jwks)
    }

    fn validate_id_token(
        &self,
        token: &str,
        client_id: &str,
        nonce: Option<&str>,
    ) -> Result<IdClaims, Error> {
        let ex = Expect {
            issuer: &self.cfg.endpoints.issuer,
            client_id,
            nonce,
            now: now_unix(),
        };
        let map = |e: JwtError| match e {
            JwtError::UnknownKid => Error::IdToken("no matching signing key".into()),
            JwtError::Invalid(why) => Error::IdToken(why.into()),
        };
        let cached = lock(&self.jwks).clone();
        let (jwks, fresh) = match cached {
            Some(j) => (j, false),
            None => (self.fetch_jwks()?, true),
        };
        match jwt::validate(token, &jwks, &ex) {
            Err(JwtError::UnknownKid) if !fresh => {
                // Key rotation: refetch once.
                let jwks = self.fetch_jwks()?;
                jwt::validate(token, &jwks, &ex).map_err(map)
            }
            r => r.map_err(map),
        }
    }

    fn require_plan_usage(&self) -> Result<(), Error> {
        let st = lock(&self.state);
        let t = st.tokens.as_ref().ok_or(Error::NotSignedIn)?;
        if t.has_scope(PLAN_USAGE_SCOPE) {
            Ok(())
        } else {
            Err(Error::PlanUsageNotGranted)
        }
    }

    fn api_url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.cfg.endpoints.api_base.trim_end_matches('/'),
            path
        )
    }

    // -----------------------------------------------------------------------
    // API

    /// Models available to the signed-in account (`visibility == "list"`),
    /// in server order. Re-fetch after switching accounts.
    pub fn list_models(&self) -> Result<Vec<Model>, Error> {
        self.require_plan_usage()?;
        let url = self.api_url("models");
        let mut rejected = None;
        for attempt in 0..2 {
            let token = self.access_token(rejected.as_deref())?;
            let r = self.http.get(&url, Some(&token))?;
            match r.status {
                200 => return parse_models(&r.body),
                401 if attempt == 0 => rejected = Some(token),
                s => return Err(Error::Api(ApiError::from_body(s, &r.body))),
            }
        }
        unreachable!("loop returns on the second attempt")
    }

    /// Send one turn and return the final text. `history` is the whole
    /// conversation, oldest first, ending with the user's new message;
    /// `images_png` (PNG bytes) are attached to that last message.
    /// `instructions` is sent as the Responses `instructions` field.
    pub fn respond(
        &self,
        model: &str,
        instructions: &str,
        history: &[ChatMessage],
        images_png: &[Vec<u8>],
    ) -> Result<String, Error> {
        self.respond_streaming(model, instructions, history, images_png, &mut |_| {}, None)
    }

    /// Like [`respond`](Self::respond), calling `on_delta` with each text
    /// fragment as it streams in. `cancel` is checked between events.
    pub fn respond_streaming(
        &self,
        model: &str,
        instructions: &str,
        history: &[ChatMessage],
        images_png: &[Vec<u8>],
        on_delta: &mut dyn FnMut(&str),
        cancel: Option<&CancelToken>,
    ) -> Result<String, Error> {
        let body = build_body(model, instructions, history, images_png)?;
        self.post_turn(&body, on_delta, cancel).map(|t| t.text)
    }

    /// POST one request body, parse the stream (text, function calls).
    fn post_turn(
        &self,
        body: &Value,
        on_delta: &mut dyn FnMut(&str),
        cancel: Option<&CancelToken>,
    ) -> Result<TurnOutput, Error> {
        self.require_plan_usage()?;
        let url = self.api_url("responses");
        let mut rejected = None;
        for attempt in 0..2 {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(Error::Cancelled);
            }
            let token = self.access_token(rejected.as_deref())?;
            match self.http.post_json_stream(&url, &token, body)? {
                StreamReply::Ok(reader) => {
                    return sse::consume_turn(BufReader::new(reader), on_delta, cancel)
                }
                StreamReply::Status(r) if r.status == 401 && attempt == 0 => rejected = Some(token),
                StreamReply::Status(r) => {
                    return Err(Error::Api(ApiError::from_body(r.status, &r.body)))
                }
            }
        }
        unreachable!("loop returns on the second attempt")
    }

    /// A conversation with function tools: send the history and `tools`
    /// (`ai_tools::openai_tools()`), and while the model answers with
    /// `function_call` items run each through `exec` (its return value is the
    /// call's `output`: a string, or an array of `input_text` / `input_image`
    /// parts), send the calls and their outputs back, and repeat until the
    /// model answers without calling anything. At most `max_steps` requests
    /// are made; `cancel` is checked between events and between calls. Text
    /// of every step is streamed to `on_delta` and returned joined.
    #[allow(clippy::too_many_arguments)]
    pub fn respond_with_tools(
        &self,
        model: &str,
        instructions: &str,
        history: &[ChatMessage],
        images_png: &[Vec<u8>],
        tools: &[Value],
        max_steps: usize,
        on_delta: &mut dyn FnMut(&str),
        exec: &mut dyn FnMut(&FunctionCall) -> Value,
        cancel: Option<&CancelToken>,
    ) -> Result<ToolRun, Error> {
        let mut input = history_input(history, images_png)?;
        let mut texts: Vec<String> = Vec::new();
        let mut tool_calls = 0;
        for step in 1..=max_steps.max(1) {
            let body = body_from_input(model, instructions, input.clone(), tools)?;
            let turn = self.post_turn(&body, on_delta, cancel)?;
            if !turn.text.trim().is_empty() {
                texts.push(turn.text.clone());
            }
            if turn.calls.is_empty() {
                return Ok(ToolRun {
                    text: texts.join("\n\n"),
                    steps: step,
                    tool_calls,
                });
            }
            input.extend(turn.items);
            for call in &turn.calls {
                if cancel.is_some_and(CancelToken::is_cancelled) {
                    return Err(Error::Cancelled);
                }
                tool_calls += 1;
                let output = exec(call);
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": call.call_id,
                    "output": output,
                }));
            }
        }
        Err(Error::ToolStepLimit(max_steps.max(1)))
    }
}

fn make_tokens(
    tr: &TokenResponse,
    id_token: String,
    scopes: Vec<String>,
    previous_refresh: Option<String>,
) -> Tokens {
    let now = now_unix();
    Tokens {
        id_token,
        access_token: tr.access_token.clone(),
        refresh_token: tr
            .refresh_token
            .clone()
            .filter(|t| !t.is_empty())
            .or(previous_refresh),
        token_type: tr.token_type.clone().unwrap_or_else(|| "Bearer".into()),
        expires_at: now + tr.expires_in.unwrap_or(3600),
        earliest_refresh_at: tr.earliest_refresh_at(),
        scopes,
        saved_at: now,
    }
}
