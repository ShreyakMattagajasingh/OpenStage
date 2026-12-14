//! Tool results: one neutral shape that maps onto both MCP `tools/call`
//! results and OpenAI Responses `function_call_output` items.

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// One piece of a tool result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content {
    Text {
        text: String,
    },
    /// An image; `data` is standard base64 (no data-URL prefix).
    Image {
        #[serde(rename = "mimeType")]
        mime_type: String,
        data: String,
    },
}

/// The outcome of one tool call.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ToolOutput {
    pub content: Vec<Content>,
    /// Machine-readable result (a JSON object), when the tool has one. It is
    /// also present as pretty JSON in the first text block.
    #[serde(
        default,
        rename = "structuredContent",
        skip_serializing_if = "Option::is_none"
    )]
    pub structured: Option<Value>,
    /// True for tool *execution* errors (bad arguments, failed operation).
    /// The model is expected to read the text and retry or explain.
    #[serde(default, rename = "isError")]
    pub is_error: bool,
}

impl ToolOutput {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![Content::Text { text: text.into() }],
            structured: None,
            is_error: false,
        }
    }

    /// A JSON object result: pretty JSON as text plus `structured`.
    pub fn json(value: Value) -> Self {
        let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
        Self {
            content: vec![Content::Text { text }],
            structured: if value.is_object() { Some(value) } else { None },
            is_error: false,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            content: vec![Content::Text {
                text: message.into(),
            }],
            structured: None,
            is_error: true,
        }
    }

    pub fn image_png(mut self, png: &[u8]) -> Self {
        self.content.push(Content::Image {
            mime_type: "image/png".into(),
            data: base64::engine::general_purpose::STANDARD.encode(png),
        });
        self
    }

    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.content.push(Content::Text { text: text.into() });
        self
    }

    /// All text blocks joined by newlines.
    pub fn text_content(&self) -> String {
        self.content
            .iter()
            .filter_map(|c| match c {
                Content::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn images(&self) -> impl Iterator<Item = (&str, &str)> {
        self.content.iter().filter_map(|c| match c {
            Content::Image { mime_type, data } => Some((mime_type.as_str(), data.as_str())),
            _ => None,
        })
    }

    /// The `result` object of an MCP `tools/call` response (without
    /// `resultType`, which the protocol layer adds for the modern revision).
    pub fn to_mcp_result(&self) -> Value {
        let content: Vec<Value> = self
            .content
            .iter()
            .map(|c| match c {
                Content::Text { text } => json!({"type": "text", "text": text}),
                Content::Image { mime_type, data } => {
                    json!({"type": "image", "data": data, "mimeType": mime_type})
                }
            })
            .collect();
        let mut out = json!({ "content": content, "isError": self.is_error });
        if let Some(s) = &self.structured {
            out["structuredContent"] = s.clone();
        }
        out
    }

    /// The `output` field of an OpenAI Responses `function_call_output` item:
    /// a string when the result is text only, otherwise an array of
    /// `input_text` / `input_image` parts (images as data URLs).
    pub fn to_openai_output(&self) -> Value {
        let has_image = self
            .content
            .iter()
            .any(|c| matches!(c, Content::Image { .. }));
        if !has_image {
            return Value::String(self.text_content());
        }
        let parts: Vec<Value> = self
            .content
            .iter()
            .map(|c| match c {
                Content::Text { text } => json!({"type": "input_text", "text": text}),
                Content::Image { mime_type, data } => json!({
                    "type": "input_image",
                    "image_url": format!("data:{mime_type};base64,{data}"),
                }),
            })
            .collect();
        Value::Array(parts)
    }

    /// A complete `function_call_output` input item for the Responses API.
    pub fn to_openai_function_call_output(&self, call_id: &str) -> Value {
        json!({
            "type": "function_call_output",
            "call_id": call_id,
            "output": self.to_openai_output(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_text_and_image_shapes() {
        let out = ToolOutput::json(json!({"ok": true}))
            .with_text("front view")
            .image_png(&[1, 2, 3]);
        let v = out.to_mcp_result();
        assert_eq!(v["isError"], false);
        assert_eq!(v["structuredContent"]["ok"], true);
        assert_eq!(v["content"][0]["type"], "text");
        assert_eq!(v["content"][2]["type"], "image");
        assert_eq!(v["content"][2]["mimeType"], "image/png");
        assert_eq!(v["content"][2]["data"], "AQID");
    }

    #[test]
    fn error_sets_is_error() {
        let v = ToolOutput::error("nope").to_mcp_result();
        assert_eq!(v["isError"], true);
        assert!(v.get("structuredContent").is_none());
    }

    #[test]
    fn openai_text_only_is_a_string() {
        let item = ToolOutput::text("hello").to_openai_function_call_output("call_1");
        assert_eq!(item["type"], "function_call_output");
        assert_eq!(item["call_id"], "call_1");
        assert_eq!(item["output"], "hello");
    }

    #[test]
    fn openai_images_become_input_image_parts() {
        let out = ToolOutput::text("views").image_png(&[1, 2, 3]);
        let o = out.to_openai_output();
        assert_eq!(o[0], json!({"type": "input_text", "text": "views"}));
        assert_eq!(o[1]["type"], "input_image");
        assert_eq!(o[1]["image_url"], "data:image/png;base64,AQID");
    }

    #[test]
    fn serde_round_trip_keeps_images() {
        let out = ToolOutput::json(json!({"a": 1})).image_png(&[9; 10]);
        let s = serde_json::to_string(&out).unwrap();
        let back: ToolOutput = serde_json::from_str(&s).unwrap();
        assert_eq!(back, out);
        assert_eq!(back.images().count(), 1);
    }
}
