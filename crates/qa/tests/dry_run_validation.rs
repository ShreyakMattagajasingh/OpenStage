//! Stage 29 integration test: agent capture writes `latest_dry_run.json`.
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_dry_run_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_dry_run.json");

    assert!(
        path.exists(),
        "expected {} to exist after deterministic capture",
        path.display()
    );

    let body = std::fs::read_to_string(&path).expect("read latest_dry_run.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON in latest_dry_run.json");

    // Must have expected fields.
    assert!(parsed.get("valid").is_some(), "valid field must be present");
    assert!(
        parsed.get("command_name").is_some(),
        "command_name field must be present"
    );
    assert!(
        parsed
            .get("predicted_changes")
            .and_then(Value::as_array)
            .is_some(),
        "predicted_changes must be an array"
    );

    // Probe against expression.apply_preset is always valid in a clean run.
    let valid = parsed
        .get("valid")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    assert!(valid, "deterministic dry-run probe must be valid");
}
