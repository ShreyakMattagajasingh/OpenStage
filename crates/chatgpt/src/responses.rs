//! Request building for `/v1/responses` and parsing of `/v1/models`.

use serde_json::{json, Value};

use crate::util::b64_std;
use crate::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// One prior turn of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: Role,
    pub text: String,
}

impl ChatMessage {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            text: text.into(),
        }
    }
    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            text: text.into(),
        }
    }
}

/// A model the signed-in account may use (`visibility == "list"` entries
/// from `GET /v1/models`, in server order).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// Send this as `model`.
    pub slug: String,
    /// Show this in the UI.
    pub display_name: String,
}

/// Pick a model: `preferred` if the account still lists it, otherwise the
/// first listed one (the docs say to keep the server's ordering).
pub fn default_model<'a>(models: &'a [Model], preferred: Option<&str>) -> Option<&'a Model> {
    preferred
        .and_then(|p| models.iter().find(|m| m.slug == p))
        .or_else(|| models.first())
}

pub(crate) fn parse_models(body: &str) -> Result<Vec<Model>, Error> {
    let v: Value = serde_json::from_str(body)
        .map_err(|_| Error::Protocol("the models list was not valid JSON".into()))?;
    // Documented shape: {"models":[{"slug","display_name","visibility"}]}.
    if let Some(list) = v.get("models").and_then(Value::as_array) {
        return Ok(list
            .iter()
            .filter(|m| m.get("visibility").and_then(Value::as_str) == Some("list"))
            .filter_map(|m| {
                let slug = m.get("slug")?.as_str()?.to_owned();
                let display_name = m
                    .get("display_name")
                    .and_then(Value::as_str)
                    .unwrap_or(&slug)
                    .to_owned();
                Some(Model { slug, display_name })
            })
            .collect());
    }
    // Fallback: classic `{"data":[{"id"}]}` list.
    if let Some(list) = v.get("data").and_then(Value::as_array) {
        return Ok(list
            .iter()
            .filter_map(|m| {
                let id = m.get("id")?.as_str()?.to_owned();
                Some(Model {
                    display_name: id.clone(),
                    slug: id,
                })
            })
            .collect());
    }
    Err(Error::Protocol(
        "the models list had an unexpected shape".into(),
    ))
}

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Build the Responses request body. Only documented-supported fields are
/// sent: `model`, `instructions`, `input`, `store:false`, `stream:true`.
/// Images are attached to the last message, which must be from the user.
pub(crate) fn build_body(
    model: &str,
    instructions: &str,
    history: &[ChatMessage],
    images_png: &[Vec<u8>],
) -> Result<Value, Error> {
    let input = history_input(history, images_png)?;
    body_from_input(model, instructions, input, &[])
}

/// The conversation as Responses `input` messages.
pub(crate) fn history_input(
    history: &[ChatMessage],
    images_png: &[Vec<u8>],
) -> Result<Vec<Value>, Error> {
    let last = history
        .last()
        .ok_or_else(|| Error::InvalidRequest("the conversation is empty".into()))?;
    if last.role != Role::User {
        return Err(Error::InvalidRequest(
            "the last message must be from the user".into(),
        ));
    }
    for (i, img) in images_png.iter().enumerate() {
        if !img.starts_with(PNG_MAGIC) {
            return Err(Error::InvalidRequest(format!(
                "image {} is not a PNG",
                i + 1
            )));
        }
    }
    let n = history.len();
    Ok(history
        .iter()
        .enumerate()
        .map(|(i, m)| match m.role {
            Role::Assistant => json!({
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": m.text }],
            }),
            Role::User => {
                let mut content = vec![json!({ "type": "input_text", "text": m.text })];
                if i + 1 == n {
                    for img in images_png {
                        content.push(json!({
                            "type": "input_image",
                            "image_url": format!("data:image/png;base64,{}", b64_std(img)),
                            "detail": "auto",
                        }));
                    }
                }
                json!({ "type": "message", "role": "user", "content": content })
            }
        })
        .collect())
}

/// A request body from ready-made `input` items. `tools` (function tools as
/// in `ai_tools::openai_tools()`) are sent only when non-empty.
pub(crate) fn body_from_input(
    model: &str,
    instructions: &str,
    input: Vec<Value>,
    tools: &[Value],
) -> Result<Value, Error> {
    if model.trim().is_empty() {
        return Err(Error::InvalidRequest("no model selected".into()));
    }
    let mut body = json!({
        "model": model,
        "input": input,
        "store": false,
        "stream": true,
    });
    if !instructions.trim().is_empty() {
        body["instructions"] = Value::String(instructions.to_owned());
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools.to_vec());
    }
    Ok(body)
}
