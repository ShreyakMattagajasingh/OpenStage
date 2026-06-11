//! Stage 36 integration test: agent capture writes `latest_mesh_edit.json`
//! after applying two deterministic vertex edits.
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_mesh_edit_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_mesh_edit.json");

    assert!(
        path.exists(),
        "expected {} to exist after deterministic capture",
        path.display()
    );

    let body = std::fs::read_to_string(&path).expect("read latest_mesh_edit.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON in latest_mesh_edit.json");

    // The deterministic capture applies exactly two vertex moves.
    let edit_count = parsed
        .get("edit_count")
        .and_then(Value::as_u64)
        .expect("edit_count number");
    assert_eq!(edit_count, 2, "deterministic capture applies two edits");

    // The second edited vertex is left selected.
    let selected = parsed
        .get("selected_vertex")
        .and_then(Value::as_u64)
        .expect("selected_vertex number");
    assert_eq!(selected, 1, "second edited vertex stays selected");

    // The loaded body has a real, non-trivial vertex count.
    let vertex_count = parsed
        .get("vertex_count")
        .and_then(Value::as_u64)
        .expect("vertex_count number");
    assert!(vertex_count >= 2, "editable mesh should have vertices");
}
