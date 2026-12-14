//! End to end on the catalog duck (one mesh) through the real app
//! (`--script`): split it into body / head / upper beak / lower beak with
//! `part.segment`, add a "Quack" part clip, save, reopen, export a skinned
//! GLB, and load that GLB back into the app and into the gltf crate.
//!
//! Checks: (a) renders at rest and mid-quack differ only around the head and
//! beak, (b) the mesh does not tear (welded vertices stay together, no
//! triangle edge stretches beyond a bound), (c) the exported GLB reloads in
//! the app (and plays) and in the gltf crate with the animation.
//!
//! Each step is a separate process; only files on disk carry state. User
//! data goes to a temp folder. One `#[test]`: it sets an environment variable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use animation::{sample_part_clip, PartClip, PartPivot};
use glam::{Mat4, Vec3};
use serde_json::{json, Value};

const DUCK: &str = "body_duck_001";
const SOURCE_PART: &str = "LOD3spShape";

fn step(name: &str, data: Value) -> Value {
    json!({ "name": name, "payload": { "type": name, "data": data } })
}

fn equip() -> Value {
    step(
        "avatar.equip_asset",
        json!({ "avatarId": "avatar_001", "slot": "body", "assetId": DUCK }),
    )
}

fn save_as(path: &Path) -> Value {
    step("project.save_as", json!({ "path": path }))
}

fn open(path: &Path) -> Value {
    step("project.open", json!({ "path": path }))
}

/// Head at the neck, the beak split at the mouth line, hinged at the back.
fn segment() -> Value {
    step(
        "part.segment",
        json!({ "part": SOURCE_PART, "blendWidth": 0.02, "into": [
            { "name": "body", "parent": null, "pivot": [0.1, 0.5, -0.05], "select": {} },
            { "name": "head", "parent": "body", "pivot": [0.28, 1.02, -0.05], "blendWidth": 0.1,
              "select": { "include": [ { "halfSpace": { "point": [0, 1.02, 0], "normal": [0, 1, 0] } } ] } },
            { "name": "upper_beak", "parent": "head", "pivot": [0.62, 1.2, -0.155],
              "select": { "include": [ { "region": "BEAK" } ],
                          "require": [ { "halfSpace": { "point": [0, 1.18, 0], "normal": [0, 1, 0] } } ] } },
            { "name": "lower_beak", "parent": "head", "pivot": [0.62, 1.17, -0.155],
              "select": { "include": [ { "region": "BEAK" } ],
                          "exclude": [ { "halfSpace": { "point": [0, 1.18, 0], "normal": [0, 1, 0] } } ] } }
        ] }),
    )
}

fn quack() -> Value {
    let open_close = |part: &str, degrees: f32| {
        json!({ "kind": "rotate", "part": part, "keys": [
            { "time": 0.0, "eulerDegrees": [0, 0, 0] }, { "time": 0.25, "eulerDegrees": [0, 0, degrees] },
            { "time": 0.5, "eulerDegrees": [0, 0, 0] }, { "time": 0.75, "eulerDegrees": [0, 0, degrees] },
            { "time": 1.0, "eulerDegrees": [0, 0, 0] } ] })
    };
    step(
        "animation.create_part_clip",
        json!({ "name": "Quack", "durationSeconds": 1.0, "looping": true,
                "tracks": [ open_close("lower_beak", -28.0), open_close("head", 5.0) ] }),
    )
}

/// Run `steps` in a fresh app (plus extra CLI flags); every step must pass.
fn run(dir: &Path, label: &str, steps: Vec<Value>, extra: &[&str]) {
    let script = dir.join(format!("{label}.script.json"));
    let report = dir.join(format!("{label}.report.json"));
    let body = json!({ "scriptVersion": 1, "name": label, "commands": steps });
    std::fs::write(&script, body.to_string()).unwrap();
    let mut args = extra.to_vec();
    args.extend_from_slice(&[
        "--script",
        script.to_str().unwrap(),
        "--script-report",
        report.to_str().unwrap(),
    ]);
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

/// Pixels that differ noticeably, and their bounding box `(x0, y0, x1, y1)`.
fn diff(a: &Path, b: &Path) -> (usize, Option<(u32, u32, u32, u32)>) {
    let a = image::open(a).unwrap().to_rgba8();
    let b = image::open(b).unwrap().to_rgba8();
    assert_eq!(a.dimensions(), b.dimensions());
    let mut count = 0;
    let mut bbox: Option<(u32, u32, u32, u32)> = None;
    for (x, y, p) in a.enumerate_pixels() {
        let q = b.get_pixel(x, y);
        if p.0.iter().zip(q.0.iter()).any(|(m, n)| m.abs_diff(*n) > 24) {
            count += 1;
            bbox = Some(match bbox {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }
    }
    (count, bbox)
}

/// The rig saved in a project: `(name, parent, pivot)` per part in palette
/// order and the skin of every vertex.
struct SavedRig {
    parts: Vec<(String, Option<String>, Vec3)>,
    skin: Vec<([u16; 4], [f32; 4])>,
}

fn saved_rig(project: &Value, vertex_count: usize) -> SavedRig {
    let rig = &project["partRig"];
    assert_eq!(rig["vertexCount"].as_u64(), Some(vertex_count as u64));
    let mut parts = vec![(SOURCE_PART.to_string(), None, Vec3::ZERO)];
    for s in rig["segments"].as_array().expect("segments") {
        let pivot: [f32; 3] = serde_json::from_value(s["pivot"].clone()).unwrap();
        parts.push((
            s["name"].as_str().unwrap().to_string(),
            s["parent"].as_str().map(str::to_string),
            Vec3::from(pivot),
        ));
    }
    let mut skin = vec![([1u16, 0, 0, 0], [1.0f32, 0.0, 0.0, 0.0]); vertex_count];
    for entry in rig["skin"].as_array().expect("skin") {
        let v = entry["v"].as_u64().unwrap() as usize;
        skin[v] = (
            serde_json::from_value(entry["j"].clone()).unwrap(),
            serde_json::from_value(entry["w"].clone()).unwrap(),
        );
    }
    SavedRig { parts, skin }
}

fn pose(rig: &SavedRig, clip: &PartClip, t: f32, rest: &[Vec3]) -> Vec<Vec3> {
    let pivots: Vec<PartPivot<'_>> = rig
        .parts
        .iter()
        .map(|(name, parent, pivot)| PartPivot {
            name,
            center: *pivot,
            parent: parent
                .as_ref()
                .and_then(|p| rig.parts.iter().position(|q| q.0 == *p)),
        })
        .collect();
    let matrices: Vec<Mat4> = sample_part_clip(clip, t, &pivots, Vec3::ZERO);
    rest.iter()
        .zip(&rig.skin)
        .map(|(p, (j, w))| {
            (0..4)
                .filter(|&k| w[k] > 0.0)
                .map(|k| matrices[j[k] as usize - 1].transform_point3(*p) * w[k])
                .sum()
        })
        .collect()
}

#[test]
fn duck_splits_into_parts_quacks_and_round_trips_through_glb() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("openstage_duck_segment_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("AVATAR_STUDIO_USER_DATA", dir.join("user_data"));

    let source = qa::workspace_root().join("assets/processed/avatars/bodies/duck.glb");
    let parsed = renderer::parse_glb(&source).unwrap();
    let rest: Vec<Vec3> = parsed.vertices.iter().map(|v| Vec3::from(v.pos)).collect();

    // 1. The duck at rest; then split, quack, save, export, render.
    let views_rest = dir.join("views_rest");
    run(
        &dir,
        "rest",
        vec![equip()],
        &["--capture-views", views_rest.to_str().unwrap()],
    );
    let project = dir.join("quack.openstage.json");
    let glb = dir.join("duck_quack.glb");
    let views_quack = dir.join("views_quack");
    run(
        &dir,
        "segment_and_quack",
        vec![equip(), segment(), quack(), save_as(&project)],
        &[
            "--capture-views",
            views_quack.to_str().unwrap(),
            "--export-glb",
            glb.to_str().unwrap(),
        ],
    );
    let saved = read_json(&project);
    let names: Vec<&str> = saved["partRig"]["segments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["body", "head", "upper_beak", "lower_beak"]);
    assert_eq!(saved["partClips"][0]["id"], "part_clip_quack");
    assert!(
        saved.get("meshEdit").is_none(),
        "segmenting does not move vertices"
    );

    // (a) Renders: splitting alone changes nothing at rest; mid-quack only
    // the head / beak area (upper right of the three-quarter view) changes.
    let (rest_change, _) = diff(
        &views_rest.join("view_4.png"),
        &views_quack.join("view_4.png"),
    );
    assert!(
        rest_change < 100,
        "split duck looks like the duck at rest ({rest_change} px)"
    );
    let frame = |t: &str| views_quack.join(format!("part_clip_quack_t{t}.png"));
    let (moved, bbox) = diff(&frame("0.00"), &frame("0.25"));
    let (x0, y0, x1, y1) = bbox.expect("mid-quack differs from rest");
    assert!(moved > 150, "the beak visibly opens ({moved} px)");
    assert!(
        x0 >= 200 && y1 <= 300 && y0 >= 150,
        "changes stay around the head and beak: bbox {:?}",
        (x0, y0, x1, y1)
    );
    let (closed, _) = diff(&frame("0.00"), &frame("0.50"));
    assert!(closed < 60, "the beak closes again ({closed} px)");

    // (b) No tearing, from the rig and clip the app saved.
    let rig = saved_rig(&saved, rest.len());
    let clip: PartClip = serde_json::from_value(saved["partClips"][0].clone()).unwrap();
    let open_pose = pose(&rig, &clip, 0.25, &rest);
    let mut first_at: HashMap<[u32; 3], usize> = HashMap::new();
    for (v, p) in rest.iter().enumerate() {
        let key = p.to_array().map(f32::to_bits);
        match first_at.get(&key) {
            Some(&w) => assert!(
                open_pose[v].distance(open_pose[w]) < 1e-5,
                "vertices {v} and {w} share a position but split apart"
            ),
            None => {
                first_at.insert(key, v);
            }
        }
    }
    // A closed beak can only open by stretching the triangles across its
    // mouth line and round its hinge; everywhere else (the neck seam under
    // the tilting head) the soft weights must keep triangles close to their
    // rest shape.
    let beak_slots = [4u16, 5];
    // Influenced by a beak half at all (its own vertices and the blend band
    // around them).
    let in_beak = |v: usize| {
        let (j, w) = rig.skin[v];
        (0..4).any(|k| w[k] > 0.0 && beak_slots.contains(&j[k]))
    };
    let (mut worst_mouth, mut worst_other): (f32, f32) = (1.0, 1.0);
    for tri in parsed.indices.chunks_exact(3) {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let (a, b) = (a as usize, b as usize);
            let before = rest[a].distance(rest[b]);
            if before < 1e-4 {
                continue;
            }
            let after = open_pose[a].distance(open_pose[b]);
            let ratio = after / before;
            if in_beak(a) || in_beak(b) {
                worst_mouth = worst_mouth.max(ratio);
                // The mouth opens by at most about half the beak's length.
                assert!(
                    after < 0.15,
                    "mouth edge {a}-{b} stretched from {before} to {after}"
                );
            } else {
                worst_other = worst_other.max(ratio);
                assert!(
                    ratio < 1.6,
                    "edge {a}-{b} away from the mouth stretched from {before} to {after}"
                );
            }
        }
    }
    println!("worst edge stretch mid-quack: mouth {worst_mouth:.2}x, elsewhere {worst_other:.2}x");
    // The body (away from the neck) does not move at all.
    let still = rest
        .iter()
        .zip(&open_pose)
        .filter(|(p, _)| p.y < 0.9)
        .all(|(p, q)| p.distance(*q) < 1e-6);
    assert!(still, "the body stays still");

    // 2. Reopen: the split and the clip come back unchanged.
    let again = dir.join("quack_again.openstage.json");
    run(&dir, "reopen", vec![open(&project), save_as(&again)], &[]);
    let reopened = read_json(&again);
    assert_eq!(reopened["partRig"], saved["partRig"]);
    assert_eq!(reopened["partClips"], saved["partClips"]);

    // (c) The exported GLB: a skinned mesh with the clip, for the gltf crate…
    let (document, _, _) = gltf::import(&glb).expect("valid glTF");
    let skin = document.skins().next().expect("a skin");
    let joint_names: Vec<String> = skin
        .joints()
        .map(|j| j.name().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        joint_names,
        [SOURCE_PART, "body", "head", "upper_beak", "lower_beak"]
    );
    let animation = document.animations().next().expect("an animation");
    assert_eq!(animation.name(), Some("Quack"));
    assert!(animation.channels().all(|c| skin
        .joints()
        .any(|j| j.index() == c.target().node().index())));
    let reparsed = renderer::parse_glb(&glb).unwrap();
    assert!(!reparsed.is_skinned && reparsed.skeleton.is_none());
    assert_eq!(reparsed.rig.segments.len(), 4);
    assert_eq!(reparsed.part_clips.len(), 1);
    for (a, b) in parsed.vertices.iter().zip(&reparsed.vertices) {
        assert!(Vec3::from(a.pos).abs_diff_eq(Vec3::from(b.pos), 1e-5));
    }

    // … and for the app: it loads, lists the parts and plays the quack.
    let reloaded = dir.join("reloaded.openstage.json");
    let views_reloaded = dir.join("views_reloaded");
    run(
        &dir,
        "reload_glb",
        vec![save_as(&reloaded)],
        &[
            "--open-glb",
            glb.to_str().unwrap(),
            "--capture-views",
            views_reloaded.to_str().unwrap(),
        ],
    );
    let loaded = read_json(&reloaded);
    assert!(
        loaded["model"]["path"]
            .as_str()
            .is_some_and(|p| p.ends_with("duck_quack.glb")),
        "{}",
        loaded["model"]
    );
    assert_eq!(loaded["partClips"][0]["name"], "Quack");
    assert!(
        loaded.get("partRig").is_none(),
        "the file's own rig is the starting state, not an edit"
    );
    let reloaded_frame = |t: &str| views_reloaded.join(format!("part_clip_quack_t{t}.png"));
    let (reloaded_moved, _) = diff(&reloaded_frame("0.00"), &reloaded_frame("0.25"));
    assert!(
        reloaded_moved > 150,
        "the reloaded duck quacks ({reloaded_moved} px)"
    );
    let (same, _) = diff(&frame("0.25"), &reloaded_frame("0.25"));
    assert!(
        same < 150,
        "reloaded mid-quack matches the original ({same} px)"
    );

    println!("renders in {}", dir.display());
    if std::env::var_os("OPENSTAGE_KEEP_QA_OUTPUT").is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}
