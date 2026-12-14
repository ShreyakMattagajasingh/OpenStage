//! End to end on the catalog helicopter through the real app (`--script`):
//! knock the main rotor out of place with `part.place`, save, reopen, put it
//! back, add a "flying" and a "fly forward" part clip, save, reopen, export a
//! GLB with the clips as animations, and render the model at rest, knocked
//! down and mid-spin.
//!
//! Each step is a separate process; only files on disk carry state. User
//! data goes to a temp folder. One `#[test]`: it sets an environment variable.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

const HELICOPTER: &str = "body_helicopter_001";

fn step(name: &str, data: Value) -> Value {
    json!({ "name": name, "payload": { "type": name, "data": data } })
}

fn equip() -> Value {
    step(
        "avatar.equip_asset",
        json!({ "avatarId": "avatar_001", "slot": "body", "assetId": HELICOPTER }),
    )
}

fn save_as(path: &Path) -> Value {
    step("project.save_as", json!({ "path": path }))
}

fn open(path: &Path) -> Value {
    step("project.open", json!({ "path": path }))
}

/// Rotor knocked onto its edge at the base of the cabin.
fn knock_down() -> Value {
    step(
        "part.place",
        json!({ "part": "blades_0", "center": [0.0, 0.35, -0.69], "rotationDegrees": [90, 0, 0] }),
    )
}

/// What the assistant would propose: stand it up on the mast again.
fn put_back() -> Value {
    step(
        "part.place",
        json!({ "part": "blades_0", "center": [0.0, 3.3, -0.69], "rotationDegrees": [-90, 0, 0] }),
    )
}

fn flying() -> Value {
    step(
        "animation.create_part_clip",
        json!({ "name": "Flying", "durationSeconds": 2.0, "looping": true, "tracks": [
            { "kind": "spin", "part": "blades_0", "axis": [0, 1, 0], "revolutionsPerSecond": 4.0 },
            { "kind": "spin", "part": "tail_rotor_1", "axis": [1, 0, 0], "revolutionsPerSecond": 6.0 }
        ] }),
    )
}

fn fly_forward() -> Value {
    step(
        "animation.create_part_clip",
        json!({ "name": "Fly forward", "durationSeconds": 3.0, "looping": false, "tracks": [
            { "kind": "spin", "part": "blades_0", "axis": [0, 1, 0], "revolutionsPerSecond": 4.0 },
            { "kind": "spin", "part": "tail_rotor_1", "axis": [1, 0, 0], "revolutionsPerSecond": 6.0 },
            { "kind": "translate", "part": null, "keys": [
                { "time": 0.0, "offset": [0, 0, 0] }, { "time": 3.0, "offset": [0, 0.8, 5.0] } ] }
        ] }),
    )
}

/// Run `steps` in a fresh app (plus extra CLI flags); every step must pass.
fn run(dir: &Path, label: &str, steps: Vec<Value>, extra: &[&str]) {
    let script = dir.join(format!("{label}.script.json"));
    let report = dir.join(format!("{label}.report.json"));
    let body = json!({ "scriptVersion": 1, "name": label, "commands": steps });
    std::fs::write(&script, body.to_string()).unwrap();
    let mut args = vec![
        "--script",
        script.to_str().unwrap(),
        "--script-report",
        report.to_str().unwrap(),
    ];
    args.extend_from_slice(extra);
    qa::run_avatar_desktop(&args).unwrap_or_else(|e| panic!("{label}: {e}"));
    let report = read_json(&report);
    assert_eq!(
        report["failedSteps"].as_u64(),
        Some(0),
        "{label}: {report:#}"
    );
}

fn read_json(path: &Path) -> Value {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

fn vec3s(value: &Value) -> Vec<[f32; 3]> {
    serde_json::from_value(value.clone()).unwrap()
}

fn max_distance(a: &[[f32; 3]], b: &[[f32; 3]]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(p, q)| glam::Vec3::from(*p).distance(glam::Vec3::from(*q)))
        .fold(0.0, f32::max)
}

fn pixels_differ(a: &Path, b: &Path) -> usize {
    let a = image::open(a).unwrap().to_rgba8();
    let b = image::open(b).unwrap().to_rgba8();
    assert_eq!(a.dimensions(), b.dimensions());
    a.pixels()
        .zip(b.pixels())
        .filter(|(p, q)| p.0.iter().zip(q.0.iter()).any(|(x, y)| x.abs_diff(*y) > 24))
        .count()
}

#[test]
fn helicopter_fix_and_animate_survive_save_reopen_and_export() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("openstage_helicopter_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("AVATAR_STUDIO_USER_DATA", dir.join("user_data"));

    // The helicopter as the file has it (the loader's model space).
    let source = qa::workspace_root().join("assets/processed/avatars/bodies/helicopter.glb");
    let parsed = renderer::parse_glb(&source).unwrap();
    let rest: Vec<[f32; 3]> = parsed.vertices.iter().map(|v| v.pos).collect();
    let rest_normals: Vec<[f32; 3]> = parsed.vertices.iter().map(|v| v.normal).collect();
    let blades = parsed
        .parts
        .iter()
        .find(|p| p.name == "blades_0")
        .expect("blades_0 part")
        .vertex_range
        .clone();
    let body = parsed.parts[0].vertex_range.clone();

    // 1. Knock the rotor down; save; render; export.
    let knocked = dir.join("knocked.openstage.json");
    let knocked_glb = dir.join("knocked.glb");
    let views_rest = dir.join("views_rest");
    let views_knocked = dir.join("views_knocked");
    run(
        &dir,
        "rest_views",
        vec![equip()],
        &["--capture-views", views_rest.to_str().unwrap()],
    );
    run(
        &dir,
        "knock",
        vec![equip(), knock_down(), save_as(&knocked)],
        &[
            "--capture-views",
            views_knocked.to_str().unwrap(),
            "--export-glb",
            knocked_glb.to_str().unwrap(),
        ],
    );
    let saved = read_json(&knocked);
    assert_eq!(saved["model"]["assetId"], HELICOPTER);
    let positions = vec3s(&saved["meshEdit"]["positions"]);
    let normals = vec3s(&saved["meshEdit"]["normals"]);
    assert!(max_distance(&positions[blades.clone()], &rest[blades.clone()]) > 1.0);
    assert_eq!(
        max_distance(&positions[body.clone()], &rest[body.clone()]),
        0.0
    );
    assert!(max_distance(&normals[blades.clone()], &rest_normals[blades.clone()]) > 0.9);
    assert!(saved["meshEdit"]["partPlacements"]["blades_0"].is_object());
    // The exported file carries the knocked-down rotor, normals included.
    let exported = renderer::parse_glb(&knocked_glb).unwrap();
    let exported_pos: Vec<[f32; 3]> = exported.vertices.iter().map(|v| v.pos).collect();
    let exported_nrm: Vec<[f32; 3]> = exported.vertices.iter().map(|v| v.normal).collect();
    assert!(max_distance(&exported_pos, &positions) < 1e-3);
    assert!(max_distance(&exported_nrm, &normals) < 1e-3);
    // The pictures show it: the knocked-down render differs from the rest one.
    assert!(
        pixels_differ(
            &views_rest.join("view_4.png"),
            &views_knocked.join("view_4.png")
        ) > 500,
        "knocking the rotor down should be visible"
    );

    // 2. Reopen in a new process: nothing lost.
    let knocked_again = dir.join("knocked_again.openstage.json");
    run(
        &dir,
        "knock_reopen",
        vec![open(&knocked), save_as(&knocked_again)],
        &[],
    );
    let again = read_json(&knocked_again);
    assert_eq!(again["meshEdit"], saved["meshEdit"]);

    // 3. Put it back, animate it, save, export, render mid-spin.
    let animated = dir.join("animated.openstage.json");
    let animated_glb = dir.join("animated.glb");
    let views_animated = dir.join("views_animated");
    run(
        &dir,
        "fix_and_animate",
        vec![
            open(&knocked),
            put_back(),
            flying(),
            fly_forward(),
            save_as(&animated),
        ],
        &[
            "--export-glb",
            animated_glb.to_str().unwrap(),
            "--capture-views",
            views_animated.to_str().unwrap(),
        ],
    );
    let fixed = read_json(&animated);
    let fixed_positions = vec3s(&fixed["meshEdit"]["positions"]);
    assert!(
        max_distance(&fixed_positions, &rest) < 0.02,
        "the rotor is back where the file has it"
    );
    let clips = fixed["partClips"].as_array().expect("part clips saved");
    let ids: Vec<&str> = clips.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["part_clip_flying", "part_clip_fly_forward"]);
    assert_eq!(clips[0]["tracks"][0]["revolutionsPerSecond"], 4.0);

    // 4. Reopen again: clips and geometry come back unchanged.
    let animated_again = dir.join("animated_again.openstage.json");
    run(
        &dir,
        "animated_reopen",
        vec![open(&animated), save_as(&animated_again)],
        &[],
    );
    let again = read_json(&animated_again);
    assert_eq!(again["partClips"], fixed["partClips"]);
    assert_eq!(again["meshEdit"], fixed["meshEdit"]);

    // The GLB has both clips as node animations on the rotor nodes.
    let (document, _, _) = gltf::import(&animated_glb).unwrap();
    let names: Vec<String> = document
        .animations()
        .filter_map(|a| a.name().map(str::to_string))
        .collect();
    assert_eq!(names, ["Flying", "Fly forward"]);
    let node_of = |name: &str| {
        parsed
            .parts
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.node)
            .unwrap()
    };
    let targets = |index: usize| -> Vec<usize> {
        let anim = document.animations().nth(index).unwrap();
        anim.channels().map(|c| c.target().node().index()).collect()
    };
    assert!(targets(0).contains(&node_of("blades_0")));
    assert!(targets(0).contains(&node_of("tail_rotor_1")));
    assert!(
        targets(1).len() > targets(0).len(),
        "fly forward also moves the body"
    );
    let reparsed = renderer::parse_glb(&animated_glb).unwrap();
    let reparsed_pos: Vec<[f32; 3]> = reparsed.vertices.iter().map(|v| v.pos).collect();
    assert!(max_distance(&reparsed_pos, &fixed_positions) < 1e-3);

    // Mid-spin frames differ from the first frame; the rest views match the
    // original model again.
    let frame = |t: &str| views_animated.join(format!("part_clip_fly_forward_t{t}.png"));
    assert!(
        pixels_differ(&frame("0.00"), &frame("0.06")) > 200,
        "rotors turn"
    );
    assert!(
        pixels_differ(&frame("0.00"), &frame("3.00")) > 2000,
        "model moves"
    );
    assert!(
        pixels_differ(
            &views_rest.join("view_4.png"),
            &views_animated.join("view_4.png")
        ) < 200,
        "fixed model looks like the original"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
