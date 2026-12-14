//! Agent capture writes `latest_ai_tools.json`: the tools the assistant and
//! MCP clients get, the chat of the model on screen and the user library.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_ai_tools_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_ai_tools.json");
    assert!(
        path.exists(),
        "expected {} to exist after deterministic capture",
        path.display()
    );
    let body = std::fs::read_to_string(&path).expect("read latest_ai_tools.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON");

    let tools: Vec<&str> = parsed["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for needed in [
        "run_commands",
        "render_views",
        "load_model",
        "download_model",
    ] {
        assert!(tools.contains(&needed), "{needed} in {tools:?}");
    }
    assert!(parsed["chat"]["key"].is_string(), "chat key");
    assert!(parsed["chat"]["label"].is_string(), "chat label");
    assert!(parsed["library"].is_array(), "library list");
}
