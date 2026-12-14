//! Rigid parts of the loaded model: `part.place` / `part.reset` vertex edits,
//! part motion clips (create / delete / play), the per-frame skin palette
//! that moves the parts on screen, GLB export of the clips, and framing of
//! static models.
//!
//! This is a child module of `app`, so it works on `App`'s private state.

use animation::{part_skinning_palette, sample_part_clip, ModelPart, PartClip, PartPivot};
use commands::parts::{bounds, place_part};
use commands::{
    AnimationCreatePartClipPayload, AnimationDeletePartClipPayload, PartPlacePayload,
    PartResetPayload,
};
use export::gltf::PartAnimation;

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

/// One part as the AI and the Parts panel see it (model space, current
/// vertices).
#[derive(Debug, Clone, PartialEq)]
pub struct PartInfo {
    pub name: String,
    pub center: Vec3,
    pub size: Vec3,
    pub vertex_count: usize,
    /// False for skinned parts (they follow the skeleton instead).
    pub movable: bool,
    pub placement: PartPlacement,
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

    /// Names of the parts that can move (not skinned).
    pub(super) fn movable_part_names(&self) -> Vec<&str> {
        self.mesh_parts
            .iter()
            .filter(|p| !p.skinned)
            .map(|p| p.name.as_str())
            .collect()
    }

    pub(super) fn part_infos(&self) -> Vec<PartInfo> {
        self.mesh_parts
            .iter()
            .map(|part| {
                let (lo, hi) = self
                    .part_bounds(part)
                    .unwrap_or((part.bounds_min, part.bounds_max));
                PartInfo {
                    name: part.name.clone(),
                    center: (lo + hi) * 0.5,
                    size: hi - lo,
                    vertex_count: part.vertex_range.len(),
                    movable: !part.skinned,
                    placement: self
                        .editable_mesh
                        .part_placements
                        .get(&part.name)
                        .copied()
                        .unwrap_or_default(),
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

    /// One model-space motion matrix per part (in `mesh_parts` order).
    pub(super) fn part_matrices(&self, clip: &PartClip, time: f32) -> Vec<Mat4> {
        let centers: Vec<Vec3> = self
            .mesh_parts
            .iter()
            .map(|p| {
                self.part_bounds(p)
                    .map(|(lo, hi)| (lo + hi) * 0.5)
                    .unwrap_or_else(|| p.center())
            })
            .collect();
        let pivots: Vec<PartPivot<'_>> = self
            .mesh_parts
            .iter()
            .zip(&centers)
            .map(|(p, c)| PartPivot {
                name: &p.name,
                center: *c,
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
        let names = self.movable_part_names();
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
                }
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

    use crate::ai_chat::{AiMessage, MessageRole};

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

    /// The assistant's reply, as text, goes through the real parser.
    fn reply(app: &mut App, user: &str, text: &str) {
        app.ai_chat.messages.push(AiMessage {
            role: MessageRole::User,
            content: user.into(),
        });
        app.ai_chat.messages.push(AiMessage {
            role: MessageRole::Assistant,
            content: text.into(),
        });
        app.process_latest_ai_response();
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

        reply(&mut app, "the helicopter looks broken, fix it", FIX_REPLY);
        assert!(app.ai_proposal_applied, "auto-applied");
        assert!(app
            .ai_notice
            .as_deref()
            .unwrap()
            .contains("Applied automatically"));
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

        reply(&mut app, "now make it fly", ANIMATE_REPLY);
        assert!(app.ai_proposal_applied, "dependent steps pass the dry-run");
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
    fn replies_outside_the_safe_set_wait_for_approval() {
        let mut app = helicopter_app();
        run(&mut app, knock_down()).unwrap();
        // part.reset is not for the assistant: rejected, nothing applied.
        reply(
            &mut app,
            "fix it",
            r#"{"type":"command_proposal","summary":"reset","commands":[{"name":"part.reset","payload":{"part":"blades_0"}}]}"#,
        );
        assert!(!app.ai_proposal_applied);
        assert!(!app.ai_proposal_dry_run.as_ref().unwrap().valid);
        assert!(center_of(&app, "blades_0").abs_diff_eq(Vec3::new(0.0, 0.35, -0.69), 1e-4));
        // A model swap needs the Apply click.
        reply(
            &mut app,
            "use the duck",
            r#"{"type":"command_proposal","summary":"duck","commands":[{"name":"avatar.equip_asset","payload":{"avatarId":"avatar_001","slot":"body","assetId":"body_duck_001"}}]}"#,
        );
        assert!(!app.ai_proposal_applied);
        // An invalid step (unknown part) is not applied either.
        reply(
            &mut app,
            "spin",
            r#"{"type":"command_proposal","summary":"x","commands":[{"name":"animation.create_part_clip","payload":{"name":"Spin","durationSeconds":1,"looping":true,"tracks":[{"kind":"spin","part":"rotor","axis":[0,1,0],"revolutionsPerSecond":3}]}}]}"#,
        );
        assert!(!app.ai_proposal_applied);
        assert!(app.part_clips.is_empty());
    }

    #[test]
    fn placement_normals_and_clips_survive_the_project_file() {
        let mut app = helicopter_app();
        run(&mut app, knock_down()).unwrap();
        reply(&mut app, "animate", ANIMATE_REPLY);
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
        reply(&mut app, "animate", ANIMATE_REPLY);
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
        reply(&mut app, "animate", ANIMATE_REPLY);
        assert!(app.part_clip_playing());
        app.tick_part_playback(0.25);
        assert!(app.current_part_palette().is_some());
        assert!(!app.mesh_edit_begin_drag([10.0, 10.0]));
        app.stop_part_clip();
        assert!(app.current_part_palette().is_none());
    }
}
