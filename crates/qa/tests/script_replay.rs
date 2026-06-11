//! Stage 28 integration test: agent capture writes `latest_script_run.json`.
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_script_run_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let script_path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_script_run.json");

    assert!(
        script_path.exists(),
        "expected {} to exist after deterministic capture",
        script_path.display()
    );

    let body = std::fs::read_to_string(&script_path).expect("read latest_script_run.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON in latest_script_run.json");

    // Must have expected top-level fields.
    assert!(
        parsed.get("script_name").is_some() || parsed.get("scriptName").is_some(),
        "script_name or scriptName field must be present"
    );
    assert!(parsed.get("steps").is_some(), "steps field must be present");
    assert!(
        parsed.get("total_steps").is_some() || parsed.get("totalSteps").is_some(),
        "totalSteps field must be present"
    );
}
