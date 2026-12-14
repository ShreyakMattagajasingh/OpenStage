//! The control server that lives inside the running app.
//!
//! The app is single-threaded egui: nothing may touch its state from another
//! thread. So the server only does I/O. Connection threads authenticate and
//! parse requests, push a [`Queued`] call onto a channel and wait for the
//! answer; the app calls [`ControlServer::drain`] once per frame on the UI
//! thread, which runs the queued calls against the app's `ToolHost` and sends
//! the results back. [`ControlConfig::wake`] lets the server ask the app for a
//! repaint so an idle window still drains promptly.

use std::io::{BufReader, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use ai_tools::{find_tool, run_state, ToolHost, ToolKind, ToolOutput};
use ring::rand::SecureRandom;
use serde_json::{json, Value};

use crate::discovery::{remove_discovery_if_ours, write_discovery, DiscoveryInfo};
use crate::protocol::{code, read_line_limited, Line, Request, Response, PROTOCOL_VERSION};

#[derive(Clone)]
pub struct ControlConfig {
    /// Where `control.json` goes.
    pub user_data: PathBuf,
    pub app_name: String,
    pub app_version: String,
    /// Largest accepted request line (default 1 MiB).
    pub max_request_bytes: usize,
    /// How long a connection waits for the UI thread to run its call
    /// (default 120 s) before answering `timeout`.
    pub call_timeout: Duration,
    /// Idle / slow-client read timeout per connection (default 30 s).
    pub read_timeout: Duration,
    /// Calls waiting for the UI thread; more are answered `busy` (default 32).
    pub max_queue: usize,
    /// Simultaneous connections; more are answered `busy` (default 16).
    pub max_connections: usize,
    /// Called (from a connection thread) after a call was queued; typically
    /// `ctx.request_repaint()`.
    pub wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Write the discovery file (tests may turn this off).
    pub write_discovery: bool,
}

impl ControlConfig {
    pub fn new(user_data: impl Into<PathBuf>, app_name: &str, app_version: &str) -> Self {
        Self {
            user_data: user_data.into(),
            app_name: app_name.to_string(),
            app_version: app_version.to_string(),
            max_request_bytes: 1024 * 1024,
            call_timeout: Duration::from_secs(120),
            read_timeout: Duration::from_secs(30),
            max_queue: 32,
            max_connections: 16,
            wake: None,
            write_discovery: true,
        }
    }
}

struct Queued {
    name: String,
    args: Value,
    reply: SyncSender<ToolOutput>,
}

struct Shared {
    cfg: ControlConfig,
    token: String,
    port: u16,
    stop: AtomicBool,
    connections: AtomicUsize,
    queue_tx: SyncSender<Queued>,
}

pub struct ControlServer {
    shared: Arc<Shared>,
    rx: Mutex<Receiver<Queued>>,
    accept_thread: Mutex<Option<JoinHandle<()>>>,
}

fn random_token() -> std::io::Result<String> {
    let mut b = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| std::io::Error::other("system random failed"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

impl ControlServer {
    /// Bind `127.0.0.1:<random port>`, create the token, write the discovery
    /// file and start accepting connections.
    pub fn start(cfg: ControlConfig) -> std::io::Result<Self> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let port = listener.local_addr()?.port();
        let token = random_token()?;
        let (tx, rx) = mpsc::sync_channel::<Queued>(cfg.max_queue.max(1));
        let shared = Arc::new(Shared {
            cfg: cfg.clone(),
            token: token.clone(),
            port,
            stop: AtomicBool::new(false),
            connections: AtomicUsize::new(0),
            queue_tx: tx,
        });
        if cfg.write_discovery {
            let info = DiscoveryInfo {
                v: PROTOCOL_VERSION,
                pid: std::process::id(),
                port,
                token,
                app: cfg.app_name.clone(),
                version: cfg.app_version.clone(),
                started_unix: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            };
            write_discovery(&cfg.user_data, &info)?;
        }
        let s2 = shared.clone();
        let handle = std::thread::Builder::new()
            .name("control-accept".into())
            .spawn(move || accept_loop(listener, s2))?;
        Ok(Self {
            shared,
            rx: Mutex::new(rx),
            accept_thread: Mutex::new(Some(handle)),
        })
    }

    pub fn port(&self) -> u16 {
        self.shared.port
    }

    pub fn token(&self) -> &str {
        &self.shared.token
    }

    /// Run at most `max_calls` queued calls on the calling thread against
    /// `host`; returns how many ran. Call once per frame from the UI thread.
    pub fn drain(&self, host: &mut dyn ToolHost, max_calls: usize) -> usize {
        self.drain_with(max_calls, |name, args| {
            run_state(host, name, args)
                .unwrap_or_else(|| ToolOutput::error(format!("Unknown tool: {name}")))
        })
    }

    /// Like [`drain`](Self::drain) with a custom executor (tests, or hosts
    /// that route to something else).
    pub fn drain_with(
        &self,
        max_calls: usize,
        mut exec: impl FnMut(&str, Value) -> ToolOutput,
    ) -> usize {
        let rx = self.rx.lock().unwrap_or_else(|p| p.into_inner());
        let mut n = 0;
        while n < max_calls {
            match rx.try_recv() {
                Ok(q) => {
                    let out = exec(&q.name, q.args);
                    let _ = q.reply.send(out); // client may have timed out
                    n += 1;
                }
                Err(_) => break,
            }
        }
        n
    }

    /// Stop accepting, remove the discovery file. Idempotent; also runs on drop.
    pub fn shutdown(&self) {
        if self.shared.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        // Wake the blocking accept().
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from((Ipv4Addr::LOCALHOST, self.shared.port)),
            Duration::from_millis(500),
        );
        if let Some(h) = self
            .accept_thread
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = h.join();
        }
        if self.shared.cfg.write_discovery {
            remove_discovery_if_ours(&self.shared.cfg.user_data, &self.shared.token);
        }
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    for stream in listener.incoming() {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        let ok_peer = stream
            .peer_addr()
            .map(|a| a.ip().is_loopback())
            .unwrap_or(false);
        if !ok_peer {
            continue;
        }
        if shared.connections.load(Ordering::SeqCst) >= shared.cfg.max_connections {
            let mut s = stream;
            let r = Response::failure(Value::Null, code::BUSY, "too many connections");
            let _ = writeln!(s, "{}", serde_json::to_string(&r).unwrap_or_default());
            continue;
        }
        shared.connections.fetch_add(1, Ordering::SeqCst);
        let sh = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("control-conn".into())
            .spawn(move || {
                handle_connection(stream, &sh);
                sh.connections.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            shared.connections.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn token_matches(expected: &str, given: &str) -> bool {
    // Lengths are not secret; the content comparison does not short-circuit.
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn send(stream: &mut TcpStream, resp: &Response) -> bool {
    let Ok(mut line) = serde_json::to_vec(resp) else {
        return false;
    };
    line.push(b'\n');
    stream.write_all(&line).and_then(|_| stream.flush()).is_ok()
}

fn handle_connection(stream: TcpStream, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(shared.cfg.read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_nodelay(true);
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let line = match read_line_limited(&mut reader, shared.cfg.max_request_bytes) {
            Ok(Line::Data(d)) => d,
            Ok(Line::Eof) | Err(_) => break,
            Ok(Line::TooLarge) => {
                send(
                    &mut writer,
                    &Response::failure(
                        Value::Null,
                        code::TOO_LARGE,
                        format!(
                            "request is larger than the {} byte limit",
                            shared.cfg.max_request_bytes
                        ),
                    ),
                );
                break;
            }
        };
        let req: Request = match serde_json::from_slice(&line) {
            Ok(r) => r,
            Err(e) => {
                if !send(
                    &mut writer,
                    &Response::failure(
                        Value::Null,
                        code::BAD_REQUEST,
                        format!("invalid JSON: {e}"),
                    ),
                ) {
                    break;
                }
                continue;
            }
        };
        // Authenticate before looking at anything else.
        if !token_matches(&shared.token, &req.token) {
            send(
                &mut writer,
                &Response::failure(req.id, code::UNAUTHORIZED, "missing or wrong token"),
            );
            break;
        }
        let resp = dispatch(shared, req);
        if !send(&mut writer, &resp) {
            break;
        }
    }
    let _ = writer.shutdown(Shutdown::Both);
}

fn dispatch(shared: &Shared, req: Request) -> Response {
    match req.method.as_str() {
        "hello" => Response::success(
            req.id,
            json!({
                "app": shared.cfg.app_name,
                "version": shared.cfg.app_version,
                "pid": std::process::id(),
                "protocol": PROTOCOL_VERSION,
            }),
        ),
        "call_tool" => {
            let name = req
                .params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let args = req.params.get("arguments").cloned().unwrap_or(Value::Null);
            match find_tool(&name).map(|t| t.kind) {
                None => {
                    return Response::failure(
                        req.id,
                        code::UNKNOWN_TOOL,
                        format!("unknown tool {name:?}"),
                    )
                }
                Some(ToolKind::Pure) => {
                    return Response::failure(
                        req.id,
                        code::UNKNOWN_TOOL,
                        format!("{name} does not need the app; run it in the client process"),
                    )
                }
                Some(ToolKind::State) => {}
            }
            let (tx, rx) = mpsc::sync_channel::<ToolOutput>(1);
            match shared.queue_tx.try_send(Queued {
                name,
                args,
                reply: tx,
            }) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    return Response::failure(
                        req.id,
                        code::BUSY,
                        "the app has too many pending calls",
                    )
                }
                Err(TrySendError::Disconnected(_)) => {
                    return Response::failure(
                        req.id,
                        code::SHUTTING_DOWN,
                        "the app is shutting down",
                    )
                }
            }
            if let Some(w) = &shared.cfg.wake {
                w();
            }
            match rx.recv_timeout(shared.cfg.call_timeout) {
                Ok(out) => {
                    Response::success(req.id, serde_json::to_value(out).unwrap_or(Value::Null))
                }
                Err(_) => Response::failure(
                    req.id,
                    code::TIMEOUT,
                    format!(
                        "the app did not run the call within {} s (is its window frozen or busy?)",
                        shared.cfg.call_timeout.as_secs()
                    ),
                ),
            }
        }
        other => Response::failure(
            req.id,
            code::UNKNOWN_METHOD,
            format!("unknown method {other:?}"),
        ),
    }
}
