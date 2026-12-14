//! Minimal GLB loader.
//!
//! Walks the default scene's node tree and merges every triangle primitive
//! into one vertex/index buffer in *model space*: each static mesh node's
//! world transform is baked into its positions and normals (a mesh used by
//! several nodes is emitted once per node). Skinned primitives are left in
//! bind space, exactly as glTF renders them (it ignores a skinned mesh node's
//! transform).
//!
//! Every mesh node becomes a [`ModelPart`]. Static vertices carry
//! `joints = [slot, 0, 0, 0]`, `weights = [1, 0, 0, 0]` with
//! `slot = part index + 1` (see [`animation::part_palette_slot`]), so a skin
//! palette can move parts independently; without a palette nothing changes.
//!
//! Parsing ([`parse_glb`]) needs no GPU; [`load_glb`] adds the buffer upload.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use animation::{
    model_part, part_palette_slot, AnimationChannel, AnimationClip, BoneIndex, Interpolation,
    Keyframe, ModelPart, PartClip, PartRig, PrimitiveSpan, Skeleton, TransformTrack,
};
use anyhow::{anyhow, bail, Context, Result};
use glam::{Mat4, Quat, Vec3};
use gltf::animation::util::ReadOutputs;
use image::{DynamicImage, RgbImage, RgbaImage};
use tracing::{debug, info, warn};

use crate::mesh::{Mesh, Vertex};

pub struct LoadedGlb {
    pub mesh: Mesh,
    pub base_color_image: Option<DynamicImage>,
    pub skeleton: Option<Skeleton>,
    pub is_skinned: bool,
    pub animation_clips: Vec<AnimationClip>,
    pub warnings: Vec<String>,
    /// Stage 36 — CPU-side merged geometry for Mesh Edit mode. `cpu_positions`
    /// is one entry per vertex (same order as the GPU buffer), in model space;
    /// `cpu_indices` is the triangle index list.
    pub cpu_positions: Vec<[f32; 3]>,
    pub cpu_indices: Vec<u32>,
    /// Stage 37 — per-vertex texture coordinates (parallel to `cpu_positions`),
    /// used to sample the base-colour texture for mesh-part recognition.
    pub cpu_uvs: Vec<[f32; 2]>,
    /// Model-space unit normals, parallel to `cpu_positions`.
    pub cpu_normals: Vec<[f32; 3]>,
    /// One entry per mesh node, in vertex-buffer order.
    pub parts: Vec<ModelPart>,
    /// Segments / pivots / weights from a generic (non-avatar) skin.
    pub rig: PartRig,
    /// Animations that move rigid parts or generic-skin joints.
    pub part_clips: Vec<PartClip>,
}

/// Everything [`load_glb`] produces except the GPU buffers.
pub struct ParsedGlb {
    pub label: String,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub base_color_image: Option<DynamicImage>,
    pub skeleton: Option<Skeleton>,
    pub is_skinned: bool,
    pub animation_clips: Vec<AnimationClip>,
    pub warnings: Vec<String>,
    pub parts: Vec<ModelPart>,
    /// Segments / pivots / weights from a generic (non-avatar) skin, as the
    /// app's `part.segment` would have made them. Default for other files.
    pub rig: PartRig,
    /// glTF animations that move rigid parts or generic-skin joints, as part
    /// clips (avatar skeleton clips stay in `animation_clips`).
    pub part_clips: Vec<PartClip>,
}

impl ParsedGlb {
    /// Upload the merged geometry to the GPU.
    pub fn upload(self, device: &wgpu::Device) -> LoadedGlb {
        let mut mesh = Mesh::from_data(
            device,
            &self.label,
            &self.vertices,
            &self.indices,
            self.is_skinned,
        );
        mesh.rigid_parts = !self.is_skinned && !self.parts.is_empty();
        LoadedGlb {
            mesh,
            base_color_image: self.base_color_image,
            skeleton: self.skeleton,
            is_skinned: self.is_skinned,
            animation_clips: self.animation_clips,
            warnings: self.warnings,
            cpu_positions: crate::mesh::positions_of(&self.vertices),
            cpu_indices: self.indices,
            cpu_uvs: self.vertices.iter().map(|v| v.uv).collect(),
            cpu_normals: self.vertices.iter().map(|v| v.normal).collect(),
            parts: self.parts,
            rig: self.rig,
            part_clips: self.part_clips,
        }
    }
}

/// Load a glTF/GLB file and upload it. See [`parse_glb`].
pub fn load_glb(device: &wgpu::Device, path: &Path) -> Result<LoadedGlb> {
    Ok(parse_glb(path)?.upload(device))
}

/// Parse a glTF/GLB file into merged model-space geometry, parts, optional
/// first base-color texture image, optional skeleton, and load warnings.
pub fn parse_glb(path: &Path) -> Result<ParsedGlb> {
    let (document, buffers, images) =
        gltf::import(path).with_context(|| format!("import {}", path.display()))?;
    let label = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("glb")
        .to_string();
    parse_document(&document, &buffers, &images, label)
        .with_context(|| format!("load {}", path.display()))
}

/// A mesh node to emit: the node (if any), its mesh, and the transform to bake.
struct MeshInstance<'a> {
    node: Option<gltf::Node<'a>>,
    mesh: gltf::Mesh<'a>,
    world: Mat4,
    skinned: bool,
    name: String,
}

fn mesh_has_skin_attributes(mesh: &gltf::Mesh<'_>) -> bool {
    mesh.primitives().any(|p| {
        p.get(&gltf::Semantic::Joints(0)).is_some() || p.get(&gltf::Semantic::Weights(0)).is_some()
    })
}

/// Mesh nodes of the default scene (or the first scene, or every root node),
/// depth first, with their world transforms. Ordered by mesh index (stable),
/// so models whose meshes are each used once keep the document's mesh order.
fn collect_mesh_instances<'a>(document: &'a gltf::Document) -> Vec<MeshInstance<'a>> {
    let mut parent_of: HashMap<usize, usize> = HashMap::new();
    for node in document.nodes() {
        for child in node.children() {
            parent_of.insert(child.index(), node.index());
        }
    }
    let roots: Vec<gltf::Node<'a>> = match document
        .default_scene()
        .or_else(|| document.scenes().next())
    {
        Some(scene) => scene.nodes().collect(),
        None => document
            .nodes()
            .filter(|n| !parent_of.contains_key(&n.index()))
            .collect(),
    };
    let nodes: Vec<gltf::Node<'a>> = document.nodes().collect();

    let mut found: Vec<MeshInstance<'a>> = Vec::new();
    let mut visited: HashSet<usize> = HashSet::new();
    let mut stack: Vec<(gltf::Node<'a>, Mat4)> = roots
        .into_iter()
        .rev()
        .map(|n| (n, Mat4::IDENTITY))
        .collect();
    while let Some((node, parent_world)) = stack.pop() {
        if !visited.insert(node.index()) {
            continue; // malformed: node reachable twice
        }
        let world = parent_world * Mat4::from_cols_array_2d(&node.transform().matrix());
        if let Some(mesh) = node.mesh() {
            let skinned = node.skin().is_some() || mesh_has_skin_attributes(&mesh);
            let parent = parent_of.get(&node.index()).map(|&i| &nodes[i]);
            found.push(MeshInstance {
                name: part_base_name(&node, parent, &mesh),
                world: if skinned { Mat4::IDENTITY } else { world },
                skinned,
                node: Some(node.clone()),
                mesh,
            });
        }
        let children: Vec<_> = node.children().collect();
        for child in children.into_iter().rev() {
            stack.push((child, world));
        }
    }

    if found.is_empty() {
        // No scene references a mesh: fall back to every mesh, untransformed.
        found = document
            .meshes()
            .map(|mesh| MeshInstance {
                name: mesh
                    .name()
                    .filter(|n| !n.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("mesh_{}", mesh.index())),
                skinned: mesh_has_skin_attributes(&mesh),
                world: Mat4::IDENTITY,
                node: None,
                mesh,
            })
            .collect();
    }

    // glTF draws a skinned mesh in bind space whatever node holds it, so a
    // second node instancing it would only duplicate the geometry in place.
    let mut skinned_meshes = HashSet::new();
    found.retain(|m| !m.skinned || skinned_meshes.insert(m.mesh.index()));
    found.sort_by_key(|m| m.mesh.index());
    found
}

/// The parent's name when the parent is a plain grouping node holding just
/// this mesh node (e.g. `blades_0 → Object_6`), else the node's own name, the
/// mesh's name, or `part_<node>`.
fn part_base_name(
    node: &gltf::Node<'_>,
    parent: Option<&gltf::Node<'_>>,
    mesh: &gltf::Mesh<'_>,
) -> String {
    let usable = |name: Option<&str>| {
        name.map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string)
    };
    if let Some(parent) = parent {
        if parent.mesh().is_none() && parent.children().count() == 1 {
            if let Some(name) = usable(parent.name()) {
                return name;
            }
        }
    }
    usable(node.name())
        .or_else(|| usable(mesh.name()))
        .unwrap_or_else(|| format!("part_{}", node.index()))
}

pub(crate) fn unique_name(base: String, taken: &mut HashSet<String>) -> String {
    if taken.insert(base.clone()) {
        return base;
    }
    let mut n = 2;
    loop {
        let candidate = format!("{base}_{n}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

/// Area-weighted smooth vertex normals for an indexed triangle list.
/// Vertices on no (non-degenerate) triangle get +Y.
pub fn compute_vertex_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut sums = vec![Vec3::ZERO; positions.len()];
    for tri in indices.chunks_exact(3) {
        let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        if a >= positions.len() || b >= positions.len() || c >= positions.len() {
            continue;
        }
        let (pa, pb, pc) = (
            Vec3::from(positions[a]),
            Vec3::from(positions[b]),
            Vec3::from(positions[c]),
        );
        let face = (pb - pa).cross(pc - pa);
        if !face.is_finite() {
            continue;
        }
        for i in [a, b, c] {
            sums[i] += face;
        }
    }
    sums.into_iter()
        .map(|n| {
            let n = n.normalize_or_zero();
            if n == Vec3::ZERO {
                [0.0, 1.0, 0.0]
            } else {
                n.into()
            }
        })
        .collect()
}

/// Merge the document's geometry. Pure: no GPU, no file access.
pub fn parse_document(
    document: &gltf::Document,
    buffers: &[gltf::buffer::Data],
    images: &[gltf::image::Data],
    label: String,
) -> Result<ParsedGlb> {
    let mut vertices: Vec<Vertex> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut parts: Vec<ModelPart> = Vec::new();
    let mut taken_names: HashSet<String> = HashSet::new();
    let mut primitive_count = 0usize;
    let mut base_color_image: Option<DynamicImage> = None;
    let mut warnings = Vec::new();
    let nodes = crate::gltf_rig::Nodes::read(document);
    let generic = crate::gltf_rig::find_generic_skin(document, buffers, &nodes)?;
    let skeleton = if generic.is_some() {
        None
    } else {
        Skeleton::from_gltf(document, buffers).context("parse skeleton")?
    };
    // Vertices of generic-skin primitives: (vertex, raw skin joints, weights).
    let mut generic_raw: Vec<(usize, [u32; 4], [f32; 4])> = Vec::new();
    if let Some(skeleton) = skeleton.as_ref() {
        warnings.extend(skeleton.warnings.iter().cloned());
    }
    let joint_count = skeleton.as_ref().map(|s| s.bones.len()).unwrap_or(0);
    let mut mesh_skinning: Option<bool> = None;
    let mut normalized_any_weights = false;
    let mut computed_normals = false;

    for instance in collect_mesh_instances(document) {
        let part_slot = part_palette_slot(parts.len());
        let part_start = vertices.len();
        let mut spans: Vec<PrimitiveSpan> = Vec::new();
        let instance_generic = generic.as_ref().filter(|g| {
            instance
                .node
                .as_ref()
                .and_then(|n| n.skin())
                .is_some_and(|s| s.index() == g.index)
        });
        let bake_world = match instance_generic {
            Some(g) => g.common.unwrap_or(Mat4::IDENTITY),
            None => instance.world,
        };
        let flip_winding = bake_world.determinant() < 0.0;

        for primitive in instance.mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                let msg = format!("skipping non-triangle primitive: {:?}", primitive.mode());
                warn!(mode = ?primitive.mode(), "{msg}");
                warnings.push(msg);
                continue;
            }

            let reader = primitive.reader(|b| Some(&buffers[b.index()]));

            let positions: Vec<[f32; 3]> = reader
                .read_positions()
                .ok_or_else(|| anyhow!("primitive has no POSITION"))?
                .collect();
            let mut local_indices: Vec<u32> = match reader.read_indices() {
                Some(idx) => idx.into_u32().collect(),
                None => (0..positions.len() as u32).collect(),
            };
            let normals: Vec<[f32; 3]> = match reader.read_normals() {
                Some(it) => it.collect(),
                None => {
                    computed_normals = true;
                    compute_vertex_normals(&positions, &local_indices)
                }
            };

            let uvs: Vec<[f32; 2]> = reader
                .read_tex_coords(0)
                .map(|tc| tc.into_f32().collect())
                .unwrap_or_else(|| vec![[0.0, 0.0]; positions.len()]);
            let raw_joints = reader
                .read_joints(0)
                .map(|j| j.into_u16().map(|v| v.map(u32::from)).collect::<Vec<_>>());
            let raw_weights = reader
                .read_weights(0)
                .map(|w| w.into_f32().collect::<Vec<_>>());

            let primitive_is_skinned = match (raw_joints.as_ref(), raw_weights.as_ref()) {
                (Some(_), Some(_)) => true,
                (None, None) => false,
                _ => bail!("primitive has only one of JOINTS_0 / WEIGHTS_0"),
            };
            if let Some(g) = instance_generic {
                let (Some(joints), Some(weights)) = (raw_joints.as_ref(), raw_weights.as_ref())
                else {
                    bail!("a mesh bound to a skin has no JOINTS_0 / WEIGHTS_0");
                };
                if joints.len() != positions.len() || weights.len() != positions.len() {
                    bail!("skin attribute count mismatch");
                }
                validate_joint_indices(joints, g.joints.len())?;
                let vbase = vertices.len();
                for (i, (j, w)) in joints.iter().zip(weights).enumerate() {
                    let (w, changed) = normalize_skin_weights(*w)
                        .ok_or_else(|| anyhow!("skinned vertex has zero total weight"))?;
                    normalized_any_weights |= changed;
                    generic_raw.push((vbase + i, *j, w));
                }
            }
            let primitive_is_skinned = primitive_is_skinned && instance_generic.is_none();
            if let Some(previous) = mesh_skinning {
                if previous != primitive_is_skinned {
                    bail!("merged GLB meshes must not mix skinned and static primitives");
                }
            } else {
                mesh_skinning = Some(primitive_is_skinned);
            }
            if primitive_is_skinned && skeleton.is_none() {
                bail!("primitive has skin attributes but the GLB has no valid skeleton");
            }

            if positions.len() != normals.len() || positions.len() != uvs.len() {
                bail!(
                    "attribute count mismatch: pos={} norm={} uv={}",
                    positions.len(),
                    normals.len(),
                    uvs.len()
                );
            }

            let (joints, weights) = if primitive_is_skinned {
                let joints = raw_joints.unwrap();
                let weights = raw_weights.unwrap();
                if joints.len() != positions.len() || weights.len() != positions.len() {
                    bail!(
                        "skin attribute count mismatch: pos={} joints={} weights={}",
                        positions.len(),
                        joints.len(),
                        weights.len()
                    );
                }
                validate_joint_indices(&joints, joint_count)?;
                let mut normalized = Vec::with_capacity(weights.len());
                for weights in weights {
                    let (w, changed) = normalize_skin_weights(weights)
                        .ok_or_else(|| anyhow!("skinned vertex has zero total weight"))?;
                    normalized_any_weights |= changed;
                    normalized.push(w);
                }
                (joints, normalized)
            } else {
                (
                    vec![[part_slot, 0, 0, 0]; positions.len()],
                    vec![[1.0, 0.0, 0.0, 0.0]; positions.len()],
                )
            };

            let vbase = vertices.len() as u32;
            let world = bake_world;
            // A generic skin whose joints disagree at bind time: bake each
            // vertex with its own blended bind matrix.
            let per_vertex: Option<Vec<Mat4>> =
                instance_generic.filter(|g| g.common.is_none()).map(|g| {
                    generic_raw[generic_raw.len() - positions.len()..]
                        .iter()
                        .map(|(_, j, w)| {
                            (0..4).fold(Mat4::ZERO, |m, k| m + g.bind[j[k] as usize] * w[k])
                        })
                        .collect()
                });
            vertices.extend(
                positions
                    .iter()
                    .zip(normals.iter())
                    .zip(uvs.iter())
                    .zip(joints.iter())
                    .zip(weights.iter())
                    .enumerate()
                    .map(|(i, ((((p, n), uv), joints), weights))| {
                        let m = per_vertex.as_ref().map_or(&world, |m| &m[i]);
                        Vertex::skinned(
                            model_part::bake_position(m, *p),
                            model_part::bake_normal(m, *n),
                            *uv,
                            *joints,
                            *weights,
                        )
                    }),
            );

            if flip_winding {
                // A mirroring transform turns counter-clockwise faces
                // clockwise; glTF flips them back, so do we.
                for tri in local_indices.chunks_exact_mut(3) {
                    tri.swap(1, 2);
                }
            }
            indices.extend(local_indices.into_iter().map(|i| i + vbase));

            spans.push(PrimitiveSpan {
                position_accessor: primitive
                    .get(&gltf::Semantic::Positions)
                    .map(|a| a.index())
                    .ok_or_else(|| anyhow!("primitive has no POSITION"))?,
                normal_accessor: primitive.get(&gltf::Semantic::Normals).map(|a| a.index()),
                vertex_start: vbase as usize,
                vertex_count: positions.len(),
            });

            if base_color_image.is_none() {
                if let Some(info) = primitive
                    .material()
                    .pbr_metallic_roughness()
                    .base_color_texture()
                {
                    let img_idx = info.texture().source().index();
                    if let Some(data) = images.get(img_idx) {
                        match gltf_image_to_dynamic(data) {
                            Some(d) => {
                                debug!(
                                    image_index = img_idx,
                                    width = data.width,
                                    height = data.height,
                                    format = ?data.format,
                                    "base color texture extracted"
                                );
                                base_color_image = Some(d);
                            }
                            None => {
                                let msg = format!(
                                    "unsupported texture pixel format {:?}; rendering untextured",
                                    data.format
                                );
                                warn!(format = ?data.format, "{msg}");
                                warnings.push(msg);
                            }
                        }
                    }
                }
            }
            primitive_count += 1;
        }

        if spans.is_empty() {
            continue;
        }
        let mut bounds_min = Vec3::splat(f32::INFINITY);
        let mut bounds_max = Vec3::splat(f32::NEG_INFINITY);
        for v in &vertices[part_start..] {
            bounds_min = bounds_min.min(Vec3::from(v.pos));
            bounds_max = bounds_max.max(Vec3::from(v.pos));
        }
        if part_start == vertices.len() {
            bounds_min = Vec3::ZERO;
            bounds_max = Vec3::ZERO;
        }
        parts.push(ModelPart {
            name: unique_name(instance.name, &mut taken_names),
            node: instance.node.as_ref().map(|n| n.index()),
            mesh: instance.mesh.index(),
            vertex_range: part_start..vertices.len(),
            world: bake_world,
            skinned: instance.skinned && instance_generic.is_none(),
            bounds_min,
            bounds_max,
            primitives: spans,
        });
    }

    if vertices.is_empty() {
        bail!("GLB contains no triangle geometry");
    }
    let is_skinned = mesh_skinning.unwrap_or(false);
    if skeleton.is_some() && !is_skinned {
        bail!("GLB has a skeleton but no JOINTS_0 / WEIGHTS_0 skin attributes");
    }
    if normalized_any_weights {
        warnings.push("one or more skin weights were normalized".to_string());
    }
    if computed_normals {
        warnings.push("one or more primitives had no NORMAL; computed smooth normals".to_string());
    }
    let animation_clips = if let Some(skeleton) = skeleton.as_ref() {
        parse_animation_clips(document, buffers, skeleton, &mut warnings)?
    } else {
        Vec::new()
    };
    let mut rig = PartRig::default();
    let mut drivers: Vec<Option<usize>> = parts
        .iter()
        .map(|p| if p.skinned { None } else { p.node })
        .collect();
    if let Some(g) = generic.as_ref() {
        let mut mapping = crate::gltf_rig::build_rig(
            document,
            &nodes,
            g,
            &parts,
            &mut taken_names,
            &mut warnings,
        );
        let skin = crate::gltf_rig::finish_skin(&mut mapping, &parts, &generic_raw, vertices.len());
        for (v, (j, w)) in vertices.iter_mut().zip(skin) {
            v.joints = j;
            v.weights = w;
        }
        rig = mapping.rig;
        drivers = mapping.drivers;
    }
    let part_clips = if skeleton.is_none() {
        let rig_parts = rig.parts(&parts);
        let list: Vec<(String, Option<usize>)> = rig_parts
            .iter()
            .map(|p| {
                let parent = p
                    .parent
                    .as_ref()
                    .and_then(|n| rig_parts.iter().position(|q| q.name == *n));
                (p.name.clone(), parent)
            })
            .collect();
        crate::gltf_rig::import_part_clips(
            document,
            buffers,
            &nodes,
            &list,
            &drivers,
            &mut warnings,
        )
    } else {
        Vec::new()
    };

    info!(
        label = %label,
        vertices = vertices.len(),
        triangles = indices.len() / 3,
        primitives = primitive_count,
        parts = parts.len(),
        has_texture = base_color_image.is_some(),
        has_skeleton = skeleton.is_some(),
        is_skinned,
        clips = animation_clips.len(),
        "loaded GLB"
    );

    Ok(ParsedGlb {
        label,
        vertices,
        indices,
        base_color_image,
        skeleton,
        is_skinned,
        animation_clips,
        warnings,
        parts,
        rig,
        part_clips,
    })
}

fn parse_animation_clips(
    document: &gltf::Document,
    buffers: &[gltf::buffer::Data],
    skeleton: &Skeleton,
    warnings: &mut Vec<String>,
) -> Result<Vec<AnimationClip>> {
    let bone_by_name: HashMap<&str, BoneIndex> = skeleton
        .bones
        .iter()
        .enumerate()
        .map(|(idx, bone)| (bone.name.as_str(), BoneIndex(idx)))
        .collect();

    let mut clips = Vec::new();
    for (anim_idx, animation) in document.animations().enumerate() {
        let mut by_bone: HashMap<BoneIndex, AnimationChannel> = HashMap::new();
        let mut duration = 0.0_f32;
        let clip_name = animation
            .name()
            .map(str::to_string)
            .unwrap_or_else(|| format!("clip_{anim_idx}"));

        for channel in animation.channels() {
            let target = channel.target();
            let Some(node_name) = target.node().name() else {
                warnings.push(format!(
                    "animation '{clip_name}' targets unnamed node; skipping"
                ));
                continue;
            };
            let Some(&bone) = bone_by_name.get(node_name) else {
                warnings.push(format!(
                    "animation '{clip_name}' targets non-skeleton node '{node_name}'; skipping"
                ));
                continue;
            };
            let interpolation = match channel.sampler().interpolation() {
                gltf::animation::Interpolation::Step => Interpolation::Step,
                gltf::animation::Interpolation::Linear => Interpolation::Linear,
                gltf::animation::Interpolation::CubicSpline => {
                    bail!("animation '{clip_name}' uses unsupported CUBICSPLINE interpolation");
                }
            };
            let reader = channel.reader(|b| Some(&buffers[b.index()]));
            let times: Vec<f32> = reader
                .read_inputs()
                .ok_or_else(|| anyhow!("animation '{clip_name}' channel has no input times"))?
                .collect();
            if times.is_empty() {
                warnings.push(format!(
                    "animation '{clip_name}' has an empty channel; skipping"
                ));
                continue;
            }
            duration = duration.max(*times.last().unwrap());
            let entry = by_bone.entry(bone).or_insert_with(|| AnimationChannel {
                bone,
                translation: None,
                rotation: None,
                scale: None,
            });

            match reader
                .read_outputs()
                .ok_or_else(|| anyhow!("animation '{clip_name}' channel has no outputs"))?
            {
                ReadOutputs::Translations(values) => {
                    let values: Vec<Vec3> = values.map(Vec3::from).collect();
                    ensure_key_count(&clip_name, "translation", times.len(), values.len())?;
                    entry.translation = Some(TransformTrack {
                        bone,
                        interpolation,
                        keys: times
                            .iter()
                            .copied()
                            .zip(values)
                            .map(|(time, value)| Keyframe { time, value })
                            .collect(),
                    });
                }
                ReadOutputs::Rotations(values) => {
                    let values: Vec<Quat> = values
                        .into_f32()
                        .map(|q| Quat::from_xyzw(q[0], q[1], q[2], q[3]).normalize())
                        .collect();
                    ensure_key_count(&clip_name, "rotation", times.len(), values.len())?;
                    entry.rotation = Some(TransformTrack {
                        bone,
                        interpolation,
                        keys: times
                            .iter()
                            .copied()
                            .zip(values)
                            .map(|(time, value)| Keyframe { time, value })
                            .collect(),
                    });
                }
                ReadOutputs::Scales(values) => {
                    let values: Vec<Vec3> = values.map(Vec3::from).collect();
                    ensure_key_count(&clip_name, "scale", times.len(), values.len())?;
                    entry.scale = Some(TransformTrack {
                        bone,
                        interpolation,
                        keys: times
                            .iter()
                            .copied()
                            .zip(values)
                            .map(|(time, value)| Keyframe { time, value })
                            .collect(),
                    });
                }
                ReadOutputs::MorphTargetWeights(_) => {
                    warnings.push(format!(
                        "animation '{clip_name}' contains morph target weights; skipping channel"
                    ));
                }
            }
        }

        let mut channels: Vec<AnimationChannel> = by_bone.into_values().collect();
        channels.sort_by_key(|c| c.bone.0);
        if !channels.is_empty() {
            clips.push(AnimationClip {
                name: clip_name,
                duration,
                channels,
            });
        }
    }

    Ok(clips)
}

fn ensure_key_count(clip: &str, property: &str, inputs: usize, outputs: usize) -> Result<()> {
    if inputs != outputs {
        bail!(
            "animation '{clip}' {property} channel has {inputs} input keys but {outputs} outputs"
        );
    }
    Ok(())
}

pub fn normalize_skin_weights(weights: [f32; 4]) -> Option<([f32; 4], bool)> {
    let sum = weights.iter().sum::<f32>();
    if sum <= 1e-6 {
        return None;
    }
    let changed = (sum - 1.0).abs() > 1e-3;
    if changed {
        Some((
            [
                weights[0] / sum,
                weights[1] / sum,
                weights[2] / sum,
                weights[3] / sum,
            ],
            true,
        ))
    } else {
        Some((weights, false))
    }
}

fn validate_joint_indices(joints: &[[u32; 4]], joint_count: usize) -> Result<()> {
    for joint in joints.iter().flatten() {
        if *joint as usize >= joint_count {
            bail!(
                "JOINTS_0 index {} is outside skeleton joint count {}",
                joint,
                joint_count
            );
        }
    }
    Ok(())
}

fn gltf_image_to_dynamic(data: &gltf::image::Data) -> Option<DynamicImage> {
    match data.format {
        gltf::image::Format::R8G8B8 => {
            RgbImage::from_raw(data.width, data.height, data.pixels.clone())
                .map(DynamicImage::ImageRgb8)
        }
        gltf::image::Format::R8G8B8A8 => {
            RgbaImage::from_raw(data.width, data.height, data.pixels.clone())
                .map(DynamicImage::ImageRgba8)
        }
        gltf::image::Format::R8 => {
            let mut rgb = Vec::with_capacity(data.pixels.len() * 3);
            for &g in &data.pixels {
                rgb.extend_from_slice(&[g, g, g]);
            }
            RgbImage::from_raw(data.width, data.height, rgb).map(DynamicImage::ImageRgb8)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use glam::{Mat4, Vec3};

    use super::{
        compute_vertex_normals, normalize_skin_weights, parse_document, parse_glb, unique_name,
        validate_joint_indices,
    };

    fn body_asset(name: &str) -> PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/processed/avatars/bodies")
            .join(name)
    }

    #[test]
    fn normalizes_non_unit_weights() {
        let (weights, changed) = normalize_skin_weights([2.0, 1.0, 1.0, 0.0]).unwrap();
        assert!(changed);
        assert_eq!(weights, [0.5, 0.25, 0.25, 0.0]);
    }

    #[test]
    fn rejects_zero_weight_sum() {
        assert!(normalize_skin_weights([0.0, 0.0, 0.0, 0.0]).is_none());
    }

    #[test]
    fn rejects_out_of_range_joint_indices() {
        let err = validate_joint_indices(&[[0, 1, 99, 0]], 18).unwrap_err();
        assert!(err.to_string().contains("outside skeleton joint count"));
    }

    #[test]
    fn phase4_rig_fixture_has_skin_attributes() {
        let path = body_asset("phase4_rig.glb");
        let (document, buffers, _) = gltf::import(&path).unwrap();
        let primitive = document
            .meshes()
            .next()
            .unwrap()
            .primitives()
            .next()
            .unwrap();
        let reader = primitive.reader(|buffer| Some(&buffers[buffer.index()]));
        assert!(reader.read_joints(0).is_some());
        assert!(reader.read_weights(0).is_some());
    }

    #[test]
    fn phase4_rig_fixture_has_idle_animation() {
        let path = body_asset("phase4_rig.glb");
        let (document, buffers, _) = gltf::import(&path).unwrap();
        let skeleton = animation::Skeleton::from_gltf(&document, &buffers)
            .unwrap()
            .unwrap();
        let clips =
            super::parse_animation_clips(&document, &buffers, &skeleton, &mut Vec::new()).unwrap();
        assert!(clips.iter().any(|clip| clip.name == "idle"));
        let idle = clips.iter().find(|clip| clip.name == "idle").unwrap();
        assert!((idle.duration - 2.0).abs() < 0.01);
    }

    #[test]
    fn duck_fixture_has_no_skin_attributes() {
        let path = body_asset("duck.glb");
        let (document, buffers, _) = gltf::import(&path).unwrap();
        let primitive = document
            .meshes()
            .next()
            .unwrap()
            .primitives()
            .next()
            .unwrap();
        let reader = primitive.reader(|buffer| Some(&buffers[buffer.index()]));
        assert!(reader.read_joints(0).is_none());
        assert!(reader.read_weights(0).is_none());
    }

    #[test]
    fn helicopter_rotors_sit_at_the_top_and_tail() {
        let parsed = parse_glb(&body_asset("helicopter.glb")).unwrap();
        let names: Vec<&str> = parsed.parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Object_4", "blades_0", "tail_rotor_1"]);
        assert_eq!(
            parsed.parts.iter().map(|p| p.node).collect::<Vec<_>>(),
            [Some(4), Some(6), Some(8)]
        );
        let [body, blades, tail] = [&parsed.parts[0], &parsed.parts[1], &parsed.parts[2]];
        assert!(!parsed.is_skinned);
        assert!(parsed.parts.iter().all(|p| !p.skinned));

        // The two root matrices cancel: the fuselage is untransformed and the
        // rotors carry just their own node translations.
        assert!(body.world.abs_diff_eq(Mat4::IDENTITY, 1e-6));
        assert!(blades
            .world
            .abs_diff_eq(Mat4::from_translation(Vec3::new(0.0, 2.972, -0.691)), 1e-3));
        assert!(tail.world.abs_diff_eq(
            Mat4::from_translation(Vec3::new(0.055, 1.813, -8.009)),
            1e-3
        ));

        // Main blades above the fuselage's middle, tail rotor behind it (the
        // nose is +Z) and up off the ground.
        let height = body.bounds_max.y - body.bounds_min.y;
        assert!(
            blades.center().y > body.center().y + 0.25 * height,
            "blades {:?} body {:?}..{:?}",
            blades.center(),
            body.bounds_min,
            body.bounds_max
        );
        assert!(blades.bounds_min.y > body.center().y);
        let length = body.bounds_max.z - body.bounds_min.z;
        assert!(
            tail.center().z < body.bounds_min.z + 0.1 * length,
            "tail {:?} body {:?}..{:?}",
            tail.center(),
            body.bounds_min,
            body.bounds_max
        );
        assert!(tail.center().y > body.bounds_min.y + 0.25 * height);

        // Vertex ranges tile the buffer; each vertex carries its part's slot.
        let mut next = 0;
        for (index, part) in parsed.parts.iter().enumerate() {
            assert_eq!(part.vertex_range.start, next);
            next = part.vertex_range.end;
            for v in &parsed.vertices[part.vertex_range.clone()] {
                assert_eq!(v.joints, [index as u32 + 1, 0, 0, 0]);
                assert_eq!(v.weights, [1.0, 0.0, 0.0, 0.0]);
                let p = Vec3::from(v.pos);
                assert!(p.cmpge(part.bounds_min).all() && p.cmple(part.bounds_max).all());
            }
            assert_eq!(part.primitives.len(), 1);
            assert_eq!(part.primitives[0].vertex_range(), part.vertex_range);
        }
        assert_eq!(next, parsed.vertices.len());
        // Accessors as stored in the file.
        assert_eq!(blades.primitives[0].position_accessor, 4);
        assert_eq!(blades.primitives[0].normal_accessor, Some(5));
    }

    #[test]
    fn skinned_rig_is_loaded_unchanged() {
        let path = body_asset("phase4_rig.glb");
        let parsed = parse_glb(&path).unwrap();
        assert!(parsed.is_skinned);
        assert_eq!(parsed.parts.len(), 1);
        let part = &parsed.parts[0];
        assert!(part.skinned);
        assert_eq!(part.world, Mat4::IDENTITY);
        assert_eq!(part.name, "phase4_rig_mesh");

        let (document, buffers, _) = gltf::import(&path).unwrap();
        let primitive = document
            .meshes()
            .next()
            .unwrap()
            .primitives()
            .next()
            .unwrap();
        let reader = primitive.reader(|b| Some(&buffers[b.index()]));
        let raw: Vec<[f32; 3]> = reader.read_positions().unwrap().collect();
        let joints: Vec<[u16; 4]> = reader.read_joints(0).unwrap().into_u16().collect();
        assert_eq!(raw.len(), parsed.vertices.len());
        for ((v, p), j) in parsed.vertices.iter().zip(&raw).zip(&joints) {
            assert_eq!(v.pos.map(f32::to_bits), p.map(f32::to_bits));
            assert_eq!(v.joints, j.map(u32::from));
        }
    }

    #[test]
    fn duck_bakes_its_root_scale() {
        let parsed = parse_glb(&body_asset("duck.glb")).unwrap();
        assert_eq!(parsed.parts.len(), 1);
        let part = &parsed.parts[0];
        assert!(part
            .world
            .abs_diff_eq(Mat4::from_scale(Vec3::splat(0.01)), 1e-6));
        let size = part.bounds_max - part.bounds_min;
        assert!(size.max_element() < 3.0, "{size}");
    }

    #[test]
    fn model_without_normals_gets_computed_normals() {
        let parsed = parse_glb(&body_asset("man.glb")).unwrap();
        assert!(parsed
            .warnings
            .iter()
            .any(|w| w.contains("computed smooth normals")));
        assert!(parsed
            .vertices
            .iter()
            .all(|v| (Vec3::from(v.normal).length() - 1.0).abs() < 1e-3));
        assert_eq!(parsed.parts.len(), 1);
        assert_eq!(parsed.parts[0].primitives[0].normal_accessor, None);
        // Parent 'world' holds only the mesh node 'geometry_0'.
        assert_eq!(parsed.parts[0].name, "world");
    }

    #[test]
    fn computed_normals_face_the_counter_clockwise_side() {
        let normals = compute_vertex_normals(
            &[
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [5.0, 5.0, 5.0],
            ],
            &[0, 1, 2],
        );
        assert_eq!(normals[0], [0.0, 0.0, 1.0]);
        assert_eq!(normals[3], [0.0, 1.0, 0.0], "unused vertex");
    }

    #[test]
    fn duplicate_names_get_a_suffix() {
        let mut taken = HashSet::new();
        assert_eq!(unique_name("a".into(), &mut taken), "a");
        assert_eq!(unique_name("a".into(), &mut taken), "a_2");
        assert_eq!(unique_name("a".into(), &mut taken), "a_3");
    }

    /// One triangle mesh (no normals) instanced by a plain node and by a
    /// mirrored node under a grouping node called "wing".
    fn instanced_glb() -> Vec<u8> {
        let bin: Vec<u8> = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let json = serde_json::json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0, 2] }],
            "nodes": [
                { "mesh": 0, "translation": [-2.0, 0.0, 0.0] },
                { "mesh": 0, "translation": [2.0, 0.0, 0.0], "scale": [-1.0, 1.0, 1.0] },
                { "name": "wing", "children": [1] }
            ],
            "meshes": [{ "name": "tri", "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteLength": bin.len() }],
            "accessors": [{
                "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]
            }]
        });
        let mut json = serde_json::to_vec(&json).unwrap();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let mut out = Vec::new();
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
        out
    }

    #[test]
    fn instanced_and_mirrored_mesh_nodes_are_baked_per_node() {
        let (document, buffers, images) = gltf::import_slice(instanced_glb()).unwrap();
        let parsed = parse_document(&document, &buffers, &images, "t".into()).unwrap();
        let names: Vec<&str> = parsed.parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["tri", "wing"]);
        assert_eq!(parsed.vertices.len(), 6);
        assert_eq!(parsed.vertices[1].pos, [-1.0, 0.0, 0.0]);
        assert_eq!(parsed.vertices[4].pos, [1.0, 0.0, 0.0]);
        assert_eq!(parsed.vertices[0].joints[0], 1);
        assert_eq!(parsed.vertices[3].joints[0], 2);
        // Both triangles still face their (baked) normals: the mirrored copy's
        // winding was flipped.
        for tri in parsed.indices.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from(parsed.vertices[tri[k] as usize].pos));
            let face = (b - a).cross(c - a);
            let normal = Vec3::from(parsed.vertices[tri[0] as usize].normal);
            assert!(
                face.dot(normal) > 0.0,
                "tri {tri:?} face {face} normal {normal}"
            );
        }
    }
}
