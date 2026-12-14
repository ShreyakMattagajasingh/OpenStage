//! End-to-end tests against a local mock of the OpenAI auth server and API.
//! Nothing here contacts OpenAI or opens a browser: the "browser" is a
//! thread that plays the authorization server's redirect.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chatgpt::{
    default_model, ApiErrorKind, CancelToken, ChatGpt, ChatMessage, Config, Endpoints, Error,
    FunctionCall, Model,
};
use rsa::pkcs1v15::SigningKey;
use rsa::sha2::Sha256;
use rsa::signature::{SignatureEncoding, Signer};
use rsa::traits::PublicKeyParts;
use rsa::RsaPrivateKey;
use serde_json::{json, Value};

const ISSUED_CLIENT: &str = "oaiapp_test_issued";
const KID: &str = "test-key-1";
const SUBJECT: &str = "user-sub-123";
const EMAIL: &str = "user@example.com";
const RESOURCE: &str = "https://api.openai.com/v1";

fn key() -> &'static RsaPrivateKey {
    static KEY: OnceLock<RsaPrivateKey> = OnceLock::new();
    KEY.get_or_init(|| RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).expect("rsa keygen"))
}

fn b64(d: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(d)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

// ---------------------------------------------------------------------------
// Mock server

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tamper {
    None,
    WrongNonce,
    WrongAud,
    WrongIss,
    Expired,
    FutureIat,
    BadSignature,
    UnknownKid,
    AlgHs256,
    NoIdToken,
}

struct Grant {
    challenge: String,
    nonce: String,
    client_id: String,
    redirect_uri: String,
}

struct MockState {
    issuer: String,
    grants: HashMap<String, Grant>,
    valid_refresh: Option<String>,
    valid_access: Option<String>,
    counter: u64,
    token_forms: Vec<HashMap<String, String>>,
    refresh_tokens_seen: Vec<String>,
    revoke_forms: Vec<HashMap<String, String>>,
    revoke_status: u16,
    scope: String,
    expires_first: u64,
    expires_refresh: u64,
    tamper: Tamper,
    refresh_delay: Duration,
    responses_bodies: Vec<Value>,
    responses_auth: Vec<String>,
    sse: Vec<String>,
    /// One entry per `/v1/responses` call, consumed in order; `sse` once empty.
    sse_script: std::collections::VecDeque<Vec<String>>,
    responses_error: Option<(u16, String)>,
    models_body: String,
    jwks_fetches: u32,
}

struct Mock {
    base: String,
    state: Arc<Mutex<MockState>>,
}

fn full_scope() -> String {
    "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke".into()
}

impl Mock {
    fn start() -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(MockState {
            issuer: base.clone(),
            grants: HashMap::new(),
            valid_refresh: None,
            valid_access: None,
            counter: 0,
            token_forms: vec![],
            refresh_tokens_seen: vec![],
            revoke_forms: vec![],
            revoke_status: 200,
            scope: full_scope(),
            expires_first: 3600,
            expires_refresh: 3600,
            tamper: Tamper::None,
            refresh_delay: Duration::ZERO,
            responses_bodies: vec![],
            responses_auth: vec![],
            sse: ok_sse(&["Hello", ", world"]),
            sse_script: Default::default(),
            responses_error: None,
            models_body: json!({"models":[
                {"slug":"gpt-hidden","display_name":"Hidden","visibility":"hide"},
                {"slug":"gpt-a","display_name":"GPT A","visibility":"list"},
                {"slug":"gpt-b","display_name":"GPT B","visibility":"list"}
            ]})
            .to_string(),
            jwks_fetches: 0,
        }));
        let st = state.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { continue };
                let st = st.clone();
                std::thread::spawn(move || handle(conn, st));
            }
        });
        Mock { base, state }
    }

    fn endpoints(&self) -> Endpoints {
        Endpoints {
            authorize: format!("{}/authorize", self.base),
            token: format!("{}/oauth/token", self.base),
            revoke: format!("{}/oauth/revoke", self.base),
            jwks: format!("{}/jwks", self.base),
            issuer: self.base.clone(),
            api_base: format!("{}/v1", self.base),
            resource: RESOURCE.into(),
        }
    }

    fn s(&self) -> std::sync::MutexGuard<'_, MockState> {
        self.state.lock().unwrap()
    }

    /// The authorization server's side of the browser step: record a grant
    /// for the authorize request and return a code.
    fn authorize(&self, q: &HashMap<String, String>) -> String {
        let mut s = self.s();
        s.counter += 1;
        let code = format!("code-{}", s.counter);
        let client_id = if q["client_id"] == "dynamic_agent_client" {
            ISSUED_CLIENT.to_owned()
        } else {
            q["client_id"].clone()
        };
        s.grants.insert(
            code.clone(),
            Grant {
                challenge: q["code_challenge"].clone(),
                nonce: q["nonce"].clone(),
                client_id,
                redirect_uri: q["redirect_uri"].clone(),
            },
        );
        code
    }
}

fn ok_sse(deltas: &[&str]) -> Vec<String> {
    let mut v = vec![
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"status\":\"in_progress\"}}\n\n".to_string(),
    ];
    for d in deltas {
        v.push(format!(
            "event: response.output_text.delta\ndata: {}\n\n",
            json!({"type":"response.output_text.delta","delta":d})
        ));
    }
    v.push("event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\"}}\n\n".into());
    v
}

fn id_token(s: &MockState, client_id: &str, nonce: Option<&str>) -> String {
    let t = s.tamper;
    let mut header = json!({"alg":"RS256","kid":KID,"typ":"JWT"});
    if t == Tamper::UnknownKid {
        header["kid"] = json!("other-kid");
    }
    if t == Tamper::AlgHs256 {
        header["alg"] = json!("HS256");
    }
    let n = now();
    let mut claims = json!({
        "iss": s.issuer,
        "sub": SUBJECT,
        "aud": client_id,
        "iat": n,
        "exp": n + 3600,
        "email": EMAIL,
        "email_verified": true,
        "name": "Test User",
        "sid": "sess-1",
        "https://api.openai.com/auth": {"per_user_salt": "x"}
    });
    if let Some(nonce) = nonce {
        claims["nonce"] = json!(nonce);
    }
    match t {
        Tamper::WrongNonce => claims["nonce"] = json!("not-the-nonce"),
        Tamper::WrongAud => claims["aud"] = json!("oaiapp_someone_else"),
        Tamper::WrongIss => claims["iss"] = json!("https://evil.example"),
        Tamper::Expired => {
            claims["exp"] = json!(n - 600);
            claims["iat"] = json!(n - 4200);
        }
        Tamper::FutureIat => claims["iat"] = json!(n + 600),
        _ => {}
    }
    let signing_input = format!(
        "{}.{}",
        b64(header.to_string().as_bytes()),
        b64(claims.to_string().as_bytes())
    );
    let mut sig = SigningKey::<Sha256>::new(key().clone())
        .sign(signing_input.as_bytes())
        .to_vec();
    if t == Tamper::BadSignature {
        sig[10] ^= 0x55;
    }
    format!("{signing_input}.{}", b64(&sig))
}

fn jwks_json() -> String {
    let pk = key().to_public_key();
    json!({"keys":[{
        "kty":"RSA","kid":KID,"use":"sig","alg":"RS256",
        "n": b64(&pk.n().to_bytes_be()), "e": b64(&pk.e().to_bytes_be())
    }]})
    .to_string()
}

fn form(body: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect()
}

fn reply(conn: &mut TcpStream, status: u16, ctype: &str, body: &str) {
    let _ = write!(
        conn,
        "HTTP/1.1 {status} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn issue_tokens(s: &mut MockState, client_id: &str, nonce: Option<&str>, first: bool) -> Value {
    s.counter += 1;
    let at = format!("at-secret-{}", s.counter);
    let rt = format!("rt-secret-{}", s.counter);
    s.valid_access = Some(at.clone());
    s.valid_refresh = Some(rt.clone());
    let mut v = json!({
        "access_token": at,
        "refresh_token": rt,
        "token_type": "Bearer",
        "expires_in": if first { s.expires_first } else { s.expires_refresh },
        "scope": s.scope,
        "earliest_refresh_at": now(),
    });
    if s.tamper != Tamper::NoIdToken {
        v["id_token"] = json!(id_token(s, client_id, nonce));
    }
    v
}

fn handle(mut conn: TcpStream, st: Arc<Mutex<MockState>>) {
    let mut reader = BufReader::new(conn.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|l| l.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; len];
    reader.read_exact(&mut body).unwrap();
    let body = String::from_utf8(body).unwrap();
    let auth = headers.get("authorization").cloned().unwrap_or_default();

    match (method.as_str(), path.as_str()) {
        ("GET", "/jwks") => {
            st.lock().unwrap().jwks_fetches += 1;
            reply(&mut conn, 200, "application/json", &jwks_json());
        }
        ("POST", "/oauth/token") => {
            let f = form(&body);
            let delay = st.lock().unwrap().refresh_delay;
            let mut s = st.lock().unwrap();
            s.token_forms.push(f.clone());
            let bad = |conn: &mut TcpStream, code: &str| {
                reply(
                    conn,
                    400,
                    "application/json",
                    &json!({"error": code, "error_description": format!("mock rejected: {code}")})
                        .to_string(),
                )
            };
            if f.get("resource").map(String::as_str) != Some(RESOURCE) {
                return bad(&mut conn, "invalid_target");
            }
            match f.get("grant_type").map(String::as_str) {
                Some("authorization_code") => {
                    let Some(g) = s.grants.remove(&f["code"]) else {
                        return bad(&mut conn, "invalid_grant");
                    };
                    let challenge = b64(ring::digest::digest(
                        &ring::digest::SHA256,
                        f["code_verifier"].as_bytes(),
                    )
                    .as_ref());
                    if challenge != g.challenge
                        || f["client_id"] != g.client_id
                        || f["redirect_uri"] != g.redirect_uri
                    {
                        return bad(&mut conn, "invalid_grant");
                    }
                    let v = issue_tokens(&mut s, &g.client_id, Some(&g.nonce), true);
                    reply(&mut conn, 200, "application/json", &v.to_string());
                }
                Some("refresh_token") => {
                    let rt = f.get("refresh_token").cloned().unwrap_or_default();
                    s.refresh_tokens_seen.push(rt.clone());
                    if f.get("client_id").map(String::as_str) != Some(ISSUED_CLIENT) {
                        return bad(&mut conn, "invalid_client");
                    }
                    if s.valid_refresh.as_deref() != Some(rt.as_str()) {
                        return bad(&mut conn, "refresh_token_reused");
                    }
                    drop(s);
                    std::thread::sleep(delay);
                    let mut s = st.lock().unwrap();
                    let v = issue_tokens(&mut s, ISSUED_CLIENT, None, false);
                    reply(&mut conn, 200, "application/json", &v.to_string());
                }
                _ => bad(&mut conn, "unsupported_grant_type"),
            }
        }
        ("POST", "/oauth/revoke") => {
            let f = form(&body);
            let mut s = st.lock().unwrap();
            s.revoke_forms.push(f.clone());
            let status = s.revoke_status;
            if status == 200 && s.valid_refresh.as_deref() == f.get("token").map(String::as_str) {
                s.valid_refresh = None;
                s.valid_access = None;
            }
            reply(&mut conn, status, "text/plain", "");
        }
        ("GET", "/v1/models") => {
            let s = st.lock().unwrap();
            if Some(auth.as_str())
                != s.valid_access
                    .as_ref()
                    .map(|a| format!("Bearer {a}"))
                    .as_deref()
            {
                return reply(
                    &mut conn,
                    401,
                    "application/json",
                    "{\"detail\":\"unauthorized\"}",
                );
            }
            reply(&mut conn, 200, "application/json", &s.models_body);
        }
        ("POST", "/v1/responses") => {
            let mut s = st.lock().unwrap();
            s.responses_auth.push(auth.clone());
            s.responses_bodies
                .push(serde_json::from_str(&body).unwrap());
            if Some(auth.as_str())
                != s.valid_access
                    .as_ref()
                    .map(|a| format!("Bearer {a}"))
                    .as_deref()
            {
                return reply(
                    &mut conn,
                    401,
                    "application/json",
                    "{\"detail\":\"unauthorized\"}",
                );
            }
            if let Some((code, b)) = s.responses_error.clone() {
                return reply(&mut conn, code, "application/json", &b);
            }
            let chunks = match s.sse_script.pop_front() {
                Some(c) => c,
                None => s.sse.clone(),
            };
            drop(s);
            let _ = conn.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            // Split every event into small, uneven writes.
            for c in chunks {
                for piece in c.as_bytes().chunks(7) {
                    let _ = conn.write_all(piece);
                    let _ = conn.flush();
                    std::thread::sleep(Duration::from_micros(300));
                }
            }
        }
        _ => reply(&mut conn, 404, "text/plain", "not found"),
    }
}

// ---------------------------------------------------------------------------
// Fake browser

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Browser {
    Approve,
    ApproveWithoutClientId,
    Deny,
    BadState,
    Nothing,
}

struct BrowserLog {
    urls: Vec<String>,
    pages: Vec<String>,
    handles: Vec<JoinHandle<()>>,
}

fn query_map(url: &str) -> HashMap<String, String> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

/// Build an `open_browser` closure that plays the auth server's redirect.
fn browser(
    mock: &Mock,
    mode: Browser,
    log: Arc<Mutex<BrowserLog>>,
) -> impl FnMut(&str) -> Result<(), String> {
    let state = mock.state.clone();
    let base = mock.base.clone();
    move |url: &str| {
        let q = query_map(url);
        let mock = Mock {
            base: base.clone(),
            state: state.clone(),
        };
        let log2 = log.clone();
        let h = std::thread::spawn(move || {
            let redirect = q["redirect_uri"].clone();
            let new_reg = q["client_id"] == "dynamic_agent_client";
            let cb = match mode {
                Browser::Nothing => return,
                Browser::Deny => format!(
                    "{redirect}?error=access_denied&error_description=User+declined&state={}",
                    q["state"]
                ),
                Browser::BadState => {
                    let code = mock.authorize(&q);
                    format!("{redirect}?code={code}&state=forged-state&client_id={ISSUED_CLIENT}")
                }
                Browser::Approve | Browser::ApproveWithoutClientId => {
                    let code = mock.authorize(&q);
                    let scope = mock.s().scope.replace(' ', "+");
                    let mut u = format!(
                        "{redirect}?code={code}&scope={scope}&state={}",
                        url::form_urlencoded::byte_serialize(q["state"].as_bytes())
                            .collect::<String>()
                    );
                    if new_reg && mode == Browser::Approve {
                        u.push_str(&format!("&client_id={ISSUED_CLIENT}"));
                    }
                    u
                }
            };
            // A stray request first, like a favicon fetch.
            let _ = ureq::get(&redirect.replace("/auth/callback", "/favicon.ico")).call();
            let page = match ureq::get(&cb).call() {
                Ok(r) => r.into_string().unwrap_or_default(),
                Err(ureq::Error::Status(_, r)) => r.into_string().unwrap_or_default(),
                Err(e) => format!("transport error: {e}"),
            };
            log2.lock().unwrap().pages.push(page);
        });
        let mut l = log.lock().unwrap();
        l.urls.push(url.to_owned());
        l.handles.push(h);
        Ok(())
    }
}

fn new_log() -> Arc<Mutex<BrowserLog>> {
    Arc::new(Mutex::new(BrowserLog {
        urls: vec![],
        pages: vec![],
        handles: vec![],
    }))
}

fn join_browser(log: &Arc<Mutex<BrowserLog>>) {
    let hs: Vec<_> = log.lock().unwrap().handles.drain(..).collect();
    for h in hs {
        h.join().unwrap();
    }
}

// ---------------------------------------------------------------------------
// Helpers

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "chatgpt-test-{}-{}-{}",
            std::process::id(),
            now(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config(mock: &Mock, dir: &TempDir) -> Config {
    let mut c = Config::new("OpenStage Test", &dir.0);
    c.endpoints = mock.endpoints();
    c.callback_port = 0;
    c.sign_in_timeout = Duration::from_secs(20);
    c.read_timeout = Duration::from_secs(20);
    c
}

fn sign_in(
    client: &ChatGpt,
    mock: &Mock,
    mode: Browser,
) -> (Result<chatgpt::Account, Error>, Arc<Mutex<BrowserLog>>) {
    let log = new_log();
    let mut open = browser(mock, mode, log.clone());
    let r = client.sign_in(&mut open, &CancelToken::new());
    join_browser(&log);
    (r, log)
}

fn signed_in(mock: &Mock, dir: &TempDir) -> ChatGpt {
    let client = ChatGpt::open(config(mock, dir)).unwrap();
    let (r, _) = sign_in(&client, mock, Browser::Approve);
    r.unwrap();
    client
}

fn assert_no_secret(s: &str) {
    assert!(!s.contains("at-secret"), "access token leaked: {s}");
    assert!(!s.contains("rt-secret"), "refresh token leaked: {s}");
}

// ---------------------------------------------------------------------------
// Tests

#[test]
fn first_sign_in_registers_validates_and_persists() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = ChatGpt::open(config(&mock, &dir)).unwrap();
    assert!(!client.is_signed_in());

    let (r, log) = sign_in(&client, &mock, Browser::Approve);
    let acc = r.unwrap();
    assert_eq!(acc.label, EMAIL);
    assert!(acc.email_verified);
    assert!(acc.plan_usage);
    assert!(client.plan_usage_granted());
    assert_eq!(client.account_label().as_deref(), Some(EMAIL));

    // Authorize URL contents.
    let log = log.lock().unwrap();
    let url = url::Url::parse(&log.urls[0]).unwrap();
    assert_eq!(url.path(), "/authorize");
    let q = query_map(&log.urls[0]);
    assert_eq!(q["client_id"], "dynamic_agent_client");
    assert_eq!(q["agent_name_hint"], "OpenStage Test");
    assert!(q["ext_agent_host_id"].starts_with("urn:uuid:"));
    assert_eq!(q["ext_agent_host_id"].len(), "urn:uuid:".len() + 36);
    assert_eq!(q["response_type"], "code");
    assert_eq!(
        q["scope"],
        "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
    );
    assert_eq!(q["resource"], RESOURCE);
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["code_challenge"].len(), 43);
    assert!(q["state"].len() >= 40 && q["nonce"].len() >= 40);
    assert_ne!(q["state"], q["nonce"]);
    let redirect = url::Url::parse(&q["redirect_uri"]).unwrap();
    assert_eq!(redirect.scheme(), "http");
    assert_eq!(redirect.host_str(), Some("127.0.0.1"));
    assert_eq!(redirect.path(), "/auth/callback");
    assert!(!q.contains_key("login_hint") && !q.contains_key("id_token_hint"));
    assert!(
        log.pages[0].contains("Signed in with ChatGPT"),
        "{}",
        log.pages[0]
    );

    // Token exchange form.
    let s = mock.s();
    let f = &s.token_forms[0];
    assert_eq!(f["grant_type"], "authorization_code");
    assert_eq!(f["client_id"], ISSUED_CLIENT);
    assert_eq!(f["redirect_uri"], q["redirect_uri"]);
    assert_eq!(f["resource"], RESOURCE);
    assert!(!f.contains_key("client_secret"));
    assert_eq!(s.jwks_fetches, 1);
    drop(s);

    // Stored protected: no plaintext tokens in any file.
    for entry in std::fs::read_dir(&dir.0).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        if ChatGpt::storage_is_encrypted() {
            assert_no_secret(&text);
            assert!(!text.contains(EMAIL));
        }
    }

    // A new client loads the saved session.
    let again = ChatGpt::open(config(&mock, &dir)).unwrap();
    assert_eq!(again.account(), client.account());
    assert_eq!(again.list_models().unwrap().len(), 2);
}

#[test]
fn reauthorization_reuses_client_and_host() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = ChatGpt::open(config(&mock, &dir)).unwrap();
    let (r, log1) = sign_in(&client, &mock, Browser::Approve);
    r.unwrap();
    let report = client.sign_out(false).unwrap();
    assert!(report.remote_revoked);
    assert!(!client.is_signed_in());

    // Reauth: callback omits client_id, which is allowed.
    let (r, log2) = sign_in(&client, &mock, Browser::ApproveWithoutClientId);
    r.unwrap();
    let q1 = query_map(&log1.lock().unwrap().urls[0]);
    let q2 = query_map(&log2.lock().unwrap().urls[0]);
    assert_eq!(q2["client_id"], ISSUED_CLIENT);
    assert!(!q2.contains_key("agent_name_hint"));
    assert_eq!(q2["ext_agent_host_id"], q1["ext_agent_host_id"]);
    assert_eq!(q2["login_hint"], EMAIL);
    assert_ne!(q2["state"], q1["state"]);
    assert_ne!(q2["nonce"], q1["nonce"]);
    assert_ne!(q2["code_challenge"], q1["code_challenge"]);
    assert_eq!(
        mock.s().token_forms.last().unwrap()["client_id"],
        ISSUED_CLIENT
    );

    // Forgetting the account registers anew next time, same host ID.
    client.sign_out(true).unwrap();
    let (r, log3) = sign_in(&client, &mock, Browser::Approve);
    r.unwrap();
    let q3 = query_map(&log3.lock().unwrap().urls[0]);
    assert_eq!(q3["client_id"], "dynamic_agent_client");
    assert_eq!(q3["ext_agent_host_id"], q1["ext_agent_host_id"]);
}

#[test]
fn user_denial_stops_without_exchange() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = ChatGpt::open(config(&mock, &dir)).unwrap();
    let (r, log) = sign_in(&client, &mock, Browser::Deny);
    assert!(matches!(r, Err(Error::AccessDenied)), "{r:?}");
    assert!(mock.s().token_forms.is_empty());
    assert!(!client.is_signed_in());
    assert!(log.lock().unwrap().pages[0].contains("sign-in failed"));
}

#[test]
fn bad_state_is_rejected_without_exchange() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = ChatGpt::open(config(&mock, &dir)).unwrap();
    let (r, _) = sign_in(&client, &mock, Browser::BadState);
    assert!(matches!(r, Err(Error::StateMismatch)), "{r:?}");
    assert!(mock.s().token_forms.is_empty());
    assert!(!client.is_signed_in());
}

#[test]
fn registration_without_issued_client_id_is_incomplete() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = ChatGpt::open(config(&mock, &dir)).unwrap();
    let (r, _) = sign_in(&client, &mock, Browser::ApproveWithoutClientId);
    assert!(matches!(r, Err(Error::RegistrationIncomplete)), "{r:?}");
    assert!(mock.s().token_forms.is_empty());
}

#[test]
fn id_token_validation_failures() {
    let mock = Mock::start();
    for tamper in [
        Tamper::WrongNonce,
        Tamper::WrongAud,
        Tamper::WrongIss,
        Tamper::Expired,
        Tamper::FutureIat,
        Tamper::BadSignature,
        Tamper::UnknownKid,
        Tamper::AlgHs256,
        Tamper::NoIdToken,
    ] {
        mock.s().tamper = tamper;
        let dir = TempDir::new();
        let client = ChatGpt::open(config(&mock, &dir)).unwrap();
        let (r, _) = sign_in(&client, &mock, Browser::Approve);
        match &r {
            Err(e @ Error::IdToken(_)) => assert_no_secret(&e.to_string()),
            other => panic!("{tamper:?}: expected IdToken error, got {other:?}"),
        }
        assert!(!client.is_signed_in(), "{tamper:?}");
        // The issued client ID was kept so a retry does not re-register.
        drop(client);
        mock.s().tamper = Tamper::None;
        let client = ChatGpt::open(config(&mock, &dir)).unwrap();
        let (r, log) = sign_in(&client, &mock, Browser::ApproveWithoutClientId);
        r.unwrap_or_else(|e| panic!("{tamper:?} retry: {e}"));
        assert_eq!(
            query_map(&log.lock().unwrap().urls[0])["client_id"],
            ISSUED_CLIENT
        );
    }
}

#[test]
fn plan_scope_not_granted_blocks_inference() {
    let mock = Mock::start();
    mock.s().scope = "email offline_access openid profile".into();
    let dir = TempDir::new();
    let client = ChatGpt::open(config(&mock, &dir)).unwrap();
    let (r, _) = sign_in(&client, &mock, Browser::Approve);
    let acc = r.unwrap();
    assert!(!acc.plan_usage);
    assert!(!client.plan_usage_granted());
    let e = client
        .respond("gpt-a", "", &[ChatMessage::user("hi")], &[])
        .unwrap_err();
    assert!(matches!(e, Error::PlanUsageNotGranted), "{e:?}");
    assert!(matches!(
        client.list_models(),
        Err(Error::PlanUsageNotGranted)
    ));
    assert!(mock.s().responses_bodies.is_empty());
}

#[test]
fn sign_in_cancel_and_timeout() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = Arc::new(ChatGpt::open(config(&mock, &dir)).unwrap());

    let cancel = CancelToken::new();
    let (c2, cl2) = (cancel.clone(), client.clone());
    let log = new_log();
    let mut open = browser(&mock, Browser::Nothing, log.clone());
    let worker = std::thread::spawn(move || cl2.sign_in(&mut open, &c2));
    std::thread::sleep(Duration::from_millis(200));
    // A second concurrent sign-in is refused.
    let mut noop = |_: &str| Ok(());
    assert!(matches!(
        client.sign_in(&mut noop, &CancelToken::new()),
        Err(Error::SignInInProgress)
    ));
    let t0 = std::time::Instant::now();
    cancel.cancel();
    let r = worker.join().unwrap();
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    assert!(t0.elapsed() < Duration::from_secs(2));

    let mut cfg = config(&mock, &dir);
    cfg.sign_in_timeout = Duration::from_millis(300);
    let client = ChatGpt::open(cfg).unwrap();
    let r = client.sign_in(&mut |_| Ok(()), &CancelToken::new());
    assert!(matches!(r, Err(Error::TimedOut)), "{r:?}");

    // The browser opener failing is reported.
    let r = client.sign_in(&mut |_| Err("no browser".into()), &CancelToken::new());
    assert!(matches!(r, Err(Error::Browser(_))), "{r:?}");
}

#[test]
fn refresh_rotates_and_persists() {
    let mock = Mock::start();
    {
        let mut s = mock.s();
        s.expires_first = 30; // inside the 120 s refresh window
        s.expires_refresh = 30;
    }
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    let rt1 = mock.s().valid_refresh.clone().unwrap();

    client.list_models().unwrap();
    let rt2 = mock.s().valid_refresh.clone().unwrap();
    client
        .respond("gpt-a", "", &[ChatMessage::user("hi")], &[])
        .unwrap();
    let rt3 = mock.s().valid_refresh.clone().unwrap();
    assert_eq!(mock.s().refresh_tokens_seen, vec![rt1.clone(), rt2.clone()]);
    {
        let s = mock.s();
        let f = s.token_forms.last().unwrap();
        assert_eq!(f["grant_type"], "refresh_token");
        assert_eq!(f["client_id"], ISSUED_CLIENT);
        assert_eq!(f["resource"], RESOURCE);
        assert!(!f.contains_key("scope"));
    }

    // The rotated token was persisted: a fresh client continues with rt3.
    drop(client);
    let client = ChatGpt::open(config(&mock, &dir)).unwrap();
    client.refresh_if_needed().unwrap();
    assert_eq!(mock.s().refresh_tokens_seen.last().unwrap(), &rt3);

    // Terminal refresh error: tokens cleared, registration kept.
    mock.s().valid_refresh = Some("server-side-revoked".into());
    let e = client.list_models().unwrap_err();
    assert!(matches!(e, Error::SessionExpired), "{e:?}");
    assert!(e.needs_sign_in());
    assert_no_secret(&e.to_string());
    assert!(!client.is_signed_in());
    let (r, log) = sign_in(&client, &mock, Browser::ApproveWithoutClientId);
    r.unwrap();
    assert_eq!(
        query_map(&log.lock().unwrap().urls[0])["client_id"],
        ISSUED_CLIENT
    );
}

#[test]
fn concurrent_refreshes_are_serialized() {
    let mock = Mock::start();
    {
        let mut s = mock.s();
        s.expires_first = 30;
        s.expires_refresh = 3600;
        s.refresh_delay = Duration::from_millis(150);
    }
    let dir = TempDir::new();
    let client = Arc::new(signed_in(&mock, &dir));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let c = client.clone();
            std::thread::spawn(move || c.list_models())
        })
        .collect();
    for t in threads {
        t.join().unwrap().unwrap();
    }
    assert_eq!(mock.s().refresh_tokens_seen.len(), 1);
}

#[test]
fn second_instance_uses_rotated_token_from_disk() {
    // Two clients on the same storage, as two processes would be. The second
    // must pick up the first one's rotation instead of replaying the old
    // refresh token (which the mock rejects as `refresh_token_reused`).
    let mock = Mock::start();
    {
        let mut s = mock.s();
        s.expires_first = 30;
        s.expires_refresh = 30;
    }
    let dir = TempDir::new();
    let a = signed_in(&mock, &dir);
    let b = ChatGpt::open(config(&mock, &dir)).unwrap();
    let rt1 = mock.s().valid_refresh.clone().unwrap();
    a.refresh_if_needed().unwrap();
    let rt2 = mock.s().valid_refresh.clone().unwrap();
    b.list_models().unwrap();
    assert_eq!(mock.s().refresh_tokens_seen, vec![rt1, rt2]);
    assert!(a.is_signed_in() && b.is_signed_in());
}

#[test]
fn respond_streams_and_sends_supported_fields_only() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    let models = client.list_models().unwrap();
    assert_eq!(
        models,
        vec![
            Model {
                slug: "gpt-a".into(),
                display_name: "GPT A".into()
            },
            Model {
                slug: "gpt-b".into(),
                display_name: "GPT B".into()
            },
        ]
    );
    assert_eq!(default_model(&models, None).unwrap().slug, "gpt-a");
    assert_eq!(default_model(&models, Some("gpt-b")).unwrap().slug, "gpt-b");
    assert_eq!(default_model(&models, Some("gone")).unwrap().slug, "gpt-a");

    mock.s().sse = ok_sse(&["Hé", "llo 🙂", " there"]);
    let png = b"\x89PNG\r\n\x1a\nfake-png-bytes".to_vec();
    let history = vec![
        ChatMessage::user("first"),
        ChatMessage::assistant("reply"),
        ChatMessage::user("look at this"),
    ];
    let mut deltas = Vec::new();
    let text = client
        .respond_streaming(
            "gpt-a",
            "Be brief.",
            &history,
            std::slice::from_ref(&png),
            &mut |d| deltas.push(d.to_owned()),
            None,
        )
        .unwrap();
    assert_eq!(text, "Héllo 🙂 there");
    assert_eq!(deltas, vec!["Hé", "llo 🙂", " there"]);

    let s = mock.s();
    assert_eq!(
        s.responses_auth.last().unwrap(),
        &format!("Bearer {}", s.valid_access.as_ref().unwrap())
    );
    let body = s.responses_bodies.last().unwrap();
    assert_eq!(body["model"], "gpt-a");
    assert_eq!(body["instructions"], "Be brief.");
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    for banned in [
        "temperature",
        "max_output_tokens",
        "top_p",
        "previous_response_id",
        "metadata",
        "user",
    ] {
        assert!(body.get(banned).is_none(), "{banned} must not be sent");
    }
    let input = body["input"].as_array().unwrap();
    assert_eq!(input.len(), 3);
    assert_eq!(input[0]["role"], "user");
    assert_eq!(input[0]["content"].as_array().unwrap().len(), 1);
    assert_eq!(input[1]["role"], "assistant");
    assert_eq!(input[1]["content"][0]["type"], "output_text");
    let last = input[2]["content"].as_array().unwrap();
    assert_eq!(last[0], json!({"type":"input_text","text":"look at this"}));
    assert_eq!(last[1]["type"], "input_image");
    let data_url = last[1]["image_url"].as_str().unwrap();
    assert!(data_url.starts_with("data:image/png;base64,"));
    use base64::engine::general_purpose::STANDARD;
    assert_eq!(
        STANDARD
            .decode(&data_url["data:image/png;base64,".len()..])
            .unwrap(),
        png
    );
    drop(s);

    // Request validation.
    assert!(matches!(
        client.respond("gpt-a", "", &[ChatMessage::assistant("x")], &[]),
        Err(Error::InvalidRequest(_))
    ));
    assert!(matches!(
        client.respond(
            "gpt-a",
            "",
            &[ChatMessage::user("x")],
            &[b"GIF89a".to_vec()]
        ),
        Err(Error::InvalidRequest(_))
    ));
}

#[test]
fn respond_failures_are_readable() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    let hi = [ChatMessage::user("hi")];

    // Usage limit arriving mid-stream.
    mock.s().sse = vec![
        ok_sse(&["partial"])[1].clone(),
        "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"Usage limit reached\"}}}\n\n".into(),
    ];
    let e = client.respond("gpt-a", "", &hi, &[]).unwrap_err();
    assert!(e.is_usage_limit(), "{e:?}");
    assert!(e.to_string().contains("https://chatgpt.com/settings/usage"));

    // Usage limit as an HTTP error before the stream.
    mock.s().responses_error = Some((
        429,
        json!({"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"x"}})
            .to_string(),
    ));
    let e = client.respond("gpt-a", "", &hi, &[]).unwrap_err();
    assert!(e.is_usage_limit(), "{e:?}");
    match &e {
        Error::Api(a) => assert_eq!(a.status, Some(429)),
        other => panic!("{other:?}"),
    }

    // Not eligible / unsupported capability.
    mock.s().responses_error = Some((
        403,
        json!({"error":{"code":"subscription_sharing_user_not_eligible"}}).to_string(),
    ));
    match client.respond("gpt-a", "", &hi, &[]).unwrap_err() {
        Error::Api(a) => assert_eq!(a.kind(), ApiErrorKind::NotEligible),
        other => panic!("{other:?}"),
    }
    mock.s().responses_error = Some((
        400,
        json!({"error":{"code":"subscription_sharing_unsupported_capability","param":"input[0].content[1]"}})
            .to_string(),
    ));
    let e = client.respond("gpt-a", "", &hi, &[]).unwrap_err();
    assert!(e.to_string().contains("input[0].content[1]"), "{e}");
    mock.s().responses_error = Some((503, "{\"detail\":\"direct routing unavailable\"}".into()));
    let e = client.respond("gpt-a", "", &hi, &[]).unwrap_err();
    assert!(e.is_transient(), "{e:?}");
    assert_no_secret(&e.to_string());

    // Stream cut off before response.completed.
    mock.s().responses_error = None;
    mock.s().sse = vec![ok_sse(&["partial"])[1].clone()];
    let e = client.respond("gpt-a", "", &hi, &[]).unwrap_err();
    assert!(matches!(e, Error::Incomplete(_)), "{e:?}");
}

#[test]
fn unauthorized_triggers_one_forced_refresh() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    // Server-side invalidation of a not-yet-expired access token.
    mock.s().valid_access = None;
    let text = client
        .respond("gpt-a", "", &[ChatMessage::user("hi")], &[])
        .unwrap();
    assert_eq!(text, "Hello, world");
    let s = mock.s();
    assert_eq!(s.refresh_tokens_seen.len(), 1);
    assert_eq!(s.responses_auth.len(), 2);
    assert_ne!(s.responses_auth[0], s.responses_auth[1]);
}

#[test]
fn sign_out_revokes_and_clears() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    let rt = mock.s().valid_refresh.clone().unwrap();
    let report = client.sign_out(false).unwrap();
    assert!(report.remote_revoked);
    let s = mock.s();
    let f = &s.revoke_forms[0];
    assert_eq!(f["token"], rt);
    assert_eq!(f["token_type_hint"], "refresh_token");
    assert_eq!(f["client_id"], ISSUED_CLIENT);
    drop(s);
    assert!(!client.is_signed_in());
    assert!(matches!(client.list_models(), Err(Error::NotSignedIn)));
    // Persisted: a reopened client is signed out too.
    assert!(!ChatGpt::open(config(&mock, &dir)).unwrap().is_signed_in());

    // Revocation not confirmed (5xx, retried): still cleared locally.
    let client = signed_in(&mock, &dir);
    mock.s().revoke_status = 500;
    let before = mock.s().revoke_forms.len();
    let report = client.sign_out(false).unwrap();
    assert!(!report.remote_revoked);
    assert_eq!(mock.s().revoke_forms.len() - before, 3);
    assert!(!client.is_signed_in());
}

#[test]
fn debug_output_redacts_tokens() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    let e = Error::SessionExpired;
    assert_no_secret(&format!("{e:?} {:?}", client.account()));
}

// ---------------------------------------------------------------------------
// Function tools

fn ev(v: Value) -> String {
    format!("event: {}\ndata: {}\n\n", v["type"].as_str().unwrap(), v)
}

/// A streamed response that calls `calls` (`call_id`, name, arguments); the
/// arguments arrive in several deltas, the first call also after a
/// reasoning item and some text.
fn calls_sse(calls: &[(&str, &str, &str)], with_output: bool) -> Vec<String> {
    let mut v = vec![ev(json!({"type":"response.created","response":{"id":"r"}}))];
    v.push(ev(
        json!({"type":"response.output_item.added","output_index":0,
        "item":{"type":"reasoning","id":"rs_1","summary":[]}}),
    ));
    v.push(ev(
        json!({"type":"response.output_item.done","output_index":0,
        "item":{"type":"reasoning","id":"rs_1","summary":[]}}),
    ));
    v.push(ev(
        json!({"type":"response.output_text.delta","delta":"Looking. "}),
    ));
    let mut output = vec![json!({"type":"reasoning","id":"rs_1","summary":[]})];
    for (n, (call_id, name, args)) in calls.iter().enumerate() {
        let i = n + 1;
        let item = json!({"type":"function_call","id":format!("fc_{i}"),"call_id":call_id,
            "name":name,"arguments":"","status":"in_progress"});
        v.push(ev(
            json!({"type":"response.output_item.added","output_index":i,"item":item}),
        ));
        // Split the arguments in the middle of a string, in three pieces.
        let cut1 = args.len() / 3;
        let cut2 = 2 * args.len() / 3;
        for piece in [&args[..cut1], &args[cut1..cut2], &args[cut2..]] {
            v.push(ev(json!({"type":"response.function_call_arguments.delta",
                "item_id":format!("fc_{i}"),"output_index":i,"delta":piece})));
        }
        v.push(ev(json!({"type":"response.function_call_arguments.done",
            "item_id":format!("fc_{i}"),"output_index":i,"arguments":args})));
        let done = json!({"type":"function_call","id":format!("fc_{i}"),"call_id":call_id,
            "name":name,"arguments":args,"status":"completed"});
        v.push(ev(
            json!({"type":"response.output_item.done","output_index":i,"item":done}),
        ));
        output.push(done);
    }
    let response = if with_output {
        json!({"id":"r","status":"completed","output":output})
    } else {
        json!({"id":"r","status":"completed","output":[]})
    };
    v.push(ev(json!({"type":"response.completed","response":response})));
    v
}

fn tool_defs() -> Vec<Value> {
    vec![
        json!({"type":"function","name":"get_scene_info","description":"d",
        "parameters":{"type":"object","properties":{}},"strict":false}),
    ]
}

#[test]
fn tool_loop_runs_split_and_multiple_calls_and_sends_results_back() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    let args1 = r#"{"views":["front","side"],"size":256,"label":"héllo wörld 🙂"}"#;
    let args2 = r#"{"commands":[{"name":"part.reset"}],"dry_run":true}"#;
    {
        let mut s = mock.s();
        // The first answer lists the items only through the stream events.
        s.sse_script
            .push_back(calls_sse(&[("call_a", "render_views", args1)], false));
        s.sse_script.push_back(calls_sse(
            &[("call_b", "run_commands", args2), ("call_c", "undo", "{}")],
            true,
        ));
        s.sse = ok_sse(&["All ", "done."]);
    }
    let seen = std::cell::RefCell::new(Vec::<FunctionCall>::new());
    let mut deltas = String::new();
    let run = client
        .respond_with_tools(
            "gpt-a",
            "Be brief.",
            &[ChatMessage::user("make it quack")],
            &[],
            &tool_defs(),
            8,
            &mut |d| deltas.push_str(d),
            &mut |call| {
                seen.borrow_mut().push(call.clone());
                match call.name.as_str() {
                    // Images come back as parts.
                    "render_views" => json!([
                        {"type":"input_text","text":"front view"},
                        {"type":"input_image","image_url":"data:image/png;base64,AAAA"}
                    ]),
                    _ => json!(format!("ok:{}", call.name)),
                }
            },
            None,
        )
        .unwrap();
    assert_eq!(run.steps, 3);
    assert_eq!(run.tool_calls, 3);
    assert_eq!(run.text, "Looking. \n\nLooking. \n\nAll done.");
    assert_eq!(deltas, "Looking. Looking. All done.");
    let seen = seen.into_inner();
    assert_eq!(
        seen.iter().map(|c| c.call_id.as_str()).collect::<Vec<_>>(),
        ["call_a", "call_b", "call_c"]
    );
    // Arguments reassembled byte for byte, multi-byte characters included.
    assert_eq!(seen[0].arguments, args1);
    assert_eq!(seen[1].arguments, args2);

    let s = mock.s();
    let bodies: Vec<&Value> = s.responses_bodies.iter().collect();
    assert_eq!(bodies.len(), 3);
    for b in &bodies {
        assert_eq!(b["tools"], json!(tool_defs()));
        assert_eq!(b["store"], false);
        assert_eq!(b["stream"], true);
        assert_eq!(b["instructions"], "Be brief.");
    }
    assert_eq!(bodies[0]["input"].as_array().unwrap().len(), 1);
    // Second request: user message, the function call (no ids, no
    // reasoning item without encrypted content), its output (with images).
    let input = bodies[1]["input"].as_array().unwrap();
    assert_eq!(input.len(), 3, "{input:#?}");
    assert_eq!(input[1]["type"], "function_call");
    assert_eq!(input[1]["call_id"], "call_a");
    assert_eq!(input[1]["name"], "render_views");
    assert_eq!(input[1]["arguments"], args1);
    assert!(input[1].get("id").is_none() && input[1].get("status").is_none());
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[2]["call_id"], "call_a");
    assert_eq!(input[2]["output"][1]["type"], "input_image");
    // Third request carries both rounds, outputs after their calls.
    let input = bodies[2]["input"].as_array().unwrap();
    let kinds: Vec<&str> = input.iter().map(|i| i["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "message",
            "function_call",
            "function_call_output",
            "function_call",
            "function_call",
            "function_call_output",
            "function_call_output"
        ]
    );
    assert_eq!(input[5]["call_id"], "call_b");
    assert_eq!(input[5]["output"], "ok:run_commands");
    assert_eq!(input[6]["call_id"], "call_c");
}

#[test]
fn tool_loop_keeps_reasoning_with_encrypted_content_and_reports_tool_errors_to_the_model() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    let item = json!({"type":"reasoning","id":"rs_9","summary":[],"encrypted_content":"ENC"});
    let call = json!({"type":"function_call","id":"fc_1","call_id":"c1","name":"load_model",
        "arguments":"{\"library_id\":\"nope\"}"});
    {
        let mut s = mock.s();
        s.sse_script.push_back(vec![ev(
            json!({"type":"response.completed","response":{"output":[item, call]}}),
        )]);
        s.sse = ok_sse(&["Sorry, ", "that id is unknown."]);
    }
    let run = client
        .respond_with_tools(
            "gpt-a",
            "",
            &[ChatMessage::user("load it")],
            &[],
            &tool_defs(),
            4,
            &mut |_| {},
            // A failing tool: the error text is the call's output.
            &mut |_| json!("Error: no library entry \"nope\""),
            None,
        )
        .unwrap();
    assert_eq!(run.text, "Sorry, that id is unknown.");
    let s = mock.s();
    let input = s.responses_bodies[1]["input"].as_array().unwrap();
    assert_eq!(input[1]["type"], "reasoning");
    assert_eq!(input[1]["encrypted_content"], "ENC");
    // Encrypted reasoning goes back exactly as received.
    assert_eq!(input[1]["id"], "rs_9");
    assert_eq!(input[3]["output"], "Error: no library entry \"nope\"");
}

#[test]
fn tool_loop_stops_at_the_step_limit() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    mock.s().sse = calls_sse(&[("call_x", "get_scene_info", "{}")], true);
    let mut runs = 0;
    let e = client
        .respond_with_tools(
            "gpt-a",
            "",
            &[ChatMessage::user("loop")],
            &[],
            &tool_defs(),
            3,
            &mut |_| {},
            &mut |_| {
                runs += 1;
                json!("ok")
            },
            None,
        )
        .unwrap_err();
    assert!(matches!(e, Error::ToolStepLimit(3)), "{e:?}");
    assert!(e.to_string().contains("3 tool steps"));
    assert_eq!(runs, 3);
    assert_eq!(mock.s().responses_bodies.len(), 3);
}

#[test]
fn tool_loop_can_be_cancelled_between_calls() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    mock.s().sse = calls_sse(
        &[
            ("c1", "get_scene_info", "{}"),
            ("c2", "get_scene_info", "{}"),
        ],
        true,
    );
    let cancel = CancelToken::new();
    let mut runs = 0;
    let e = client
        .respond_with_tools(
            "gpt-a",
            "",
            &[ChatMessage::user("go")],
            &[],
            &tool_defs(),
            5,
            &mut |_| {},
            &mut |_| {
                runs += 1;
                cancel.cancel();
                json!("ok")
            },
            Some(&cancel),
        )
        .unwrap_err();
    assert!(matches!(e, Error::Cancelled), "{e:?}");
    assert_eq!(runs, 1, "the second call must not run after cancel");
}

#[test]
fn tools_refused_by_the_server_are_recognised() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    mock.s().responses_error = Some((
        400,
        json!({"error":{"code":"subscription_sharing_unsupported_capability","param":"tools"}})
            .to_string(),
    ));
    let e = client
        .respond_with_tools(
            "gpt-a",
            "",
            &[ChatMessage::user("hi")],
            &[],
            &tool_defs(),
            2,
            &mut |_| {},
            &mut |_| json!("ok"),
            None,
        )
        .unwrap_err();
    assert!(e.tools_unsupported(), "{e:?}");
}

#[test]
fn plain_answers_without_tools_need_no_tool_field() {
    let mock = Mock::start();
    let dir = TempDir::new();
    let client = signed_in(&mock, &dir);
    let run = client
        .respond_with_tools(
            "gpt-a",
            "",
            &[ChatMessage::user("hi")],
            &[],
            &[],
            2,
            &mut |_| {},
            &mut |_| json!("unused"),
            None,
        )
        .unwrap();
    assert_eq!(
        (run.steps, run.tool_calls, run.text.as_str()),
        (1, 0, "Hello, world")
    );
    assert!(mock.s().responses_bodies[0].get("tools").is_none());
}
