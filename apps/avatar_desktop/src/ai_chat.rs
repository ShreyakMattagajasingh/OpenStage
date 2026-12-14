//! Stage 31: Inbuilt AI chat panel.
//!
//! Requests go to the user's ChatGPT plan through the `chatgpt` crate (Sign in
//! with ChatGPT — no API keys). Calls run on a background thread and land in
//! an `Arc<Mutex<…>>` slot that the app polls each frame.

use std::sync::{Arc, Mutex};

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

// ── Background request ─────────────────────────────────────────────────────────

/// Chat history in the shape the Responses API takes.
pub fn to_chatgpt_history(messages: &[AiMessage]) -> Vec<chatgpt::ChatMessage> {
    messages
        .iter()
        .map(|m| match m.role {
            MessageRole::User => chatgpt::ChatMessage::user(m.content.clone()),
            MessageRole::Assistant => chatgpt::ChatMessage::assistant(m.content.clone()),
        })
        .collect()
}

/// Run one turn on a background thread. `images_png` are attached to the
/// last user message. The outcome lands in `result`; `ctx.request_repaint()`
/// wakes the UI.
pub fn send_request(
    client: Arc<chatgpt::ChatGpt>,
    model: String,
    instructions: String,
    messages: Vec<AiMessage>,
    images_png: Vec<Vec<u8>>,
    result: PendingSlot,
    ctx: egui::Context,
) {
    std::thread::spawn(move || {
        let history = to_chatgpt_history(&messages);
        let outcome = client
            .respond(&model, &instructions, &history, &images_png)
            .map_err(|e| describe_error(&e));
        *result.lock().unwrap_or_else(|p| p.into_inner()) = Some(outcome);
        ctx.request_repaint();
    });
}

/// User-facing text for a ChatGPT error.
pub fn describe_error(error: &chatgpt::Error) -> String {
    if error.is_usage_limit() {
        format!("{error} You've reached your ChatGPT plan's usage limit; see Manage usage.")
    } else if error.needs_sign_in() {
        format!("{error} Use \"Continue with ChatGPT\" to sign in again.")
    } else {
        error.to_string()
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_maps_roles_in_order() {
        let msgs = vec![
            AiMessage {
                role: MessageRole::User,
                content: "Fix the helicopter.".into(),
            },
            AiMessage {
                role: MessageRole::Assistant,
                content: "Done.".into(),
            },
        ];
        let history = to_chatgpt_history(&msgs);
        assert_eq!(
            history[0],
            chatgpt::ChatMessage::user("Fix the helicopter.")
        );
        assert_eq!(history[1], chatgpt::ChatMessage::assistant("Done."));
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
