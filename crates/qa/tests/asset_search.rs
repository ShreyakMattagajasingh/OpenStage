//! Stage 27 integration test: agent capture writes `latest_asset_search.json`.
//!
//! Requires `cargo build --bin avatar_desktop` to have been run first.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_asset_search_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let search_path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_asset_search.json");

    assert!(
        search_path.exists(),
        "expected {} to exist after deterministic capture",
        search_path.display()
    );

    let body = std::fs::read_to_string(&search_path).expect("read latest_asset_search.json");
    let parsed: Value =
        serde_json::from_str(&body).expect("valid JSON in latest_asset_search.json");

    // Must have a query field (empty string in default deterministic run).
    assert!(parsed.get("query").is_some(), "query field must be present");

    // Must have a results array.
    assert!(
        parsed.get("results").and_then(Value::as_array).is_some(),
        "results must be a JSON array"
    );

    // Must have compatible_only field.
    assert!(
        parsed.get("compatible_only").is_some(),
        "compatible_only field must be present"
    );
}
