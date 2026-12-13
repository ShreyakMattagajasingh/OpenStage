//! End to end: sculpt, save, reopen and export through the real app.
//!
//! Each step is a separate run of `avatar_desktop`, so nothing survives between
//! steps except what was written to disk. User data goes to a temp folder.
//!
//! One `#[test]` only: it sets a process-wide environment variable.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

fn step(name: &str, data: Value) -> Value {
    json!({ "name": name, "payload": { "type": name, "data": data } })
}

fn undo() -> Value {
    json!({ "name": "history.undo", "payload": { "type": "history.undo" } })
}

fn equip_body(asset_id: &str) -> Value {
    step(
        "avatar.equip_asset",
        json!({ "avatarId": "avatar_001", "slot": "body", "assetId": asset_id }),
    )
}

/// Scale the whole model, so it moves whatever its size or position.
fn sculpt() -> Value {
    step(
        "mesh.sculpt_region",
        json!({ "center": [0.0, 0.0, 0.0], "radiusFrac": 1.0, "scale": [1.5, 1.0, 1.0] }),
    )
}

fn save_as(path: &Path) -> Value {
    step("project.save_as", json!({ "path": path }))
}

fn open(path: &Path) -> Value {
    step("project.open", json!({ "path": path }))
}

/// Run `steps` in a fresh app and require every one of them to succeed.
fn run(dir: &Path, label: &str, steps: Vec<Value>) {
    let script = dir.join(format!("{label}.script.json"));
    let report = dir.join(format!("{label}.report.json"));
    let body = json!({ "scriptVersion": 1, "name": label, "commands": steps });
    std::fs::write(&script, body.to_string()).unwrap();
    qa::run_avatar_desktop(&[
        "--script",
        script.to_str().unwrap(),
        "--script-report",
        report.to_str().unwrap(),
    ])
    .unwrap_or_else(|e| panic!("{label}: {e}"));
    let report: Value = read_json(&report);
    let failed = report["failedSteps"]
        .as_u64()
        .or_else(|| report["failed_steps"].as_u64());
    assert_eq!(failed, Some(0), "{label}: {report:#}");
}

fn read_json(path: &Path) -> Value {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

fn positions_of(path: &Path) -> Vec<[f32; 3]> {
    let (document, buffers, _) = gltf::import(path).unwrap();
    document
        .meshes()
        .flat_map(|mesh| mesh.primitives())
        .flat_map(|primitive| {
            primitive
                .reader(|b| Some(&buffers[b.index()]))
                .read_positions()
                .unwrap()
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn sculpt_survives_save_reopen_and_export() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("openstage_persistence_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("AVATAR_STUDIO_USER_DATA", dir.join("user_data"));
    let bodies = qa::workspace_root().join("assets/processed/avatars/bodies");

    // A catalog model: sculpt, save, reopen in a new process, save again.
    let saved = dir.join("duck.openstage.json");
    let resaved = dir.join("duck_again.openstage.json");
    run(
        &dir,
        "duck_save",
        vec![equip_body("body_duck_001"), sculpt(), save_as(&saved)],
    );
    run(&dir, "duck_reopen", vec![open(&saved), save_as(&resaved)]);
    let first = read_json(&saved);
    let second = read_json(&resaved);
    assert_eq!(first["model"]["assetId"], "body_duck_001");
    assert!(
        first["meshEdit"]["positions"].is_array(),
        "sculpt not saved"
    );
    assert_eq!(first["model"], second["model"]);
    assert_eq!(first["meshEdit"], second["meshEdit"]);

    // A model loaded from a file, stored next to the project.
    std::fs::copy(bodies.join("duck.glb"), dir.join("mine.glb")).unwrap();
    let file_project = dir.join("mine.openstage.json");
    let mut template = read_json(&saved);
    template["model"] = json!({ "kind": "file", "path": "mine.glb" });
    template["avatar"]["slots"] = json!([]);
    template["assetReferences"] = json!([]);
    template.as_object_mut().unwrap().remove("meshEdit");
    std::fs::write(&file_project, template.to_string()).unwrap();

    let undone = dir.join("mine_undone.openstage.json");
    let sculpted = dir.join("mine_sculpted.openstage.json");
    let reopened = dir.join("mine_reopened.openstage.json");
    run(
        &dir,
        "file_sculpt",
        vec![
            open(&file_project),
            sculpt(),
            undo(),
            save_as(&undone),
            sculpt(),
            save_as(&sculpted),
        ],
    );
    run(
        &dir,
        "file_reopen",
        vec![open(&sculpted), save_as(&reopened)],
    );
    // Undo used to swap a file model for the placeholder cube.
    let after_undo = read_json(&undone);
    assert_eq!(after_undo["model"]["path"], "mine.glb");
    assert_eq!(after_undo.get("meshEdit"), None);
    let after_reopen = read_json(&reopened);
    assert_eq!(after_reopen["model"]["path"], "mine.glb");
    assert_eq!(
        after_reopen["meshEdit"],
        read_json(&sculpted)["meshEdit"],
        "sculpt changed across reopen"
    );

    // Equipped wearables come back too.
    let dressed = dir.join("dressed.openstage.json");
    let dressed_again = dir.join("dressed_again.openstage.json");
    run(
        &dir,
        "dressed_save",
        vec![
            equip_body("body_phase4_rig_001"),
            step(
                "avatar.equip_asset",
                json!({ "avatarId": "avatar_001", "slot": "top", "assetId": "top_phase7_basic_001" }),
            ),
            save_as(&dressed),
        ],
    );
    run(
        &dir,
        "dressed_reopen",
        vec![open(&dressed), save_as(&dressed_again)],
    );
    let slots = read_json(&dressed)["avatar"]["slots"].clone();
    assert_eq!(slots.as_array().map(Vec::len), Some(2));
    assert_eq!(read_json(&dressed_again)["avatar"]["slots"], slots);

    // Export: agent capture moves two vertices of the rigged body and writes
    // it back out as GLB.
    qa::run_avatar_desktop(&["--agent-capture", "--deterministic"]).unwrap();
    let exported = dir.join("user_data/debug_screenshots/latest_model.glb");
    let before = positions_of(&bodies.join("phase4_rig.glb"));
    let after = positions_of(&exported);
    assert_eq!(before.len(), after.len());
    let moved: Vec<usize> = (0..before.len())
        .filter(|&i| before[i] != after[i])
        .collect();
    assert_eq!(moved, vec![0, 1]);
    assert!((after[0][0] - before[0][0] - 0.01).abs() < 1e-5);
    let (document, _, _) = gltf::import(&exported).unwrap();
    assert!(document.skins().count() > 0, "skeleton lost in export");
    assert!(
        document.animations().count() > 0,
        "animation lost in export"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
