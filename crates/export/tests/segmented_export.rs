//! Segment the (single-mesh) duck, export it as a skinned GLB with a clip,
//! and load it back: the file must be valid glTF, rest geometry must be
//! unchanged, and the reloaded rig + clip must deform the mesh the same way.

use std::path::{Path, PathBuf};

use animation::{
    sample_part_clip, segment_part, EulerKey, PartClip, PartPivot, PartRig, PartTrack, RegionMap,
    SegmentRequest, VertexSkin,
};
use export::gltf::{export_glb_with_rig, PartAnimation, RigExport, RigJoint};
use glam::{Mat4, Vec3};
use renderer::gltf_loader::{parse_document, parse_glb, ParsedGlb};

fn duck_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/processed/avatars/bodies/duck.glb")
}

fn parse_bytes(bytes: &[u8]) -> ParsedGlb {
    let (document, buffers, images) = gltf::import_slice(bytes).expect("valid glTF");
    parse_document(&document, &buffers, &images, "exported".into()).unwrap()
}

fn chunks_json(glb: &[u8]) -> serde_json::Value {
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + len]).unwrap()
}

/// Pivots (explicit, else the bbox centre of the part's dominant vertices)
/// and parent indices of the rig's parts.
fn pivots(
    parsed_parts: &[animation::ModelPart],
    rig: &PartRig,
    positions: &[[f32; 3]],
) -> Vec<(String, Vec3, Option<usize>)> {
    let list = rig.parts(parsed_parts);
    let labels = rig.vertex_labels(parsed_parts, positions.len());
    list.iter()
        .enumerate()
        .map(|(i, p)| {
            let pivot = p.pivot.map(Vec3::from).unwrap_or_else(|| {
                let own: Vec<[f32; 3]> = positions
                    .iter()
                    .zip(&labels)
                    .filter(|(_, &l)| l as usize == i + 1)
                    .map(|(p, _)| *p)
                    .collect();
                animation::segment::bounds(&own)
                    .map(|(lo, hi)| (lo + hi) * 0.5)
                    .unwrap_or(Vec3::ZERO)
            });
            let parent = p
                .parent
                .as_ref()
                .and_then(|n| list.iter().position(|q| q.name == *n));
            (p.name.clone(), pivot, parent)
        })
        .collect()
}

fn skinned(positions: &[[f32; 3]], skin: &[VertexSkin], matrices: &[Mat4]) -> Vec<Vec3> {
    positions
        .iter()
        .zip(skin)
        .map(|(p, s)| {
            (0..4)
                .filter(|&k| s.weights[k] > 0.0)
                .map(|k| {
                    let m = matrices[s.joints[k] as usize - 1];
                    m.transform_point3(Vec3::from(*p)) * s.weights[k]
                })
                .sum()
        })
        .collect()
}

#[test]
fn segmented_duck_exports_as_a_skinned_glb_and_reloads_with_its_clip() {
    let source = std::fs::read(duck_path()).unwrap();
    let parsed = parse_glb(&duck_path()).unwrap();
    let positions: Vec<[f32; 3]> = parsed.vertices.iter().map(|v| v.pos).collect();
    let normals: Vec<[f32; 3]> = parsed.vertices.iter().map(|v| v.normal).collect();
    let request: SegmentRequest = serde_json::from_value(serde_json::json!({
        "part": parsed.parts[0].name,
        "into": [
            { "name": "head", "pivot": [0.2, 1.05, 0.0],
              "select": { "include": [ { "halfSpace": { "point": [0, 1.1, 0], "normal": [0, 1, 0] } } ] } },
            { "name": "beak", "parent": "head", "pivot": [0.55, 1.2, 0.0],
              "select": { "require": [
                  { "halfSpace": { "point": [0, 1.1, 0], "normal": [0, 1, 0] } },
                  { "halfSpace": { "point": [0.6, 0, 0], "normal": [1, 0, 0] } } ] } }
        ]
    }))
    .unwrap();
    let outcome = segment_part(
        &parsed.parts,
        &PartRig::default(),
        &positions,
        &parsed.indices,
        &RegionMap::default(),
        &request,
    )
    .unwrap();
    assert!(
        outcome.new_parts.iter().all(|(_, n, _)| *n > 0),
        "{:?}",
        outcome.new_parts
    );
    let rig = outcome.rig;

    let rows = pivots(&parsed.parts, &rig, &positions);
    let names: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(names[1..], ["head", "beak"]);
    let part_pivots: Vec<PartPivot<'_>> = rows
        .iter()
        .map(|(n, c, p)| PartPivot {
            name: n,
            center: *c,
            parent: *p,
        })
        .collect();
    let clip = PartClip {
        id: "part_clip_quack".into(),
        name: "Quack".into(),
        duration_seconds: 1.0,
        looping: true,
        tracks: vec![
            PartTrack::Rotate {
                part: Some("beak".into()),
                keys: vec![
                    EulerKey {
                        time: 0.0,
                        euler_degrees: [0.0, 0.0, 0.0],
                    },
                    EulerKey {
                        time: 0.5,
                        euler_degrees: [0.0, 0.0, -25.0],
                    },
                    EulerKey {
                        time: 1.0,
                        euler_degrees: [0.0, 0.0, 0.0],
                    },
                ],
                pivot: None,
            },
            PartTrack::Rotate {
                part: Some("head".into()),
                keys: vec![
                    EulerKey {
                        time: 0.0,
                        euler_degrees: [0.0, 0.0, 0.0],
                    },
                    EulerKey {
                        time: 0.5,
                        euler_degrees: [0.0, 0.0, 8.0],
                    },
                    EulerKey {
                        time: 1.0,
                        euler_degrees: [0.0, 0.0, 0.0],
                    },
                ],
                pivot: None,
            },
        ],
    };
    let times: Vec<f32> = (0..30).map(|i| i as f32 / 30.0).collect();
    let model_center = Vec3::ZERO;
    let part_matrices: Vec<Vec<Mat4>> = times
        .iter()
        .map(|&t| sample_part_clip(&clip, t, &part_pivots, model_center))
        .collect();
    let rig_parts = rig.parts(&parsed.parts);
    let export_rig = RigExport {
        parts: rows
            .iter()
            .zip(&rig_parts)
            .map(|((name, pivot, parent), rp)| RigJoint {
                name: name.clone(),
                parent: *parent,
                pivot: *pivot,
                mesh_part: rp.mesh_part,
                source: 0,
                blend_width: 0.0,
            })
            .collect(),
        joints: rig.skin.iter().map(|s| s.joints).collect(),
        weights: rig.skin.iter().map(|s| s.weights).collect(),
        skinned_mesh_parts: vec![0],
    };
    let animation = PartAnimation {
        name: "Quack".into(),
        times: times.clone(),
        part_matrices: part_matrices.clone(),
        looping: true,
    };
    let out = export_glb_with_rig(
        &source,
        &parsed.parts,
        &positions,
        Some(&normals),
        &[animation],
        Some(&export_rig),
    )
    .unwrap();

    // Structure: one skin with three joints, skin attributes, the clip.
    let json = chunks_json(&out);
    assert_eq!(json["skins"].as_array().unwrap().len(), 1);
    let joints = json["skins"][0]["joints"].as_array().unwrap().clone();
    assert_eq!(joints.len(), 3);
    let primitive = &json["meshes"][0]["primitives"][0]["attributes"];
    assert!(primitive.get("JOINTS_0").is_some() && primitive.get("WEIGHTS_0").is_some());
    assert_eq!(json["animations"][0]["name"], "Quack");
    assert_eq!(
        json["animations"][0]["extras"]["openstage"]["looping"],
        true
    );
    assert_eq!(
        json["materials"][0]["name"], "blinn3-fx",
        "the rest is kept"
    );
    // The gltf crate reads it, with the animation targeting the joints.
    let (document, _, _) = gltf::import_slice(&out).unwrap();
    let animation = document.animations().next().unwrap();
    let targets: Vec<usize> = animation
        .channels()
        .map(|c| c.target().node().index())
        .collect();
    assert!(targets
        .iter()
        .all(|t| joints.contains(&serde_json::json!(t))));

    // Reload: same rest geometry, same rig, the clip back as a part clip.
    let reloaded = parse_bytes(&out);
    assert!(
        !reloaded.is_skinned,
        "a generic skin loads as a static, rigged model"
    );
    assert!(reloaded.skeleton.is_none());
    for (a, b) in parsed.vertices.iter().zip(&reloaded.vertices) {
        assert!(Vec3::from(a.pos).abs_diff_eq(Vec3::from(b.pos), 1e-5));
    }
    let names: Vec<String> = reloaded
        .rig
        .parts(&reloaded.parts)
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, [parsed.parts[0].name.as_str(), "head", "beak"]);
    assert_eq!(reloaded.rig.segments[1].parent.as_deref(), Some("head"));
    assert_eq!(reloaded.rig.segments[0].pivot, [0.2, 1.05, 0.0]);
    for (a, b) in rig.skin.iter().zip(&reloaded.rig.skin) {
        assert_eq!(a.joints[0], b.joints[0]);
        assert!((a.weights[0] - b.weights[0]).abs() < 1e-6);
    }
    assert_eq!(reloaded.part_clips.len(), 1);
    let back = &reloaded.part_clips[0];
    assert_eq!(back.name, "Quack");
    assert!(back.looping);

    // The reloaded clip deforms the reloaded mesh like the original did.
    let rows2 = pivots(&reloaded.parts, &reloaded.rig, &positions);
    let pivots2: Vec<PartPivot<'_>> = rows2
        .iter()
        .map(|(n, c, p)| PartPivot {
            name: n,
            center: *c,
            parent: *p,
        })
        .collect();
    for &t in &[0.2f32, 0.5, 0.8] {
        let original = skinned(
            &positions,
            &rig.skin,
            &sample_part_clip(&clip, t, &part_pivots, model_center),
        );
        let again = skinned(
            &positions,
            &reloaded.rig.skin,
            &sample_part_clip(back, t, &pivots2, model_center),
        );
        let worst = original
            .iter()
            .zip(&again)
            .map(|(a, b)| a.distance(*b))
            .fold(0.0f32, f32::max);
        assert!(worst < 2e-3, "t={t}: max vertex difference {worst}");
        let moved = original
            .iter()
            .zip(&positions)
            .map(|(a, p)| a.distance(Vec3::from(*p)))
            .fold(0.0f32, f32::max);
        assert!(t == 0.0 || moved > 0.01, "the beak moves");
    }

    // Exporting the reloaded file again reuses its joints and replaces the
    // old clip instead of piling up copies.
    let rows3 = pivots(&reloaded.parts, &reloaded.rig, &positions);
    let rig_parts3 = reloaded.rig.parts(&reloaded.parts);
    let rig3 = RigExport {
        parts: rows3
            .iter()
            .zip(&rig_parts3)
            .map(|((name, pivot, parent), rp)| RigJoint {
                name: name.clone(),
                parent: *parent,
                pivot: *pivot,
                mesh_part: rp.mesh_part,
                source: 0,
                blend_width: 0.0,
            })
            .collect(),
        joints: reloaded.rig.skin.iter().map(|s| s.joints).collect(),
        weights: reloaded.rig.skin.iter().map(|s| s.weights).collect(),
        skinned_mesh_parts: vec![0],
    };
    let again_matrices: Vec<Vec<Mat4>> = times
        .iter()
        .map(|&t| sample_part_clip(back, t, &pivots2, model_center))
        .collect();
    let out2 = export_glb_with_rig(
        &out,
        &reloaded.parts,
        &positions,
        None,
        &[PartAnimation {
            name: "Quack".into(),
            times,
            part_matrices: again_matrices,
            looping: true,
        }],
        Some(&rig3),
    )
    .unwrap();
    let json2 = chunks_json(&out2);
    assert_eq!(
        json2["nodes"].as_array().unwrap().len(),
        json["nodes"].as_array().unwrap().len()
    );
    assert_eq!(json2["skins"].as_array().unwrap().len(), 1);
    assert_eq!(json2["animations"].as_array().unwrap().len(), 1);
    let reloaded2 = parse_bytes(&out2);
    assert_eq!(reloaded2.part_clips.len(), 1);
    assert_eq!(reloaded2.rig.segments.len(), 2);
}
