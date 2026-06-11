//! Stage 26 integration test: agent capture writes `latest_expression.json`
//! alongside the other deterministic output files.
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_expression_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let expr_path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_expression.json");

    assert!(
        expr_path.exists(),
        "expected {} to exist after deterministic capture",
        expr_path.display()
    );

    let body = std::fs::read_to_string(&expr_path).expect("read latest_expression.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON in latest_expression.json");

    // Default preset is neutral.
    let preset = parsed
        .get("current_preset")
        .and_then(Value::as_str)
        .expect("current_preset string");
    assert_eq!(
        preset, "neutral",
        "deterministic run should start with neutral expression"
    );

    // Blend weight must be 1.0 by default.
    let weight = parsed
        .get("blend_weight")
        .and_then(Value::as_f64)
        .expect("blend_weight number");
    assert!(
        (weight - 1.0).abs() < 1e-5,
        "default blend_weight must be 1.0, got {weight}"
    );
}
