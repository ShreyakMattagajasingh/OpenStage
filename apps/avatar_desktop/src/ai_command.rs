//! One command as the AI tools receive it: `{"name": "part.place",
//! "payload": {...camelCase fields...}}` → a typed script step.

use commands::{CommandName, CommandPayload, ScriptStep};
use serde_json::{json, Value};

/// Parse one `run_commands` entry. The payload keys are the camelCase
/// fields `list_commands` documents; a missing payload is `{}`.
pub fn parse_step(value: &Value) -> Result<ScriptStep, String> {
    let object = value.as_object().ok_or_else(|| {
        "a command must be an object {\"name\": ..., \"payload\": {...}}".to_string()
    })?;
    let name_text = object
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "a command needs a string \"name\"".to_string())?;
    let name: CommandName = serde_json::from_value(Value::String(name_text.to_string()))
        .map_err(|_| format!("unknown command {name_text:?}; see list_commands"))?;
    // Commands without fields are `{"type": name}`, the others carry
    // `data`; accept an empty or missing payload for both.
    let data = object.get("payload").filter(|v| !v.is_null());
    let candidates: Vec<Value> = match data {
        None => vec![
            json!({ "type": name.as_str() }),
            json!({ "type": name.as_str(), "data": {} }),
        ],
        Some(d) if d.as_object().is_some_and(|o| o.is_empty()) => vec![
            json!({ "type": name.as_str() }),
            json!({ "type": name.as_str(), "data": d }),
        ],
        Some(d) => vec![json!({ "type": name.as_str(), "data": d })],
    };
    let mut parsed = Err(String::new());
    for candidate in candidates {
        parsed = serde_json::from_value::<CommandPayload>(candidate).map_err(|e| e.to_string());
        if parsed.is_ok() {
            break;
        }
    }
    let payload = parsed.map_err(|e| format!("invalid payload for {}: {e}", name.as_str()))?;
    if payload.name() != name {
        return Err(format!(
            "command name {} does not match payload {}",
            name.as_str(),
            payload.name().as_str()
        ));
    }
    Ok(ScriptStep {
        name,
        payload,
        comment: object
            .get("comment")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_payload_with_fields() {
        let step = parse_step(&json!({
            "name": "expression.apply_preset", "payload": {"preset": "happy"}
        }))
        .unwrap();
        assert_eq!(step.name, CommandName::ExpressionApplyPreset);
    }

    #[test]
    fn a_command_without_fields_needs_no_payload() {
        let step = parse_step(&json!({ "name": "pose.reset" })).unwrap();
        assert_eq!(step.name, CommandName::PoseReset);
        let step = parse_step(&json!({ "name": "pose.reset", "payload": {} })).unwrap();
        assert_eq!(step.name, CommandName::PoseReset);
    }

    #[test]
    fn rejects_unknown_names_bad_payloads_and_non_objects() {
        assert!(parse_step(&json!({"name": "nope.nothing"}))
            .unwrap_err()
            .contains("unknown command"));
        assert!(parse_step(&json!({
            "name": "expression.apply_preset", "payload": {"weight": 2.0}
        }))
        .unwrap_err()
        .contains("invalid payload"));
        assert!(parse_step(&json!("part.reset")).is_err());
        assert!(parse_step(&json!({"payload": {}})).is_err());
    }
}
