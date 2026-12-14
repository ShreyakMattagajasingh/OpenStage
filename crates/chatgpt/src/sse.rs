//! Server-sent events for `POST /v1/responses` with `stream: true`.
//!
//! Success only on `response.completed`. `response.failed`,
//! `response.incomplete`, `error`, and a stream that ends early are failures.

use std::io::BufRead;

use serde_json::Value;

use crate::{ApiError, CancelToken, Error};

/// One SSE event: the `event:` name (if any) and the joined `data:` lines.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Event {
    pub name: Option<String>,
    pub data: String,
}

/// Incremental SSE reader. Works on raw bytes so a multi-byte UTF-8 char or
/// a line split across network reads is reassembled before decoding.
pub(crate) struct Reader<R: BufRead> {
    inner: R,
    line: Vec<u8>,
}

impl<R: BufRead> Reader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            line: Vec::new(),
        }
    }

    /// Next complete event, `Ok(None)` at end of stream.
    pub fn next_event(&mut self) -> std::io::Result<Option<Event>> {
        let mut ev = Event::default();
        let mut has_data = false;
        loop {
            self.line.clear();
            let n = self.inner.read_until(b'\n', &mut self.line)?;
            if n == 0 {
                // EOF: dispatch a trailing event only if it was terminated by
                // a blank line (spec); a partial one is dropped.
                return Ok(None);
            }
            let mut l: &[u8] = &self.line;
            if l.ends_with(b"\n") {
                l = &l[..l.len() - 1];
            }
            if l.ends_with(b"\r") {
                l = &l[..l.len() - 1];
            }
            if l.is_empty() {
                if has_data || ev.name.is_some() {
                    return Ok(Some(ev));
                }
                continue;
            }
            if l[0] == b':' {
                continue; // comment / keep-alive
            }
            let text = String::from_utf8_lossy(l);
            let (field, value) = match text.split_once(':') {
                Some((f, v)) => (f.to_owned(), v.strip_prefix(' ').unwrap_or(v).to_owned()),
                None => (text.into_owned(), String::new()),
            };
            match field.as_str() {
                "event" => ev.name = Some(value),
                "data" => {
                    if has_data {
                        ev.data.push('\n');
                    }
                    ev.data.push_str(&value);
                    has_data = true;
                }
                _ => {} // id, retry: unused
            }
        }
    }
}

fn str_at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = v;
    for p in path {
        cur = cur.get(*p)?;
    }
    cur.as_str()
}

/// Text of all `output_text` parts of `message` items in a response object.
fn output_text(response: &Value) -> (String, Option<String>) {
    let mut text = String::new();
    let mut refusal = None;
    if let Some(items) = response.get("output").and_then(Value::as_array) {
        for item in items {
            if item.get("type").and_then(Value::as_str) != Some("message") {
                continue;
            }
            for part in item
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                match part.get("type").and_then(Value::as_str) {
                    Some("output_text") => {
                        text.push_str(part.get("text").and_then(Value::as_str).unwrap_or(""))
                    }
                    Some("refusal") => {
                        refusal = part
                            .get("refusal")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    }
                    _ => {}
                }
            }
        }
    }
    (text, refusal)
}

/// Consume a Responses stream. `on_delta` receives each text delta as it
/// arrives. Returns the final text once `response.completed` is seen.
pub(crate) fn consume<R: BufRead>(
    reader: R,
    on_delta: &mut dyn FnMut(&str),
    cancel: Option<&CancelToken>,
) -> Result<String, Error> {
    let mut sse = Reader::new(reader);
    let mut deltas = String::new();
    loop {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(Error::Cancelled);
        }
        let ev = match sse.next_event() {
            Ok(Some(ev)) => ev,
            Ok(None) => {
                return Err(Error::Incomplete(
                    "the stream ended before response.completed".into(),
                ))
            }
            Err(e) => return Err(Error::Network(format!("reading the response stream: {e}"))),
        };
        let data = ev.data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let v: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => {
                return Err(Error::Protocol(
                    "the response stream contained malformed JSON".into(),
                ))
            }
        };
        let kind = v
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(ev.name)
            .unwrap_or_default();
        match kind.as_str() {
            "response.output_text.delta" => {
                if let Some(d) = v.get("delta").and_then(Value::as_str) {
                    deltas.push_str(d);
                    on_delta(d);
                }
            }
            "response.completed" => {
                let resp = v.get("response").unwrap_or(&Value::Null);
                let (full, refusal) = output_text(resp);
                if full.is_empty() && deltas.is_empty() {
                    if let Some(r) = refusal {
                        return Err(Error::Refusal(crate::util::truncate(&r, 500)));
                    }
                }
                return Ok(if full.is_empty() { deltas } else { full });
            }
            "response.failed" => {
                let err = v
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .filter(|e| e.is_object())
                    .map(|e| ApiError::from_json(None, e))
                    .unwrap_or_else(|| ApiError {
                        code: Some("unknown_error".into()),
                        message: Some("the response failed".into()),
                        ..Default::default()
                    });
                return Err(Error::Api(err));
            }
            "response.incomplete" => {
                let reason = str_at(&v, &["response", "incomplete_details", "reason"])
                    .unwrap_or("unknown reason");
                return Err(Error::Incomplete(crate::util::truncate(reason, 100)));
            }
            "error" => return Err(Error::Api(ApiError::from_json(None, &v))),
            _ => {} // created, in_progress, output_item.*, reasoning, etc.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};

    /// Yields the input in fixed-size pieces to simulate network chunking.
    struct Chunked {
        data: Vec<u8>,
        pos: usize,
        step: usize,
    }
    impl Read for Chunked {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.step.min(buf.len()).min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    fn run(stream: &str, step: usize) -> (Result<String, Error>, Vec<String>) {
        let mut seen = Vec::new();
        let r = consume(
            BufReader::with_capacity(
                4,
                Chunked {
                    data: stream.as_bytes().to_vec(),
                    pos: 0,
                    step,
                },
            ),
            &mut |d| seen.push(d.to_owned()),
            None,
        );
        (r, seen)
    }

    const OK: &str = "event: response.created\n\
data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n\
: keep-alive\n\n\
event: response.output_text.delta\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hél\"}\n\n\
event: response.output_text.delta\r\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"lo 👋\"}\r\n\r\n\
event: response.completed\n\
data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n";

    #[test]
    fn parses_split_chunks_and_multibyte() {
        for step in [1, 2, 3, 7, 64, 4096] {
            let (r, seen) = run(OK, step);
            assert_eq!(r.unwrap(), "Héllo 👋", "step {step}");
            assert_eq!(seen, vec!["Hél", "lo 👋"]);
        }
    }

    #[test]
    fn completed_output_text_wins_when_no_deltas() {
        let s = "data: {\"type\":\"response.completed\",\"response\":{\"output\":[\
{\"type\":\"reasoning\"},\
{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"full\"}]}]}}\n\n";
        assert_eq!(run(s, 5).0.unwrap(), "full");
    }

    #[test]
    fn multi_line_data_is_joined() {
        let s = "data: {\"type\":\"response.output_text.delta\",\n\
data: \"delta\":\"x\"}\n\n\
data: {\"type\":\"response.completed\",\"response\":{}}\n\n";
        assert_eq!(run(s, 3).0.unwrap(), "x");
    }

    #[test]
    fn eof_without_completed_fails() {
        let s = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n\
data: {\"type\":\"response.completed\"";
        let (r, seen) = run(s, 4);
        assert!(matches!(r, Err(Error::Incomplete(_))), "{r:?}");
        assert_eq!(seen, vec!["partial"]);
    }

    #[test]
    fn failed_usage_limit_is_readable() {
        let s = "event: response.failed\n\
data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"limit\"}}}\n\n";
        let err = run(s, 2).0.unwrap_err();
        assert!(err.is_usage_limit(), "{err:?}");
        let msg = err.to_string();
        assert!(msg.contains("usage limit"), "{msg}");
        assert!(msg.contains(crate::MANAGE_USAGE_URL), "{msg}");
    }

    #[test]
    fn failed_usage_unavailable_is_transient() {
        let s = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_unavailable\"}}}\n\n";
        let err = run(s, 9).0.unwrap_err();
        assert!(err.is_transient(), "{err:?}");
        assert!(!err.is_usage_limit());
    }

    #[test]
    fn failed_without_error_object() {
        let s = "data: {\"type\":\"response.failed\",\"response\":{}}\n\n";
        assert!(matches!(run(s, 9).0, Err(Error::Api(_))));
    }

    #[test]
    fn incomplete_and_error_events_fail() {
        let s = "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"content_filter\"}}}\n\n";
        match run(s, 3).0 {
            Err(Error::Incomplete(r)) => assert_eq!(r, "content_filter"),
            other => panic!("{other:?}"),
        }
        let s = "event: error\ndata: {\"type\":\"error\",\"code\":\"subscription_sharing_unsupported_capability\",\"message\":\"no\",\"param\":\"temperature\"}\n\n";
        let err = run(s, 3).0.unwrap_err();
        match &err {
            Error::Api(e) => {
                assert_eq!(e.kind(), crate::ApiErrorKind::UnsupportedCapability);
                assert_eq!(e.param.as_deref(), Some("temperature"));
            }
            other => panic!("{other:?}"),
        }
        assert!(err.to_string().contains("temperature"));
    }

    #[test]
    fn refusal_surfaces() {
        let s = "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"refusal\",\"refusal\":\"can't\"}]}]}}\n\n";
        assert!(matches!(run(s, 4).0, Err(Error::Refusal(r)) if r == "can't"));
    }

    #[test]
    fn malformed_json_is_protocol_error() {
        let s = "data: {not json}\n\n";
        assert!(matches!(run(s, 4).0, Err(Error::Protocol(_))));
    }

    #[test]
    fn cancel_stops_consumption() {
        let c = CancelToken::new();
        c.cancel();
        let r = consume(BufReader::new(OK.as_bytes()), &mut |_| {}, Some(&c));
        assert!(matches!(r, Err(Error::Cancelled)));
    }
}
