//! Wire format: one JSON object per line (`\n` terminated, no embedded
//! newlines) over a TCP stream, request then response, any number of times per
//! connection.
//!
//! Request:  `{"v":1,"id":"7","token":"<hex>","method":"call_tool","params":{"name":"get_scene_info","arguments":{}}}`
//! Success:  `{"v":1,"id":"7","ok":true,"result":{...}}`
//! Failure:  `{"v":1,"id":"7","ok":false,"error":{"code":"unauthorized","message":"..."}}`
//!
//! Methods: `hello` (no params; returns app name, version, pid) and
//! `call_tool` (`name`, `arguments`; returns an `ai_tools::ToolOutput`).

use std::io::{self, BufRead};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 1;

/// Machine-readable failure classes of the control channel itself (tool
/// failures travel inside a successful response as `isError` outputs).
pub mod code {
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const BAD_REQUEST: &str = "bad_request";
    pub const TOO_LARGE: &str = "too_large";
    pub const BUSY: &str = "busy";
    pub const TIMEOUT: &str = "timeout";
    pub const UNKNOWN_METHOD: &str = "unknown_method";
    pub const UNKNOWN_TOOL: &str = "unknown_tool";
    pub const SHUTTING_DOWN: &str = "shutting_down";
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub v: u32,
    #[serde(default)]
    pub id: Value,
    #[serde(default)]
    pub token: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WireError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub v: u32,
    #[serde(default)]
    pub id: Value,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WireError>,
}

impl Response {
    pub fn success(id: Value, result: Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn failure(id: Value, code: &str, message: impl Into<String>) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            ok: false,
            result: None,
            error: Some(WireError {
                code: code.to_string(),
                message: message.into(),
            }),
        }
    }
}

/// Result of reading one line with a size cap.
#[derive(Debug)]
pub enum Line {
    Data(Vec<u8>),
    /// Clean end of stream before any byte.
    Eof,
    /// More than `max` bytes without a newline (the rest is not consumed).
    TooLarge,
}

/// Read up to the next `\n` without ever buffering more than `max` bytes.
pub fn read_line_limited<R: BufRead>(r: &mut R, max: usize) -> io::Result<Line> {
    let mut out = Vec::new();
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            return if out.is_empty() {
                Ok(Line::Eof)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "stream ended in the middle of a message",
                ))
            };
        }
        match buf.iter().position(|b| *b == b'\n') {
            Some(i) => {
                if out.len() + i > max {
                    return Ok(Line::TooLarge);
                }
                out.extend_from_slice(&buf[..i]);
                r.consume(i + 1);
                if out.last() == Some(&b'\r') {
                    out.pop();
                }
                return Ok(Line::Data(out));
            }
            None => {
                let n = buf.len();
                if out.len() + n > max {
                    return Ok(Line::TooLarge);
                }
                out.extend_from_slice(buf);
                r.consume(n);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_lines_and_eof() {
        let mut c = Cursor::new(b"abc\r\ndef\n".to_vec());
        assert!(matches!(read_line_limited(&mut c, 100).unwrap(), Line::Data(d) if d == b"abc"));
        assert!(matches!(read_line_limited(&mut c, 100).unwrap(), Line::Data(d) if d == b"def"));
        assert!(matches!(read_line_limited(&mut c, 100).unwrap(), Line::Eof));
    }

    #[test]
    fn rejects_oversized_lines_without_buffering_them() {
        let mut c = Cursor::new(vec![b'x'; 10_000]);
        assert!(matches!(
            read_line_limited(&mut c, 100).unwrap(),
            Line::TooLarge
        ));
        let mut c = Cursor::new(format!("{}\n", "y".repeat(101)).into_bytes());
        assert!(matches!(
            read_line_limited(&mut c, 100).unwrap(),
            Line::TooLarge
        ));
        let mut c = Cursor::new(format!("{}\n", "y".repeat(100)).into_bytes());
        assert!(matches!(
            read_line_limited(&mut c, 100).unwrap(),
            Line::Data(_)
        ));
    }

    #[test]
    fn truncated_message_is_an_error() {
        let mut c = Cursor::new(b"abc".to_vec());
        assert!(read_line_limited(&mut c, 100).is_err());
    }
}
