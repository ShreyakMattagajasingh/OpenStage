//! Stage 30 integration test: agent capture writes `latest_project.json`.
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_project_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_project.json");

    assert!(
        path.exists(),
        "expected {} to exist after deterministic capture",
        path.display()
    );

    let body = std::fs::read_to_string(&path).expect("read latest_project.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON in latest_project.json");

    // Must have expected fields.
    assert!(
        parsed.get("projectVersion").is_some(),
        "projectVersion field must be present"
    );
    assert_eq!(
        parsed.get("projectVersion").and_then(Value::as_u64),
        Some(1),
        "projectVersion must equal 1"
    );
    assert!(
        parsed.get("avatar").is_some(),
        "avatar object must be present"
    );
    assert!(
        parsed.get("editorMode").is_some(),
        "editorMode field must be present"
    );
    assert!(
        parsed
            .get("assetReferences")
            .and_then(Value::as_array)
            .is_some(),
        "assetReferences must be an array"
    );
    assert!(
        parsed.get("poseCount").is_some(),
        "poseCount field must be present"
    );
    assert!(
        parsed.get("clipCount").is_some(),
        "clipCount field must be present"
    );
}
