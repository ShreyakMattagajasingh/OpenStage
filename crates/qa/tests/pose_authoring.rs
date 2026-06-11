//! Stage 24 integration test: agent capture writes `latest_poses.json`
//! alongside the other deterministic output files.
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_poses_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let poses_path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_poses.json");

    assert!(
        poses_path.exists(),
        "expected {} to exist after deterministic capture",
        poses_path.display()
    );

    let body = std::fs::read_to_string(&poses_path).expect("read latest_poses.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON in latest_poses.json");

    // In a clean workspace there are no saved poses.
    let saved = parsed
        .get("saved_poses")
        .and_then(Value::as_array)
        .expect("saved_poses array");
    assert!(
        saved.is_empty(),
        "deterministic run should have no saved poses in clean workspace"
    );

    // active_pose_id must be present (null in a clean run).
    assert!(
        parsed.get("active_pose_id").is_some(),
        "active_pose_id field must be present"
    );
}
