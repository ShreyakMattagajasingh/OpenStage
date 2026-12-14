//! Client side of the control channel (used by the MCP server).

use std::io::{BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use ai_tools::ToolOutput;
use serde_json::{json, Value};

use crate::discovery::{read_discovery, DiscoveryInfo};
use crate::protocol::{read_line_limited, Line, Request, Response, PROTOCOL_VERSION};

/// Responses may carry several PNGs; allow plenty.
const MAX_RESPONSE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("no discovery file in {0}: the app is not running (or has no control server)")]
    NoDiscovery(String),
    #[error("cannot reach the app on 127.0.0.1:{port}: {message}")]
    Connect { port: u16, message: String },
    #[error("control channel I/O error: {0}")]
    Io(String),
    #[error("malformed response from the app: {0}")]
    Protocol(String),
    /// The app answered with an error (`code` is one of `protocol::code`).
    #[error("the app refused the request ({code}): {message}")]
    Remote { code: String, message: String },
}

impl ClientError {
    /// True when the app is simply not there (stale or missing discovery).
    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::NoDiscovery(_) | Self::Connect { .. })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hello {
    pub app: String,
    pub version: String,
    pub pid: u32,
}

#[derive(Debug, Clone)]
pub struct ControlClient {
    addr: SocketAddr,
    port: u16,
    token: String,
    /// Connect timeout.
    pub connect_timeout: Duration,
    /// Time to wait for a response (the app may be rendering or busy).
    pub call_timeout: Duration,
}

impl ControlClient {
    pub fn new(port: u16, token: impl Into<String>) -> Self {
        Self {
            addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            port,
            token: token.into(),
            connect_timeout: Duration::from_secs(3),
            call_timeout: Duration::from_secs(150),
        }
    }

    pub fn from_info(info: &DiscoveryInfo) -> Self {
        Self::new(info.port, info.token.clone())
    }

    /// Read `<user_data>/control.json`.
    pub fn from_discovery(user_data: &Path) -> Result<Self, ClientError> {
        read_discovery(user_data)
            .map(|i| Self::from_info(&i))
            .map_err(|_| ClientError::NoDiscovery(user_data.display().to_string()))
    }

    fn roundtrip(
        &self,
        method: &str,
        params: Value,
        call_timeout: Duration,
    ) -> Result<Value, ClientError> {
        let stream = TcpStream::connect_timeout(&self.addr, self.connect_timeout).map_err(|e| {
            ClientError::Connect {
                port: self.port,
                message: e.to_string(),
            }
        })?;
        let _ = stream.set_read_timeout(Some(call_timeout));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
        let req = Request {
            v: PROTOCOL_VERSION,
            id: json!("1"),
            token: self.token.clone(),
            method: method.into(),
            params,
        };
        let mut line = serde_json::to_vec(&req).map_err(|e| ClientError::Io(e.to_string()))?;
        line.push(b'\n');
        let mut w = stream
            .try_clone()
            .map_err(|e| ClientError::Io(e.to_string()))?;
        w.write_all(&line)
            .and_then(|_| w.flush())
            .map_err(|e| ClientError::Io(e.to_string()))?;
        let mut r = BufReader::new(stream);
        let data = match read_line_limited(&mut r, MAX_RESPONSE_BYTES) {
            Ok(Line::Data(d)) => d,
            Ok(Line::Eof) => return Err(ClientError::Io("the app closed the connection".into())),
            Ok(Line::TooLarge) => return Err(ClientError::Protocol("response too large".into())),
            Err(e) => return Err(ClientError::Io(e.to_string())),
        };
        let resp: Response =
            serde_json::from_slice(&data).map_err(|e| ClientError::Protocol(e.to_string()))?;
        if resp.ok {
            resp.result
                .ok_or_else(|| ClientError::Protocol("ok response without result".into()))
        } else {
            let e = resp
                .error
                .ok_or_else(|| ClientError::Protocol("error response without error".into()))?;
            Err(ClientError::Remote {
                code: e.code,
                message: e.message,
            })
        }
    }

    /// Cheap liveness + authentication check.
    pub fn hello(&self) -> Result<Hello, ClientError> {
        let v = self.roundtrip("hello", Value::Null, Duration::from_secs(5))?;
        Ok(Hello {
            app: v["app"].as_str().unwrap_or("").to_string(),
            version: v["version"].as_str().unwrap_or("").to_string(),
            pid: v["pid"].as_u64().unwrap_or(0) as u32,
        })
    }

    /// Run a state tool in the app and return its output.
    pub fn call_tool(&self, name: &str, arguments: Value) -> Result<ToolOutput, ClientError> {
        let v = self.roundtrip(
            "call_tool",
            json!({"name": name, "arguments": arguments}),
            self.call_timeout,
        )?;
        serde_json::from_value(v).map_err(|e| ClientError::Protocol(e.to_string()))
    }
}
