//! Rigid parts of the loaded model: `part.place` / `part.reset` vertex edits,
//! part motion clips (create / delete / play), the per-frame skin palette
//! that moves the parts on screen, GLB export of the clips, and framing of
//! static models.
//!
//! This is a child module of `app`, so it works on `App`'s private state.

use animation::{
    part_skinning_palette, sample_part_clip, ModelPart, PartClip, PartPivot, PartRig, RigPart,
};
use commands::parts::{bounds, place_part};
use commands::{
    AnimationCreatePartClipPayload, AnimationDeletePartClipPayload, PartMergePayload,
    PartPlacePayload, PartResetPayload, PartSegmentPayload, PartSetPivotPayload,
};
use export::gltf::{PartAnimation, RigExport, RigJoint};

use crate::segment_analysis::{self, ModelData, SegmentationAnalysis};

use super::*;
use crate::mesh_edit::PartPlacement;

/// The part clip that is playing and how far into it playback is.
#[derive(Debug, Clone, PartialEq)]
pub struct PartPlayback {
    pub clip_id: String,
    pub time: f32,
}

/// Samples per second used when exporting part clips to glTF.
const EXPORT_FPS: f32 = 30.0;

/// One animatable part (a mesh part or a segment) as the AI and the Parts
/// panel see it (model space, current vertices).
#[derive(Debug, Clone, PartialEq)]
pub struct PartInfo {
    pub name: String,
    /// Bounding box of the vertices the part dominates.
    pub center: Vec3,
    pub size: Vec3,
    pub vertex_count: usize,
    /// False for skinned parts (they follow the skeleton instead).
    pub movable: bool,
    pub placement: PartPlacement,
    /// The part it rides on.
    pub parent: Option<String>,
    /// Where it rotates (explicit pivot, else the box centre).
    pub pivot: Vec3,
    /// Carved out by `part.segment` (not a mesh node of the file).
    pub segment: bool,
}

impl App {
    // ── Queries ───────────────────────────────────────────────────────────────

    fn part_vertices<'a>(&'a self, part: &ModelPart) -> &'a [[f32; 3]] {
        let range = part.vertex_range.clone();
        self.editable_mesh.positions.get(range).unwrap_or_default()
    }

    /// Current bounding box of a part (its vertices as edited).
    pub(super) fn part_bounds(&self, part: &ModelPart) -> Option<(Vec3, Vec3)> {
        bounds(self.part_vertices(part))
    }

    /// Animatable parts in palette order: mesh parts, then segments.
    pub(super) fn rig_parts(&self) -> Vec<RigPart> {
        self.editable_mesh.rig.parts(&self.mesh_parts)
    }

    /// Names of the parts that can move (not skinned).
    pub(super) fn movable_part_names(&self) -> Vec<String> {
        self.rig_parts()
            .into_iter()
            .filter(|p| !p.skinned)
            .map(|p| p.name)
            .collect()
    }

    /// `(bounds, vertex count)` of the vertices each rig part dominates.
    fn rig_part_bounds(&self) -> Vec<(Option<(Vec3, Vec3)>, usize)> {
        let n = self.rig_parts().len();
        let positions = &self.editable_mesh.positions;
        let labels = self
            .editable_mesh
            .rig
            .vertex_labels(&self.mesh_parts, positions.len());
        let mut out: Vec<(Option<(Vec3, Vec3)>, usize)> = vec![(None, 0); n];
        for (p, &l) in positions.iter().zip(&labels) {
            let Some(entry) = (l as usize).checked_sub(1).and_then(|i| out.get_mut(i)) else {
                continue;
            };
            let p = Vec3::from(*p);
            entry.0 = Some(entry.0.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p))));
            entry.1 += 1;
        }
        out
    }

    /// Pivot and parent index of every rig part (palette order).
    pub(super) fn rig_pivots(&self) -> Vec<(String, Vec3, Option<usize>)> {
        let parts = self.rig_parts();
        let boxes = self.rig_part_bounds();
        parts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let pivot = p.pivot.map(Vec3::from).unwrap_or_else(|| {
                    boxes[i]
                        .0
                        .map(|(lo, hi)| (lo + hi) * 0.5)
                        .or_else(|| {
                            p.mesh_part
                                .and_then(|m| self.mesh_parts.get(m))
                                .map(ModelPart::center)
                        })
                        .unwrap_or(Vec3::ZERO)
                });
                let parent = p
                    .parent
                    .as_ref()
                    .and_then(|n| parts.iter().position(|q| q.name == *n));
                (p.name.clone(), pivot, parent)
            })
            .collect()
    }

    pub(super) fn part_infos(&self) -> Vec<PartInfo> {
        let parts = self.rig_parts();
        let boxes = self.rig_part_bounds();
        let pivots = self.rig_pivots();
        parts
            .into_iter()
            .enumerate()
            .map(|(i, part)| {
                let (lo, hi) = boxes[i].0.unwrap_or_else(|| {
                    part.mesh_part
                        .and_then(|m| self.mesh_parts.get(m))
                        .map(|m| (m.bounds_min, m.bounds_max))
                        .unwrap_or((Vec3::ZERO, Vec3::ZERO))
                });
                PartInfo {
                    center: (lo + hi) * 0.5,
                    size: hi - lo,
                    vertex_count: boxes[i].1,
                    movable: !part.skinned,
                    placement: self
                        .editable_mesh
                        .part_placements
                        .get(&part.name)
                        .copied()
                        .unwrap_or_default(),
                    parent: part.parent.clone(),
                    pivot: pivots[i].1,
                    segment: part.mesh_part.is_none(),
                    name: part.name,
                }
            })
            .collect()
    }

    /// The part's vertices differ from the file's.
    pub(super) fn part_moved(&self, name: &str) -> bool {
        self.mesh_parts
            .iter()
            .find(|p| p.name == name)
            .is_some_and(|p| {
                self.editable_mesh.positions.get(p.vertex_range.clone())
                    != self.mesh_original_positions.get(p.vertex_range.clone())
            })
    }

    /// Bounding box of the whole model as edited (model space).
    pub(super) fn model_bounds(&self) -> Option<(Vec3, Vec3)> {
        bounds(&self.editable_mesh.positions)
    }

    fn model_center(&self) -> Vec3 {
        self.model_bounds()
            .map(|(lo, hi)| (lo + hi) * 0.5)
            .unwrap_or(Vec3::ZERO)
    }

    pub(super) fn part_clip(&self, id: &str) -> Option<&PartClip> {
        self.part_clips.iter().find(|c| c.id == id)
    }

    pub(super) fn playing_part_clip(&self) -> Option<&PartClip> {
        self.part_playback
            .as_ref()
            .and_then(|p| self.part_clip(&p.clip_id))
    }

    /// True while a part clip moves the model on screen (vertex picking is
    /// off then: the dots would sit at rest positions under a moving model).
    pub(super) fn part_clip_playing(&self) -> bool {
        self.playing_part_clip().is_some()
    }

    /// One model-space motion matrix per rig part (palette order: mesh
    /// parts, then segments). Parts turn about their pivots and ride on
    /// their parents.
    pub(super) fn part_matrices(&self, clip: &PartClip, time: f32) -> Vec<Mat4> {
        let rows = self.rig_pivots();
        let pivots: Vec<PartPivot<'_>> = rows
            .iter()
            .map(|(name, center, parent)| PartPivot {
                name,
                center: *center,
                parent: *parent,
            })
            .collect();
        sample_part_clip(clip, time, &pivots, self.model_center())
    }

    /// Skin palette for the playing clip at the current playback time.
    pub(super) fn current_part_palette(&self) -> Option<SkinningPalette> {
        let playback = self.part_playback.as_ref()?;
        let clip = self.part_clip(&playback.clip_id)?;
        Some(part_skinning_palette(
            &self.part_matrices(clip, playback.time),
        ))
    }

    // ── Playback ──────────────────────────────────────────────────────────────

    pub(super) fn tick_part_playback(&mut self, dt: f32) {
        let Some(playback) = self.part_playback.as_mut() else {
            return;
        };
        playback.time += dt.max(0.0);
        let Some(clip) = self.part_clips.iter().find(|c| c.id == playback.clip_id) else {
            self.part_playback = None;
            return;
        };
        // A one-shot clip holds its last frame; keep the number bounded.
        if !clip.looping && playback.time > clip.duration_seconds {
            playback.time = clip.duration_seconds;
        }
    }

    pub(super) fn play_part_clip(&mut self, clip_id: &str) {
        if self.part_clip(clip_id).is_some() {
            self.part_playback = Some(PartPlayback {
                clip_id: clip_id.to_string(),
                time: 0.0,
            });
            self.mesh_edit_drag = None;
        }
    }

    pub(super) fn stop_part_clip(&mut self) {
        self.part_playback = None;
    }

    /// Undo / redo / project open: put the clips back, keep the playhead if
    /// the same clip is still playing.
    pub(super) fn restore_part_clips(&mut self, clips: Vec<PartClip>, playing: Option<String>) {
        let time = self
            .part_playback
            .as_ref()
            .filter(|p| Some(&p.clip_id) == playing.as_ref())
            .map(|p| p.time)
            .unwrap_or(0.0);
        self.part_clips = clips;
        self.part_playback = playing
            .filter(|id| self.part_clips.iter().any(|c| c.id == *id))
            .map(|clip_id| PartPlayback { clip_id, time });
    }

    /// Parts panel "Apply": the panel edits rotation / scale relative to
    /// the file; `part.place` takes a change relative to now.
    pub(super) fn place_part_from_panel(
        &mut self,
        part: String,
        center: Option<[f32; 3]>,
        rotation_degrees: Option<[f32; 3]>,
        scale: Option<f32>,
    ) {
        let now = self
            .editable_mesh
            .part_placements
            .get(&part)
            .copied()
            .unwrap_or_default();
        let rotation_delta = rotation_degrees.map(|target| {
            let target = animation::part_clip::euler_degrees_to_quat(Vec3::from(target));
            let delta = target * Quat::from_array(now.rotation).inverse();
            let (y, x, z) = delta.normalize().to_euler(glam::EulerRot::YXZ);
            [x.to_degrees(), y.to_degrees(), z.to_degrees()]
        });
        let scale_delta = scale.map(|target| target / now.scale.max(1e-6));
        let payload = PartPlacePayload {
            part,
            center,
            rotation_degrees: rotation_delta,
            scale: scale_delta,
        };
        let env = self.command(CommandSource::Ui, CommandPayload::PartPlace(payload));
        if let Err(e) = self.execute_command(env) {
            self.toast_error(format!("Could not place the part: {e}"), 4);
        }
    }

    // ── part.place / part.reset ───────────────────────────────────────────────

    fn movable_part(&self, name: &str) -> Result<&ModelPart, ValidationResult> {
        if self.mesh_parts.is_empty() {
            return Err(ValidationResult::error(
                "NO_PARTS",
                "the loaded model has no parts (load a GLB model first)",
            ));
        }
        if self
            .editable_mesh
            .rig
            .segments
            .iter()
            .any(|s| s.name == name)
        {
            return Err(ValidationResult::error(
                "SEGMENT_PART",
                format!(
                    "'{name}' is a segmented part; animate it with a part clip (part.place \
                     moves whole mesh parts)"
                ),
            ));
        }
        let Some(part) = self.mesh_parts.iter().find(|p| p.name == name) else {
            return Err(ValidationResult::error(
                "UNKNOWN_PART",
                format!(
                    "unknown part '{name}' (parts: {})",
                    self.movable_part_names().join(", ")
                ),
            ));
        };
        if part.skinned {
            return Err(ValidationResult::error(
                "SKINNED_PART",
                format!("'{name}' is skinned to the skeleton and can't be placed as a rigid part"),
            ));
        }
        if part.vertex_range.end > self.editable_mesh.positions.len()
            || part.vertex_range.is_empty()
        {
            return Err(ValidationResult::error(
                "EMPTY_PART",
                format!("part '{name}' has no editable vertices"),
            ));
        }
        Ok(part)
    }

    pub(super) fn check_part_place(&self, payload: &PartPlacePayload) -> ValidationResult {
        let basics = payload.basic_validation();
        if !basics.valid {
            return basics;
        }
        match self.movable_part(&payload.part) {
            Ok(_) => ValidationResult::valid(),
            Err(e) => e,
        }
    }

    pub(super) fn apply_part_place(
        &mut self,
        payload: &PartPlacePayload,
    ) -> Result<(), CommandError> {
        let range = self
            .movable_part(&payload.part)
            .map_err(|e| CommandError::Validation(e.first_error_message().unwrap_or_default()))?
            .vertex_range
            .clone();
        let track_normals = self.editable_mesh.normals.len() == self.editable_mesh.positions.len();
        let mesh = &mut self.editable_mesh;
        let normals = if track_normals {
            Some(&mut mesh.normals[range.clone()])
        } else {
            None
        };
        place_part(&mut mesh.positions[range], normals, payload);
        let placement = mesh
            .part_placements
            .get(&payload.part)
            .copied()
            .unwrap_or_default()
            .then(payload.rotation(), payload.scale_factor());
        if placement.is_identity() {
            mesh.part_placements.remove(&payload.part);
        } else {
            mesh.part_placements.insert(payload.part.clone(), placement);
        }
        self.mesh_edits_applied += 1;
        self.upload_editable_mesh_positions();
        Ok(())
    }

    pub(super) fn check_part_reset(&self, payload: &PartResetPayload) -> ValidationResult {
        if self.mesh_parts.is_empty() {
            return ValidationResult::error("NO_PARTS", "the loaded model has no parts");
        }
        if self.mesh_original_positions.len() != self.editable_mesh.positions.len() {
            return ValidationResult::error("NO_ORIGINAL", "the loaded geometry is unknown");
        }
        match &payload.part {
            Some(name) => match self.movable_part(name) {
                Ok(_) => ValidationResult::valid(),
                Err(e) => e,
            },
            None => ValidationResult::valid(),
        }
    }

    pub(super) fn apply_part_reset(
        &mut self,
        payload: &PartResetPayload,
    ) -> Result<(), CommandError> {
        let targets: Vec<(String, std::ops::Range<usize>)> = self
            .mesh_parts
            .iter()
            .filter(|p| !p.skinned)
            .filter(|p| payload.part.as_ref().is_none_or(|name| *name == p.name))
            .map(|p| (p.name.clone(), p.vertex_range.clone()))
            .collect();
        if targets.is_empty() {
            return Err(CommandError::Validation("no such part".into()));
        }
        let track_normals = self.editable_mesh.normals.len() == self.editable_mesh.positions.len()
            && self.mesh_original_normals.len() == self.editable_mesh.positions.len();
        for (name, range) in targets {
            let Some(original) = self.mesh_original_positions.get(range.clone()) else {
                continue;
            };
            self.editable_mesh.positions[range.clone()].copy_from_slice(original);
            if track_normals {
                self.editable_mesh.normals[range.clone()]
                    .copy_from_slice(&self.mesh_original_normals[range]);
            }
            self.editable_mesh.part_placements.remove(&name);
        }
        self.upload_editable_mesh_positions();
        Ok(())
    }

    // ── Part clips ────────────────────────────────────────────────────────────

    pub(super) fn part_clip_id_list(&self) -> Vec<String> {
        self.part_clips.iter().map(|c| c.id.clone()).collect()
    }

    pub(super) fn check_create_part_clip(
        &self,
        payload: &AnimationCreatePartClipPayload,
        existing_ids: &[String],
    ) -> ValidationResult {
        self.check_create_part_clip_after(payload, existing_ids, &[], &[])
    }

    /// As [`Self::check_create_part_clip`], with parts that earlier steps of
    /// the same batch add or remove.
    pub(super) fn check_create_part_clip_after(
        &self,
        payload: &AnimationCreatePartClipPayload,
        existing_ids: &[String],
        added: &[String],
        removed: &[String],
    ) -> ValidationResult {
        let names: Vec<String> = self
            .movable_part_names()
            .into_iter()
            .filter(|n| !removed.contains(n))
            .chain(added.iter().cloned())
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        payload.validation(&names, existing_ids)
    }

    pub(super) fn apply_create_part_clip(
        &mut self,
        payload: &AnimationCreatePartClipPayload,
    ) -> Result<(), CommandError> {
        let clip = payload.to_clip();
        let id = clip.id.clone();
        self.part_clips.push(clip);
        self.play_part_clip(&id);
        Ok(())
    }

    pub(super) fn apply_delete_part_clip(
        &mut self,
        payload: &AnimationDeletePartClipPayload,
    ) -> Result<(), CommandError> {
        let before = self.part_clips.len();
        self.part_clips.retain(|c| c.id != payload.clip_id);
        if self.part_clips.len() == before {
            return Err(CommandError::Validation(format!(
                "no part clip '{}'",
                payload.clip_id
            )));
        }
        if self
            .part_playback
            .as_ref()
            .is_some_and(|p| p.clip_id == payload.clip_id)
        {
            self.part_playback = None;
        }
        Ok(())
    }

    pub(super) fn preview_part_payload(&self, payload: &CommandPayload) -> Vec<PredictedChange> {
        let fmt = |v: Vec3| format!("[{:.2},{:.2},{:.2}]", v.x, v.y, v.z);
        match payload {
            CommandPayload::PartPlace(p) => {
                let before = self
                    .mesh_parts
                    .iter()
                    .find(|part| part.name == p.part)
                    .and_then(|part| self.part_bounds(part))
                    .map(|(lo, hi)| (lo + hi) * 0.5);
                let mut after = Vec::new();
                if let Some(c) = p.center {
                    after.push(format!("centre {}", fmt(Vec3::from(c))));
                }
                if let Some(r) = p.rotation_degrees {
                    after.push(format!("rotated by {}°", fmt(Vec3::from(r))));
                }
                if let Some(s) = p.scale {
                    after.push(format!("scaled ×{s:.2}"));
                }
                vec![PredictedChange::new(
                    format!("part.{}", p.part),
                    before.map(|c| format!("centre {}", fmt(c))),
                    after.join(", "),
                )]
            }
            CommandPayload::PartReset(p) => vec![PredictedChange::new(
                format!("part.{}", p.part.as_deref().unwrap_or("*")),
                None,
                "as in the file".to_string(),
            )],
            CommandPayload::AnimationCreatePartClip(p) => vec![PredictedChange::new(
                "partClips",
                None,
                format!(
                    "+ '{}' ({}), {:.2}s{}, {} track(s); starts playing",
                    p.name.trim(),
                    p.clip_id(),
                    p.duration_seconds,
                    if p.looping { " loop" } else { "" },
                    p.tracks.len()
                ),
            )],
            CommandPayload::AnimationDeletePartClip(p) => vec![PredictedChange::new(
                format!("partClip.{}", p.clip_id),
                Some("exists".to_string()),
                "deleted".to_string(),
            )],
            CommandPayload::PartSegment(p) => match self.try_segment(p) {
                Ok(outcome) => outcome
                    .new_parts
                    .iter()
                    .map(|(name, count, pivot)| {
                        PredictedChange::new(
                            format!("part.{name}"),
                            None,
                            format!("{count} vertices of '{}', pivot {}", p.part, fmt(*pivot)),
                        )
                    })
                    .chain(std::iter::once(PredictedChange::new(
                        format!("part.{}", p.part),
                        None,
                        format!("keeps {} vertices", outcome.remaining),
                    )))
                    .collect(),
                Err(_) => Vec::new(),
            },
            CommandPayload::PartSetPivot(p) => vec![PredictedChange::new(
                format!("part.{}.pivot", p.part),
                self.rig_pivots()
                    .iter()
                    .find(|r| r.0 == p.part)
                    .map(|r| fmt(r.1)),
                fmt(Vec3::from(p.pivot)),
            )],
            CommandPayload::PartMerge(p) => vec![PredictedChange::new(
                format!("part.{}", p.part),
                Some("segment".to_string()),
                "merged back".to_string(),
            )],
            _ => Vec::new(),
        }
    }

    // ── Export ────────────────────────────────────────────────────────────────

    /// Part clips as glTF animations, sampled at 30 fps against the current
    /// (edited) rest geometry.
    pub(super) fn part_animations_for_export(&self) -> Vec<PartAnimation> {
        self.part_clips
            .iter()
            .map(|clip| {
                let duration = clip.duration_seconds.max(1.0 / EXPORT_FPS);
                let steps = (duration * EXPORT_FPS).round().max(1.0) as usize;
                // A loop's last sample would equal its first; stop short of it.
                let count = if clip.looping { steps } else { steps + 1 };
                let times: Vec<f32> = (0..count)
                    .map(|i| (i as f32 / EXPORT_FPS).min(duration))
                    .collect();
                let part_matrices = times.iter().map(|&t| self.part_matrices(clip, t)).collect();
                PartAnimation {
                    name: clip.name.clone(),
                    times,
                    part_matrices,
                    looping: clip.looping,
                }
            })
            .collect()
    }

    /// What the GLB exporter needs to write the segmented parts as skinned
    /// meshes; `None` when no mesh part was segmented.
    pub(super) fn rig_export(&self) -> Option<RigExport> {
        let rig = &self.editable_mesh.rig;
        if !rig.is_segmented() {
            return None;
        }
        let parts = self.rig_parts();
        let pivots = self.rig_pivots();
        let source_index = |name: &str| self.mesh_parts.iter().position(|m| m.name == name);
        let mut skinned: Vec<usize> = rig
            .segments
            .iter()
            .filter_map(|s| source_index(&s.source))
            .collect();
        skinned.sort_unstable();
        skinned.dedup();
        let skin = rig.vertex_skin(&self.mesh_parts, self.editable_mesh.positions.len());
        Some(RigExport {
            parts: parts
                .iter()
                .zip(&pivots)
                .map(|(p, (name, pivot, parent))| RigJoint {
                    name: name.clone(),
                    parent: *parent,
                    pivot: *pivot,
                    mesh_part: p.mesh_part,
                    source: source_index(&p.source).unwrap_or(0),
                    blend_width: rig
                        .segments
                        .iter()
                        .find(|s| s.name == p.name)
                        .map_or(0.0, |s| s.blend_width),
                })
                .collect(),
            joints: skin.iter().map(|s| s.joints).collect(),
            weights: skin.iter().map(|s| s.weights).collect(),
            skinned_mesh_parts: skinned,
        })
    }

    // ── Segmentation (part.segment / part.set_pivot / part.merge) ────────────

    /// The model data the segmentation analysis reads.
    pub(super) fn model_data(&self) -> ModelData<'_> {
        ModelData {
            positions: &self.editable_mesh.positions,
            indices: &self.editable_mesh.indices,
            uvs: &self.mesh_uvs,
            texture: self.mesh_texture.as_ref(),
            mesh_parts: &self.mesh_parts,
            rig: &self.editable_mesh.rig,
            character: ai_contract::detect_character(&[&self.ai_loaded_asset_name()]),
        }
    }

    /// Candidate regions, components and extremities of the loaded model.
    pub(super) fn segmentation_analysis(&self) -> SegmentationAnalysis {
        segment_analysis::analyze(&self.model_data())
    }

    /// Run a `part.segment` request against the current model (no change).
    pub(super) fn try_segment(
        &self,
        payload: &PartSegmentPayload,
    ) -> Result<animation::SegmentOutcome, String> {
        if self.mesh_parts.is_empty() || self.editable_mesh.positions.is_empty() {
            return Err("the loaded model has no parts (load a GLB model first)".into());
        }
        let regions = self.segmentation_analysis().region_map();
        animation::segment_part(
            &self.mesh_parts,
            &self.editable_mesh.rig,
            &self.editable_mesh.positions,
            &self.editable_mesh.indices,
            &regions,
            payload,
        )
        .map_err(|e| e.to_string())
    }

    pub(super) fn check_part_segment(&self, payload: &PartSegmentPayload) -> ValidationResult {
        let basics = commands::segment_basic_validation(payload);
        if !basics.valid {
            return basics;
        }
        match self.try_segment(payload) {
            Ok(_) => ValidationResult::valid(),
            Err(e) => ValidationResult::error("SEGMENT_FAILED", e),
        }
    }

    pub(super) fn apply_part_segment(
        &mut self,
        payload: &PartSegmentPayload,
    ) -> Result<(), CommandError> {
        let outcome = self
            .try_segment(payload)
            .map_err(CommandError::Validation)?;
        self.editable_mesh.rig = outcome.rig;
        self.upload_editable_mesh_skin();
        Ok(())
    }

    pub(super) fn check_part_set_pivot(&self, payload: &PartSetPivotPayload) -> ValidationResult {
        let basics = payload.basic_validation();
        if !basics.valid {
            return basics;
        }
        let parts = self.rig_parts();
        match parts.iter().find(|p| p.name == payload.part) {
            Some(p) if p.skinned => ValidationResult::error(
                "SKINNED_PART",
                format!("'{}' follows the skeleton", payload.part),
            ),
            Some(_) => ValidationResult::valid(),
            None => ValidationResult::error(
                "UNKNOWN_PART",
                format!(
                    "unknown part '{}' (parts: {})",
                    payload.part,
                    self.movable_part_names().join(", ")
                ),
            ),
        }
    }

    pub(super) fn apply_part_set_pivot(
        &mut self,
        payload: &PartSetPivotPayload,
    ) -> Result<(), CommandError> {
        let rig = &mut self.editable_mesh.rig;
        if let Some(segment) = rig.segments.iter_mut().find(|s| s.name == payload.part) {
            segment.pivot = payload.pivot;
        } else if self.mesh_parts.iter().any(|p| p.name == payload.part) {
            rig.mesh_pivots.insert(payload.part.clone(), payload.pivot);
        } else {
            return Err(CommandError::Validation(format!(
                "unknown part '{}'",
                payload.part
            )));
        }
        Ok(())
    }

    pub(super) fn check_part_merge(&self, payload: &PartMergePayload) -> ValidationResult {
        let merged = animation::merge_segment(
            &self.mesh_parts,
            &self.editable_mesh.rig,
            &self.editable_mesh.positions,
            &self.editable_mesh.indices,
            &payload.part,
        );
        let removed = match merged {
            Ok((_, removed)) => removed,
            Err(e) => {
                return ValidationResult::error(
                    "NOT_A_SEGMENT",
                    format!("{e} — only parts made with part.segment can be merged"),
                )
            }
        };
        let users: Vec<&str> = self
            .part_clips
            .iter()
            .filter(|c| {
                c.tracks
                    .iter()
                    .any(|t| t.part().is_some_and(|p| removed.iter().any(|r| r == p)))
            })
            .map(|c| c.id.as_str())
            .collect();
        if !users.is_empty() {
            return ValidationResult::error(
                "PART_IN_USE",
                format!(
                    "part clip(s) {} animate {}; delete them first \
                     (animation.delete_part_clip)",
                    users.join(", "),
                    removed.join(", ")
                ),
            );
        }
        ValidationResult::valid()
    }

    pub(super) fn apply_part_merge(
        &mut self,
        payload: &PartMergePayload,
    ) -> Result<(), CommandError> {
        let (rig, _) = animation::merge_segment(
            &self.mesh_parts,
            &self.editable_mesh.rig,
            &self.editable_mesh.positions,
            &self.editable_mesh.indices,
            &payload.part,
        )
        .map_err(|e| CommandError::Validation(e.to_string()))?;
        self.editable_mesh.rig = rig;
        if self
            .selected_part
            .as_ref()
            .is_some_and(|s| !self.rig_parts().iter().any(|p| p.name == *s))
        {
            self.selected_part = None;
        }
        self.upload_editable_mesh_skin();
        Ok(())
    }

    /// Push every vertex's skin influences (palette slots + weights) to the
    /// GPU. No-op headless or for skinned (avatar) bodies.
    pub(super) fn upload_editable_mesh_skin(&mut self) {
        if self.mesh_parts.is_empty() || self.mesh_parts.iter().any(|p| p.skinned) {
            return;
        }
        let skin = self
            .editable_mesh
            .rig
            .vertex_skin(&self.mesh_parts, self.editable_mesh.positions.len());
        let joints: Vec<[u32; 4]> = skin.iter().map(|s| s.joints_u32()).collect();
        let weights: Vec<[f32; 4]> = skin.iter().map(|s| s.weights).collect();
        let App {
            renderer,
            static_mesh,
            equipped_slots,
            ..
        } = self;
        let Some(renderer) = renderer.as_ref() else {
            return;
        };
        let mesh = match equipped_slots.get_mut(&Slot::Body) {
            Some(rt) if !rt.is_skinned => Some(&mut rt.mesh),
            Some(_) => None,
            None => static_mesh.as_mut(),
        };
        if let Some(mesh) = mesh {
            mesh.update_skin(&renderer.gpu.queue, &joints, &weights);
        }
    }

    /// A freshly loaded file's own rig (a generic skin) and clips become
    /// the model's starting state.
    pub(super) fn install_loaded_rig(&mut self, rig: PartRig, clips: Vec<PartClip>) {
        self.mesh_original_rig = rig.clone();
        self.editable_mesh.rig = rig;
        self.part_clips = clips;
        self.part_playback = None;
        self.upload_editable_mesh_skin();
        // A file that brings its own animation shows it.
        if let Some(id) = self.part_clips.first().map(|c| c.id.clone()) {
            self.play_part_clip(&id);
        }
    }

    /// Influences of every vertex for the selected part (`> 0`), for the
    /// viewport highlight.
    pub(super) fn part_highlight_weights(&self, name: &str) -> Vec<(usize, f32)> {
        let Some(index) = self.rig_parts().iter().position(|p| p.name == name) else {
            return Vec::new();
        };
        let slot = animation::part_palette_slot(index) as u16;
        self.editable_mesh
            .rig
            .vertex_skin(&self.mesh_parts, self.editable_mesh.positions.len())
            .iter()
            .enumerate()
            .filter_map(|(v, s)| {
                let w: f32 = (0..4)
                    .filter(|&k| s.joints[k] == slot)
                    .map(|k| s.weights[k])
                    .sum();
                (w > 0.02).then_some((v, w))
            })
            .collect()
    }

    // ── Framing ───────────────────────────────────────────────────────────────

    /// World-space bounds of the model as drawn (fit matrix applied).
    pub(super) fn fitted_world_bounds(&self) -> Option<(Vec3, Vec3)> {
        let (lo, hi) = self.model_bounds()?;
        let a = self.fit_matrix.transform_point3(lo);
        let b = self.fit_matrix.transform_point3(hi);
        Some((a.min(b), a.max(b)))
    }

    /// A camera that shows the whole static model from `yaw` / `pitch`
    /// (radians; positive pitch looks down from above). `margin` scales the
    /// distance (1 = corners touch the frame edge).
    pub(super) fn framing_camera(
        &self,
        aspect: f32,
        yaw: f32,
        pitch: f32,
        margin: f32,
    ) -> Option<OrbitCamera> {
        let (lo, hi) = self.fitted_world_bounds()?;
        let mut camera = OrbitCamera::new(aspect);
        camera.aspect = aspect;
        camera.target = (lo + hi) * 0.5;
        camera.yaw = yaw;
        camera.pitch = pitch;
        camera.distance = framing_distance(lo, hi, camera.fov_y_rad, aspect, yaw, pitch) * margin;
        Some(camera)
    }

    /// Point the interactive camera at a freshly loaded static model.
    pub(super) fn frame_static_model(&mut self) {
        let aspect = self.camera.aspect;
        if let Some(camera) = self.framing_camera(
            aspect,
            DEFAULT_FRAMING_YAW,
            DEFAULT_FRAMING_PITCH,
            ROOMY_FRAMING_MARGIN,
        ) {
            self.camera = camera;
        }
    }
}

/// Parts in tree order (each parent followed by the parts riding on it),
/// with their depth. Parts whose parent is missing are roots.
pub fn tree_order(infos: Vec<PartInfo>) -> Vec<(PartInfo, usize)> {
    let names: Vec<String> = infos.iter().map(|p| p.name.clone()).collect();
    let parent_index = |p: &PartInfo| {
        p.parent
            .as_ref()
            .and_then(|n| names.iter().position(|m| m == n))
    };
    let parents: Vec<Option<usize>> = infos.iter().map(parent_index).collect();
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut placed = vec![false; infos.len()];
    fn visit(
        i: usize,
        depth: usize,
        parents: &[Option<usize>],
        placed: &mut [bool],
        out: &mut Vec<(usize, usize)>,
    ) {
        if placed[i] {
            return;
        }
        placed[i] = true;
        out.push((i, depth));
        for child in 0..parents.len() {
            if parents[child] == Some(i) {
                visit(child, depth + 1, parents, placed, out);
            }
        }
    }
    for i in 0..infos.len() {
        if parents[i].is_none() {
            visit(i, 0, &parents, &mut placed, &mut out);
        }
    }
    for i in 0..infos.len() {
        visit(i, 0, &parents, &mut placed, &mut out); // cycles, if any
    }
    let mut slots: Vec<Option<PartInfo>> = infos.into_iter().map(Some).collect();
    out.into_iter()
        .filter_map(|(i, d)| slots[i].take().map(|p| (p, d)))
        .collect()
}

/// Three-quarter view used when a static model loads.
pub const DEFAULT_FRAMING_YAW: f32 = 0.6;
pub const DEFAULT_FRAMING_PITCH: f32 = 0.35;
/// Room around a framed model so part clips that move it stay in view.
pub const ROOMY_FRAMING_MARGIN: f32 = 1.6;
/// Tight framing for the assistant's pictures (detail matters there).
pub const TIGHT_FRAMING_MARGIN: f32 = 1.1;

/// Distance from the box centre at which every corner of the box
/// `lo..hi` is inside the view seen from `yaw` / `pitch`, with a small margin.
pub fn framing_distance(lo: Vec3, hi: Vec3, fov_y: f32, aspect: f32, yaw: f32, pitch: f32) -> f32 {
    let center = (lo + hi) * 0.5;
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let to_eye = Vec3::new(sy * cp, sp, cy * cp);
    let forward = -to_eye;
    let right = forward.cross(Vec3::Y).try_normalize().unwrap_or(Vec3::X);
    let up = right.cross(forward);
    let tan_y = (fov_y * 0.5).tan().max(1e-3);
    let tan_x = tan_y * aspect.max(1e-3);
    let mut distance: f32 = 1e-3;
    for i in 0..8 {
        let corner = Vec3::new(
            if i & 1 == 0 { lo.x } else { hi.x },
            if i & 2 == 0 { lo.y } else { hi.y },
            if i & 4 == 0 { lo.z } else { hi.z },
        ) - center;
        let need = corner.dot(to_eye)
            + (corner.dot(right).abs() / tan_x).max(corner.dot(up).abs() / tan_y);
        distance = distance.max(need);
    }
    distance
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_distance_keeps_every_corner_in_view() {
        let (lo, hi) = (Vec3::new(-0.8, 0.0, -0.75), Vec3::new(0.8, 0.5, 0.75));
        let fov = 45f32.to_radians();
        for (yaw, pitch) in [(0.0, 0.05), (1.57, 0.05), (0.0, 1.55), (0.78, 0.5)] {
            let d = framing_distance(lo, hi, fov, 1.0, yaw, pitch);
            let mut camera = OrbitCamera::new(1.0);
            camera.target = (lo + hi) * 0.5;
            camera.yaw = yaw;
            camera.pitch = pitch;
            camera.distance = d;
            let vp = camera.view_proj();
            for i in 0..8 {
                let c = Vec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                );
                let p = vp.project_point3(c);
                assert!(
                    p.x.abs() <= 1.0 + 1e-4 && p.y.abs() <= 1.0 + 1e-4,
                    "{yaw} {pitch}: {p}"
                );
            }
        }
        // A narrow viewport needs more distance.
        assert!(
            framing_distance(lo, hi, fov, 0.5, 0.0, 0.05)
                > framing_distance(lo, hi, fov, 1.0, 0.0, 0.05)
        );
    }

    // ── App-level: the helicopter, headless ─────────────────────────────────

    use ai_tools::{RunCommandsRequest, ToolHost};

    fn helicopter_app() -> App {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/processed/avatars/bodies/helicopter.glb");
        let parsed = renderer::parse_glb(&path).expect("helicopter.glb parses");
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.set_mesh_geometry(
            parsed.vertices.iter().map(|v| v.pos).collect(),
            parsed.indices.clone(),
            parsed.vertices.iter().map(|v| v.uv).collect(),
            None,
            parsed.parts.clone(),
            parsed.vertices.iter().map(|v| v.normal).collect(),
        );
        app.model_source = ModelSource::Asset("body_helicopter_001".into());
        app
    }

    fn center_of(app: &App, name: &str) -> Vec3 {
        app.part_infos()
            .into_iter()
            .find(|p| p.name == name)
            .unwrap()
            .center
    }

    fn run(app: &mut App, payload: CommandPayload) -> Result<(), CommandError> {
        let env = app.command(CommandSource::Test, payload);
        app.execute_command(env)
    }

    fn knock_down() -> CommandPayload {
        CommandPayload::PartPlace(PartPlacePayload {
            part: "blades_0".into(),
            center: Some([0.0, 0.35, -0.69]),
            rotation_degrees: Some([90.0, 0.0, 0.0]),
            scale: None,
        })
    }

    /// The commands of a sample reply (the JSON block in it) go through the
    /// real `run_commands` tool, as when the assistant calls it.
    fn reply(
        app: &mut App,
        _user: &str,
        text: &str,
    ) -> Result<serde_json::Value, ai_tools::ToolError> {
        let start = text.find('{').expect("a JSON object in the reply");
        let end = text.rfind('}').expect("a JSON object in the reply");
        let proposal: serde_json::Value = serde_json::from_str(&text[start..=end]).unwrap();
        app.run_commands(&RunCommandsRequest {
            commands: proposal["commands"].as_array().unwrap().clone(),
            dry_run: false,
            label: proposal["summary"].as_str().map(str::to_string),
        })
    }

    const FIX_REPLY: &str = r#"The main rotor is lying on its side under the cabin. I'll stand it back up on the mast.

```json
{
  "type": "command_proposal",
  "summary": "Put the main rotor back on top of the cabin.",
  "commands": [
    { "name": "part.place", "payload": { "part": "blades_0", "rotationDegrees": [-90, 0, 0], "center": [0.0, 3.3, -0.69] } }
  ],
  "confidence": 0.8,
  "requiresUserApproval": true
}
```"#;

    const ANIMATE_REPLY: &str = r#"Here are two clips.
```json
{
  "type": "command_proposal",
  "summary": "Spin the rotors, and fly forward.",
  "commands": [
    { "name": "animation.create_part_clip", "payload": { "name": "Flying", "durationSeconds": 2.0, "looping": true, "tracks": [
      { "kind": "spin", "part": "blades_0", "axis": [0, 1, 0], "revolutionsPerSecond": 4.0 },
      { "kind": "spin", "part": "tail_rotor_1", "axis": [1, 0, 0], "revolutionsPerSecond": 6.0 } ] } },
    { "name": "animation.create_part_clip", "payload": { "name": "Fly forward", "durationSeconds": 3.0, "looping": false, "tracks": [
      { "kind": "spin", "part": "blades_0", "axis": [0, 1, 0], "revolutionsPerSecond": 4.0 },
      { "kind": "translate", "part": null, "keys": [ { "time": 0, "offset": [0, 0, 0] }, { "time": 3, "offset": [0, 0, 5] } ] } ] } },
    { "name": "animation.delete_part_clip", "payload": { "clipId": "part_clip_flying" } },
    { "name": "animation.create_part_clip", "payload": { "name": "Flying", "durationSeconds": 2.0, "looping": true, "tracks": [
      { "kind": "spin", "part": "blades_0", "axis": [0, 1, 0], "revolutionsPerSecond": 5.0 },
      { "kind": "spin", "part": "tail_rotor_1", "axis": [1, 0, 0], "revolutionsPerSecond": 6.0 } ] } }
  ]
}
```"#;

    // ── The duck: segment, quack, undo, save, export, reload ────────────────

    fn duck_app() -> App {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/processed/avatars/bodies/duck.glb");
        let parsed = renderer::parse_glb(&path).expect("duck.glb parses");
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.set_mesh_geometry(
            parsed.vertices.iter().map(|v| v.pos).collect(),
            parsed.indices.clone(),
            parsed.vertices.iter().map(|v| v.uv).collect(),
            parsed.base_color_image.clone(),
            parsed.parts.clone(),
            parsed.vertices.iter().map(|v| v.normal).collect(),
        );
        app.model_source = ModelSource::Asset("body_duck_001".into());
        // What the catalog calls it (character detection reads the name).
        app.static_label = "Duck".into();
        app.current_character_name = "Duck".into();
        app
    }

    /// head / upper beak / lower beak / body, as the qa test and the sample
    /// AI reply do it.
    pub(crate) const DUCK_SEGMENT: &str = r#"{"part": "LOD3spShape", "blendWidth": 0.02, "into": [
        {"name": "body", "parent": null, "pivot": [0.1, 0.5, -0.05], "select": {}},
        {"name": "head", "parent": "body", "pivot": [0.28, 1.02, -0.05], "blendWidth": 0.1,
         "select": {"include": [{"halfSpace": {"point": [0, 1.02, 0], "normal": [0, 1, 0]}}]}},
        {"name": "upper_beak", "parent": "head", "pivot": [0.62, 1.2, -0.155],
         "select": {"include": [{"region": "BEAK"}],
                    "require": [{"halfSpace": {"point": [0, 1.18, 0], "normal": [0, 1, 0]}}]}},
        {"name": "lower_beak", "parent": "head", "pivot": [0.62, 1.17, -0.155],
         "select": {"include": [{"region": "BEAK"}],
                    "exclude": [{"halfSpace": {"point": [0, 1.18, 0], "normal": [0, 1, 0]}}]}}
    ]}"#;

    pub(crate) const DUCK_QUACK: &str = r#"{"name": "Quack", "durationSeconds": 1.0, "looping": true, "tracks": [
        {"kind": "rotate", "part": "lower_beak", "keys": [
            {"time": 0, "eulerDegrees": [0, 0, 0]}, {"time": 0.25, "eulerDegrees": [0, 0, -28]},
            {"time": 0.5, "eulerDegrees": [0, 0, 0]}, {"time": 0.75, "eulerDegrees": [0, 0, -28]},
            {"time": 1.0, "eulerDegrees": [0, 0, 0]}]},
        {"kind": "rotate", "part": "head", "keys": [
            {"time": 0, "eulerDegrees": [0, 0, 0]}, {"time": 0.25, "eulerDegrees": [0, 0, 5]},
            {"time": 0.5, "eulerDegrees": [0, 0, 0]}, {"time": 0.75, "eulerDegrees": [0, 0, 5]},
            {"time": 1.0, "eulerDegrees": [0, 0, 0]}]}
    ]}"#;

    fn segment_duck(app: &mut App) {
        let payload: commands::PartSegmentPayload = serde_json::from_str(DUCK_SEGMENT).unwrap();
        run(app, CommandPayload::PartSegment(payload)).unwrap();
    }

    fn info<'a>(infos: &'a [PartInfo], name: &str) -> &'a PartInfo {
        infos.iter().find(|p| p.name == name).unwrap()
    }

    /// Model-space positions with the playing-clip matrices applied.
    fn skinned_positions(app: &App, matrices: &[Mat4]) -> Vec<Vec3> {
        let skin = app
            .editable_mesh
            .rig
            .vertex_skin(&app.mesh_parts, app.editable_mesh.positions.len());
        app.editable_mesh
            .positions
            .iter()
            .zip(&skin)
            .map(|(p, s)| {
                (0..4)
                    .filter(|&k| s.weights[k] > 0.0)
                    .map(|k| {
                        matrices[s.joints[k] as usize - 1].transform_point3(Vec3::from(*p))
                            * s.weights[k]
                    })
                    .sum()
            })
            .collect()
    }

    #[test]
    fn duck_segments_into_head_beak_and_body_and_undoes() {
        let mut app = duck_app();
        let before = app.editable_mesh.clone();
        segment_duck(&mut app);
        let infos = app.part_infos();
        let names: Vec<&str> = infos.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["LOD3spShape", "body", "head", "upper_beak", "lower_beak"]
        );
        for (name, lo, hi) in [
            ("head", 450, 1100),
            ("upper_beak", 150, 400),
            ("lower_beak", 60, 300),
            ("body", 1000, 1800),
        ] {
            let n = info(&infos, name).vertex_count;
            assert!((lo..=hi).contains(&n), "{name}: {n} vertices");
        }
        assert_eq!(info(&infos, "lower_beak").parent.as_deref(), Some("head"));
        assert_eq!(info(&infos, "head").parent.as_deref(), Some("body"));
        assert_eq!(info(&infos, "body").parent, None);
        assert!(info(&infos, "lower_beak")
            .pivot
            .abs_diff_eq(Vec3::new(0.62, 1.17, -0.155), 1e-6));
        // The lower beak is below the upper one.
        assert!(info(&infos, "lower_beak").center.y < info(&infos, "upper_beak").center.y);
        // Weights are soft near the seams and sum to one everywhere.
        let soft = app
            .editable_mesh
            .rig
            .skin
            .iter()
            .filter(|s| s.weights[1] > 0.0)
            .count();
        assert!(soft > 20, "{soft} blended vertices");
        assert!(app
            .editable_mesh
            .rig
            .skin
            .iter()
            .all(|s| (s.weights.iter().sum::<f32>() - 1.0).abs() < 1e-4));

        // Pivot edits are commands too.
        run(
            &mut app,
            CommandPayload::PartSetPivot(commands::PartSetPivotPayload {
                part: "lower_beak".into(),
                pivot: [0.6, 1.16, -0.15],
            }),
        )
        .unwrap();
        assert_eq!(app.editable_mesh.rig.segments[3].pivot, [0.6, 1.16, -0.15]);
        run(&mut app, CommandPayload::HistoryUndo).unwrap();
        assert_eq!(
            app.editable_mesh.rig.segments[3].pivot,
            [0.62, 1.17, -0.155]
        );
        run(&mut app, CommandPayload::HistoryUndo).unwrap();
        assert_eq!(app.editable_mesh, before, "undo removes the split");
        run(&mut app, CommandPayload::HistoryRedo).unwrap();
        assert_eq!(app.part_infos().len(), 5);
    }

    #[test]
    fn quack_moves_only_the_beak_and_head_without_tearing() {
        let mut app = duck_app();
        segment_duck(&mut app);
        let quack: AnimationCreatePartClipPayload = serde_json::from_str(DUCK_QUACK).unwrap();
        run(&mut app, CommandPayload::AnimationCreatePartClip(quack)).unwrap();
        let clip = app.part_clip("part_clip_quack").unwrap().clone();
        let rest: Vec<Vec3> = app
            .editable_mesh
            .positions
            .iter()
            .map(|p| Vec3::from(*p))
            .collect();
        let open = skinned_positions(&app, &app.part_matrices(&clip, 0.25));
        let labels = app
            .editable_mesh
            .rig
            .vertex_labels(&app.mesh_parts, rest.len());
        let slot =
            |name: &str| 1 + app.rig_parts().iter().position(|p| p.name == name).unwrap() as u16;
        let moved = |v: usize| open[v].distance(rest[v]);
        // The body stays still (away from the neck seam); the lower beak moves most.
        let body_far: Vec<usize> = (0..rest.len())
            .filter(|&v| labels[v] == slot("body") && rest[v].y < 0.9)
            .collect();
        assert!(!body_far.is_empty());
        assert!(body_far.iter().all(|&v| moved(v) < 1e-6));
        let lower: Vec<usize> = (0..rest.len())
            .filter(|&v| labels[v] == slot("lower_beak"))
            .collect();
        let max_lower = lower.iter().map(|&v| moved(v)).fold(0.0, f32::max);
        assert!(max_lower > 0.1, "the beak opens: {max_lower}");
        // It opens DOWNWARD: the beak tip drops.
        let tip = *lower
            .iter()
            .max_by(|&&a, &&b| rest[a].x.total_cmp(&rest[b].x))
            .unwrap();
        assert!(
            open[tip].y < rest[tip].y - 0.05,
            "{} -> {}",
            rest[tip],
            open[tip]
        );
        // No tearing: vertices at the same rest position stay together, and
        // no triangle edge stretches more than 3x (or 0.15 units).
        let mut by_pos: HashMap<[u32; 3], usize> = HashMap::new();
        for (v, p) in app.editable_mesh.positions.iter().enumerate() {
            let key = p.map(f32::to_bits);
            if let Some(&first) = by_pos.get(&key) {
                assert!(
                    open[v].distance(open[first]) < 1e-5,
                    "seam vertex {v} split"
                );
            } else {
                by_pos.insert(key, v);
            }
        }
        let mut worst: f32 = 0.0;
        for tri in app.editable_mesh.indices.chunks_exact(3) {
            for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                let (a, b) = (a as usize, b as usize);
                let before = rest[a].distance(rest[b]);
                let after = open[a].distance(open[b]);
                worst = worst.max(after / before.max(1e-6));
                assert!(
                    after <= 3.0 * before + 1e-4 || after < 0.15,
                    "edge {a}-{b}: {before} -> {after}"
                );
            }
        }
        assert!(worst > 1.0, "something stretched at the hinge");
    }

    /// A reply as the assistant would write it for "make the duck quack".
    fn quack_reply() -> String {
        format!(
            "The duck is one mesh, so I'll split off the head and the two halves of the beak \
             (hinged at the back of the beak, where it meets the head), then open and close \
             only the lower beak with a small head tilt. The body stays still.\n\n\
             ```json\n{{\n  \"type\": \"command_proposal\",\n  \"summary\": \"Split the duck's \
             head and beak and make it quack.\",\n  \"commands\": [\n    \
             {{ \"name\": \"part.segment\", \"payload\": {DUCK_SEGMENT} }},\n    \
             {{ \"name\": \"animation.create_part_clip\", \"payload\": {DUCK_QUACK} }}\n  ],\n  \
             \"confidence\": 0.8,\n  \"requiresUserApproval\": true\n}}\n```"
        )
    }

    #[test]
    fn ai_quack_reply_segments_and_animates_in_one_undo_step() {
        let mut app = duck_app();
        let before = app.editable_mesh.clone();
        let result = reply(&mut app, "make the duck quack", &quack_reply()).unwrap();
        assert_eq!(
            result["applied"], true,
            "segment + clip pass the dry-run and apply"
        );
        let names: Vec<String> = app.part_infos().into_iter().map(|p| p.name).collect();
        assert!(names.iter().any(|n| n == "lower_beak"), "{names:?}");
        assert_eq!(
            app.part_playback.as_ref().map(|p| p.clip_id.as_str()),
            Some("part_clip_quack")
        );
        assert_eq!(
            app.command_router.as_ref().unwrap().command_history().len(),
            1
        );
        // The clip animates the beak and head only.
        let clip = app.part_clip("part_clip_quack").unwrap();
        let parts: Vec<_> = clip.tracks.iter().filter_map(|t| t.part()).collect();
        assert_eq!(parts, ["lower_beak", "head"]);
        // One undo takes both back.
        run(&mut app, CommandPayload::HistoryUndo).unwrap();
        assert_eq!(app.editable_mesh, before);
        assert!(app.part_clips.is_empty());
        // The prompt the assistant saw offers the analysis, schema and guide.
        let prompt = ai_contract::build_system_prompt(&app.build_live_context());
        for needle in [
            "PART SEGMENTATION",
            "orange_1",
            "\"halfSpace\"",
            "lower_beak",
            "part.merge",
        ] {
            assert!(prompt.contains(needle), "prompt lacks {needle}");
        }
    }

    #[test]
    fn segmentation_survives_the_project_file() {
        let mut app = duck_app();
        segment_duck(&mut app);
        let quack: AnimationCreatePartClipPayload = serde_json::from_str(DUCK_QUACK).unwrap();
        run(&mut app, CommandPayload::AnimationCreatePartClip(quack)).unwrap();
        let json = app.build_project_file().to_json().unwrap();
        let proj = crate::project::ProjectFileV1::from_json(&json).unwrap();
        let saved = proj.part_rig.as_ref().expect("the split is saved");
        assert_eq!(saved.segments.len(), 4);
        assert!(saved.skin.len() < app.editable_mesh.positions.len() + 1);
        let mut reopened = duck_app();
        let problems = reopened.restore_project_state(&proj);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(reopened.editable_mesh.rig, app.editable_mesh.rig);
        assert_eq!(reopened.part_clips, app.part_clips);
        // Unsegmented models save no rig.
        let plain = duck_app().build_project_file();
        assert!(plain.part_rig.is_none());
    }

    #[test]
    fn segmented_duck_exports_and_loads_back_playing() {
        let mut app = duck_app();
        segment_duck(&mut app);
        let quack: AnimationCreatePartClipPayload = serde_json::from_str(DUCK_QUACK).unwrap();
        run(&mut app, CommandPayload::AnimationCreatePartClip(quack)).unwrap();
        let source = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/processed/avatars/bodies/duck.glb"),
        )
        .unwrap();
        let rig = app.rig_export().expect("segmented");
        let bytes = export::gltf::export_glb_with_rig(
            &source,
            &app.mesh_parts,
            &app.editable_mesh.positions,
            None,
            &app.part_animations_for_export(),
            Some(&rig),
        )
        .unwrap();
        let (document, buffers, images) = gltf::import_slice(&bytes).unwrap();
        let parsed =
            renderer::gltf_loader::parse_document(&document, &buffers, &images, "x".into())
                .unwrap();
        let mut loaded = duck_app();
        loaded.set_mesh_geometry(
            parsed.vertices.iter().map(|v| v.pos).collect(),
            parsed.indices.clone(),
            parsed.vertices.iter().map(|v| v.uv).collect(),
            None,
            parsed.parts.clone(),
            parsed.vertices.iter().map(|v| v.normal).collect(),
        );
        loaded.install_loaded_rig(parsed.rig, parsed.part_clips);
        let names: Vec<String> = loaded.part_infos().into_iter().map(|p| p.name).collect();
        assert_eq!(
            names,
            ["LOD3spShape", "body", "head", "upper_beak", "lower_beak"]
        );
        assert_eq!(
            loaded.part_playback.as_ref().map(|p| p.clip_id.as_str()),
            Some("part_clip_quack"),
            "a file's own clip plays"
        );
        // At the exported samples (30 fps) the reloaded duck moves like the
        // one we exported (between samples glTF interpolates the samples).
        for t in [0.2f32, 0.6, 0.8] {
            let a = skinned_positions(
                &app,
                &app.part_matrices(app.part_clip("part_clip_quack").unwrap(), t),
            );
            let b = skinned_positions(
                &loaded,
                &loaded.part_matrices(loaded.part_clip("part_clip_quack").unwrap(), t),
            );
            let worst = a
                .iter()
                .zip(&b)
                .map(|(p, q)| p.distance(*q))
                .fold(0.0, f32::max);
            assert!(worst < 1e-3, "t={t}: {worst}");
        }
    }

    #[test]
    fn part_place_turns_normals_and_undo_restores_them() {
        let mut app = helicopter_app();
        let rest_center = center_of(&app, "blades_0");
        let range = app.mesh_parts[1].vertex_range.clone();
        let normals_before = app.editable_mesh.normals.clone();
        run(&mut app, knock_down()).unwrap();
        assert!(center_of(&app, "blades_0").abs_diff_eq(Vec3::new(0.0, 0.35, -0.69), 1e-4));
        // An upward-facing blade normal now faces -Z (rotated 90° about X).
        let i = range
            .clone()
            .find(|&i| normals_before[i][1] > 0.99)
            .expect("a blade vertex facing up");
        let n = Vec3::from(app.editable_mesh.normals[i]);
        assert!(n.abs_diff_eq(Vec3::new(0.0, 0.0, 1.0), 1e-3), "{n}");
        // Body untouched.
        let body = app.mesh_parts[0].vertex_range.clone();
        assert_eq!(
            app.editable_mesh.positions[body.clone()],
            app.mesh_original_positions[body]
        );
        let row = app.part_infos()[1].placement;
        assert!((row.euler_degrees()[0] - 90.0).abs() < 1e-3);

        run(&mut app, CommandPayload::HistoryUndo).unwrap();
        assert_eq!(app.editable_mesh.normals, normals_before);
        assert!(center_of(&app, "blades_0").abs_diff_eq(rest_center, 1e-5));
        assert!(app.editable_mesh.part_placements.is_empty());
    }

    #[test]
    fn ai_fix_reply_is_applied_at_once_as_one_undo_step() {
        let mut app = helicopter_app();
        let rest_center = center_of(&app, "blades_0");
        run(&mut app, knock_down()).unwrap();
        let undo_depth = app.command_router.as_ref().unwrap().command_history().len();

        let fixed_result =
            reply(&mut app, "the helicopter looks broken, fix it", FIX_REPLY).unwrap();
        assert_eq!(fixed_result["applied"], true);
        let notice = app.ai_notice.clone().unwrap();
        assert!(notice.contains("Applied:"), "{notice}");
        assert_eq!(app.ai_notice_steps, 1);
        let fixed = center_of(&app, "blades_0");
        assert!(
            fixed.abs_diff_eq(Vec3::new(0.0, 3.3, -0.69), 1e-3),
            "{fixed}"
        );
        assert!(
            (fixed - rest_center).length() < 0.02,
            "{fixed} vs {rest_center}"
        );
        // The rotor is flat again: its vertices match the file's.
        let range = app.mesh_parts[1].vertex_range.clone();
        for i in range {
            let a = Vec3::from(app.editable_mesh.positions[i]);
            let b = Vec3::from(app.mesh_original_positions[i]);
            assert!((a - b).length() < 0.02, "{a} vs {b}");
        }

        let animated = reply(&mut app, "now make it fly", ANIMATE_REPLY).unwrap();
        assert_eq!(
            animated["applied"], true,
            "dependent steps pass the dry-run"
        );
        // Both batches share one notice; its Undo takes back both steps.
        assert_eq!(app.ai_notice_steps, 2);
        let ids: Vec<_> = app.part_clips.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["part_clip_fly_forward", "part_clip_flying"]);
        assert_eq!(
            app.part_playback.as_ref().map(|p| p.clip_id.as_str()),
            Some("part_clip_flying")
        );
        let history = app.command_router.as_ref().unwrap().command_history();
        assert_eq!(history.len(), undo_depth + 2, "one undo step per reply");
        assert!(app.panel_status.can_undo);

        // Undo the animation reply: both clips go, the fix stays.
        run(&mut app, CommandPayload::HistoryUndo).unwrap();
        assert!(app.part_clips.is_empty());
        assert!(app.part_playback.is_none());
        assert!(center_of(&app, "blades_0").abs_diff_eq(fixed, 1e-5));
        // Undo the fix: the rotor is knocked down again.
        run(&mut app, CommandPayload::HistoryUndo).unwrap();
        assert!(center_of(&app, "blades_0").abs_diff_eq(Vec3::new(0.0, 0.35, -0.69), 1e-4));
    }

    #[test]
    fn commands_outside_the_safe_set_are_refused_and_nothing_is_applied() {
        let mut app = helicopter_app();
        run(&mut app, knock_down()).unwrap();
        let history = app.command_router.as_ref().unwrap().command_history().len();
        // part.reset is not for the assistant, not even as a dry run.
        let err = reply(
            &mut app,
            "fix it",
            r#"{"summary":"reset","commands":[{"name":"part.reset","payload":{"part":"blades_0"}}]}"#,
        )
        .unwrap_err();
        assert!(err.0.contains("not available to the AI"), "{}", err.0);
        assert!(center_of(&app, "blades_0").abs_diff_eq(Vec3::new(0.0, 0.35, -0.69), 1e-4));
        // A model swap needs the user.
        let err = reply(
            &mut app,
            "use the duck",
            r#"{"summary":"duck","commands":[{"name":"avatar.equip_asset","payload":{"avatarId":"avatar_001","slot":"body","assetId":"body_duck_001"}}]}"#,
        )
        .unwrap_err();
        assert!(err.0.contains("needs the user's approval"), "{}", err.0);
        // So does anything about projects or the undo stack.
        for name in ["project.save_as", "history.undo"] {
            let err = reply(
                &mut app,
                "x",
                &format!(r#"{{"commands":[{{"name":"{name}","payload":{{"path":"x"}}}}]}}"#),
            )
            .unwrap_err();
            assert!(err.0.contains("\"applied\": false"), "{name}: {}", err.0);
        }
        // An invalid step (unknown part) is not applied either, and neither
        // is a valid step before it: all or nothing.
        let err = reply(
            &mut app,
            "spin",
            r#"{"summary":"x","commands":[
                {"name":"part.place","payload":{"part":"blades_0","center":[0,1,0]}},
                {"name":"animation.create_part_clip","payload":{"name":"Spin","durationSeconds":1,"looping":true,"tracks":[{"kind":"spin","part":"rotor","axis":[0,1,0],"revolutionsPerSecond":3}]}}]}"#,
        )
        .unwrap_err();
        assert!(err.0.contains("\"applied\": false"), "{}", err.0);
        assert!(app.part_clips.is_empty());
        assert!(center_of(&app, "blades_0").abs_diff_eq(Vec3::new(0.0, 0.35, -0.69), 1e-4));
        assert_eq!(
            app.command_router.as_ref().unwrap().command_history().len(),
            history,
            "nothing was recorded"
        );
    }

    #[test]
    fn placement_normals_and_clips_survive_the_project_file() {
        let mut app = helicopter_app();
        run(&mut app, knock_down()).unwrap();
        reply(&mut app, "animate", ANIMATE_REPLY).unwrap();
        let json = app.build_project_file().to_json().unwrap();
        let proj = crate::project::ProjectFileV1::from_json(&json).unwrap();
        assert!(proj.mesh_edit.as_ref().unwrap().normals.is_some());
        assert_eq!(proj.part_clips.len(), 2);

        let mut reopened = helicopter_app();
        let problems = reopened.restore_project_state(&proj);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            reopened.editable_mesh.positions,
            app.editable_mesh.positions
        );
        assert_eq!(reopened.editable_mesh.normals, app.editable_mesh.normals);
        assert_eq!(
            reopened.editable_mesh.part_placements,
            app.editable_mesh.part_placements
        );
        assert_eq!(reopened.part_clips, app.part_clips);
        // part.reset after reopening restores the file's normals too.
        run(
            &mut reopened,
            CommandPayload::PartReset(PartResetPayload { part: None }),
        )
        .unwrap();
        assert_eq!(
            reopened.editable_mesh.normals,
            reopened.mesh_original_normals
        );
        assert_eq!(
            reopened.editable_mesh.positions,
            reopened.mesh_original_positions
        );
    }

    #[test]
    fn export_samples_every_part_clip() {
        let mut app = helicopter_app();
        reply(&mut app, "animate", ANIMATE_REPLY).unwrap();
        let animations = app.part_animations_for_export();
        assert_eq!(animations.len(), 2);
        let forward = &animations[0];
        assert_eq!(forward.name, "Fly forward");
        assert_eq!(forward.times.len(), 91, "3 s at 30 fps, both ends");
        assert_eq!(forward.part_matrices[0].len(), app.mesh_parts.len());
        // The whole model has moved 5 units along +Z at the end.
        let end = forward.part_matrices.last().unwrap()[0];
        assert!(end
            .transform_point3(Vec3::ZERO)
            .abs_diff_eq(Vec3::new(0.0, 0.0, 5.0), 1e-3));
        let flying = &animations[1];
        assert_eq!(flying.times.len(), 60, "a loop stops short of its end");
    }

    #[test]
    fn playback_ticks_and_disables_vertex_picking() {
        let mut app = helicopter_app();
        reply(&mut app, "animate", ANIMATE_REPLY).unwrap();
        assert!(app.part_clip_playing());
        app.tick_part_playback(0.25);
        assert!(app.current_part_palette().is_some());
        assert!(!app.mesh_edit_begin_drag([10.0, 10.0]));
        app.stop_part_clip();
        assert!(app.current_part_palette().is_none());
    }

    // ── The AI tools on the duck (the same calls MCP clients make) ──────────

    fn tool(app: &mut App, name: &str, args: serde_json::Value) -> ai_tools::ToolOutput {
        ai_tools::run_state(app, name, args).expect("a state tool")
    }

    fn quack_commands() -> Vec<serde_json::Value> {
        vec![
            serde_json::json!({"name": "part.segment",
                "payload": serde_json::from_str::<serde_json::Value>(DUCK_SEGMENT).unwrap()}),
            serde_json::json!({"name": "animation.create_part_clip",
                "payload": serde_json::from_str::<serde_json::Value>(DUCK_QUACK).unwrap()}),
        ]
    }

    #[test]
    fn tools_describe_the_duck_and_its_commands() {
        let mut app = duck_app();
        let info = tool(&mut app, "get_scene_info", serde_json::json!({}));
        let info = info.structured.unwrap();
        assert_eq!(info["loaded"], true);
        assert_eq!(info["model"]["id"], "body_duck_001");
        assert_eq!(info["model"]["source"], "builtin");
        assert!(info["triangle_count"].as_u64().unwrap() > 100);
        assert_eq!(info["bounds"]["min"].as_array().unwrap().len(), 3);

        let parts = tool(&mut app, "list_parts", serde_json::json!({}))
            .structured
            .unwrap();
        let rows = parts["parts"].as_array().unwrap();
        assert_eq!(rows[0]["name"], "LOD3spShape");
        assert!(rows[0]["triangle_count"].as_u64().unwrap() > 100);
        assert_eq!(rows[0]["segment"], false);
        assert!(rows[0]["pivot"].is_array() && rows[0]["parent"].is_null());
        assert!(parts["segmentation_analysis"]
            .as_str()
            .unwrap()
            .contains("orange"));

        let listed = tool(&mut app, "list_commands", serde_json::json!({}))
            .structured
            .unwrap();
        let names: Vec<&str> = listed["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        for needed in [
            "part.segment",
            "part.place",
            "part.set_pivot",
            "part.merge",
            "animation.create_part_clip",
            "animation.delete_part_clip",
        ] {
            assert!(names.contains(&needed), "{needed} in {names:?}");
        }
        for banned in [
            "part.reset",
            "avatar.equip_asset",
            "project.save_as",
            "history.undo",
        ] {
            assert!(!names.contains(&banned), "{banned} must not be offered");
        }
        let segment = listed["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "part.segment")
            .unwrap();
        assert_eq!(segment["payload_schema"]["required"][0], "part");
        assert!(segment["guide"].as_str().unwrap().len() > 200);
        // The filter narrows the list.
        let only = tool(
            &mut app,
            "list_commands",
            serde_json::json!({"filter": "part."}),
        )
        .structured
        .unwrap();
        assert!(only["commands"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["name"].as_str().unwrap().starts_with("part.")
                || c["name"].as_str().unwrap().contains("part_clip")));
    }

    #[test]
    fn tools_segment_and_animate_the_duck_with_dry_run_play_and_undo() {
        let mut app = duck_app();
        let before = app.editable_mesh.clone();
        // Dry run: valid, nothing changes.
        let dry = tool(
            &mut app,
            "run_commands",
            serde_json::json!({"commands": quack_commands(), "dry_run": true}),
        );
        assert!(!dry.is_error, "{}", dry.text_content());
        let dry = dry.structured.unwrap();
        assert_eq!(dry["valid"], true);
        assert_eq!(dry["applied"], false);
        assert_eq!(app.editable_mesh, before);
        assert!(app.part_clips.is_empty());
        // Apply: one undo step, the new parts are listed, the clip plays.
        let done = tool(
            &mut app,
            "run_commands",
            serde_json::json!({"commands": quack_commands(), "label": "Duck quack"}),
        );
        assert!(!done.is_error, "{}", done.text_content());
        let done = done.structured.unwrap();
        assert_eq!(done["applied"], true);
        assert_eq!(done["undo_label"], "AI: Duck quack");
        assert!(done["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "lower_beak"));
        assert_eq!(done["part_clips"][0], "part_clip_quack");
        assert_eq!(
            app.command_router.as_ref().unwrap().command_history().len(),
            1
        );
        assert!(app.ai_notice.as_deref().unwrap().contains("Duck quack"));
        let parts = tool(&mut app, "list_parts", serde_json::json!({}))
            .structured
            .unwrap();
        let beak = parts["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "lower_beak")
            .unwrap();
        assert_eq!(beak["segment"], true);
        assert_eq!(beak["parent"], "head");
        // Playback.
        app.stop_part_clip();
        let played = tool(
            &mut app,
            "play_clip",
            serde_json::json!({"clip_id": "part_clip_quack"}),
        );
        assert!(!played.is_error);
        assert!(app.part_playback.is_some());
        let info = tool(&mut app, "get_scene_info", serde_json::json!({}))
            .structured
            .unwrap();
        assert_eq!(info["animations"][0]["playing"], true);
        assert_eq!(info["segmented"], true);
        let bad = tool(
            &mut app,
            "play_clip",
            serde_json::json!({"clip_id": "nope"}),
        );
        assert!(bad.is_error && bad.text_content().contains("part_clip_quack"));
        let stopped = tool(&mut app, "stop_clip", serde_json::json!({}));
        assert!(!stopped.is_error && app.part_playback.is_none());
        // One undo takes all of it back.
        let undone = tool(&mut app, "undo", serde_json::json!({}));
        assert!(!undone.is_error, "{}", undone.text_content());
        assert_eq!(app.editable_mesh, before);
        assert!(app.part_clips.is_empty());
        assert!(tool(&mut app, "undo", serde_json::json!({})).is_error);
    }

    #[test]
    fn tool_errors_name_the_step_and_change_nothing() {
        let mut app = duck_app();
        let mut commands = quack_commands();
        commands[1]["payload"]["tracks"][0]["part"] = serde_json::json!("no_such_part");
        let out = tool(
            &mut app,
            "run_commands",
            serde_json::json!({"commands": commands}),
        );
        assert!(out.is_error);
        let text = out.text_content();
        assert!(
            text.contains("\"applied\": false") && text.contains("\"index\": 1"),
            "{text}"
        );
        assert!(app.part_clips.is_empty());
        assert!(!app.editable_mesh.rig.is_segmented(), "all or nothing");
        // Unknown commands and bad payloads are reported before anything runs.
        let out = tool(
            &mut app,
            "run_commands",
            serde_json::json!({"commands": [{"name": "nope.nothing"}]}),
        );
        assert!(out.is_error && out.text_content().contains("unknown command"));
        // Unsafe file names never reach the host.
        for name in ["../x.glb", "a/b.glb", "C:\\x.glb"] {
            let out = tool(
                &mut app,
                "export_glb",
                serde_json::json!({"file_name": name}),
            );
            assert!(out.is_error, "{name}");
        }
        let out = tool(
            &mut app,
            "load_model",
            serde_json::json!({"library_id": "x", "path": "y"}),
        );
        assert!(out.is_error);
        let out = tool(
            &mut app,
            "load_model",
            serde_json::json!({"path": "does/not/exist.glb"}),
        );
        assert!(out.is_error && out.text_content().contains(".glb"));
    }

    #[test]
    fn render_views_without_a_gpu_is_a_clear_error() {
        let mut app = duck_app();
        let out = tool(&mut app, "render_views", serde_json::json!({}));
        assert!(out.is_error, "no renderer in unit tests");
        assert!(
            out.text_content().contains("Rendering failed"),
            "{}",
            out.text_content()
        );
        let mut empty = App::new(StartupOptions::default()).unwrap();
        let out = tool(&mut empty, "render_views", serde_json::json!({}));
        assert!(out.text_content().contains("No model is loaded"));
        assert!(tool(&mut empty, "list_parts", serde_json::json!({})).is_error);
    }

    // ── One chat per model ──────────────────────────────────────────────────

    #[test]
    fn the_chat_follows_the_model_and_the_project_carries_it() {
        use crate::ai_chat::MessageRole;
        let mut app = duck_app();
        app.sync_ai_chat();
        assert_eq!(app.ai_chat.key, "asset:body_duck_001");
        assert_eq!(app.ai_chat.label, "Duck");
        app.ai_chat.push(MessageRole::User, "make it quack");
        app.ai_chat.push(MessageRole::Assistant, "Done.");

        // Another model: an empty chat of its own.
        app.model_source = ModelSource::Asset("body_helicopter_001".into());
        app.static_label = "Helicopter".into();
        assert!(app.sync_ai_chat());
        assert!(app.ai_chat.messages.is_empty());
        app.ai_chat.push(MessageRole::User, "spin the rotor");

        // A file is its own model too.
        app.model_source = ModelSource::File(PathBuf::from("hero.glb"));
        assert!(app.sync_ai_chat());
        assert!(app.ai_chat.messages.is_empty());

        // Back to the duck: its conversation is back.
        app.model_source = ModelSource::Asset("body_duck_001".into());
        assert!(app.sync_ai_chat());
        assert_eq!(app.ai_chat.messages.len(), 2);

        // The project file carries the chat of its model, as text.
        let proj = app.build_project_file();
        assert_eq!(proj.ai_chat.len(), 2);
        assert_eq!(proj.ai_chat[0].role, "user");
        let json = proj.to_json().unwrap();
        let proj = crate::project::ProjectFileV1::from_json(&json).unwrap();
        let mut reopened = duck_app();
        assert!(reopened.restore_project_state(&proj).is_empty());
        assert_eq!(reopened.ai_chat.messages.len(), 2);
        assert_eq!(reopened.ai_chat.messages[0].content, "make it quack");
        // A chat that already continues the project's is kept.
        reopened.ai_chat.push(MessageRole::User, "and again");
        reopened.restore_project_chat(&proj.ai_chat);
        assert_eq!(reopened.ai_chat.messages.len(), 3);
        // Clearing forgets it, for that model only.
        let store = reopened.chat_store.clone();
        reopened.ai_chat.clear(&store);
        assert!(store.load("asset:body_duck_001").is_empty());
        // The other model's chat (kept in the first app's store) is untouched.
        assert_eq!(app.chat_store.load("asset:body_helicopter_001").len(), 1);
    }

    #[test]
    fn a_turn_runs_its_state_tools_on_the_ui_thread_and_lands_in_the_chat() {
        use crate::ai_chat::{MessageRole, StateCall, TurnHandle, TurnResult, TurnShared};
        use std::sync::{mpsc, Arc, Mutex};
        let mut app = duck_app();
        app.sync_ai_chat();
        app.ai_chat.push(MessageRole::User, "make it quack");
        app.ai_chat.is_loading = true;
        let (tx, rx) = mpsc::sync_channel::<StateCall>(8);
        let shared = Arc::new(Mutex::new(TurnShared::default()));
        app.ai_turn = Some(TurnHandle {
            cancel: chatgpt::CancelToken::new(),
            shared: shared.clone(),
            calls: rx,
        });
        // The worker thread: asks the UI thread to run a tool, waits for the
        // answer, then finishes the turn.
        let worker = std::thread::spawn(move || {
            let (reply, answer) = mpsc::sync_channel(1);
            tx.send(StateCall {
                name: "run_commands".into(),
                args: serde_json::json!({"commands": quack_commands(), "label": "Duck quacks"}),
                reply,
            })
            .unwrap();
            let out = answer
                .recv_timeout(std::time::Duration::from_secs(20))
                .unwrap();
            let mut s = shared.lock().unwrap();
            s.activity = "Thinking…".into();
            s.outcome = Some(Ok(TurnResult {
                text: "The duck quacks now.".into(),
                tool_calls: 1,
            }));
            out
        });
        let mut frames = 0;
        while app.ai_turn.is_some() {
            app.poll_ai_turn();
            frames += 1;
            assert!(frames < 2000, "the turn never finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let out = worker.join().unwrap();
        assert!(!out.is_error, "{}", out.text_content());
        assert!(!app.ai_chat.is_loading);
        let last = app.ai_chat.messages.last().unwrap();
        assert_eq!(
            (last.role, last.content.as_str()),
            (MessageRole::Assistant, "The duck quacks now.")
        );
        // The edit is applied, shown with Undo, and saved with the chat.
        assert!(app.part_clips.iter().any(|c| c.id == "part_clip_quack"));
        assert!(app.ai_notice.as_deref().unwrap().starts_with("Applied:"));
        assert_eq!(app.chat_store.load("asset:body_duck_001").len(), 2);
        // Undo from the chat takes the edit back.
        app.undo_ai_notice();
        assert!(app.part_clips.is_empty());
        assert!(app.ai_notice.is_none());
    }

    #[test]
    fn a_failed_turn_shows_the_error_and_keeps_the_conversation() {
        use crate::ai_chat::{MessageRole, TurnFailure, TurnHandle, TurnShared};
        use std::sync::{mpsc, Arc, Mutex};
        let mut app = duck_app();
        app.sync_ai_chat();
        app.ai_chat.push(MessageRole::User, "hello");
        app.ai_chat.is_loading = true;
        let (_tx, rx) = mpsc::sync_channel(1);
        let shared = Arc::new(Mutex::new(TurnShared::default()));
        shared.lock().unwrap().outcome = Some(Err(TurnFailure {
            message: "The assistant stopped after 24 tool steps without finishing.".into(),
            cancelled: false,
        }));
        app.ai_turn = Some(TurnHandle {
            cancel: chatgpt::CancelToken::new(),
            shared,
            calls: rx,
        });
        assert!(app.poll_ai_turn());
        assert!(app.ai_turn.is_none() && !app.ai_chat.is_loading);
        assert!(app
            .ai_chat
            .last_error
            .as_deref()
            .unwrap()
            .contains("24 tool steps"));
        assert_eq!(app.ai_chat.messages.len(), 1, "the question is kept");
        assert_eq!(app.chat_store.load("asset:body_duck_001").len(), 1);
    }
}
