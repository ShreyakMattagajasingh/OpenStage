//! MCP protocol layer over newline-delimited JSON-RPC (stdio transport).
//!
//! Dual-era server, checked against modelcontextprotocol.io on 2026-12-14:
//!
//! * **Modern, `2026-07-28`** (latest): stateless. Every request carries
//!   `_meta["io.modelcontextprotocol/protocolVersion"]` and
//!   `["io.modelcontextprotocol/clientCapabilities"]`; results carry
//!   `resultType: "complete"` and `_meta["io.modelcontextprotocol/serverInfo"]`;
//!   `server/discover` replaces the handshake; an unsupported version gets
//!   error `-32022` with `data.supported`.
//! * **Legacy, `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`**:
//!   `initialize` + `notifications/initialized`, then the same `tools/list` and
//!   `tools/call` shapes (no `resultType`). Clients that only know these
//!   versions (older Claude Desktop, Codex, ...) keep working.
//!
//! Only the `tools` capability is offered. Each `tools/call` runs on its own
//! thread so `ping` and cancellation stay responsive during a slow download or
//! while the app starts.

use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ai_tools::{find_tool, mcp_tools, ToolBackend, INSTRUCTIONS};
use serde_json::{json, Map, Value};

pub const MODERN_VERSION: &str = "2026-07-28";
pub const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPS: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
    fn to_value(&self) -> Value {
        let mut e = json!({"code": self.code, "message": self.message});
        if let Some(d) = &self.data {
            e["data"] = d.clone();
        }
        e
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Era {
    /// Per-request metadata, `resultType`.
    Modern,
    /// Handshake-era shapes.
    Legacy,
}

pub struct McpServer {
    backend: Arc<dyn ToolBackend>,
    name: String,
    version: String,
    legacy_initialized: AtomicBool,
    cancelled: Mutex<HashSet<String>>,
    /// After stdin closes, wait at most this long for running calls so their
    /// answers are still written.
    pub grace: Duration,
}

type SharedWriter<W> = Arc<Mutex<W>>;

impl McpServer {
    pub fn new(backend: Arc<dyn ToolBackend>, name: &str, version: &str) -> Arc<Self> {
        Self::with_grace(backend, name, version, Duration::from_secs(3))
    }

    /// Like [`McpServer::new`] with an explicit EOF grace period.
    pub fn with_grace(
        backend: Arc<dyn ToolBackend>,
        name: &str,
        version: &str,
        grace: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            backend,
            name: name.into(),
            version: version.into(),
            legacy_initialized: AtomicBool::new(false),
            cancelled: Mutex::new(HashSet::new()),
            grace,
        })
    }

    fn server_info(&self) -> Value {
        json!({
            "name": self.name,
            "title": "OpenStage",
            "version": self.version,
        })
    }

    /// Read messages from `reader` until EOF, answering on `writer`.
    pub fn serve<R: BufRead, W: Write + Send + 'static>(
        self: &Arc<Self>,
        reader: R,
        writer: W,
    ) -> io::Result<()> {
        let out: SharedWriter<W> = Arc::new(Mutex::new(writer));
        let in_flight = Arc::new(Mutex::new(0usize));
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            self.handle_line(&line, &out, &in_flight);
        }
        // EOF: give running calls a moment to answer.
        let deadline = Instant::now() + self.grace;
        while *in_flight.lock().unwrap_or_else(|p| p.into_inner()) > 0 && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn handle_line<W: Write + Send + 'static>(
        self: &Arc<Self>,
        line: &str,
        out: &SharedWriter<W>,
        in_flight: &Arc<Mutex<usize>>,
    ) {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                write_error(
                    out,
                    Value::Null,
                    RpcError::new(PARSE_ERROR, format!("Parse error: {e}")),
                );
                return;
            }
        };
        if msg.is_array() {
            write_error(
                out,
                Value::Null,
                RpcError::new(INVALID_REQUEST, "JSON-RPC batches are not supported"),
            );
            return;
        }
        let Some(obj) = msg.as_object() else {
            write_error(
                out,
                Value::Null,
                RpcError::new(INVALID_REQUEST, "Request must be an object"),
            );
            return;
        };
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            // A response to something we never asked, or garbage: ignore.
            return;
        };
        let params = obj.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = obj.get("id").cloned() else {
            self.handle_notification(method, &params);
            return;
        };
        if !(id.is_string() || id.is_number()) {
            write_error(
                out,
                Value::Null,
                RpcError::new(INVALID_REQUEST, "id must be a string or number"),
            );
            return;
        }

        if method == "tools/call" {
            // Validate cheaply on the reader thread, run on a worker.
            match self.prepare_call(&params) {
                Err(e) => write_error(out, id, e),
                Ok((era, name, args)) => {
                    let me = self.clone();
                    let out2 = out.clone();
                    let flight = in_flight.clone();
                    *flight.lock().unwrap_or_else(|p| p.into_inner()) += 1;
                    std::thread::spawn(move || {
                        let result = me.backend.call_tool(&name, args).to_mcp_result();
                        let key = id.to_string();
                        let was_cancelled = me
                            .cancelled
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .remove(&key);
                        if !was_cancelled {
                            write_result(&out2, id, me.finish(result, era));
                        }
                        *flight.lock().unwrap_or_else(|p| p.into_inner()) -= 1;
                    });
                }
            }
            return;
        }

        match self.handle_request(method, &params) {
            Ok(v) => write_result(out, id, v),
            Err(e) => write_error(out, id, e),
        }
    }

    fn handle_notification(&self, method: &str, params: &Value) {
        // `notifications/initialized` and everything else need no action.
        if method == "notifications/cancelled" {
            if let Some(rid) = params.get("requestId") {
                self.cancelled
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(rid.to_string());
            }
        }
    }

    /// Decide which era a non-`initialize` request belongs to.
    fn era_of(&self, params: &Value) -> Result<Era, RpcError> {
        let meta = params.get("_meta").and_then(Value::as_object);
        match meta
            .and_then(|m| m.get(META_VERSION))
            .and_then(Value::as_str)
        {
            Some(v) if v == MODERN_VERSION => {
                if meta.is_some_and(|m| m.contains_key(META_CAPS)) {
                    Ok(Era::Modern)
                } else {
                    Err(RpcError::new(
                        INVALID_PARAMS,
                        format!("Missing required _meta field \"{META_CAPS}\""),
                    ))
                }
            }
            // A client that talks a legacy version without a handshake: serve it.
            Some(v) if LEGACY_VERSIONS.contains(&v) => Ok(Era::Legacy),
            Some(other) => {
                let mut supported = vec![MODERN_VERSION];
                supported.extend_from_slice(LEGACY_VERSIONS);
                Err(RpcError {
                    code: UNSUPPORTED_PROTOCOL_VERSION,
                    message: "Unsupported protocol version".into(),
                    data: Some(json!({"supported": supported, "requested": other})),
                })
            }
            None => {
                if self.legacy_initialized.load(Ordering::SeqCst) {
                    Ok(Era::Legacy)
                } else {
                    Err(RpcError::new(
                        INVALID_PARAMS,
                        format!(
                            "Missing _meta[\"{META_VERSION}\"] (protocol {MODERN_VERSION}); \
                             legacy clients must send `initialize` first"
                        ),
                    ))
                }
            }
        }
    }

    /// Add `resultType` and `serverInfo` for the modern era.
    fn finish(&self, mut result: Value, era: Era) -> Value {
        if era == Era::Modern {
            if let Some(o) = result.as_object_mut() {
                o.insert("resultType".into(), json!("complete"));
                let meta = o.entry("_meta").or_insert_with(|| json!({}));
                if let Some(m) = meta.as_object_mut() {
                    m.insert(META_SERVER.into(), self.server_info());
                }
            }
        }
        result
    }

    fn handle_request(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        match method {
            "initialize" => {
                let requested = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        RpcError::new(INVALID_PARAMS, "initialize needs protocolVersion")
                    })?;
                let agreed = if LEGACY_VERSIONS.contains(&requested) {
                    requested
                } else {
                    LEGACY_VERSIONS[0]
                };
                self.legacy_initialized.store(true, Ordering::SeqCst);
                Ok(json!({
                    "protocolVersion": agreed,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": self.server_info(),
                    "instructions": INSTRUCTIONS,
                }))
            }
            "ping" => {
                let era = self.era_or_legacy(params);
                Ok(self.finish(json!({}), era))
            }
            "server/discover" => {
                // Optional probe: answer even without full metadata, but
                // reject a requested version we do not serve.
                if let Some(v) = params
                    .get("_meta")
                    .and_then(|m| m.get(META_VERSION))
                    .and_then(Value::as_str)
                {
                    if v != MODERN_VERSION && !LEGACY_VERSIONS.contains(&v) {
                        let mut supported = vec![MODERN_VERSION];
                        supported.extend_from_slice(LEGACY_VERSIONS);
                        return Err(RpcError {
                            code: UNSUPPORTED_PROTOCOL_VERSION,
                            message: "Unsupported protocol version".into(),
                            data: Some(json!({"supported": supported, "requested": v})),
                        });
                    }
                }
                let mut supported = vec![MODERN_VERSION];
                supported.extend_from_slice(LEGACY_VERSIONS);
                Ok(self.finish(
                    json!({
                        "supportedVersions": supported,
                        "capabilities": {"tools": {}},
                        "instructions": INSTRUCTIONS,
                    }),
                    Era::Modern,
                ))
            }
            "tools/list" => {
                let era = self.era_of(params)?;
                Ok(self.finish(json!({"tools": mcp_tools()}), era))
            }
            other => {
                // Still enforce the era rules for a clear error on bad metadata.
                if !other.starts_with("notifications/") {
                    self.era_of(params).map(|_| ())?;
                }
                Err(RpcError::new(
                    METHOD_NOT_FOUND,
                    format!("Method not found: {other}"),
                ))
            }
        }
    }

    fn era_or_legacy(&self, params: &Value) -> Era {
        self.era_of(params).unwrap_or(Era::Legacy)
    }

    fn prepare_call(&self, params: &Value) -> Result<(Era, String, Value), RpcError> {
        let era = self.era_of(params)?;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "tools/call needs a string `name`"))?;
        if find_tool(name).is_none() {
            return Err(RpcError::new(
                INVALID_PARAMS,
                format!("Unknown tool: {name}"),
            ));
        }
        let args = match params.get("arguments") {
            None | Some(Value::Null) => Value::Object(Map::new()),
            Some(v) if v.is_object() => v.clone(),
            Some(_) => {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    "`arguments` must be an object",
                ));
            }
        };
        Ok((era, name.to_string(), args))
    }
}

fn write_line<W: Write>(out: &SharedWriter<W>, v: &Value) {
    let Ok(mut s) = serde_json::to_string(v) else {
        return;
    };
    s.push('\n');
    let mut w = out.lock().unwrap_or_else(|p| p.into_inner());
    let _ = w.write_all(s.as_bytes());
    let _ = w.flush();
}

fn write_result<W: Write>(out: &SharedWriter<W>, id: Value, result: Value) {
    write_line(out, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn write_error<W: Write>(out: &SharedWriter<W>, id: Value, e: RpcError) {
    write_line(
        out,
        &json!({"jsonrpc": "2.0", "id": id, "error": e.to_value()}),
    );
}
