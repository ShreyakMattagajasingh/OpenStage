use serde_json::Value;

#[test]
fn agent_capture_writes_latest_skeleton_validation_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture");
    let path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_skeleton_validation.json");
    assert!(
        path.exists(),
        "expected {} to exist after deterministic capture",
        path.display()
    );
    let body = std::fs::read_to_string(&path).expect("read skeleton validation json");
    let parsed: Value = serde_json::from_str(&body).expect("valid validation json");
    let errors = parsed
        .get("errors")
        .and_then(Value::as_array)
        .expect("errors array");
    let warnings = parsed
        .get("warnings")
        .and_then(Value::as_array)
        .expect("warnings array");
    assert!(
        errors.is_empty(),
        "expected no validation errors, got {errors:?}"
    );
    assert!(
        warnings.is_empty(),
        "expected no validation warnings, got {warnings:?}"
    );
}
