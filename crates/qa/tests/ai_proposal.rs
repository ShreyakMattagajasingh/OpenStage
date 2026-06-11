//! Stage 32 integration test: agent capture writes `latest_ai_proposal.json`.

use serde_json::Value;

#[test]
fn agent_capture_writes_latest_ai_proposal_json() {
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"])
        .expect("avatar_desktop --agent-capture --deterministic");

    let proposal_path = qa::workspace_root()
        .join("user_data")
        .join("debug_screenshots")
        .join("latest_ai_proposal.json");

    assert!(
        proposal_path.exists(),
        "expected {} to exist after deterministic capture",
        proposal_path.display()
    );

    let body = std::fs::read_to_string(&proposal_path).expect("read latest_ai_proposal.json");
    let parsed: Value = serde_json::from_str(&body).expect("valid JSON in latest_ai_proposal.json");

    assert!(parsed.get("kind").is_some(), "kind field must be present");
    assert!(
        parsed.get("proposal").is_some(),
        "proposal field must be present even when null"
    );
    assert!(
        parsed.get("dryRun").is_some() || parsed.get("dry_run").is_some(),
        "dryRun or dry_run field must be present"
    );
}
