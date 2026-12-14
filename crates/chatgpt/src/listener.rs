//! Loopback HTTP listener for the OAuth redirect on `127.0.0.1`.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::{CancelToken, Error, CALLBACK_PATH};

pub(crate) struct Loopback {
    listener: TcpListener,
    port: u16,
}

/// A request that hit the callback path, with the connection kept open so
/// the final result page can be written after the token exchange.
pub(crate) struct Callback {
    pub query: String,
    pub stream: TcpStream,
}

impl Loopback {
    /// Bind `127.0.0.1:preferred`, falling back to an OS-chosen port.
    pub fn bind(preferred: u16) -> Result<Self, Error> {
        let bind = |p: u16| TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, p));
        let listener = match bind(preferred) {
            Ok(l) => l,
            Err(_) if preferred != 0 => bind(0).map_err(|e| Error::Listener(e.to_string()))?,
            Err(e) => return Err(Error::Listener(e.to_string())),
        };
        let port = listener
            .local_addr()
            .map_err(|e| Error::Listener(e.to_string()))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|e| Error::Listener(e.to_string()))?;
        Ok(Self { listener, port })
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}{}", self.port, CALLBACK_PATH)
    }

    /// Wait for `GET /auth/callback?...`. Other paths get a 404 and are
    /// ignored. Each connection is read on its own short-lived thread so a
    /// browser's idle pre-connect sockets cannot stall the real callback.
    pub fn wait(&self, cancel: &CancelToken, deadline: Instant) -> Result<Callback, Error> {
        let (tx, rx) = mpsc::channel::<Callback>();
        loop {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(Error::TimedOut);
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        if let Some(cb) = read_request(stream) {
                            let _ = tx.send(cb);
                        }
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(Error::Listener(e.to_string())),
            }
            match rx.recv_timeout(Duration::from_millis(25)) {
                Ok(cb) => return Ok(cb),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => unreachable!("tx held locally"),
            }
        }
    }
}

fn read_request(stream: TcpStream) -> Option<Callback> {
    stream.set_nonblocking(false).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    // Drain headers (bounded).
    let mut total = request_line.len();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        total += n;
        if n == 0 || line == "\r\n" || line == "\n" || total > 16 * 1024 {
            break;
        }
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if method == "GET" && path == CALLBACK_PATH {
        Some(Callback {
            query: query.to_owned(),
            stream,
        })
    } else {
        let mut stream = stream;
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        None
    }
}

/// Write the small page the browser shows after the redirect.
pub(crate) fn respond_page(mut stream: TcpStream, ok: bool, message: &str) {
    let title = if ok {
        "Signed in with ChatGPT"
    } else {
        "ChatGPT sign-in failed"
    };
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title>\
         <style>body{{font-family:system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem;color:#222}}</style>\
         </head><body><h1>{title}</h1><p>{}</p><p>You can close this tab and return to the app.</p></body></html>",
        html_escape(message)
    );
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
