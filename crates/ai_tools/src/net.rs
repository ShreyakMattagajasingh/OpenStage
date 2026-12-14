//! Minimal, defensive HTTP GET used by every download and library search.
//!
//! * only `http` and `https`;
//! * redirects are followed by hand (each hop is re-validated, a limit applies,
//!   credentials headers are dropped when the origin changes);
//! * the body is read with a hard byte limit (and `Content-Length` is checked
//!   up front);
//! * connect / overall timeouts;
//! * by default addresses that are loopback, private, link-local or otherwise
//!   non-public are refused at DNS-resolution time (so redirects and DNS
//!   rebinding cannot reach the user's LAN); tests turn this off.

use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use url::Url;

/// Limits applied to every request.
#[derive(Debug, Clone)]
pub struct HttpLimits {
    pub max_redirects: u32,
    pub connect_timeout: Duration,
    /// Whole request, including reading the body.
    pub total_timeout: Duration,
    /// Allow loopback / private / link-local destinations (off by default).
    pub allow_private_network: bool,
    pub user_agent: String,
}

impl Default for HttpLimits {
    fn default() -> Self {
        Self {
            max_redirects: 5,
            connect_timeout: Duration::from_secs(10),
            total_timeout: Duration::from_secs(90),
            allow_private_network: false,
            user_agent: format!("OpenStage-AI-Tools/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("only http and https URLs are allowed (got {0:?})")]
    Scheme(String),
    #[error("host resolves to a non-public address ({0}); refusing to connect")]
    BlockedAddress(String),
    #[error("response is larger than the {limit} byte limit")]
    TooLarge { limit: u64 },
    #[error("too many redirects (limit {0})")]
    TooManyRedirects(u32),
    #[error("redirect to a different origin is not allowed here: {0}")]
    CrossOrigin(String),
    #[error("redirect without a usable Location header")]
    BadRedirect,
    #[error("server answered HTTP {0}")]
    Status(u16),
    #[error("network error: {0}")]
    Transport(String),
}

/// A completed download.
#[derive(Debug, Clone)]
pub struct Fetched {
    /// URL after redirects.
    pub url: Url,
    pub bytes: Vec<u8>,
    pub content_type: Option<String>,
    /// `filename` from `Content-Disposition`, if any (untrusted).
    pub disposition_name: Option<String>,
}

#[derive(Clone)]
pub struct HttpClient {
    agent: ureq::Agent,
    limits: HttpLimits,
}

impl std::fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpClient")
            .field("limits", &self.limits)
            .finish()
    }
}

struct SafeResolver {
    allow_private: bool,
}

impl ureq::Resolver for SafeResolver {
    fn resolve(&self, netloc: &str) -> io::Result<Vec<SocketAddr>> {
        let addrs: Vec<SocketAddr> = netloc.to_socket_addrs()?.collect();
        if self.allow_private {
            return Ok(addrs);
        }
        if let Some(bad) = addrs.iter().find(|a| !is_public_ip(a.ip())) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("blocked non-public address {}", bad.ip()),
            ));
        }
        Ok(addrs)
    }
}

/// Public unicast address (not loopback, private, link-local, CGNAT, multicast,
/// documentation, or an IPv4-mapped form of any of those).
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let seg = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
                || (seg[0] & 0xffc0) == 0xfe80 // link local fe80::/10
                || v6 == Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 1)
                || (seg[0] == 0x2001 && seg[1] == 0x0db8)) // documentation
        }
    }
}

fn is_public_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    !(v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_documentation()
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // CGNAT 100.64/10
        || o[0] == 0)
}

/// Parse and validate a URL for fetching.
pub fn parse_http_url(raw: &str) -> Result<Url, FetchError> {
    let url = Url::parse(raw.trim()).map_err(|e| FetchError::InvalidUrl(e.to_string()))?;
    match url.scheme() {
        "http" | "https" => {}
        other => return Err(FetchError::Scheme(other.to_string())),
    }
    if url.host_str().is_none() {
        return Err(FetchError::InvalidUrl("missing host".into()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(FetchError::InvalidUrl(
            "URLs with embedded credentials are not allowed".into(),
        ));
    }
    Ok(url)
}

/// Same scheme, host and port.
pub fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

impl HttpClient {
    pub fn new(limits: HttpLimits) -> Self {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(limits.connect_timeout)
            .timeout(limits.total_timeout)
            .user_agent(&limits.user_agent)
            .resolver(SafeResolver {
                allow_private: limits.allow_private_network,
            })
            .build();
        Self { agent, limits }
    }

    pub fn limits(&self) -> &HttpLimits {
        &self.limits
    }

    /// GET `url`, following redirects, reading at most `max_bytes` of body.
    /// `headers` are sent to the first origin only.
    pub fn get(
        &self,
        url: &Url,
        headers: &[(&str, &str)],
        max_bytes: u64,
    ) -> Result<Fetched, FetchError> {
        self.get_inner(url, headers, max_bytes, false)
    }

    /// Like [`HttpClient::get`] but a redirect to another origin is an error
    /// and is never requested.
    pub fn get_same_origin(
        &self,
        url: &Url,
        headers: &[(&str, &str)],
        max_bytes: u64,
    ) -> Result<Fetched, FetchError> {
        self.get_inner(url, headers, max_bytes, true)
    }

    fn get_inner(
        &self,
        url: &Url,
        headers: &[(&str, &str)],
        max_bytes: u64,
        same_origin_only: bool,
    ) -> Result<Fetched, FetchError> {
        let origin = url.clone();
        let mut current = url.clone();
        let mut hops = 0u32;
        loop {
            let mut req = self.agent.get(current.as_str());
            if same_origin(&origin, &current) {
                for (k, v) in headers {
                    req = req.set(k, v);
                }
            }
            let resp = match req.call() {
                Ok(r) => r,
                Err(ureq::Error::Status(code, _)) => return Err(FetchError::Status(code)),
                Err(ureq::Error::Transport(t)) => {
                    let msg = t.to_string();
                    if msg.contains("blocked non-public address") {
                        let ip = msg
                            .rsplit("address ")
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        return Err(FetchError::BlockedAddress(ip));
                    }
                    return Err(FetchError::Transport(msg));
                }
            };
            let status = resp.status();
            if (300..400).contains(&status) && status != 304 {
                hops += 1;
                if hops > self.limits.max_redirects {
                    return Err(FetchError::TooManyRedirects(self.limits.max_redirects));
                }
                let loc = resp.header("location").ok_or(FetchError::BadRedirect)?;
                let next = current.join(loc).map_err(|_| FetchError::BadRedirect)?;
                // Re-validate scheme etc. on every hop.
                current = parse_http_url(next.as_str())?;
                if same_origin_only && !same_origin(&origin, &current) {
                    return Err(FetchError::CrossOrigin(current.to_string()));
                }
                continue;
            }
            if let Some(len) = resp
                .header("content-length")
                .and_then(|v| v.trim().parse::<u64>().ok())
            {
                if len > max_bytes {
                    return Err(FetchError::TooLarge { limit: max_bytes });
                }
            }
            let content_type = resp.header("content-type").map(|s| s.to_string());
            let disposition_name = resp
                .header("content-disposition")
                .and_then(parse_disposition_filename);
            let mut body = Vec::new();
            resp.into_reader()
                .take(max_bytes + 1)
                .read_to_end(&mut body)
                .map_err(|e| FetchError::Transport(e.to_string()))?;
            if body.len() as u64 > max_bytes {
                return Err(FetchError::TooLarge { limit: max_bytes });
            }
            return Ok(Fetched {
                url: current,
                bytes: body,
                content_type,
                disposition_name,
            });
        }
    }
}

impl Default for HttpClient {
    fn default() -> Self {
        Self::new(HttpLimits::default())
    }
}

fn parse_disposition_filename(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let idx = lower.find("filename=")?;
    let rest = value[idx + "filename=".len()..].trim();
    let name = if let Some(stripped) = rest.strip_prefix('"') {
        stripped.split('"').next()?.to_string()
    } else {
        rest.split(';').next()?.trim().to_string()
    };
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Shared handle type used by the library clients.
pub type SharedHttp = Arc<HttpClient>;

#[doc(hidden)]
pub mod testserver {
    //! Test support (also used by other crates' tests; not part of the API).
    //! A tiny blocking HTTP server for tests: routes map a path to a response.
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    pub struct Resp {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: Vec<u8>,
    }

    impl Resp {
        pub fn ok(body: impl Into<Vec<u8>>) -> Self {
            Self {
                status: 200,
                headers: vec![],
                body: body.into(),
            }
        }
        pub fn redirect(to: &str) -> Self {
            Self {
                status: 302,
                headers: vec![("Location".into(), to.into())],
                body: vec![],
            }
        }
        pub fn header(mut self, k: &str, v: &str) -> Self {
            self.headers.push((k.into(), v.into()));
            self
        }
    }

    type RequestLog = Arc<Mutex<Vec<(String, HashMap<String, String>)>>>;

    pub struct TestServer {
        pub base: String,
        pub requests: RequestLog,
        routes: Arc<Mutex<HashMap<String, Resp>>>,
    }

    impl TestServer {
        pub fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let routes: Arc<Mutex<HashMap<String, Resp>>> = Arc::default();
            let requests: RequestLog = Arc::default();
            let (r2, q2) = (routes.clone(), requests.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut s) = stream else { break };
                    let (r3, q3) = (r2.clone(), q2.clone());
                    std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        let mut b = [0u8; 1];
                        while !buf.ends_with(b"\r\n\r\n") {
                            if s.read(&mut b).unwrap_or(0) == 0 {
                                return;
                            }
                            buf.push(b[0]);
                        }
                        let text = String::from_utf8_lossy(&buf).to_string();
                        let mut lines = text.lines();
                        let first = lines.next().unwrap_or("");
                        let path = first.split(' ').nth(1).unwrap_or("/").to_string();
                        let headers: HashMap<String, String> = lines
                            .filter_map(|l| l.split_once(':'))
                            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
                            .collect();
                        q3.lock().unwrap().push((path.clone(), headers));
                        let resp = r3.lock().unwrap().get(&path).cloned().unwrap_or(Resp {
                            status: 404,
                            headers: vec![],
                            body: b"not found".to_vec(),
                        });
                        let mut head = format!(
                            "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                            resp.status,
                            resp.body.len()
                        );
                        for (k, v) in &resp.headers {
                            head.push_str(&format!("{k}: {v}\r\n"));
                        }
                        head.push_str("\r\n");
                        let _ = s.write_all(head.as_bytes());
                        let _ = s.write_all(&resp.body);
                    });
                }
            });
            Self {
                base: format!("http://127.0.0.1:{port}"),
                requests,
                routes,
            }
        }

        pub fn route(&self, path: &str, resp: Resp) -> &Self {
            self.routes.lock().unwrap().insert(path.to_string(), resp);
            self
        }

        pub fn url(&self, path: &str) -> String {
            format!("{}{}", self.base, path)
        }

        pub fn hit_count(&self, path: &str) -> usize {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(p, _)| p == path)
                .count()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testserver::*;
    use super::*;

    fn local_client() -> HttpClient {
        HttpClient::new(HttpLimits {
            allow_private_network: true,
            ..HttpLimits::default()
        })
    }

    #[test]
    fn rejects_non_http_schemes_and_credentials() {
        for bad in [
            "file:///etc/passwd",
            "ftp://x/y.glb",
            "javascript:alert(1)",
            "data:text/plain,hi",
        ] {
            assert!(
                matches!(parse_http_url(bad), Err(FetchError::Scheme(_))),
                "{bad}"
            );
        }
        assert!(parse_http_url("http://user:pw@example.com/a.glb").is_err());
        assert!(parse_http_url("not a url").is_err());
        assert!(parse_http_url("https://example.com/a.glb").is_ok());
    }

    #[test]
    fn public_ip_classification() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.5",
            "172.16.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "140.82.112.3", "2606:4700::1111"] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn default_client_refuses_loopback() {
        let srv = TestServer::start();
        srv.route("/a", Resp::ok("hello"));
        let url = Url::parse(&srv.url("/a")).unwrap();
        let err = HttpClient::default().get(&url, &[], 100).unwrap_err();
        assert!(matches!(err, FetchError::BlockedAddress(_)), "{err:?}");
        assert_eq!(srv.hit_count("/a"), 0);
    }

    #[test]
    fn follows_redirects_and_reports_final_url() {
        let srv = TestServer::start();
        srv.route("/a", Resp::redirect("/b"));
        srv.route("/b", Resp::redirect(&srv.url("/c")));
        srv.route(
            "/c",
            Resp::ok("done").header("Content-Disposition", "attachment; filename=\"x y.glb\""),
        );
        let got = local_client()
            .get(&Url::parse(&srv.url("/a")).unwrap(), &[], 100)
            .unwrap();
        assert_eq!(got.bytes, b"done");
        assert_eq!(got.url.path(), "/c");
        assert_eq!(got.disposition_name.as_deref(), Some("x y.glb"));
    }

    #[test]
    fn redirect_loop_and_scheme_downgrade_are_stopped() {
        let srv = TestServer::start();
        srv.route("/loop", Resp::redirect("/loop"));
        srv.route("/file", Resp::redirect("file:///etc/passwd"));
        let c = local_client();
        assert!(matches!(
            c.get(&Url::parse(&srv.url("/loop")).unwrap(), &[], 100),
            Err(FetchError::TooManyRedirects(5))
        ));
        assert!(matches!(
            c.get(&Url::parse(&srv.url("/file")).unwrap(), &[], 100),
            Err(FetchError::Scheme(_))
        ));
    }

    #[test]
    fn enforces_size_limit_with_and_without_content_length() {
        let srv = TestServer::start();
        srv.route("/big", Resp::ok(vec![7u8; 1000]));
        let c = local_client();
        let u = Url::parse(&srv.url("/big")).unwrap();
        assert!(matches!(
            c.get(&u, &[], 999),
            Err(FetchError::TooLarge { .. })
        ));
        assert_eq!(c.get(&u, &[], 1000).unwrap().bytes.len(), 1000);
    }

    #[test]
    fn http_errors_surface_as_status() {
        let srv = TestServer::start();
        let u = Url::parse(&srv.url("/missing")).unwrap();
        assert!(matches!(
            local_client().get(&u, &[], 10),
            Err(FetchError::Status(404))
        ));
    }

    #[test]
    fn headers_are_sent_only_to_the_original_origin() {
        let a = TestServer::start();
        let b = TestServer::start();
        a.route("/start", Resp::redirect(&b.url("/end")));
        b.route("/end", Resp::ok("x"));
        let c = local_client();
        c.get(
            &Url::parse(&a.url("/start")).unwrap(),
            &[("x-auth-token", "secret")],
            10,
        )
        .unwrap();
        let ra = a.requests.lock().unwrap();
        assert_eq!(
            ra[0].1.get("x-auth-token").map(String::as_str),
            Some("secret")
        );
        let rb = b.requests.lock().unwrap();
        assert!(!rb[0].1.contains_key("x-auth-token"));
    }
}
