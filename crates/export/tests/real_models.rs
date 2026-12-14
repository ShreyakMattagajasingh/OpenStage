//! Export round trips on the real sample models (no GPU: the loader's parsing
//! half is enough).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use animation::{sample_part_clip, OffsetKey, PartClip, PartPivot, PartTrack};
use export::gltf::{export_glb, GlbExportError, PartAnimation};
use glam::{Mat4, Quat, Vec3};
use gltf::animation::util::ReadOutputs;
use renderer::gltf_loader::{parse_document, parse_glb, ParsedGlb};

fn body(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/processed/avatars/bodies")
        .join(name)
}

fn parse_bytes(bytes: &[u8]) -> ParsedGlb {
    let (document, buffers, images) = gltf::import_slice(bytes).unwrap();
    parse_document(&document, &buffers, &images, "exported".into()).unwrap()
}

/// (JSON, BIN) chunks of a GLB.
fn chunks(glb: &[u8]) -> (serde_json::Value, Vec<u8>) {
    let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let json = serde_json::from_slice(&glb[20..20 + json_len]).unwrap();
    let bin_at = 20 + json_len;
    let bin_len = u32::from_le_bytes(glb[bin_at..bin_at + 4].try_into().unwrap()) as usize;
    (json, glb[bin_at + 8..bin_at + 8 + bin_len].to_vec())
}

#[test]
fn export_without_edits_reproduces_the_original_bytes() {
    for name in ["helicopter.glb", "duck.glb", "phase4_rig.glb", "man.glb"] {
        let source = std::fs::read(body(name)).unwrap();
        let parsed = parse_glb(&body(name)).unwrap();
        let positions: Vec<[f32; 3]> = parsed.vertices.iter().map(|v| v.pos).collect();
        let normals: Vec<[f32; 3]> = parsed.vertices.iter().map(|v| v.normal).collect();
        let out = export_glb(&source, &parsed.parts, &positions, Some(&normals), &[]).unwrap();
        let (json_in, bin_in) = chunks(&source);
        let (json_out, bin_out) = chunks(&out);
        assert!(bin_in == bin_out, "{name}: binary chunk changed");
        assert_eq!(json_in, json_out, "{name}: JSON changed");
    }
}

#[test]
fn helicopter_edit_lands_back_in_the_loaded_model() {
    let source = std::fs::read(body("helicopter.glb")).unwrap();
    let parsed = parse_glb(&body("helicopter.glb")).unwrap();
    let blades = &parsed.parts[1];
    let tip = blades.vertex_range.start + 7;
    let mut positions: Vec<[f32; 3]> = parsed.vertices.iter().map(|v| v.pos).collect();
    positions[tip][1] += 5.0;
    let mut normals: Vec<[f32; 3]> = parsed.vertices.iter().map(|v| v.normal).collect();
    normals[tip] = [0.0, 0.0, 1.0];

    let out = export_glb(&source, &parsed.parts, &positions, Some(&normals), &[]).unwrap();
    let reloaded = parse_bytes(&out);
    assert_eq!(reloaded.vertices.len(), parsed.vertices.len());
    for (i, (before, after)) in parsed.vertices.iter().zip(&reloaded.vertices).enumerate() {
        if i == tip {
            assert!(Vec3::from(after.pos).abs_diff_eq(Vec3::from(positions[tip]), 1e-5));
            assert!(Vec3::from(after.normal).abs_diff_eq(Vec3::Z, 1e-5));
        } else {
            assert_eq!(before.pos.map(f32::to_bits), after.pos.map(f32::to_bits));
            assert_eq!(
                before.normal.map(f32::to_bits),
                after.normal.map(f32::to_bits)
            );
        }
    }
    // Only the blades' accessors changed; the bounding box grew to match.
    let (json_in, _) = chunks(&source);
    let (json_out, _) = chunks(&out);
    assert_ne!(json_in["accessors"][4], json_out["accessors"][4]);
    assert_eq!(json_in["accessors"][0], json_out["accessors"][0]);
    let max_y = json_out["accessors"][4]["max"][1].as_f64().unwrap();
    let local_tip_y = blades.unbake_position(positions[tip])[1] as f64;
    assert!(max_y >= local_tip_y - 1e-6);
}

/// Animated translation / rotation / scale of one node.
type TrsOverride = (Option<Vec3>, Option<Quat>, Option<Vec3>);

/// Evaluate an exported animation at key `k`: world matrix of every node.
fn animated_worlds(glb: &[u8], animation: usize, k: usize) -> Vec<Mat4> {
    let (document, buffers, _) = gltf::import_slice(glb).unwrap();
    let anim = document.animations().nth(animation).unwrap();
    let mut overrides: HashMap<usize, TrsOverride> = HashMap::new();
    for channel in anim.channels() {
        let reader = channel.reader(|b| Some(&buffers[b.index()]));
        let entry = overrides
            .entry(channel.target().node().index())
            .or_default();
        match reader.read_outputs().unwrap() {
            ReadOutputs::Translations(mut t) => entry.0 = Some(Vec3::from(t.nth(k).unwrap())),
            ReadOutputs::Rotations(r) => {
                entry.1 = Some(Quat::from_array(r.into_f32().nth(k).unwrap()))
            }
            ReadOutputs::Scales(mut s) => entry.2 = Some(Vec3::from(s.nth(k).unwrap())),
            ReadOutputs::MorphTargetWeights(_) => unreachable!(),
        }
    }
    let mut worlds = vec![Mat4::IDENTITY; document.nodes().count()];
    fn walk(
        node: gltf::Node<'_>,
        parent: Mat4,
        overrides: &HashMap<usize, TrsOverride>,
        worlds: &mut [Mat4],
    ) {
        let (t, r, s) = node.transform().decomposed();
        let (mut t, mut r, mut s) = (Vec3::from(t), Quat::from_array(r), Vec3::from(s));
        if let Some(o) = overrides.get(&node.index()) {
            t = o.0.unwrap_or(t);
            r = o.1.unwrap_or(r);
            s = o.2.unwrap_or(s);
        }
        let world = parent * Mat4::from_scale_rotation_translation(s, r, t);
        worlds[node.index()] = world;
        for child in node.children() {
            walk(child, world, overrides, worlds);
        }
    }
    for root in document.default_scene().unwrap().nodes() {
        walk(root, Mat4::IDENTITY, &overrides, &mut worlds);
    }
    worlds
}

#[test]
fn helicopter_clip_exports_as_node_animation() {
    let source = std::fs::read(body("helicopter.glb")).unwrap();
    let parsed = parse_glb(&body("helicopter.glb")).unwrap();
    let clip: PartClip = serde_json::from_value(serde_json::json!({
        "id": "fly", "name": "Fly forward", "durationSeconds": 2.0, "looping": true,
        "tracks": [
            { "kind": "spin", "part": "blades_0", "axis": [0, 1, 0], "revolutionsPerSecond": 1.5 },
            { "kind": "spin", "part": "tail_rotor_1", "axis": [1, 0, 0], "revolutionsPerSecond": 4.0 },
            { "kind": "translate", "part": null, "keys": [
                { "time": 0.0, "offset": [0, 0, 0] }, { "time": 2.0, "offset": [0, 1, 10] } ] }
        ]
    }))
    .unwrap();
    let names: Vec<&str> = parsed.parts.iter().map(|p| p.name.as_str()).collect();
    clip.validate(&names).unwrap();
    let pivots: Vec<PartPivot<'_>> = parsed
        .parts
        .iter()
        .map(|p| PartPivot {
            name: &p.name,
            center: p.center(),
            parent: None,
        })
        .collect();
    let model_center = parsed
        .parts
        .iter()
        .fold(None::<(Vec3, Vec3)>, |acc, p| {
            Some(acc.map_or((p.bounds_min, p.bounds_max), |(lo, hi)| {
                (lo.min(p.bounds_min), hi.max(p.bounds_max))
            }))
        })
        .map(|(lo, hi)| (lo + hi) * 0.5)
        .unwrap();
    // 30 fps, but stop short of the loop point (t = 2 would wrap to 0).
    let times: Vec<f32> = (0..60).map(|i| i as f32 / 30.0).collect();
    let part_matrices: Vec<Vec<Mat4>> = times
        .iter()
        .map(|&t| sample_part_clip(&clip, t, &pivots, model_center))
        .collect();
    let animation = PartAnimation {
        name: clip.name.clone(),
        times: times.clone(),
        part_matrices: part_matrices.clone(),
        looping: true,
    };
    let out = export_glb(
        &source,
        &parsed.parts,
        &parsed.vertices.iter().map(|v| v.pos).collect::<Vec<_>>(),
        None,
        &[animation],
    )
    .unwrap();

    let (json, _) = chunks(&out);
    assert_eq!(json["animations"][0]["name"], "Fly forward");
    for k in [0, 7, 31, 59] {
        let worlds = animated_worlds(&out, 0, k);
        for (index, part) in parsed.parts.iter().enumerate() {
            let node = part.node.unwrap();
            let expected = part_matrices[k][index] * part.world;
            assert!(
                worlds[node].abs_diff_eq(expected, 1e-3),
                "part {} at sample {k}:\n{}\nvs\n{}",
                part.name,
                worlds[node],
                expected
            );
        }
    }
    // The reloaded file still has the rotors at rest in the bind pose.
    let reloaded = parse_bytes(&out);
    for (a, b) in parsed.vertices.iter().zip(&reloaded.vertices) {
        assert!(Vec3::from(a.pos).abs_diff_eq(Vec3::from(b.pos), 1e-4));
    }
}

#[test]
fn skinned_rig_cannot_be_moved_as_rigid_parts() {
    let source = std::fs::read(body("phase4_rig.glb")).unwrap();
    let parsed = parse_glb(&body("phase4_rig.glb")).unwrap();
    let positions: Vec<[f32; 3]> = parsed.vertices.iter().map(|v| v.pos).collect();
    let clip = PartClip {
        id: "c".into(),
        name: "c".into(),
        duration_seconds: 1.0,
        looping: false,
        tracks: vec![PartTrack::Translate {
            part: None,
            keys: vec![OffsetKey {
                time: 1.0,
                offset: [0.0, 1.0, 0.0],
            }],
        }],
    };
    let pivots = [PartPivot {
        name: &parsed.parts[0].name,
        center: parsed.parts[0].center(),
        parent: None,
    }];
    let animation = PartAnimation {
        name: "c".into(),
        times: vec![0.0],
        part_matrices: vec![sample_part_clip(&clip, 0.0, &pivots, Vec3::ZERO)],
        looping: false,
    };
    let err = export_glb(&source, &parsed.parts, &positions, None, &[animation]).unwrap_err();
    assert!(
        matches!(err, GlbExportError::InvalidAnimation { ref reason, .. } if reason.contains("skinned")),
        "{err}"
    );
}
