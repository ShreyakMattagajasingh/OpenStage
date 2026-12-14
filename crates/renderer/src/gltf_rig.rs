//! Generic (non-avatar) skins and rigid-part animations on load.
//!
//! Avatars use `avatar_skeleton_v1` and stay on the skeleton path. Any other
//! skin (for example a segmented model exported by OpenStage, whose joints
//! are generated per part) is loaded as a *static* model whose joints become
//! animatable parts: every joint is a rig part ([`animation::PartRig`]), its
//! bind pose is baked into model space, `JOINTS_0` are remapped to the parts'
//! palette slots and the weights are kept. glTF animations that move the
//! joints (or plain mesh nodes) become [`PartClip`]s, so the app can play
//! the file back with the same machinery it uses for clips it authored.

use std::collections::{BTreeMap, HashMap, HashSet};

use animation::{
    part_clip::euler_degrees_to_quat, part_palette_slot, EulerKey, ModelPart, OffsetKey, PartClip,
    PartRig, PartTrack, SegmentPart, Skeleton, VertexSkin, MAX_BONES,
};
use anyhow::{bail, Result};
use glam::{EulerRot, Mat4, Quat, Vec3};
use gltf::animation::util::ReadOutputs;

/// A skin that is not an avatar skeleton.
pub(crate) struct GenericSkin {
    pub index: usize,
    /// Joint node indices (skin joint order).
    pub joints: Vec<usize>,
    /// Bind matrix `jointWorld * inverseBind` per joint.
    pub bind: Vec<Mat4>,
    /// The bind matrix every joint shares, when they all agree (then the
    /// mesh part bakes exactly like an unskinned node with that world).
    pub common: Option<Mat4>,
}

/// Static node hierarchy: local matrices, parents, rest world matrices.
pub(crate) struct Nodes {
    pub local: Vec<Mat4>,
    pub parent: Vec<Option<usize>>,
    pub world: Vec<Mat4>,
}

impl Nodes {
    pub fn read(document: &gltf::Document) -> Self {
        let n = document.nodes().count();
        let mut local = vec![Mat4::IDENTITY; n];
        let mut parent = vec![None; n];
        for node in document.nodes() {
            local[node.index()] = Mat4::from_cols_array_2d(&node.transform().matrix());
            for child in node.children() {
                parent[child.index()] = Some(node.index());
            }
        }
        let world = world_from(&local, &parent);
        Self {
            local,
            parent,
            world,
        }
    }
}

fn world_from(local: &[Mat4], parent: &[Option<usize>]) -> Vec<Mat4> {
    let n = local.len();
    let mut world: Vec<Option<Mat4>> = vec![None; n];
    for start in 0..n {
        let mut chain = vec![start];
        let mut cursor = start;
        while let Some(p) = parent[cursor] {
            if world[p].is_some() || chain.contains(&p) || chain.len() > n {
                break;
            }
            chain.push(p);
            cursor = p;
        }
        while let Some(i) = chain.pop() {
            if world[i].is_some() {
                continue;
            }
            let base = parent[i].and_then(|p| world[p]).unwrap_or(Mat4::IDENTITY);
            world[i] = Some(base * local[i]);
        }
    }
    world
        .into_iter()
        .map(|m| m.unwrap_or(Mat4::IDENTITY))
        .collect()
}

/// True when the skin follows `avatar_skeleton_v1` (named root or all the
/// required bones), so the avatar skeleton path owns it.
pub(crate) fn is_avatar_skin(skin: &gltf::Skin<'_>) -> bool {
    if skin
        .skeleton()
        .and_then(|r| r.name().map(str::to_string))
        .is_some_and(|n| n == Skeleton::AVATAR_SKELETON_V1)
    {
        return true;
    }
    let names: HashSet<&str> = skin.joints().filter_map(|j| j.name()).collect();
    Skeleton::MVP_BONE_NAMES.iter().all(|b| names.contains(b))
}

pub(crate) fn find_generic_skin(
    document: &gltf::Document,
    buffers: &[gltf::buffer::Data],
    nodes: &Nodes,
) -> Result<Option<GenericSkin>> {
    let Some(skin) = document.skins().next() else {
        return Ok(None);
    };
    if is_avatar_skin(&skin) {
        return Ok(None);
    }
    if document.skins().count() > 1 {
        bail!("only one skin per file is supported for non-avatar models");
    }
    let joints: Vec<usize> = skin.joints().map(|j| j.index()).collect();
    if joints.is_empty() {
        bail!("skin {} has no joints", skin.index());
    }
    let ibms: Vec<Mat4> = skin
        .reader(|b| Some(&buffers[b.index()]))
        .read_inverse_bind_matrices()
        .map(|m| m.map(|m| Mat4::from_cols_array_2d(&m)).collect())
        .unwrap_or_default();
    let bind: Vec<Mat4> = joints
        .iter()
        .enumerate()
        .map(|(k, &node)| nodes.world[node] * ibms.get(k).copied().unwrap_or(Mat4::IDENTITY))
        .collect();
    let first = bind[0];
    let tolerance = 1e-5
        * first
            .to_cols_array()
            .iter()
            .fold(1.0f32, |a, v| a.max(v.abs()));
    let common = bind
        .iter()
        .all(|b| b.abs_diff_eq(first, tolerance))
        .then_some(first);
    Ok(Some(GenericSkin {
        index: skin.index(),
        joints,
        bind,
        common,
    }))
}

/// `extras.openstage` of a node, if any.
fn openstage_extras(node: &gltf::Node<'_>) -> Option<serde_json::Value> {
    let raw = node.extras().as_ref()?;
    let value: serde_json::Value = serde_json::from_str(raw.get()).ok()?;
    value.get("openstage").cloned()
}

fn vec3_of(value: &serde_json::Value) -> Option<[f32; 3]> {
    let a = value.as_array()?;
    if a.len() != 3 {
        return None;
    }
    let mut out = [0.0; 3];
    for (o, v) in out.iter_mut().zip(a) {
        *o = v.as_f64()? as f32;
        if !o.is_finite() {
            return None;
        }
    }
    Some(out)
}

/// What [`build_rig`] decided for each skin joint.
pub(crate) struct RigMapping {
    pub rig: PartRig,
    /// Palette slot of each skin joint (0 = could not be given a part).
    pub joint_slot: Vec<u16>,
    /// Driver node of each rig part (palette order), for animation import.
    pub drivers: Vec<Option<usize>>,
}

/// Turn the generic skin's joints into rig parts on top of `parts`.
/// `generic_vertices` are the merged-buffer ranges whose joints are raw skin
/// joint indices; they are rewritten to palette slots in `joints`.
pub(crate) fn build_rig(
    document: &gltf::Document,
    nodes: &Nodes,
    skin: &GenericSkin,
    parts: &[ModelPart],
    taken_names: &mut HashSet<String>,
    warnings: &mut Vec<String>,
) -> RigMapping {
    let gltf_nodes: Vec<gltf::Node<'_>> = document.nodes().collect();
    // The mesh parts this skin deforms; segments are carved from the first.
    let skinned_parts: Vec<usize> = parts
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.node
                .and_then(|n| gltf_nodes.get(n))
                .and_then(|n| n.skin())
                .is_some_and(|s| s.index() == skin.index)
        })
        .map(|(i, _)| i)
        .collect();
    let source = skinned_parts
        .first()
        .map(|&i| parts[i].name.clone())
        .unwrap_or_default();

    let mut rig = PartRig::default();
    let mut joint_slot = vec![0u16; skin.joints.len()];
    let mut joint_part: Vec<Option<String>> = vec![None; skin.joints.len()];
    let mut drivers: Vec<Option<usize>> = parts
        .iter()
        .map(|p| if p.skinned { None } else { p.node })
        .collect();
    for &i in &skinned_parts {
        drivers[i] = None;
    }
    let mut segment_rows: Vec<(usize, SegmentPart)> = Vec::new();
    for (k, &node_index) in skin.joints.iter().enumerate() {
        let node = &gltf_nodes[node_index];
        let extras = openstage_extras(node);
        let name = extras
            .as_ref()
            .and_then(|e| e.get("part"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .or_else(|| node.name().map(str::to_string))
            .unwrap_or_else(|| format!("joint_{k}"));
        // A joint standing for a whole mesh part (the part's leftover vertices).
        let mesh_part = skinned_parts
            .iter()
            .copied()
            .find(|&i| parts[i].name == name)
            .filter(|_| {
                extras
                    .as_ref()
                    .and_then(|e| e.get("meshPart"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true)
            });
        if let Some(i) = mesh_part {
            if drivers[i].is_none() {
                joint_slot[k] = part_palette_slot(i) as u16;
                joint_part[k] = Some(parts[i].name.clone());
                drivers[i] = Some(node_index);
                if let Some(pivot) = extras
                    .as_ref()
                    .and_then(|e| e.get("pivot"))
                    .and_then(vec3_of)
                {
                    rig.mesh_pivots.insert(parts[i].name.clone(), pivot);
                }
                continue;
            }
        }
        let index = parts.len() + segment_rows.len();
        if index + 1 >= MAX_BONES {
            warnings.push(format!(
                "joint '{name}' exceeds the {} animatable parts the palette holds; it stays still",
                MAX_BONES - 1
            ));
            continue;
        }
        let unique = super::gltf_loader::unique_name(name, taken_names);
        joint_slot[k] = part_palette_slot(index) as u16;
        joint_part[k] = Some(unique.clone());
        let pivot = extras
            .as_ref()
            .and_then(|e| e.get("pivot"))
            .and_then(vec3_of)
            .unwrap_or_else(|| nodes.world[node_index].w_axis.truncate().to_array());
        let blend_width = extras
            .as_ref()
            .and_then(|e| e.get("blendWidth"))
            .and_then(|v| v.as_f64())
            .map(|v| v as f32)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        segment_rows.push((
            k,
            SegmentPart {
                name: unique,
                source: source.clone(),
                parent: None,
                pivot,
                blend_width,
            },
        ));
    }
    // Parents: the nearest ancestor node that is a joint with a part.
    let joint_of_node: HashMap<usize, usize> = skin
        .joints
        .iter()
        .enumerate()
        .map(|(k, &n)| (n, k))
        .collect();
    let parent_part = |k: usize| -> Option<String> {
        let mut cursor = nodes.parent[skin.joints[k]];
        let mut steps = 0;
        while let Some(n) = cursor {
            if let Some(&j) = joint_of_node.get(&n) {
                if let Some(name) = &joint_part[j] {
                    return Some(name.clone());
                }
            }
            steps += 1;
            if steps > nodes.parent.len() {
                return None;
            }
            cursor = nodes.parent[n];
        }
        None
    };
    for (k, mut row) in segment_rows {
        row.parent = parent_part(k);
        drivers.push(Some(skin.joints[k]));
        rig.segments.push(row);
    }
    for (k, part) in joint_part.iter().enumerate() {
        let is_mesh = part
            .as_ref()
            .is_some_and(|n| parts.iter().any(|p| p.name == *n));
        if is_mesh {
            if let (Some(name), Some(parent)) = (part, parent_part(k)) {
                rig.mesh_parents.insert(name.clone(), parent);
            }
        }
    }
    RigMapping {
        rig,
        joint_slot,
        drivers,
    }
}

/// Labels and weighted influences for every vertex: generic ranges from
/// their raw joints (remapped), everything else its mesh part's slot.
pub(crate) fn finish_skin(
    mapping: &mut RigMapping,
    parts: &[ModelPart],
    raw: &[(usize, [u32; 4], [f32; 4])],
    vertex_count: usize,
) -> Vec<([u32; 4], [f32; 4])> {
    let mut labels = animation::segment::default_labels(parts, vertex_count);
    let mut skin: Vec<VertexSkin> = labels.iter().map(|&l| VertexSkin::hard(l)).collect();
    let mut out: Vec<([u32; 4], [f32; 4])> =
        skin.iter().map(|s| (s.joints_u32(), s.weights)).collect();
    for &(v, joints, weights) in raw {
        // Merge duplicate slots, keep the order of influence.
        let mut merged: BTreeMap<u16, f32> = BTreeMap::new();
        for k in 0..4 {
            if weights[k] > 0.0 {
                let slot = mapping
                    .joint_slot
                    .get(joints[k] as usize)
                    .copied()
                    .unwrap_or(0);
                *merged.entry(slot).or_default() += weights[k];
            }
        }
        let mut list: Vec<(u16, f32)> = merged.into_iter().collect();
        list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let sum: f32 = list.iter().map(|e| e.1).sum::<f32>().max(1e-12);
        let mut vs = VertexSkin {
            joints: [0; 4],
            weights: [0.0; 4],
        };
        for (k, (slot, w)) in list.iter().take(4).enumerate() {
            vs.joints[k] = *slot;
            vs.weights[k] = w / sum;
        }
        labels[v] = vs.joints[0];
        skin[v] = vs;
        out[v] = (vs.joints_u32(), vs.weights);
    }
    if !mapping.rig.segments.is_empty() {
        mapping.rig.labels = labels;
        mapping.rig.skin = skin;
    }
    out
}

// ── Animations → part clips ──────────────────────────────────────────────────

#[derive(Default, Clone)]
struct NodeChannels {
    translation: Option<(Vec<f32>, Vec<Vec3>, bool)>,
    rotation: Option<(Vec<f32>, Vec<Quat>, bool)>,
    scale: Option<(Vec<f32>, Vec<Vec3>, bool)>,
}

fn sample_vec3(times: &[f32], values: &[Vec3], step: bool, t: f32) -> Vec3 {
    let i = times.partition_point(|&k| k <= t);
    if i == 0 {
        return values[0];
    }
    if i >= times.len() {
        return values[times.len() - 1];
    }
    let (t0, t1) = (times[i - 1], times[i]);
    if step || t1 <= t0 {
        return values[i - 1];
    }
    values[i - 1].lerp(values[i], (t - t0) / (t1 - t0))
}

fn sample_quat(times: &[f32], values: &[Quat], step: bool, t: f32) -> Quat {
    let i = times.partition_point(|&k| k <= t);
    if i == 0 {
        return values[0];
    }
    if i >= times.len() {
        return values[times.len() - 1];
    }
    let (t0, t1) = (times[i - 1], times[i]);
    if step || t1 <= t0 {
        return values[i - 1];
    }
    values[i - 1].slerp(values[i], (t - t0) / (t1 - t0))
}

/// Unwrap `angle` (degrees) to within 180° of `previous`.
fn unwrap_degrees(angle: f32, previous: f32) -> f32 {
    let mut a = angle;
    while a - previous > 180.0 {
        a -= 360.0;
    }
    while a - previous < -180.0 {
        a += 360.0;
    }
    a
}

/// glTF animations that move rig parts' driver nodes, as part clips.
/// `rig_parts` are `(name, parent index)` in palette order.
pub(crate) fn import_part_clips(
    document: &gltf::Document,
    buffers: &[gltf::buffer::Data],
    nodes: &Nodes,
    rig_parts: &[(String, Option<usize>)],
    drivers: &[Option<usize>],
    warnings: &mut Vec<String>,
) -> Vec<PartClip> {
    let mut clips = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    for (anim_index, animation) in document.animations().enumerate() {
        let name = animation
            .name()
            .map(str::to_string)
            .unwrap_or_else(|| format!("clip_{anim_index}"));
        let mut channels: HashMap<usize, NodeChannels> = HashMap::new();
        let mut times: Vec<f32> = Vec::new();
        for channel in animation.channels() {
            let node = channel.target().node().index();
            let step = channel.sampler().interpolation() == gltf::animation::Interpolation::Step;
            if channel.sampler().interpolation() == gltf::animation::Interpolation::CubicSpline {
                warnings.push(format!("animation '{name}': CUBICSPLINE channel skipped"));
                continue;
            }
            let reader = channel.reader(|b| Some(&buffers[b.index()]));
            let Some(inputs) = reader.read_inputs() else {
                continue;
            };
            let inputs: Vec<f32> = inputs.collect();
            if inputs.is_empty() {
                continue;
            }
            let entry = channels.entry(node).or_default();
            match reader.read_outputs() {
                Some(ReadOutputs::Translations(v)) => {
                    let v: Vec<Vec3> = v.map(Vec3::from).collect();
                    if v.len() == inputs.len() {
                        times.extend(&inputs);
                        entry.translation = Some((inputs, v, step));
                    }
                }
                Some(ReadOutputs::Rotations(v)) => {
                    let v: Vec<Quat> = v
                        .into_f32()
                        .map(|q| Quat::from_array(q).normalize())
                        .collect();
                    if v.len() == inputs.len() {
                        times.extend(&inputs);
                        entry.rotation = Some((inputs, v, step));
                    }
                }
                Some(ReadOutputs::Scales(v)) => {
                    let v: Vec<Vec3> = v.map(Vec3::from).collect();
                    if v.len() == inputs.len() {
                        times.extend(&inputs);
                        entry.scale = Some((inputs, v, step));
                    }
                }
                _ => {}
            }
        }
        if channels.is_empty() {
            continue;
        }
        times.retain(|t| t.is_finite() && *t >= 0.0);
        times.sort_by(f32::total_cmp);
        times.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
        let Some(&duration) = times.last() else {
            continue;
        };
        if duration <= 0.0 {
            continue;
        }

        // Rest pivots: the driver's rest world position.
        let pivots: Vec<Vec3> = drivers
            .iter()
            .map(|d| d.map_or(Vec3::ZERO, |n| nodes.world[n].w_axis.truncate()))
            .collect();
        let rest_inverse: Vec<Mat4> = drivers
            .iter()
            .map(|d| d.map_or(Mat4::IDENTITY, |n| nodes.world[n].inverse()))
            .collect();
        let n_parts = rig_parts.len().min(drivers.len());
        // Per part: per time (rotation euler degrees, offset).
        let mut samples: Vec<Vec<(Vec3, Vec3)>> = vec![Vec::new(); n_parts];
        let mut scaled = false;
        for &t in &times {
            let mut local = nodes.local.clone();
            for (&node, ch) in &channels {
                let (s0, r0, t0) = nodes.local[node].to_scale_rotation_translation();
                let tr = ch
                    .translation
                    .as_ref()
                    .map_or(t0, |(k, v, step)| sample_vec3(k, v, *step, t));
                let rot = ch
                    .rotation
                    .as_ref()
                    .map_or(r0, |(k, v, step)| sample_quat(k, v, *step, t));
                let sc = ch
                    .scale
                    .as_ref()
                    .map_or(s0, |(k, v, step)| sample_vec3(k, v, *step, t));
                local[node] = Mat4::from_scale_rotation_translation(sc, rot, tr);
            }
            let world = world_from(&local, &nodes.parent);
            let motion: Vec<Mat4> = (0..n_parts)
                .map(|i| match drivers[i] {
                    Some(n) => world[n] * rest_inverse[i],
                    None => Mat4::IDENTITY,
                })
                .collect();
            for i in 0..n_parts {
                let parent = rig_parts[i].1.filter(|&p| p < n_parts && p != i);
                let parent_motion = parent.map_or(Mat4::IDENTITY, |p| motion[p]);
                let l = parent_motion.inverse() * motion[i];
                let (s, r, tr) = l.to_scale_rotation_translation();
                if !s.abs_diff_eq(Vec3::ONE, 1e-3) {
                    scaled = true;
                }
                let p = pivots[i];
                let offset = tr - (p - r * p);
                let (y, x, z) = r.normalize().to_euler(EulerRot::YXZ);
                let mut euler = Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees());
                if let Some((prev, _)) = samples[i].last() {
                    euler = Vec3::new(
                        unwrap_degrees(euler.x, prev.x),
                        unwrap_degrees(euler.y, prev.y),
                        unwrap_degrees(euler.z, prev.z),
                    );
                }
                samples[i].push((euler, offset));
            }
        }
        if scaled {
            warnings.push(format!(
                "animation '{name}' scales parts; only rotation and translation are kept"
            ));
        }
        let looping = animation
            .extras()
            .as_ref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.get()).ok())
            .and_then(|v| v.get("openstage")?.get("looping")?.as_bool())
            .unwrap_or(false);
        // An exported loop stops one sample short of its end (that sample
        // equals the first); put it back by extrapolating the last step, so
        // the clip has its full length and spins keep turning forward.
        let mut duration = duration;
        if looping && times.len() >= 2 {
            let n = times.len();
            let step = times[n - 1] - times[n - 2];
            duration += step;
            times.push(duration);
            for rows in samples.iter_mut() {
                if rows.len() >= 2 {
                    let (a, b) = (rows[rows.len() - 2], rows[rows.len() - 1]);
                    rows.push((b.0 + (b.0 - a.0), b.1 + (b.1 - a.1)));
                }
            }
        }
        let mut tracks = Vec::new();
        for i in 0..n_parts {
            let rows = &samples[i];
            let rotates = rows
                .iter()
                .any(|(e, _)| !euler_degrees_to_quat(*e).abs_diff_eq(Quat::IDENTITY, 1e-5));
            let moves = rows.iter().any(|(_, o)| o.length() > 1e-5);
            let part = Some(rig_parts[i].0.clone());
            if rotates {
                tracks.push(PartTrack::Rotate {
                    part: part.clone(),
                    keys: times
                        .iter()
                        .zip(rows)
                        .map(|(&time, (e, _))| EulerKey {
                            time,
                            euler_degrees: e.to_array(),
                        })
                        .collect(),
                    pivot: Some(pivots[i].to_array()),
                });
            }
            if moves {
                tracks.push(PartTrack::Translate {
                    part,
                    keys: times
                        .iter()
                        .zip(rows)
                        .map(|(&time, (_, o))| OffsetKey {
                            time,
                            offset: o.to_array(),
                        })
                        .collect(),
                });
            }
        }
        if tracks.is_empty() {
            continue;
        }
        let mut id = animation_part_clip_id(&name);
        let mut n = 2;
        while !used_ids.insert(id.clone()) {
            id = format!("{}_{n}", animation_part_clip_id(&name));
            n += 1;
        }
        clips.push(PartClip {
            id,
            name: name.trim().to_string(),
            duration_seconds: duration,
            looping,
            tracks,
        });
    }
    clips
}

/// Same rule as `commands::part_clip_id` (`part_clip_<snake_case>`); the
/// renderer can't depend on the commands crate.
pub(crate) fn animation_part_clip_id(name: &str) -> String {
    let mut token = String::with_capacity(name.len());
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            token.push(ch.to_ascii_lowercase());
        } else if !token.ends_with('_') {
            token.push('_');
        }
    }
    let token = token.trim_matches('_');
    if token.is_empty() {
        "part_clip".to_string()
    } else {
        format!("part_clip_{token}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwrap_keeps_angles_continuous() {
        assert_eq!(unwrap_degrees(-170.0, 175.0), 190.0);
        assert_eq!(unwrap_degrees(170.0, -175.0), -190.0);
        assert_eq!(unwrap_degrees(10.0, 5.0), 10.0);
    }

    #[test]
    fn clip_ids_match_the_commands_rule() {
        assert_eq!(animation_part_clip_id("Quack!"), "part_clip_quack");
        assert_eq!(animation_part_clip_id(" "), "part_clip");
    }

    #[test]
    fn world_from_handles_parents_in_any_order() {
        let local = [
            Mat4::from_translation(Vec3::X),
            Mat4::from_translation(Vec3::Y),
        ];
        let world = world_from(&local, &[Some(1), None]);
        assert!(world[0].abs_diff_eq(Mat4::from_translation(Vec3::new(1.0, 1.0, 0.0)), 1e-6));
    }
}
