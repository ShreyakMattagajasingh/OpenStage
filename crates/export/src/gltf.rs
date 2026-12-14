//! GLB export of an edited model.
//!
//! The export patches the *original* file, so everything else (materials,
//! textures, skeleton, skin weights, existing animations) survives untouched:
//!
//! * Geometry: the caller passes the edited model-space positions (and
//!   optionally normals) in the loader's vertex order plus the loader's
//!   [`ModelPart`]s. Each vertex whose value differs from the loader's baked
//!   original is written back into its accessor in node-local space (the
//!   inverse of the part's baked world transform). Unchanged vertices stay
//!   byte-identical.
//! * Animation: optional rigid-part clips, given as sample times and one
//!   model-space motion matrix per part per sample (as produced by
//!   `animation::sample_part_clip`), become glTF translation / rotation /
//!   scale channels on the parts' mesh nodes. The new keyframe data is
//!   appended to the binary chunk.
//! * Segmented models ([`export_glb_with_rig`]): mesh parts that were split
//!   into several animatable parts become skinned meshes. One joint node is
//!   generated per part (placed at its pivot, parented like the parts),
//!   with inverse bind matrices, and the primitives get `JOINTS_0` /
//!   `WEIGHTS_0`. Clips animate those joints. Everything else in the file
//!   (materials, other nodes, earlier animations) is kept; re-exporting a
//!   file this exporter rigged reuses its joints and replaces its clips.

use std::collections::{HashMap, HashSet};

use animation::ModelPart;
use glam::{Mat4, Quat, Vec3};
use serde_json::{json, Value};
use thiserror::Error;

const GLB_MAGIC: u32 = 0x4654_6C67; // "glTF"
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;
const COMPONENT_F32: u64 = 5126;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GlbExportError {
    #[error("the source model is not a binary .glb file")]
    NotGlb,
    #[error("malformed GLB: {0}")]
    Malformed(String),
    #[error("cannot export this GLB: {0}")]
    Unsupported(String),
    #[error("vertex count differs: the file has {file}, the edited mesh has {edited}")]
    VertexCountMismatch { file: usize, edited: usize },
    #[error("invalid animation '{clip}': {reason}")]
    InvalidAnimation { clip: String, reason: String },
}

pub type Result<T> = std::result::Result<T, GlbExportError>;

/// One rigid-part clip to export as a glTF animation.
#[derive(Debug, Clone, PartialEq)]
pub struct PartAnimation {
    pub name: String,
    /// Sample times in seconds: finite, `>= 0`, strictly increasing.
    pub times: Vec<f32>,
    /// `part_matrices[sample][part]`: the model-space motion of each part (in
    /// the order of the `parts` slice passed to [`export_glb`]) at
    /// `times[sample]`. Identity = at rest. With a rig
    /// ([`export_glb_with_rig`]) there is one matrix per rig part instead.
    pub part_matrices: Vec<Vec<Mat4>>,
    /// Written to the animation's `extras.openstage.looping` so the app
    /// can loop it again after loading.
    pub looping: bool,
}

/// Return a copy of `source` with edited geometry and extra animations.
///
/// * `parts` — the loader's parts for this exact file (`LoadedGlb::parts`).
/// * `positions` — model-space positions, one per loaded vertex.
/// * `normals` — model-space normals, one per loaded vertex; `None` keeps
///   every normal in the file as is. Primitives whose normals the loader
///   computed (no `NORMAL` accessor) have nowhere to store them and are
///   skipped.
/// * `animations` — appended as new glTF animations; may be empty.
pub fn export_glb(
    source: &[u8],
    parts: &[ModelPart],
    positions: &[[f32; 3]],
    normals: Option<&[[f32; 3]]>,
    animations: &[PartAnimation],
) -> Result<Vec<u8>> {
    export_glb_with_rig(source, parts, positions, normals, animations, None)
}

/// Like [`export_glb`], for a model with segmented parts: `rig` says which
/// mesh parts become skinned and how; `animations` then carry one matrix
/// per rig part (`rig.parts`), mesh parts first.
pub fn export_glb_with_rig(
    source: &[u8],
    parts: &[ModelPart],
    positions: &[[f32; 3]],
    normals: Option<&[[f32; 3]]>,
    animations: &[PartAnimation],
    rig: Option<&RigExport>,
) -> Result<Vec<u8>> {
    let (mut json, bin) = split_glb(source)?;
    if json["buffers"][0].get("uri").is_some() {
        return Err(GlbExportError::Unsupported(
            "vertex data lives outside the GLB".into(),
        ));
    }

    let vertex_count = parts
        .iter()
        .flat_map(|p| &p.primitives)
        .map(|s| s.vertex_start + s.vertex_count)
        .max()
        .unwrap_or(0);
    for edited in std::iter::once(positions.len()).chain(normals.map(<[_]>::len)) {
        if edited != vertex_count {
            return Err(GlbExportError::VertexCountMismatch {
                file: vertex_count,
                edited,
            });
        }
    }

    let mut patched = bin.to_vec();
    patch_attribute(
        &json,
        bin,
        &mut patched,
        parts,
        Attribute::Position,
        positions,
    )?
    .into_iter()
    .try_for_each(|accessor| update_min_max(&mut json, &patched, accessor))?;
    if let Some(normals) = normals {
        for accessor in
            patch_attribute(&json, bin, &mut patched, parts, Attribute::Normal, normals)?
        {
            if json["accessors"][accessor].get("min").is_some() {
                update_min_max(&mut json, &patched, accessor)?;
            }
        }
    }

    let rig = rig.filter(|r| !r.skinned_mesh_parts.is_empty());
    let joint_locals = match rig {
        Some(rig) => {
            let built = write_rig(&mut json, &mut patched, parts, rig)?;
            remove_replaced_animations(&mut json, &built.replaced_joints);
            joint_locals(&json, rig, &built, animations)?
        }
        None => Vec::new(),
    };
    if !animations.is_empty() {
        // Skinned mesh nodes follow their joints, not node animation.
        let skinned: HashSet<usize> = rig
            .map(|r| r.skinned_mesh_parts.iter().copied().collect())
            .unwrap_or_default();
        let node_view: Vec<PartAnimation> = if rig.is_none() {
            animations.to_vec()
        } else {
            animations
                .iter()
                .map(|a| PartAnimation {
                    part_matrices: a
                        .part_matrices
                        .iter()
                        .map(|m| {
                            (0..parts.len())
                                .map(|i| {
                                    if skinned.contains(&i) {
                                        Mat4::IDENTITY
                                    } else {
                                        m.get(i).copied().unwrap_or(Mat4::IDENTITY)
                                    }
                                })
                                .collect()
                        })
                        .collect(),
                    ..a.clone()
                })
                .collect()
        };
        if let Some(rig) = rig {
            for (clip, a) in animations.iter().enumerate() {
                for (sample, m) in a.part_matrices.iter().enumerate() {
                    if m.len() != rig.parts.len() {
                        return Err(GlbExportError::InvalidAnimation {
                            clip: a.name.clone(),
                            reason: format!(
                                "sample {sample} has {} matrices for {} rig parts (clip {clip})",
                                m.len(),
                                rig.parts.len()
                            ),
                        });
                    }
                }
            }
        }
        write_animations(&mut json, &mut patched, parts, &node_view, &joint_locals)?;
    }
    if rig.is_some() {
        if json["buffers"].as_array().is_none_or(Vec::is_empty) {
            json["buffers"] = json!([{}]);
        }
        json["buffers"][0]["byteLength"] = json!(patched.len());
    }

    join_glb(&json, &patched)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Attribute {
    Position,
    Normal,
}

impl Attribute {
    fn label(self) -> &'static str {
        match self {
            Attribute::Position => "POSITION",
            Attribute::Normal => "NORMAL",
        }
    }
}

/// Write every edited vertex of one attribute back into `patched`. Returns the
/// accessors that changed.
fn patch_attribute(
    json: &Value,
    source_bin: &[u8],
    patched: &mut [u8],
    parts: &[ModelPart],
    attribute: Attribute,
    edited: &[[f32; 3]],
) -> Result<Vec<usize>> {
    // accessor → (vertex → (node-local value, part that wrote it)).
    let mut writes: HashMap<usize, HashMap<usize, ([f32; 3], &str)>> = HashMap::new();
    for part in parts {
        for span in &part.primitives {
            let accessor = match attribute {
                Attribute::Position => span.position_accessor,
                Attribute::Normal => match span.normal_accessor {
                    Some(a) => a,
                    None => continue,
                },
            };
            let layout = AccessorLayout::read(json, accessor, attribute.label())?;
            if layout.count != span.vertex_count {
                return Err(GlbExportError::Malformed(format!(
                    "{} accessor {accessor} has {} vertices but the loaded model had {}; \
                     was the file changed after loading?",
                    attribute.label(),
                    layout.count,
                    span.vertex_count
                )));
            }
            for i in 0..layout.count {
                let offset = layout.offset + i * layout.stride;
                // Compare against the untouched source, so that two primitives
                // sharing one accessor don't undo each other's edits.
                let original = read_vec3(source_bin, offset)?;
                let value = edited[span.vertex_start + i];
                let baked = match attribute {
                    Attribute::Position => part.bake_position(original),
                    Attribute::Normal => part.bake_normal(original),
                };
                if baked.map(f32::to_bits) == value.map(f32::to_bits) {
                    continue;
                }
                let local = match attribute {
                    Attribute::Position => part.unbake_position(value),
                    Attribute::Normal => part.unbake_normal(value),
                };
                let slot = writes.entry(accessor).or_default();
                match slot.get(&i) {
                    Some((previous, other)) if !close(*previous, local) => {
                        return Err(GlbExportError::Unsupported(format!(
                            "mesh {} is shared by parts '{other}' and '{}', which were \
                             edited differently; glTF stores one copy of its vertices",
                            part.mesh, part.name
                        )));
                    }
                    Some(_) => {}
                    None => {
                        slot.insert(i, (local, part.name.as_str()));
                    }
                }
            }
        }
    }

    let mut touched: Vec<usize> = writes.keys().copied().collect();
    touched.sort_unstable();
    for (&accessor, vertices) in &writes {
        let layout = AccessorLayout::read(json, accessor, attribute.label())?;
        for (&i, (value, _)) in vertices {
            write_vec3(patched, layout.offset + i * layout.stride, *value)?;
        }
    }
    Ok(touched)
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| (x - y).abs() <= 1e-5 * x.abs().max(y.abs()).max(1.0))
}

/// glTF requires accurate min/max on POSITION accessors.
fn update_min_max(json: &mut Value, bin: &[u8], accessor: usize) -> Result<()> {
    let layout = AccessorLayout::read(json, accessor, "POSITION")?;
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for i in 0..layout.count {
        let p = read_vec3(bin, layout.offset + i * layout.stride)?;
        for axis in 0..3 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    json["accessors"][accessor]["min"] = json!(min);
    json["accessors"][accessor]["max"] = json!(max);
    Ok(())
}

struct AccessorLayout {
    offset: usize,
    stride: usize,
    count: usize,
}

impl AccessorLayout {
    fn read(json: &Value, index: usize, what: &str) -> Result<Self> {
        let accessor = &json["accessors"][index];
        if accessor.is_null() {
            return Err(GlbExportError::Malformed(format!(
                "{what} accessor {index} does not exist"
            )));
        }
        if accessor["componentType"].as_u64() != Some(COMPONENT_F32)
            || accessor["type"].as_str() != Some("VEC3")
            || accessor["normalized"].as_bool() == Some(true)
        {
            return Err(GlbExportError::Unsupported(format!(
                "{what} values are not stored as float VEC3"
            )));
        }
        if accessor.get("sparse").is_some() {
            return Err(GlbExportError::Unsupported(format!(
                "sparse {what} accessor"
            )));
        }
        let view_index = accessor["bufferView"].as_u64().ok_or_else(|| {
            GlbExportError::Unsupported(format!("compressed or empty {what} accessor"))
        })?;
        let view = &json["bufferViews"][view_index as usize];
        if view["buffer"].as_u64() != Some(0) {
            return Err(GlbExportError::Unsupported(format!(
                "{what} values are outside the GLB buffer"
            )));
        }
        let field = |v: &Value| v.as_u64().unwrap_or(0) as usize;
        Ok(Self {
            offset: field(&view["byteOffset"]) + field(&accessor["byteOffset"]),
            stride: view["byteStride"].as_u64().unwrap_or(12) as usize,
            count: field(&accessor["count"]),
        })
    }
}

// --- Animation ---------------------------------------------------------------

/// Static node hierarchy of the default scene.
struct NodeTree {
    local: Vec<Mat4>,
    parent: Vec<Option<usize>>,
    /// Reachable nodes, parents before children.
    order: Vec<usize>,
    world: Vec<Mat4>,
}

impl NodeTree {
    fn read(json: &Value) -> Result<Self> {
        let nodes = json["nodes"].as_array().cloned().unwrap_or_default();
        let mut local = Vec::with_capacity(nodes.len());
        let mut parent = vec![None; nodes.len()];
        for (index, node) in nodes.iter().enumerate() {
            local.push(node_local_matrix(node, index)?);
            for child in node["children"].as_array().into_iter().flatten() {
                let child = child
                    .as_u64()
                    .map(|c| c as usize)
                    .filter(|&c| c < nodes.len());
                let child = child.ok_or_else(|| {
                    GlbExportError::Malformed(format!("node {index} has an invalid child"))
                })?;
                parent[child] = Some(index);
            }
        }
        let scene = json["scene"].as_u64().unwrap_or(0) as usize;
        let roots: Vec<usize> = match json["scenes"][scene]["nodes"].as_array() {
            Some(roots) => roots
                .iter()
                .filter_map(|r| r.as_u64().map(|r| r as usize))
                .filter(|&r| r < nodes.len())
                .collect(),
            None => (0..nodes.len()).filter(|&n| parent[n].is_none()).collect(),
        };
        let mut order = Vec::new();
        let mut seen = HashSet::new();
        let mut stack: Vec<usize> = roots.into_iter().rev().collect();
        while let Some(node) = stack.pop() {
            if !seen.insert(node) {
                continue;
            }
            order.push(node);
            let children = nodes[node]["children"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            for child in children.iter().rev().filter_map(Value::as_u64) {
                stack.push(child as usize);
            }
        }
        let mut world = vec![Mat4::IDENTITY; nodes.len()];
        for &node in &order {
            let parent_world = parent[node].map_or(Mat4::IDENTITY, |p| world[p]);
            world[node] = parent_world * local[node];
        }
        Ok(Self {
            local,
            parent,
            order,
            world,
        })
    }
}

fn node_local_matrix(node: &Value, index: usize) -> Result<Mat4> {
    let floats = |key: &str, len: usize| -> Result<Option<Vec<f32>>> {
        match node.get(key) {
            None => Ok(None),
            Some(v) => {
                let values: Option<Vec<f32>> = v
                    .as_array()
                    .map(|a| a.iter().map(|x| x.as_f64().map(|f| f as f32)).collect())
                    .unwrap_or(None);
                match values {
                    Some(values) if values.len() == len => Ok(Some(values)),
                    _ => Err(GlbExportError::Malformed(format!(
                        "node {index} has an invalid {key}"
                    ))),
                }
            }
        }
    };
    if let Some(m) = floats("matrix", 16)? {
        return Ok(Mat4::from_cols_slice(&m));
    }
    let t = floats("translation", 3)?.map_or(Vec3::ZERO, |v| Vec3::from_slice(&v));
    let r = floats("rotation", 4)?.map_or(Quat::IDENTITY, |v| Quat::from_slice(&v));
    let s = floats("scale", 3)?.map_or(Vec3::ONE, |v| Vec3::from_slice(&v));
    Ok(Mat4::from_scale_rotation_translation(s, r, t))
}

fn matrix_tolerance(m: &Mat4) -> f32 {
    let largest = m
        .to_cols_array()
        .iter()
        .fold(1.0f32, |acc, v| acc.max(v.abs()));
    1e-4 * largest
}

/// Split a matrix into glTF TRS, failing when it has shear or is singular.
fn decompose(m: &Mat4) -> Option<(Vec3, Quat, Vec3)> {
    if !m.is_finite() || m.determinant().abs() <= f32::EPSILON * matrix_tolerance(m) {
        return None;
    }
    let (s, r, t) = m.to_scale_rotation_translation();
    let r = r.normalize();
    let back = Mat4::from_scale_rotation_translation(s, r, t);
    back.abs_diff_eq(*m, matrix_tolerance(m))
        .then_some((t, r, s))
}

fn write_animations(
    json: &mut Value,
    bin: &mut Vec<u8>,
    parts: &[ModelPart],
    animations: &[PartAnimation],
    extra_locals: &[HashMap<usize, Vec<Mat4>>],
) -> Result<()> {
    let tree = NodeTree::read(json)?;
    let mut part_of_node: HashMap<usize, usize> = HashMap::new();
    for (index, part) in parts.iter().enumerate() {
        if let Some(node) = part.node {
            if node >= tree.local.len() {
                return Err(GlbExportError::Malformed(format!(
                    "part '{}' refers to node {node}, which the file doesn't have",
                    part.name
                )));
            }
            part_of_node.insert(node, index);
        }
    }

    let mut animated_nodes: HashSet<usize> = HashSet::new();
    for (clip_index, clip) in animations.iter().enumerate() {
        let clip_name = if clip.name.trim().is_empty() {
            format!("clip_{clip_index}")
        } else {
            clip.name.clone()
        };
        let invalid = |reason: String| GlbExportError::InvalidAnimation {
            clip: clip_name.clone(),
            reason,
        };
        validate_clip(clip, parts.len()).map_err(invalid)?;

        // Per sample, per part node: the node-local matrix that makes the
        // node's world equal `motion * rest world`.
        let mut locals: HashMap<usize, Vec<Mat4>> = HashMap::new();
        for sample in &clip.part_matrices {
            for (part, motion) in parts.iter().zip(sample) {
                let moves = !motion.abs_diff_eq(Mat4::IDENTITY, 1e-6);
                if moves && part.skinned {
                    return Err(invalid(format!(
                        "part '{}' is skinned; it follows its skeleton and can't be \
                         moved as a rigid part",
                        part.name
                    )));
                }
                if moves && part.node.is_none() {
                    return Err(invalid(format!(
                        "part '{}' is not in the scene graph, so it can't be animated",
                        part.name
                    )));
                }
            }
            let mut world = tree.world.clone();
            for &node in &tree.order {
                let parent_world = tree.parent[node].map_or(Mat4::IDENTITY, |p| world[p]);
                world[node] = match part_of_node.get(&node) {
                    Some(&part) if !parts[part].skinned => sample[part] * tree.world[node],
                    _ => parent_world * tree.local[node],
                };
                if part_of_node.contains_key(&node) {
                    let local = parent_world.inverse() * world[node];
                    locals.entry(node).or_default().push(local);
                }
            }
        }

        if let Some(extra) = extra_locals.get(clip_index) {
            for (&node, samples) in extra {
                locals.insert(node, samples.clone());
            }
        }
        let mut nodes: Vec<usize> = locals
            .iter()
            .filter(|(&node, samples)| {
                let rest = tree.local[node];
                samples
                    .iter()
                    .any(|m| !m.abs_diff_eq(rest, matrix_tolerance(&rest)))
            })
            .map(|(&node, _)| node)
            .collect();
        nodes.sort_unstable();
        if nodes.is_empty() {
            continue;
        }

        let times_accessor = append_accessor(json, bin, &clip.times, "SCALAR", true);
        let mut samplers = Vec::new();
        let mut channels = Vec::new();
        for node in nodes {
            let mut translations = Vec::new();
            let mut rotations = Vec::new();
            let mut scales = Vec::new();
            let mut previous = Quat::IDENTITY;
            for (sample, m) in locals[&node].iter().enumerate() {
                let (t, mut r, s) = decompose(m).ok_or_else(|| {
                    invalid(format!(
                        "at {}s node {node} (part '{}') would need a shear or a zero \
                         scale, which glTF translation/rotation/scale can't express; \
                         its parents' scale is probably non-uniform",
                        clip.times[sample],
                        part_of_node
                            .get(&node)
                            .map_or("a generated joint", |&p| parts[p].name.as_str())
                    ))
                })?;
                if sample > 0 && previous.dot(r) < 0.0 {
                    r = -r;
                }
                previous = r;
                translations.extend(t.to_array());
                rotations.extend(r.to_array());
                scales.extend(s.to_array());
            }
            for (path, values, kind) in [
                ("translation", translations, "VEC3"),
                ("rotation", rotations, "VEC4"),
                ("scale", scales, "VEC3"),
            ] {
                let output = append_accessor(json, bin, &values, kind, false);
                channels.push(json!({
                    "sampler": samplers.len(),
                    "target": { "node": node, "path": path }
                }));
                samplers.push(json!({
                    "input": times_accessor,
                    "output": output,
                    "interpolation": "LINEAR"
                }));
            }
            animated_nodes.insert(node);
        }
        push(
            json,
            "animations",
            json!({
                "name": clip_name,
                "channels": channels,
                "samplers": samplers,
                "extras": { "openstage": { "looping": clip.looping } }
            }),
        );
    }

    // A node targeted by animation must not use `matrix`.
    for node in animated_nodes {
        let entry = &mut json["nodes"][node];
        if entry.get("matrix").is_none() {
            continue;
        }
        let (t, r, s) = decompose(&tree.local[node]).ok_or_else(|| {
            GlbExportError::Unsupported(format!(
                "node {node} has a matrix with shear, so it can't be animated"
            ))
        })?;
        let object = entry.as_object_mut().expect("node is an object");
        object.remove("matrix");
        object.insert("translation".into(), json!(t.to_array()));
        object.insert("rotation".into(), json!(r.to_array()));
        object.insert("scale".into(), json!(s.to_array()));
    }

    if json["buffers"].as_array().is_none_or(Vec::is_empty) {
        json["buffers"] = json!([{}]);
    }
    json["buffers"][0]["byteLength"] = json!(bin.len());
    Ok(())
}

// --- Segmented models: generated joints and skins -------------------------

const COMPONENT_U16: u64 = 5123;

/// One animatable part of a segmented model, in palette order.
#[derive(Debug, Clone, PartialEq)]
pub struct RigJoint {
    pub name: String,
    /// Index (into [`RigExport::parts`]) of the part it rides on.
    pub parent: Option<usize>,
    /// Model-space pivot; the part's joint sits there at rest.
    pub pivot: Vec3,
    /// Loader mesh-part index when this part is a whole mesh part (its
    /// vertices that no segment took).
    pub mesh_part: Option<usize>,
    /// Loader mesh-part index the part's vertices live in.
    pub source: usize,
    /// Seam blend width it was segmented with (kept in the joint's extras).
    pub blend_width: f32,
}

/// What [`export_glb_with_rig`] needs to write a segmented model.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RigExport {
    /// Animatable parts in palette order: mesh parts first, then segments.
    pub parts: Vec<RigJoint>,
    /// Per merged vertex: palette slots (rig part index + 1).
    pub joints: Vec<[u16; 4]>,
    /// Per merged vertex: weights (sum 1).
    pub weights: Vec<[f32; 4]>,
    /// Loader mesh parts written as skinned meshes (the segmented ones).
    pub skinned_mesh_parts: Vec<usize>,
}

struct BuiltRig {
    /// Rig part → its joint node.
    joint_node: HashMap<usize, usize>,
    /// Rig part → the rig part whose joint is its joint's parent.
    joint_parent: HashMap<usize, Option<usize>>,
    /// Joint nodes an earlier export generated (their old clips are stale).
    replaced_joints: HashSet<usize>,
}

fn openstage_part_of(node: &Value) -> Option<String> {
    let o = &node["extras"]["openstage"];
    if o["joint"].as_bool() == Some(true) {
        o["part"].as_str().map(str::to_string)
    } else {
        None
    }
}

fn detach(json: &mut Value, node: usize) {
    if let Some(nodes) = json["nodes"].as_array_mut() {
        for n in nodes.iter_mut() {
            if let Some(children) = n.get_mut("children").and_then(Value::as_array_mut) {
                children.retain(|c| c.as_u64() != Some(node as u64));
            }
        }
        for n in nodes.iter_mut() {
            let empty = n
                .get("children")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty);
            if empty {
                n.as_object_mut().map(|o| o.remove("children"));
            }
        }
    }
    if let Some(scenes) = json["scenes"].as_array_mut() {
        for scene in scenes {
            if let Some(roots) = scene.get_mut("nodes").and_then(Value::as_array_mut) {
                roots.retain(|c| c.as_u64() != Some(node as u64));
            }
        }
    }
}

fn add_child(json: &mut Value, parent: Option<usize>, child: usize) {
    match parent {
        Some(p) => {
            let node = &mut json["nodes"][p];
            if !node["children"].is_array() {
                node["children"] = json!([]);
            }
            node["children"]
                .as_array_mut()
                .expect("array")
                .push(json!(child));
        }
        None => {
            let scene = json["scene"].as_u64().unwrap_or(0) as usize;
            if !json["scenes"].is_array() {
                json["scenes"] = json!([{ "nodes": [] }]);
            }
            let scene_value = &mut json["scenes"][scene];
            if !scene_value["nodes"].is_array() {
                scene_value["nodes"] = json!([]);
            }
            scene_value["nodes"]
                .as_array_mut()
                .expect("array")
                .push(json!(child));
        }
    }
}

fn append_u16_accessor(json: &mut Value, bin: &mut Vec<u8>, values: &[u16], kind: &str) -> usize {
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let offset = bin.len();
    bin.extend(values.iter().flat_map(|v| v.to_le_bytes()));
    let view = push(
        json,
        "bufferViews",
        json!({ "buffer": 0, "byteOffset": offset, "byteLength": values.len() * 2 }),
    );
    push(
        json,
        "accessors",
        json!({
            "bufferView": view,
            "componentType": COMPONENT_U16,
            "count": values.len() / 4,
            "type": kind
        }),
    )
}

/// Generate joints, skins and skin attributes for the segmented mesh parts.
fn write_rig(
    json: &mut Value,
    bin: &mut Vec<u8>,
    parts: &[ModelPart],
    rig: &RigExport,
) -> Result<BuiltRig> {
    let vertex_count = parts
        .iter()
        .flat_map(|p| &p.primitives)
        .map(|s| s.vertex_start + s.vertex_count)
        .max()
        .unwrap_or(0);
    if rig.joints.len() != vertex_count || rig.weights.len() != vertex_count {
        return Err(GlbExportError::VertexCountMismatch {
            file: vertex_count,
            edited: rig.joints.len().min(rig.weights.len()),
        });
    }
    if rig.parts.len() + 1 > 64 {
        return Err(GlbExportError::Unsupported(
            "more than 63 animatable parts".into(),
        ));
    }
    for (k, p) in rig.parts.iter().enumerate() {
        if !p.pivot.is_finite() || p.parent.is_some_and(|q| q >= rig.parts.len() || q == k) {
            return Err(GlbExportError::Unsupported(format!(
                "rig part '{}' has a bad pivot or parent",
                p.name
            )));
        }
    }
    let node_count = json["nodes"].as_array().map_or(0, Vec::len);
    for &i in &rig.skinned_mesh_parts {
        let part = parts.get(i).ok_or_else(|| {
            GlbExportError::Unsupported(format!("skinned mesh part {i} does not exist"))
        })?;
        let node = part.node.filter(|&n| n < node_count).ok_or_else(|| {
            GlbExportError::Unsupported(format!("part '{}' is not in the scene graph", part.name))
        })?;
        let shared = json["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .enumerate()
            .any(|(n, v)| n != node && v["mesh"].as_u64() == Some(part.mesh as u64));
        if shared {
            return Err(GlbExportError::Unsupported(format!(
                "the mesh of '{}' is drawn by several nodes; a segmented mesh must be used once",
                part.name
            )));
        }
    }

    // Joints of earlier exports, by part name; detach them for rebuilding.
    let mut existing: HashMap<String, usize> = HashMap::new();
    let mut replaced_joints = HashSet::new();
    for (n, node) in json["nodes"].as_array().expect("nodes").iter().enumerate() {
        if let Some(name) = openstage_part_of(node) {
            existing.entry(name).or_insert(n);
            replaced_joints.insert(n);
        }
    }
    for &n in &replaced_joints {
        detach(json, n);
    }

    let exported: Vec<usize> = (0..rig.parts.len())
        .filter(|&k| rig.skinned_mesh_parts.contains(&rig.parts[k].source))
        .collect();
    let mut joint_node: HashMap<usize, usize> = HashMap::new();
    for &k in &exported {
        let node = match existing.get(&rig.parts[k].name) {
            Some(&n) => n,
            None => push(json, "nodes", json!({})),
        };
        joint_node.insert(k, node);
    }
    let mut joint_parent: HashMap<usize, Option<usize>> = HashMap::new();
    for &k in &exported {
        let mut cursor = rig.parts[k].parent;
        let mut steps = 0;
        while let Some(p) = cursor {
            if joint_node.contains_key(&p) || steps > rig.parts.len() {
                break;
            }
            cursor = rig.parts[p].parent;
            steps += 1;
        }
        joint_parent.insert(k, cursor.filter(|p| joint_node.contains_key(p)));
    }
    for &k in &exported {
        let part = &rig.parts[k];
        let parent = joint_parent[&k];
        let local = part.pivot - parent.map_or(Vec3::ZERO, |p| rig.parts[p].pivot);
        let node = joint_node[&k];
        json["nodes"][node] = json!({
            "name": part.name,
            "translation": local.to_array(),
            "extras": { "openstage": {
                "joint": true,
                "part": part.name,
                "meshPart": part.mesh_part.is_some(),
                "pivot": part.pivot.to_array(),
                "blendWidth": part.blend_width
            } }
        });
    }
    for &k in &exported {
        add_child(
            json,
            joint_parent[&k].map(|p| joint_node[&p]),
            joint_node[&k],
        );
    }

    for &i in &rig.skinned_mesh_parts {
        let part = &parts[i];
        let node = part.node.expect("checked above");
        let members: Vec<usize> = exported
            .iter()
            .copied()
            .filter(|&k| rig.parts[k].source == i)
            .collect();
        let own = members
            .iter()
            .position(|&k| rig.parts[k].mesh_part == Some(i))
            .unwrap_or(0);
        let ibm: Vec<f32> = members
            .iter()
            .flat_map(|&k| {
                (Mat4::from_translation(-rig.parts[k].pivot) * part.world).to_cols_array()
            })
            .collect();
        let ibm_accessor = append_accessor(json, bin, &ibm, "MAT4", false);
        let skin = json!({
            "joints": members.iter().map(|k| joint_node[k]).collect::<Vec<_>>(),
            "inverseBindMatrices": ibm_accessor,
            "extras": { "openstage": { "rig": true } }
        });
        let reuse = json["nodes"][node]["skin"]
            .as_u64()
            .map(|s| s as usize)
            .filter(|&s| json["skins"][s]["extras"]["openstage"]["rig"].as_bool() == Some(true));
        let skin_index = match reuse {
            Some(s) => {
                json["skins"][s] = skin;
                s
            }
            None => push(json, "skins", skin),
        };
        json["nodes"][node]["skin"] = json!(skin_index);

        let slot_to_joint: HashMap<u16, u16> = members
            .iter()
            .enumerate()
            .map(|(j, &k)| ((k + 1) as u16, j as u16))
            .collect();
        for span in &part.primitives {
            let mut joints: Vec<u16> = Vec::with_capacity(span.vertex_count * 4);
            let mut weights: Vec<f32> = Vec::with_capacity(span.vertex_count * 4);
            for v in span.vertex_range() {
                let mut j = [0u16; 4];
                let mut w = [0f32; 4];
                let mut sum = 0.0;
                for c in 0..4 {
                    let weight = rig.weights[v][c];
                    if weight > 0.0 {
                        if let Some(&joint) = slot_to_joint.get(&rig.joints[v][c]) {
                            j[c] = joint;
                            w[c] = weight;
                            sum += weight;
                        }
                    }
                }
                if sum <= 1e-6 {
                    j = [own as u16, 0, 0, 0];
                    w = [1.0, 0.0, 0.0, 0.0];
                } else {
                    for x in &mut w {
                        *x /= sum;
                    }
                }
                joints.extend(j);
                weights.extend(w);
            }
            let joints_accessor = append_u16_accessor(json, bin, &joints, "VEC4");
            let weights_accessor = append_accessor(json, bin, &weights, "VEC4", false);
            let mesh = &mut json["meshes"][part.mesh]["primitives"];
            let Some(primitives) = mesh.as_array_mut() else {
                return Err(GlbExportError::Malformed(format!(
                    "mesh {} has no primitives",
                    part.mesh
                )));
            };
            let mut found = false;
            for primitive in primitives.iter_mut() {
                if primitive["attributes"]["POSITION"].as_u64()
                    == Some(span.position_accessor as u64)
                {
                    primitive["attributes"]["JOINTS_0"] = json!(joints_accessor);
                    primitive["attributes"]["WEIGHTS_0"] = json!(weights_accessor);
                    found = true;
                }
            }
            if !found {
                return Err(GlbExportError::Malformed(format!(
                    "no primitive of mesh {} uses POSITION accessor {}",
                    part.mesh, span.position_accessor
                )));
            }
        }
    }
    Ok(BuiltRig {
        joint_node,
        joint_parent,
        replaced_joints,
    })
}

/// Drop earlier clips that only moved joints this export regenerates (the
/// app re-imported them as part clips and is writing them again).
fn remove_replaced_animations(json: &mut Value, replaced: &HashSet<usize>) {
    if replaced.is_empty() {
        return;
    }
    if let Some(animations) = json["animations"].as_array_mut() {
        animations.retain(|a| {
            let channels = a["channels"].as_array().cloned().unwrap_or_default();
            channels.is_empty()
                || !channels.iter().all(|c| {
                    c["target"]["node"]
                        .as_u64()
                        .is_some_and(|n| replaced.contains(&(n as usize)))
                })
        });
        if animations.is_empty() {
            json.as_object_mut().map(|o| o.remove("animations"));
        }
    }
}

/// Per clip: joint node → local matrix per sample.
fn joint_locals(
    _json: &Value,
    rig: &RigExport,
    built: &BuiltRig,
    animations: &[PartAnimation],
) -> Result<Vec<HashMap<usize, Vec<Mat4>>>> {
    let mut out = Vec::with_capacity(animations.len());
    for clip in animations {
        let mut locals: HashMap<usize, Vec<Mat4>> = HashMap::new();
        for sample in &clip.part_matrices {
            if sample.len() != rig.parts.len() {
                return Err(GlbExportError::InvalidAnimation {
                    clip: clip.name.clone(),
                    reason: format!(
                        "{} matrices for {} rig parts",
                        sample.len(),
                        rig.parts.len()
                    ),
                });
            }
            let world = |k: usize| sample[k] * Mat4::from_translation(rig.parts[k].pivot);
            for (&k, &node) in &built.joint_node {
                let parent = built.joint_parent[&k].map_or(Mat4::IDENTITY, world);
                locals
                    .entry(node)
                    .or_default()
                    .push(parent.inverse() * world(k));
            }
        }
        out.push(locals);
    }
    Ok(out)
}

fn validate_clip(clip: &PartAnimation, part_count: usize) -> std::result::Result<(), String> {
    if clip.times.is_empty() {
        return Err("it has no samples".into());
    }
    if clip.part_matrices.len() != clip.times.len() {
        return Err(format!(
            "{} sample times but {} sets of part matrices",
            clip.times.len(),
            clip.part_matrices.len()
        ));
    }
    let mut previous: Option<f32> = None;
    for &time in &clip.times {
        if !time.is_finite() || time < 0.0 || previous.is_some_and(|p| time <= p) {
            return Err("sample times must be finite, >= 0 and strictly increasing".into());
        }
        previous = Some(time);
    }
    for (sample, matrices) in clip.part_matrices.iter().enumerate() {
        if matrices.len() != part_count {
            return Err(format!(
                "sample {sample} has {} matrices for {part_count} parts",
                matrices.len()
            ));
        }
        if !matrices.iter().all(Mat4::is_finite) {
            return Err(format!("sample {sample} has a non-finite matrix"));
        }
    }
    Ok(())
}

fn push(json: &mut Value, key: &str, value: Value) -> usize {
    if !json[key].is_array() {
        json[key] = json!([]);
    }
    let array = json[key].as_array_mut().expect("just made an array");
    array.push(value);
    array.len() - 1
}

/// Append float data to the binary chunk with its own bufferView and
/// accessor; returns the accessor index.
fn append_accessor(
    json: &mut Value,
    bin: &mut Vec<u8>,
    values: &[f32],
    kind: &str,
    with_bounds: bool,
) -> usize {
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let offset = bin.len();
    bin.extend(values.iter().flat_map(|v| v.to_le_bytes()));
    let view = push(
        json,
        "bufferViews",
        json!({ "buffer": 0, "byteOffset": offset, "byteLength": values.len() * 4 }),
    );
    let width = match kind {
        "SCALAR" => 1,
        "VEC3" => 3,
        "MAT4" => 16,
        _ => 4,
    };
    let mut accessor = json!({
        "bufferView": view,
        "componentType": COMPONENT_F32,
        "count": values.len() / width,
        "type": kind
    });
    if with_bounds {
        let min = values.iter().copied().fold(f32::INFINITY, f32::min);
        let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        accessor["min"] = json!([min]);
        accessor["max"] = json!([max]);
    }
    push(json, "accessors", accessor)
}

// --- GLB container -----------------------------------------------------------

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| GlbExportError::Malformed("unexpected end of file".into()))
}

fn read_vec3(bin: &[u8], offset: usize) -> Result<[f32; 3]> {
    let mut out = [0.0; 3];
    for (axis, value) in out.iter_mut().enumerate() {
        *value = f32::from_bits(read_u32(bin, offset + axis * 4)?);
    }
    Ok(out)
}

fn write_vec3(bin: &mut [u8], offset: usize, value: [f32; 3]) -> Result<()> {
    let slot = bin
        .get_mut(offset..offset + 12)
        .ok_or_else(|| GlbExportError::Malformed("accessor is out of bounds".into()))?;
    for (chunk, component) in slot.chunks_exact_mut(4).zip(value) {
        chunk.copy_from_slice(&component.to_le_bytes());
    }
    Ok(())
}

/// Split a GLB into its parsed JSON chunk and binary chunk.
fn split_glb(source: &[u8]) -> Result<(Value, &[u8])> {
    if source.len() < 12 || read_u32(source, 0)? != GLB_MAGIC {
        return Err(GlbExportError::NotGlb);
    }
    let mut json = None;
    let mut bin: &[u8] = &[];
    let mut offset = 12;
    while offset + 8 <= source.len() {
        let length = read_u32(source, offset)? as usize;
        let kind = read_u32(source, offset + 4)?;
        let data = source
            .get(offset + 8..offset + 8 + length)
            .ok_or_else(|| GlbExportError::Malformed("chunk is truncated".into()))?;
        match kind {
            CHUNK_JSON => {
                json = Some(
                    serde_json::from_slice(data)
                        .map_err(|e| GlbExportError::Malformed(e.to_string()))?,
                );
            }
            CHUNK_BIN => bin = data,
            _ => {}
        }
        offset += 8 + length;
    }
    let json = json.ok_or_else(|| GlbExportError::Malformed("no JSON chunk".into()))?;
    Ok((json, bin))
}

fn join_glb(json: &Value, bin: &[u8]) -> Result<Vec<u8>> {
    let mut json_bytes =
        serde_json::to_vec(json).map_err(|e| GlbExportError::Malformed(e.to_string()))?;
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin = bin.to_vec();
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    for (kind, data) in [(CHUNK_JSON, &json_bytes), (CHUNK_BIN, &bin)] {
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(data);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use animation::PrimitiveSpan;

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    const ORIGINAL: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];

    /// One triangle mesh whose positions are interleaved with an extra float
    /// (stride 16). `nodes` are the scene's root nodes, each instancing mesh 0
    /// `primitives` times.
    fn fixture(primitives: usize, nodes: Value) -> Vec<u8> {
        let mut bin = Vec::new();
        for (p, extra) in ORIGINAL.iter().zip([11.0, 22.0, 33.0]) {
            bin.extend(floats(p));
            bin.extend(floats(&[extra]));
        }
        let primitive = json!({ "attributes": { "POSITION": 0 } });
        let roots: Vec<usize> = (0..nodes.as_array().unwrap().len()).collect();
        let json = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": roots }],
            "nodes": nodes,
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteLength": bin.len(), "byteStride": 16 }],
            "accessors": [{
                "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]
            }],
            "materials": [{ "name": "keep me" }],
            "meshes": [{ "primitives": vec![primitive; primitives] }]
        });
        join_glb(&json, &bin).unwrap()
    }

    /// Parts as the loader would produce them for `fixture`.
    fn make_parts(primitives: usize, worlds: &[Mat4]) -> Vec<ModelPart> {
        let mut next = 0;
        worlds
            .iter()
            .enumerate()
            .map(|(node, world)| {
                let start = next;
                let spans = (0..primitives)
                    .map(|_| {
                        let span = PrimitiveSpan {
                            position_accessor: 0,
                            normal_accessor: None,
                            vertex_start: next,
                            vertex_count: 3,
                        };
                        next += 3;
                        span
                    })
                    .collect();
                ModelPart {
                    name: format!("part{node}"),
                    node: Some(node),
                    mesh: 0,
                    vertex_range: start..next,
                    world: *world,
                    skinned: false,
                    bounds_min: Vec3::ZERO,
                    bounds_max: Vec3::ONE,
                    primitives: spans,
                }
            })
            .collect()
    }

    fn baked(parts: &[ModelPart]) -> Vec<[f32; 3]> {
        parts
            .iter()
            .flat_map(|p| {
                p.primitives
                    .iter()
                    .flat_map(move |_| ORIGINAL.map(|v| p.bake_position(v)))
            })
            .collect()
    }

    fn plain_node() -> Value {
        json!([{ "mesh": 0 }])
    }

    #[test]
    fn moved_vertex_is_written_and_everything_else_is_kept() {
        let parts = make_parts(1, &[Mat4::IDENTITY]);
        let mut edited = ORIGINAL;
        edited[1] = [3.0, -2.0, 0.5];
        let source = fixture(1, plain_node());
        let out = export_glb(&source, &parts, &edited, None, &[]).unwrap();

        let (json, bin) = split_glb(&out).unwrap();
        assert_eq!(read_vec3(bin, 16).unwrap(), [3.0, -2.0, 0.5]);
        assert_eq!(read_vec3(bin, 0).unwrap(), [0.0, 0.0, 0.0]);
        // The interleaved neighbour attribute survives.
        assert_eq!(f32::from_bits(read_u32(bin, 28).unwrap()), 22.0);
        assert_eq!(json["materials"][0]["name"], "keep me");
        assert_eq!(json["accessors"][0]["min"], json!([0.0, -2.0, 0.0]));
        assert_eq!(json["accessors"][0]["max"], json!([3.0, 1.0, 0.5]));
        assert_eq!(read_u32(&out, 8).unwrap() as usize, out.len());
    }

    #[test]
    fn unedited_export_reproduces_the_source() {
        let world = Mat4::from_scale_rotation_translation(
            Vec3::splat(0.3),
            Quat::from_rotation_x(1.0),
            Vec3::new(1.0, 2.0, 3.0),
        );
        let parts = make_parts(1, &[world]);
        let source = fixture(1, json!([{ "mesh": 0 }]));
        let out = export_glb(&source, &parts, &baked(&parts), None, &[]).unwrap();
        assert_eq!(split_glb(&out).unwrap().1, split_glb(&source).unwrap().1);
    }

    #[test]
    fn edits_are_written_in_node_local_space() {
        let world = Mat4::from_scale_rotation_translation(
            Vec3::splat(2.0),
            Quat::IDENTITY,
            Vec3::new(10.0, 0.0, 0.0),
        );
        let parts = make_parts(1, &[world]);
        let mut edited = baked(&parts);
        edited[2] = [10.0, 4.0, 0.0]; // local (0, 2, 0)
        let source = fixture(
            1,
            json!([{ "mesh": 0, "translation": [10.0, 0.0, 0.0], "scale": [2.0, 2.0, 2.0] }]),
        );
        let out = export_glb(&source, &parts, &edited, None, &[]).unwrap();
        let (_, bin) = split_glb(&out).unwrap();
        assert_eq!(read_vec3(bin, 32).unwrap(), [0.0, 2.0, 0.0]);
        assert_eq!(read_vec3(bin, 16).unwrap(), [1.0, 0.0, 0.0]);
    }

    #[test]
    fn shared_accessor_keeps_the_edit_from_either_copy() {
        let parts = make_parts(2, &[Mat4::IDENTITY]);
        for edited_copy in [0, 1] {
            let mut edited = [ORIGINAL, ORIGINAL].concat();
            edited[edited_copy * 3 + 2] = [0.0, 5.0, 0.0];
            let out = export_glb(&fixture(2, plain_node()), &parts, &edited, None, &[]).unwrap();
            let (_, bin) = split_glb(&out).unwrap();
            assert_eq!(read_vec3(bin, 32).unwrap(), [0.0, 5.0, 0.0]);
        }
    }

    #[test]
    fn instances_edited_differently_are_rejected() {
        let worlds = [
            Mat4::IDENTITY,
            Mat4::from_translation(Vec3::X * 5.0) * Mat4::from_scale(Vec3::splat(2.0)),
        ];
        let parts = make_parts(1, &worlds);
        let source = fixture(
            1,
            json!([{ "mesh": 0 }, { "mesh": 0, "translation": [5.0, 0.0, 0.0], "scale": [2.0, 2.0, 2.0] }]),
        );
        // The same model-space edit on both copies: different local values.
        let mut edited = baked(&parts);
        for v in &mut edited {
            v[1] += 1.0;
        }
        let err = export_glb(&source, &parts, &edited, None, &[]).unwrap_err();
        assert!(
            matches!(err, GlbExportError::Unsupported(ref m) if m.contains("shared")),
            "{err}"
        );
        // Editing just one copy is fine (the other copy follows in glTF).
        let mut edited = baked(&parts);
        edited[4][1] += 1.0;
        let out = export_glb(&source, &parts, &edited, None, &[]).unwrap();
        assert_eq!(
            read_vec3(split_glb(&out).unwrap().1, 16).unwrap(),
            [1.0, 0.5, 0.0]
        );
    }

    #[test]
    fn wrong_vertex_count_is_rejected() {
        let parts = make_parts(1, &[Mat4::IDENTITY]);
        assert_eq!(
            export_glb(&fixture(1, plain_node()), &parts, &ORIGINAL[..2], None, &[]),
            Err(GlbExportError::VertexCountMismatch { file: 3, edited: 2 })
        );
    }

    #[test]
    fn non_glb_input_is_rejected() {
        assert_eq!(
            export_glb(b"{\"asset\":{}}", &[], &[], None, &[]),
            Err(GlbExportError::NotGlb)
        );
    }

    fn spin_clip(parts: usize, moving: usize) -> PartAnimation {
        let times = vec![0.0, 0.5, 1.0];
        let part_matrices = times
            .iter()
            .map(|t| {
                (0..parts)
                    .map(|p| {
                        if p == moving {
                            Mat4::from_rotation_y(std::f32::consts::TAU * t)
                        } else {
                            Mat4::IDENTITY
                        }
                    })
                    .collect()
            })
            .collect();
        PartAnimation {
            name: "spin".into(),
            looping: false,
            times,
            part_matrices,
        }
    }

    #[test]
    fn animation_targets_the_moving_part_node_with_trs() {
        let worlds = [Mat4::IDENTITY, Mat4::from_translation(Vec3::Y * 3.0)];
        let parts = make_parts(1, &worlds);
        let source = fixture(
            1,
            json!([
                { "mesh": 0 },
                { "mesh": 0, "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,3,0,1] }
            ]),
        );
        let out = export_glb(&source, &parts, &baked(&parts), None, &[spin_clip(2, 1)]).unwrap();
        let (json, bin) = split_glb(&out).unwrap();
        // Geometry untouched; keyframes appended after it.
        assert_eq!(&bin[..48], split_glb(&source).unwrap().1);
        assert_eq!(json["buffers"][0]["byteLength"], json!(bin.len()));

        let animation = &json["animations"][0];
        assert_eq!(animation["name"], "spin");
        let channels = animation["channels"].as_array().unwrap();
        assert_eq!(channels.len(), 3);
        assert!(channels.iter().all(|c| c["target"]["node"] == 1));
        // The animated node switched from matrix to TRS.
        assert!(json["nodes"][1].get("matrix").is_none());
        assert_eq!(json["nodes"][1]["translation"], json!([0.0, 3.0, 0.0]));
        assert!(json["nodes"][0].get("translation").is_none());

        // Rotation keys: continuous (no sign flips) and a half turn at 0.5 s.
        let rotation_sampler = channels
            .iter()
            .find(|c| c["target"]["path"] == "rotation")
            .unwrap()["sampler"]
            .as_u64()
            .unwrap() as usize;
        let output = animation["samplers"][rotation_sampler]["output"]
            .as_u64()
            .unwrap() as usize;
        let accessor = &json["accessors"][output];
        assert_eq!(accessor["count"], 3);
        let view = &json["bufferViews"][accessor["bufferView"].as_u64().unwrap() as usize];
        let offset = view["byteOffset"].as_u64().unwrap() as usize;
        let quats: Vec<Quat> = (0..3)
            .map(|k| {
                let q: Vec<f32> = (0..4)
                    .map(|c| f32::from_bits(read_u32(bin, offset + (k * 4 + c) * 4).unwrap()))
                    .collect();
                Quat::from_slice(&q)
            })
            .collect();
        assert!(quats[0].dot(quats[1]) >= 0.0 && quats[1].dot(quats[2]) >= 0.0);
        assert!(
            quats[1].abs_diff_eq(Quat::from_rotation_y(std::f32::consts::PI), 1e-5)
                || quats[1].abs_diff_eq(-Quat::from_rotation_y(std::f32::consts::PI), 1e-5)
        );

        let times =
            &json["accessors"][animation["samplers"][0]["input"].as_u64().unwrap() as usize];
        assert_eq!(times["min"], json!([0.0]));
        assert_eq!(times["max"], json!([1.0]));
    }

    #[test]
    fn static_clip_adds_no_animation() {
        let parts = make_parts(1, &[Mat4::IDENTITY]);
        let source = fixture(1, plain_node());
        let out = export_glb(&source, &parts, &baked(&parts), None, &[spin_clip(1, 7)]).unwrap();
        assert!(split_glb(&out).unwrap().0.get("animations").is_none());
    }

    #[test]
    fn child_part_counteracts_its_moving_parent() {
        // Node 0 (part 0) has child node 1 (part 1); only part 0 moves, so
        // node 1 needs an animated local that keeps it still.
        let worlds = [Mat4::IDENTITY, Mat4::from_translation(Vec3::X)];
        let parts = make_parts(1, &worlds);
        let source = fixture(
            1,
            json!([{ "mesh": 0, "children": [1] }, { "mesh": 0, "translation": [1.0, 0.0, 0.0] }]),
        );
        // Root list includes node 1 too in `fixture`; drop it.
        let (mut json, bin) = split_glb(&source).unwrap();
        json["scenes"][0]["nodes"] = json!([0]);
        let source = join_glb(&json, bin).unwrap();
        let out = export_glb(&source, &parts, &baked(&parts), None, &[spin_clip(2, 0)]).unwrap();
        let (json, _) = split_glb(&out).unwrap();
        let targets: HashSet<u64> = json["animations"][0]["channels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["target"]["node"].as_u64().unwrap())
            .collect();
        assert_eq!(targets, HashSet::from([0, 1]));
    }

    #[test]
    fn shear_and_bad_clips_are_rejected() {
        // Parent squashed on Y, child part rolling about Z: the child's local would
        // need shear.
        let squash = Mat4::from_scale(Vec3::new(1.0, 0.2, 1.0));
        let parts = make_parts(1, &[squash]);
        let source = fixture(1, json!([{ "children": [1] }, { "mesh": 0 }]));
        let (mut json, bin) = split_glb(&source).unwrap();
        json["nodes"][0]["scale"] = json!([1.0, 0.2, 1.0]);
        json["scenes"][0]["nodes"] = json!([0]);
        let source = join_glb(&json, bin).unwrap();
        let mut parts = parts;
        parts[0].node = Some(1);
        let mut clip = spin_clip(1, 0);
        clip.part_matrices = vec![vec![Mat4::from_rotation_z(0.5)]; 3];
        let err = export_glb(&source, &parts, &baked(&parts), None, &[clip]).unwrap_err();
        assert!(
            matches!(err, GlbExportError::InvalidAnimation { ref reason, .. } if reason.contains("shear")),
            "{err}"
        );

        let parts = make_parts(1, &[Mat4::IDENTITY]);
        let source = fixture(1, plain_node());
        let mut clip = spin_clip(1, 0);
        clip.times = vec![0.0, 0.5, 0.5];
        assert!(matches!(
            export_glb(&source, &parts, &baked(&parts), None, &[clip]),
            Err(GlbExportError::InvalidAnimation { .. })
        ));
        let mut clip = spin_clip(1, 0);
        clip.part_matrices[1].push(Mat4::IDENTITY);
        assert!(matches!(
            export_glb(&source, &parts, &baked(&parts), None, &[clip]),
            Err(GlbExportError::InvalidAnimation { .. })
        ));
        let mut skinned = parts.clone();
        skinned[0].skinned = true;
        let err = export_glb(
            &source,
            &skinned,
            &baked(&skinned),
            None,
            &[spin_clip(1, 0)],
        )
        .unwrap_err();
        assert!(err.to_string().contains("skinned"), "{err}");
    }
}
