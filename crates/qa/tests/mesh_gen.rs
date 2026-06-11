//! AI mesh generation smoke test: agent capture writes `latest_mesh_gen.json`
//! proving the primitive → tessellate → assemble path runs in the binary.
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_mesh_gen_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_mesh_gen.json");
    assert!(path.exists(), "expected {} to exist", path.display());

    let body = std::fs::read_to_string(&path).expect("read latest_mesh_gen.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON");

    assert!(
        parsed.get("error").map(Value::is_null).unwrap_or(false),
        "no parse error"
    );
    assert_eq!(
        parsed.get("part_count").and_then(Value::as_u64),
        Some(4),
        "fixed bird has 4 primitives"
    );
    let verts = parsed
        .get("vertex_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tris = parsed
        .get("triangle_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    assert!(verts > 0 && tris > 0, "assembled mesh has geometry");
}
