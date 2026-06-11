//! Stage 37 integration test: agent capture writes `latest_mesh_parts.json`
//! with the rubber duck's recognised visual parts (BODY + BEAK at minimum).
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_mesh_parts_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_mesh_parts.json");

    assert!(
        path.exists(),
        "expected {} to exist after deterministic capture",
        path.display()
    );

    let body = std::fs::read_to_string(&path).expect("read latest_mesh_parts.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON in latest_mesh_parts.json");

    assert_eq!(
        parsed.get("asset").and_then(Value::as_str),
        Some("body_duck_001")
    );

    let parts = parsed
        .get("parts")
        .and_then(Value::as_array)
        .expect("parts array");
    assert!(parts.len() >= 2, "duck should yield at least BODY + BEAK");

    let roles: Vec<&str> = parts
        .iter()
        .filter_map(|p| p.get("role").and_then(Value::as_str))
        .collect();
    assert!(roles.contains(&"BODY"), "expected BODY, got {roles:?}");
    assert!(roles.contains(&"BEAK"), "expected BEAK, got {roles:?}");

    // Every part has a positive vertex count.
    for p in parts {
        let n = p.get("vertex_count").and_then(Value::as_u64).unwrap_or(0);
        assert!(n > 0, "each part must have vertices");
    }
}
