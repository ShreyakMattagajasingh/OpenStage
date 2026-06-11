use commands::{CommandName, CommandPayload, CommandScript, PredictedChange, ScriptStep};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiResponseKind {
    Chat,
    CommandProposal,
    ParseError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCommandProposal {
    pub id: String,
    pub prompt: String,
    pub summary: String,
    pub commands: Vec<ScriptStep>,
    #[serde(default)]
    pub predicted_changes: Vec<PredictedChange>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    #[serde(default = "default_requires_user_approval")]
    pub requires_user_approval: bool,
}

fn default_requires_user_approval() -> bool {
    true
}

impl AiCommandProposal {
    pub fn to_script(&self, name: impl Into<String>) -> CommandScript {
        CommandScript {
            script_version: 1,
            name: name.into(),
            description: self.summary.clone(),
            stop_on_error: true,
            commands: self.commands.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedAiResponse {
    pub kind: AiResponseKind,
    pub chat_text: String,
    pub raw_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<AiCommandProposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCommandProposal {
    #[serde(rename = "type")]
    proposal_type: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    commands: Vec<RawProposalCommand>,
    #[serde(default)]
    warnings: Vec<String>,
    #[serde(default)]
    errors: Vec<String>,
    #[serde(default)]
    confidence: Option<f32>,
    #[serde(default = "default_requires_user_approval")]
    requires_user_approval: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawProposalCommand {
    name: CommandName,
    #[serde(default)]
    payload: Value,
    #[serde(default)]
    comment: Option<String>,
}

pub fn parse_ai_response(prompt: &str, raw_text: &str) -> ParsedAiResponse {
    let trimmed = raw_text.trim();
    let mut last_error: Option<String> = None;

    for candidate in proposal_candidates(trimmed) {
        match parse_proposal_candidate(prompt, candidate.as_str()) {
            Ok(proposal) => {
                return ParsedAiResponse {
                    kind: AiResponseKind::CommandProposal,
                    chat_text: chat_text_without_candidate(raw_text, candidate.as_str()),
                    raw_text: raw_text.to_string(),
                    proposal: Some(proposal),
                    parse_error: None,
                };
            }
            Err(err) => last_error = Some(err),
        }
    }

    if last_error.is_some() {
        return ParsedAiResponse {
            kind: AiResponseKind::ParseError,
            chat_text: String::new(),
            raw_text: raw_text.to_string(),
            proposal: None,
            parse_error: last_error,
        };
    }

    ParsedAiResponse {
        kind: AiResponseKind::Chat,
        chat_text: trimmed.to_string(),
        raw_text: raw_text.to_string(),
        proposal: None,
        parse_error: None,
    }
}

fn parse_proposal_candidate(prompt: &str, candidate: &str) -> Result<AiCommandProposal, String> {
    let raw: RawCommandProposal =
        serde_json::from_str(candidate).map_err(|e| format!("proposal JSON parse error: {e}"))?;
    if raw.proposal_type != "command_proposal" {
        return Err(format!(
            "unsupported proposal type {:?}; expected command_proposal",
            raw.proposal_type
        ));
    }

    let mut commands = Vec::with_capacity(raw.commands.len());
    for raw_cmd in raw.commands {
        let payload_value = if raw_cmd.payload.is_null() {
            serde_json::json!({ "type": raw_cmd.name.as_str() })
        } else {
            serde_json::json!({
                "type": raw_cmd.name.as_str(),
                "data": raw_cmd.payload,
            })
        };
        let payload: CommandPayload = serde_json::from_value(payload_value)
            .map_err(|e| format!("invalid payload for {}: {e}", raw_cmd.name.as_str()))?;
        if payload.name() != raw_cmd.name {
            return Err(format!(
                "command name {} does not match payload {}",
                raw_cmd.name.as_str(),
                payload.name().as_str()
            ));
        }
        commands.push(ScriptStep {
            name: raw_cmd.name,
            payload,
            comment: raw_cmd.comment,
        });
    }

    Ok(AiCommandProposal {
        id: String::new(),
        prompt: prompt.trim().to_string(),
        summary: if raw.summary.trim().is_empty() {
            "AI command proposal".to_string()
        } else {
            raw.summary
        },
        commands,
        predicted_changes: Vec::new(),
        warnings: raw.warnings,
        errors: raw.errors,
        confidence: raw.confidence,
        requires_user_approval: raw.requires_user_approval,
    })
}

fn proposal_candidates(text: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    if looks_like_json_object(text) {
        candidates.push(text.to_string());
    }
    candidates.extend(fenced_json_blocks(text));
    if let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) {
        if start < end {
            let span = text[start..=end].trim();
            if looks_like_json_object(span) && !candidates.iter().any(|c| c == span) {
                candidates.push(span.to_string());
            }
        }
    }
    candidates
}

fn looks_like_json_object(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with('{') && trimmed.ends_with('}')
}

fn fenced_json_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut cursor = text;
    while let Some(start) = cursor.find("```") {
        let rest = &cursor[start + 3..];
        let Some(end) = rest.find("```") else {
            break;
        };
        let block = rest[..end].trim();
        let block = block
            .strip_prefix("json")
            .or_else(|| block.strip_prefix("JSON"))
            .map(str::trim)
            .unwrap_or(block);
        if looks_like_json_object(block) {
            blocks.push(block.to_string());
        }
        cursor = &rest[end + 3..];
    }
    blocks
}

fn chat_text_without_candidate(raw_text: &str, candidate: &str) -> String {
    let trimmed = raw_text.trim();
    let without_fenced = trimmed
        .replace(&format!("```json\n{candidate}\n```"), "")
        .replace(&format!("```\n{candidate}\n```"), "")
        .replace(candidate, "");
    let cleaned = without_fenced.trim();
    if cleaned.is_empty() {
        String::new()
    } else {
        cleaned.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_chat_response_stays_chat() {
        let parsed = parse_ai_response("Make it happier", "Try the happy expression.");
        assert_eq!(parsed.kind, AiResponseKind::Chat);
        assert_eq!(parsed.chat_text, "Try the happy expression.");
        assert!(parsed.proposal.is_none());
        assert!(parsed.parse_error.is_none());
    }

    #[test]
    fn fenced_command_proposal_parses() {
        let body = r#"Here is a safe proposal:

```json
{
  "type": "command_proposal",
  "summary": "Set a happy face.",
  "commands": [
    {
      "name": "expression.apply_preset",
      "payload": { "preset": "happy" }
    }
  ],
  "confidence": 0.9
}
```"#;
        let parsed = parse_ai_response("Make them smile", body);
        assert_eq!(parsed.kind, AiResponseKind::CommandProposal);
        let proposal = parsed.proposal.expect("proposal");
        assert_eq!(proposal.summary, "Set a happy face.");
        assert_eq!(proposal.commands.len(), 1);
        assert_eq!(
            proposal.commands[0].name,
            CommandName::ExpressionApplyPreset
        );
        assert_eq!(proposal.confidence, Some(0.9));
    }

    #[test]
    fn invalid_proposal_becomes_parse_error() {
        let body = r#"{
  "type": "command_proposal",
  "summary": "Bad payload.",
  "commands": [
    {
      "name": "expression.apply_preset",
      "payload": { "weight": 2.0 }
    }
  ]
}"#;
        let parsed = parse_ai_response("Do something", body);
        assert_eq!(parsed.kind, AiResponseKind::ParseError);
        assert!(parsed.proposal.is_none());
        assert!(parsed
            .parse_error
            .as_deref()
            .unwrap_or_default()
            .contains("invalid payload"));
    }
}
