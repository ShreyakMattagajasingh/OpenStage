//! Stage 25 integration test: agent capture writes `latest_animations.json`
//! alongside the other deterministic output files.
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_animations_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let anim_path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_animations.json");

    assert!(
        anim_path.exists(),
        "expected {} to exist after deterministic capture",
        anim_path.display()
    );

    let body = std::fs::read_to_string(&anim_path).expect("read latest_animations.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON in latest_animations.json");

    // In a clean workspace there are no authored clips.
    let saved = parsed
        .get("saved_clips")
        .and_then(Value::as_array)
        .expect("saved_clips array");
    assert!(
        saved.is_empty(),
        "deterministic run should have no saved clips in clean workspace"
    );

    // active_clip_id must be present (null in a clean run).
    assert!(
        parsed.get("active_clip_id").is_some(),
        "active_clip_id field must be present"
    );
}
