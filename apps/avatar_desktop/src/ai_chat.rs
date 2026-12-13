//! Stage 31: Inbuilt AI chat panel.
//!
//! Calls the OpenAI API from a background thread and stores responses in an
//! `Arc<Mutex<…>>` that the main app checks each frame. No server, no MCP — the
//! AI runs entirely inside the process.

use std::sync::{Arc, Mutex};

pub const DEFAULT_MODEL: &str = "gpt-4o";
const API_URL: &str = "https://api.openai.com/v1/chat/completions";

/// Read `OPENAI_API_KEY` from the environment (populated from `.env` at
/// startup). Blank is treated as absent, in which case the user enters a key in
/// the AI panel.
pub fn api_key_from_env() -> Option<String> {
    std::env::var("OPENAI_API_KEY")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

// ── Message types ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Assistant,
}

impl MessageRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AiMessage {
    pub role: MessageRole,
    pub content: String,
}

// ── Chat state ─────────────────────────────────────────────────────────────────

/// Shared slot for a background AI response.
pub type PendingSlot = Arc<Mutex<Option<Result<String, String>>>>;

/// Runtime chat state owned by App.
#[derive(Default)]
pub struct AiChat {
    pub messages: Vec<AiMessage>,
    pub input: String,
    pub is_loading: bool,
    pub last_error: Option<String>,
    /// Set while a background request is in flight.
    pub pending: Option<PendingSlot>,
}

impl AiChat {
    /// Call each frame. If a background response arrived, integrates it and
    /// returns `true` so the caller knows to repaint.
    pub fn poll_response(&mut self) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        let mut guard = pending.lock().unwrap();
        let Some(result) = guard.take() else {
            return false;
        };
        drop(guard);
        self.pending = None;
        self.is_loading = false;
        match result {
            Ok(text) => {
                self.messages.push(AiMessage {
                    role: MessageRole::Assistant,
                    content: text,
                });
                self.last_error = None;
            }
            Err(e) => {
                self.last_error = Some(e);
            }
        }
        true
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.input.clear();
        self.is_loading = false;
        self.last_error = None;
        self.pending = None;
    }
}

// ── Request builders ───────────────────────────────────────────────────────────

pub fn build_openai_body(
    messages: &[AiMessage],
    system: &str,
    model: &str,
    max_tokens: u32,
) -> serde_json::Value {
    let mut msgs = vec![serde_json::json!({ "role": "system", "content": system })];
    for m in messages {
        msgs.push(serde_json::json!({
            "role": m.role.as_str(),
            "content": m.content,
        }));
    }
    serde_json::json!({
        "model": model,
        "max_tokens": max_tokens,
        "messages": msgs,
    })
}

// ── Background HTTP call ───────────────────────────────────────────────────────

/// Dispatch an AI request on a background thread.
/// `result` is filled when done; `ctx.request_repaint()` is called so the UI
/// picks up the response on the next frame.
pub fn send_request(
    api_key: String,
    model: String,
    messages: Vec<AiMessage>,
    system: String,
    result: Arc<Mutex<Option<Result<String, String>>>>,
    ctx: egui::Context,
) {
    std::thread::spawn(move || {
        let outcome = call_api(&api_key, &model, &messages, &system);
        *result.lock().unwrap() = Some(outcome);
        ctx.request_repaint();
    });
}

fn call_api(
    api_key: &str,
    model: &str,
    messages: &[AiMessage],
    system: &str,
) -> Result<String, String> {
    let body = build_openai_body(messages, system, model, 1024);
    let body_str = serde_json::to_string(&body).map_err(|e| e.to_string())?;

    let response = ureq::post(API_URL)
        .set("content-type", "application/json")
        .set("authorization", &format!("Bearer {api_key}"))
        .send_string(&body_str)
        .map_err(|e| format!("API error: {e}"))?;

    let text = response
        .into_string()
        .map_err(|e| format!("read error: {e}"))?;

    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("JSON parse: {e}"))?;

    extract_content(&value)
}

fn extract_content(value: &serde_json::Value) -> Result<String, String> {
    value["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| {
            value
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("unexpected response shape: {value}"))
        })
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_request_body_is_valid_json() {
        let msgs = vec![
            AiMessage {
                role: MessageRole::User,
                content: "Suggest a pose.".into(),
            },
            AiMessage {
                role: MessageRole::Assistant,
                content: "Try the wave pose!".into(),
            },
            AiMessage {
                role: MessageRole::User,
                content: "How do I apply it?".into(),
            },
        ];
        let body = build_openai_body(&msgs, "You are an avatar assistant.", "gpt-4o", 256);
        let json_str = serde_json::to_string(&body).expect("serialize");
        let parsed: serde_json::Value = serde_json::from_str(&json_str).expect("valid JSON");
        assert_eq!(parsed["model"].as_str(), Some("gpt-4o"));
        let messages = parsed["messages"].as_array().expect("array");
        assert_eq!(messages[0]["role"].as_str(), Some("system"));
        assert_eq!(messages[1]["role"].as_str(), Some("user"));
        assert_eq!(messages[3]["role"].as_str(), Some("user"));
    }

    #[test]
    fn ai_chat_poll_integrates_ok_response() {
        let mut chat = AiChat::default();
        let pending = Arc::new(Mutex::new(None));
        chat.pending = Some(Arc::clone(&pending));
        chat.is_loading = true;

        // Simulate background thread completing.
        *pending.lock().unwrap() = Some(Ok("Here's my suggestion!".into()));
        assert!(chat.poll_response());
        assert!(!chat.is_loading);
        assert_eq!(chat.messages.len(), 1);
        assert_eq!(chat.messages[0].content, "Here's my suggestion!");
        assert!(chat.last_error.is_none());
    }

    #[test]
    fn ai_chat_poll_integrates_error_response() {
        let mut chat = AiChat::default();
        let pending = Arc::new(Mutex::new(None));
        chat.pending = Some(Arc::clone(&pending));
        chat.is_loading = true;

        *pending.lock().unwrap() = Some(Err("invalid API key".into()));
        assert!(chat.poll_response());
        assert!(!chat.is_loading);
        assert!(chat.messages.is_empty());
        assert_eq!(chat.last_error.as_deref(), Some("invalid API key"));
    }
}
