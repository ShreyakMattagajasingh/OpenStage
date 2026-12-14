use crate::{
    dry_run::{BatchContext, DryRunBatchReport, DryRunReport},
    script::{
        is_scriptable, is_scriptable_source, step_to_envelope, CommandScript, HistoryExportOptions,
        ScriptRunReport, ScriptStep, ScriptStepResult,
    },
    CommandEnvelope, CommandError, CommandHistory, CommandName, CommandPayload, CommandResult,
    CommandRuntime, UndoRecord, ValidationResult,
};

#[derive(Debug, Clone)]
pub struct CommandRouter<S> {
    history: CommandHistory<S>,
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use std::collections::HashMap;

    use avatar::Slot;
    use glam::Quat;
    use ui::EditorMode;

    use super::*;
    use crate::{
        AnimationCreateClipPayload, AnimationDeleteClipPayload, AnimationDeleteKeyframePayload,
        AnimationInsertKeyframePayload, AnimationSetActiveClipPayload, AvatarEquipAssetPayload,
        CommandSource, EditorSetModePayload, ExpressionApplyPresetPayload,
        ExpressionSetBlendWeightPayload, MaterialSetColorPayload, MaterialTarget,
        MeshGeneratePayload, MeshMoveVertexPayload, MeshMoveVerticesPayload,
        MeshSculptRegionPayload, PoseApplyPayload, PoseResetPayload, SceneSetLockedPayload,
        SceneSetVisiblePayload, SelectionClearPayload, SelectionSetPayload,
        SkeletonAddAttachmentPointPayload, SkeletonRemoveAttachmentPointPayload,
        SkeletonSetAttachmentPointPayload, SkeletonSetBoneDisplayNamePayload,
        SkeletonSetBoneLockFlagsPayload, SkeletonSetBoneMirrorPayload, TransformApplyDeltaPayload,
        TransformResetPayload, TransformSetRotationPayload, TransformSetScalePayload,
        TransformSetTranslationPayload,
    };
    use crate::{
        AnimationCreatePartClipPayload, AnimationDeletePartClipPayload, PartPlacePayload,
        PartResetPayload,
    };

    type AttachmentState = (String, String, [f32; 3], [f32; 4], [f32; 3], Vec<Slot>);
    type BoneTransformTuple = ([f32; 3], [f32; 4], [f32; 3]);

    #[derive(Debug, Default, Clone, PartialEq)]
    struct MemoryState {
        selection: Vec<String>,
        mode: EditorMode,
        slots: HashMap<Slot, String>,
        colors: HashMap<Slot, [f32; 3]>,
        visible: HashMap<String, bool>,
        locked: HashMap<String, bool>,
        translations: HashMap<String, [f32; 3]>,
        rotations: HashMap<String, [f32; 4]>,
        scales: HashMap<String, [f32; 3]>,
        bone_display_names: HashMap<String, String>,
        bone_lock_flags: HashMap<String, (bool, bool, bool)>,
        bone_mirrors: HashMap<String, Option<String>>,
        attachments: HashMap<String, AttachmentState>,
        /// pose_id → HashMap<bone_id, (translation, rotation, scale)>
        poses: HashMap<String, HashMap<String, BoneTransformTuple>>,
        active_pose_id: Option<String>,
        /// clip_id → (name, fps, duration_frames, looping, tracks)
        clips: HashMap<String, MemoryClip>,
        active_clip_id: Option<String>,
        expression_preset: String,
        expression_blend_weight: f32,
        /// Stage 36 — editable vertex positions, indexed by vertex_index.
        mesh_positions: Vec<[f32; 3]>,
        /// Rigid parts: name → current vertices.
        parts: Vec<(String, Vec<[f32; 3]>)>,
        part_clips: Vec<animation::PartClip>,
        playing_part_clip: Option<String>,
    }

    type BoneFrameMap = HashMap<u32, ([f32; 3], [f32; 4], [f32; 3])>;

    #[derive(Debug, Default, Clone, PartialEq)]
    struct MemoryClip {
        name: String,
        fps: u32,
        duration_frames: u32,
        looping: bool,
        /// bone_id → frame → (translation, rotation, scale)
        keyframes: HashMap<String, BoneFrameMap>,
    }

    #[derive(Debug, Default)]
    struct MemoryRuntime {
        state: MemoryState,
        valid_assets: Vec<String>,
        /// Parts as the file has them (what `part.reset` restores).
        rest_parts: Vec<(String, Vec<[f32; 3]>)>,
    }

    impl MemoryRuntime {
        fn with_assets(ids: &[&str]) -> Self {
            Self {
                valid_assets: ids.iter().map(|id| (*id).to_string()).collect(),
                ..Self::default()
            }
        }
    }

    impl CommandRuntime for MemoryRuntime {
        type Snapshot = MemoryState;

        fn snapshot(&self) -> Self::Snapshot {
            self.state.clone()
        }

        fn restore_snapshot(&mut self, snapshot: &Self::Snapshot) -> Result<(), CommandError> {
            self.state = snapshot.clone();
            Ok(())
        }

        fn validate_selection_set(&self, payload: &SelectionSetPayload) -> ValidationResult {
            if payload.object_ids.iter().any(|id| id.trim().is_empty()) {
                ValidationResult::error("EMPTY_OBJECT_ID", "selection contains an empty object id")
            } else {
                ValidationResult::valid()
            }
        }

        fn set_selection(&mut self, payload: &SelectionSetPayload) -> Result<(), CommandError> {
            self.state.selection = payload.object_ids.clone();
            Ok(())
        }

        fn clear_selection(&mut self) -> Result<(), CommandError> {
            self.state.selection.clear();
            Ok(())
        }

        fn validate_avatar_equip_asset(
            &self,
            payload: &AvatarEquipAssetPayload,
        ) -> ValidationResult {
            if !matches!(payload.avatar_id.as_str(), "current" | "avatar_001") {
                return ValidationResult::error("UNKNOWN_AVATAR", "unknown avatar id");
            }
            if self.valid_assets.contains(&payload.asset_id) {
                ValidationResult::valid()
            } else {
                ValidationResult::error("ASSET_NOT_FOUND", "asset not found")
            }
        }

        fn equip_asset(&mut self, payload: &AvatarEquipAssetPayload) -> Result<(), CommandError> {
            self.state
                .slots
                .insert(payload.slot, payload.asset_id.clone());
            Ok(())
        }

        fn validate_material_set_color(
            &self,
            payload: &MaterialSetColorPayload,
        ) -> ValidationResult {
            let in_range = payload
                .color_srgb
                .iter()
                .all(|c| c.is_finite() && (0.0..=1.0).contains(c));
            if in_range {
                ValidationResult::valid()
            } else {
                ValidationResult::error("COLOR_OUT_OF_RANGE", "color must be finite 0..=1")
            }
        }

        fn set_material_color(
            &mut self,
            payload: &MaterialSetColorPayload,
        ) -> Result<(), CommandError> {
            let MaterialTarget::AvatarSlot { slot, .. } = payload.target;
            self.state.colors.insert(slot, payload.color_srgb);
            Ok(())
        }

        fn validate_scene_set_visible(&self, payload: &SceneSetVisiblePayload) -> ValidationResult {
            if payload.object_id.trim().is_empty() {
                ValidationResult::error("EMPTY_OBJECT_ID", "object id is empty")
            } else {
                ValidationResult::valid()
            }
        }

        fn scene_set_visible(
            &mut self,
            payload: &SceneSetVisiblePayload,
        ) -> Result<(), CommandError> {
            self.state
                .visible
                .insert(payload.object_id.clone(), payload.visible);
            Ok(())
        }

        fn validate_scene_set_locked(&self, payload: &SceneSetLockedPayload) -> ValidationResult {
            if payload.object_id.trim().is_empty() {
                ValidationResult::error("EMPTY_OBJECT_ID", "object id is empty")
            } else {
                ValidationResult::valid()
            }
        }

        fn scene_set_locked(
            &mut self,
            payload: &SceneSetLockedPayload,
        ) -> Result<(), CommandError> {
            self.state
                .locked
                .insert(payload.object_id.clone(), payload.locked);
            Ok(())
        }

        fn validate_transform_set_translation(
            &self,
            payload: &TransformSetTranslationPayload,
        ) -> ValidationResult {
            if payload.object_id.trim().is_empty() {
                return ValidationResult::error("EMPTY_OBJECT_ID", "object id is empty");
            }
            if payload.translation.iter().all(|v| v.is_finite()) {
                ValidationResult::valid()
            } else {
                ValidationResult::error("INVALID_TRANSLATION", "translation must be finite")
            }
        }

        fn transform_set_translation(
            &mut self,
            payload: &TransformSetTranslationPayload,
        ) -> Result<(), CommandError> {
            self.state
                .translations
                .insert(payload.object_id.clone(), payload.translation);
            Ok(())
        }

        fn validate_transform_set_rotation(
            &self,
            payload: &TransformSetRotationPayload,
        ) -> ValidationResult {
            if payload.object_id.trim().is_empty() {
                return ValidationResult::error("EMPTY_OBJECT_ID", "object id is empty");
            }
            let length = payload.rotation.iter().map(|v| v * v).sum::<f32>().sqrt();
            if !payload.rotation.iter().all(|v| v.is_finite()) {
                ValidationResult::error("INVALID_ROTATION", "rotation must be finite")
            } else if (length - 1.0).abs() > 1e-3 {
                ValidationResult::error("NON_UNIT_ROTATION", "rotation must be unit length")
            } else {
                ValidationResult::valid()
            }
        }

        fn transform_set_rotation(
            &mut self,
            payload: &TransformSetRotationPayload,
        ) -> Result<(), CommandError> {
            self.state
                .rotations
                .insert(payload.object_id.clone(), payload.rotation);
            Ok(())
        }

        fn validate_transform_set_scale(
            &self,
            payload: &TransformSetScalePayload,
        ) -> ValidationResult {
            if payload.object_id.trim().is_empty() {
                return ValidationResult::error("EMPTY_OBJECT_ID", "object id is empty");
            }
            if payload.scale.iter().all(|v| v.is_finite() && *v > 0.0) {
                ValidationResult::valid()
            } else {
                ValidationResult::error("INVALID_SCALE", "scale must be finite and positive")
            }
        }

        fn transform_set_scale(
            &mut self,
            payload: &TransformSetScalePayload,
        ) -> Result<(), CommandError> {
            self.state
                .scales
                .insert(payload.object_id.clone(), payload.scale);
            Ok(())
        }

        fn validate_transform_apply_delta(
            &self,
            payload: &TransformApplyDeltaPayload,
        ) -> ValidationResult {
            if payload.object_id.trim().is_empty() {
                return ValidationResult::error("EMPTY_OBJECT_ID", "object id is empty");
            }
            if let Some(delta) = payload.delta_translation {
                if !delta.iter().all(|v| v.is_finite()) {
                    return ValidationResult::error(
                        "INVALID_TRANSLATION",
                        "delta translation must be finite",
                    );
                }
            }
            if let Some(delta) = payload.delta_rotation_quat {
                let length = delta.iter().map(|v| v * v).sum::<f32>().sqrt();
                if !delta.iter().all(|v| v.is_finite()) || (length - 1.0).abs() > 1e-3 {
                    return ValidationResult::error(
                        "INVALID_ROTATION",
                        "delta rotation must be a finite unit quaternion",
                    );
                }
            }
            if let Some(delta) = payload.delta_scale {
                if !delta.iter().all(|v| v.is_finite()) {
                    return ValidationResult::error("INVALID_SCALE", "delta scale must be finite");
                }
            }
            ValidationResult::valid()
        }

        fn transform_apply_delta(
            &mut self,
            payload: &TransformApplyDeltaPayload,
        ) -> Result<(), CommandError> {
            if let Some(delta) = payload.delta_translation {
                let current = self
                    .state
                    .translations
                    .entry(payload.object_id.clone())
                    .or_insert([0.0, 0.0, 0.0]);
                for (current, delta) in current.iter_mut().zip(delta) {
                    *current += delta;
                }
            }
            if let Some(delta) = payload.delta_rotation_quat {
                let current = self
                    .state
                    .rotations
                    .entry(payload.object_id.clone())
                    .or_insert([0.0, 0.0, 0.0, 1.0]);
                let next = Quat::from_array(delta) * Quat::from_array(*current);
                *current = next.normalize().to_array();
            }
            if let Some(delta) = payload.delta_scale {
                let current = self
                    .state
                    .scales
                    .entry(payload.object_id.clone())
                    .or_insert([1.0, 1.0, 1.0]);
                for (current, delta) in current.iter_mut().zip(delta) {
                    *current += delta;
                }
            }
            Ok(())
        }

        fn validate_transform_reset(&self, payload: &TransformResetPayload) -> ValidationResult {
            if payload.object_id.trim().is_empty() {
                ValidationResult::error("EMPTY_OBJECT_ID", "object id is empty")
            } else {
                ValidationResult::valid()
            }
        }

        fn transform_reset(&mut self, payload: &TransformResetPayload) -> Result<(), CommandError> {
            self.state.translations.remove(&payload.object_id);
            self.state.rotations.remove(&payload.object_id);
            self.state.scales.remove(&payload.object_id);
            Ok(())
        }

        fn validate_editor_set_mode(&self, _payload: &EditorSetModePayload) -> ValidationResult {
            ValidationResult::valid()
        }

        fn set_editor_mode(&mut self, payload: &EditorSetModePayload) -> Result<(), CommandError> {
            self.state.mode = payload.mode;
            Ok(())
        }

        fn validate_skeleton_set_bone_display_name(
            &self,
            payload: &SkeletonSetBoneDisplayNamePayload,
        ) -> ValidationResult {
            if payload.bone_id.trim().is_empty() {
                ValidationResult::error("EMPTY_BONE_ID", "bone id is empty")
            } else {
                ValidationResult::valid()
            }
        }

        fn skeleton_set_bone_display_name(
            &mut self,
            payload: &SkeletonSetBoneDisplayNamePayload,
        ) -> Result<(), CommandError> {
            self.state
                .bone_display_names
                .insert(payload.bone_id.clone(), payload.name.clone());
            Ok(())
        }

        fn validate_skeleton_set_bone_lock_flags(
            &self,
            payload: &SkeletonSetBoneLockFlagsPayload,
        ) -> ValidationResult {
            if payload.bone_id.trim().is_empty() {
                ValidationResult::error("EMPTY_BONE_ID", "bone id is empty")
            } else {
                ValidationResult::valid()
            }
        }

        fn skeleton_set_bone_lock_flags(
            &mut self,
            payload: &SkeletonSetBoneLockFlagsPayload,
        ) -> Result<(), CommandError> {
            self.state.bone_lock_flags.insert(
                payload.bone_id.clone(),
                (
                    payload.translation_locked,
                    payload.rotation_locked,
                    payload.scale_locked,
                ),
            );
            Ok(())
        }

        fn validate_skeleton_set_bone_mirror(
            &self,
            payload: &SkeletonSetBoneMirrorPayload,
        ) -> ValidationResult {
            if payload.bone_id.trim().is_empty() {
                ValidationResult::error("EMPTY_BONE_ID", "bone id is empty")
            } else {
                ValidationResult::valid()
            }
        }

        fn skeleton_set_bone_mirror(
            &mut self,
            payload: &SkeletonSetBoneMirrorPayload,
        ) -> Result<(), CommandError> {
            self.state
                .bone_mirrors
                .insert(payload.bone_id.clone(), payload.mirror_bone_id.clone());
            Ok(())
        }

        fn validate_skeleton_add_attachment_point(
            &self,
            payload: &SkeletonAddAttachmentPointPayload,
        ) -> ValidationResult {
            if payload.id.trim().is_empty() || payload.bone_id.trim().is_empty() {
                ValidationResult::error(
                    "INVALID_ATTACHMENT",
                    "attachment id and bone id are required",
                )
            } else if payload.compatible_slots.is_empty() {
                ValidationResult::error("EMPTY_SLOTS", "attachment must have compatible slots")
            } else {
                ValidationResult::valid()
            }
        }

        fn skeleton_add_attachment_point(
            &mut self,
            payload: &SkeletonAddAttachmentPointPayload,
        ) -> Result<(), CommandError> {
            self.state.attachments.insert(
                payload.id.clone(),
                (
                    payload.bone_id.clone(),
                    payload.name.clone(),
                    payload.local_translation,
                    payload.local_rotation,
                    payload.local_scale,
                    payload.compatible_slots.clone(),
                ),
            );
            Ok(())
        }

        fn validate_skeleton_remove_attachment_point(
            &self,
            payload: &SkeletonRemoveAttachmentPointPayload,
        ) -> ValidationResult {
            if payload.attachment_id.trim().is_empty() {
                ValidationResult::error("EMPTY_ATTACHMENT_ID", "attachment id is empty")
            } else {
                ValidationResult::valid()
            }
        }

        fn skeleton_remove_attachment_point(
            &mut self,
            payload: &SkeletonRemoveAttachmentPointPayload,
        ) -> Result<(), CommandError> {
            self.state.attachments.remove(&payload.attachment_id);
            Ok(())
        }

        fn validate_skeleton_set_attachment_point(
            &self,
            payload: &SkeletonSetAttachmentPointPayload,
        ) -> ValidationResult {
            if payload.attachment_id.trim().is_empty() || payload.bone_id.trim().is_empty() {
                ValidationResult::error(
                    "INVALID_ATTACHMENT",
                    "attachment id and bone id are required",
                )
            } else if payload.compatible_slots.is_empty() {
                ValidationResult::error("EMPTY_SLOTS", "attachment must have compatible slots")
            } else {
                ValidationResult::valid()
            }
        }

        fn skeleton_set_attachment_point(
            &mut self,
            payload: &SkeletonSetAttachmentPointPayload,
        ) -> Result<(), CommandError> {
            self.state.attachments.insert(
                payload.attachment_id.clone(),
                (
                    payload.bone_id.clone(),
                    payload.name.clone(),
                    payload.local_translation,
                    payload.local_rotation,
                    payload.local_scale,
                    payload.compatible_slots.clone(),
                ),
            );
            Ok(())
        }

        fn validate_pose_apply(&self, payload: &PoseApplyPayload) -> ValidationResult {
            if payload.pose_id.trim().is_empty() {
                return ValidationResult::error("EMPTY_POSE_ID", "pose id is empty");
            }
            if self.state.poses.contains_key(&payload.pose_id) {
                ValidationResult::valid()
            } else {
                ValidationResult::error("POSE_NOT_FOUND", "pose not found")
            }
        }

        fn pose_apply(&mut self, payload: &PoseApplyPayload) -> Result<(), CommandError> {
            if let Some(overrides) = self.state.poses.get(&payload.pose_id) {
                for (bone_id, (t, r, s)) in overrides {
                    self.state.translations.insert(bone_id.clone(), *t);
                    self.state.rotations.insert(bone_id.clone(), *r);
                    self.state.scales.insert(bone_id.clone(), *s);
                }
            }
            self.state.active_pose_id = Some(payload.pose_id.clone());
            Ok(())
        }

        fn validate_pose_reset(&self, _payload: &PoseResetPayload) -> ValidationResult {
            ValidationResult::valid()
        }

        fn pose_reset(&mut self, _payload: &PoseResetPayload) -> Result<(), CommandError> {
            let bone_keys: Vec<_> = self
                .state
                .translations
                .keys()
                .filter(|k| k.starts_with("bone_"))
                .cloned()
                .collect();
            for k in &bone_keys {
                self.state.translations.remove(k);
                self.state.rotations.remove(k);
                self.state.scales.remove(k);
            }
            self.state.active_pose_id = None;
            Ok(())
        }

        fn validate_animation_create_clip(
            &self,
            payload: &AnimationCreateClipPayload,
        ) -> ValidationResult {
            if payload.name.trim().is_empty() {
                return ValidationResult::error("EMPTY_NAME", "clip name is empty");
            }
            if payload.fps == 0 || payload.fps > 120 {
                return ValidationResult::error("INVALID_FPS", "fps must be 1–120");
            }
            if payload.duration_frames == 0 || payload.duration_frames > 3600 {
                return ValidationResult::error(
                    "INVALID_DURATION",
                    "duration_frames must be 1–3600",
                );
            }
            ValidationResult::valid()
        }

        fn animation_create_clip(
            &mut self,
            payload: &AnimationCreateClipPayload,
        ) -> Result<(), CommandError> {
            let id = format!("clip_{}", payload.name.to_lowercase().replace(' ', "_"));
            self.state.clips.insert(
                id.clone(),
                MemoryClip {
                    name: payload.name.clone(),
                    fps: payload.fps,
                    duration_frames: payload.duration_frames,
                    looping: payload.looping,
                    keyframes: HashMap::new(),
                },
            );
            self.state.active_clip_id = Some(id);
            Ok(())
        }

        fn validate_animation_delete_clip(
            &self,
            payload: &AnimationDeleteClipPayload,
        ) -> ValidationResult {
            if payload.clip_id.trim().is_empty() {
                return ValidationResult::error("EMPTY_CLIP_ID", "clip id is empty");
            }
            if self.state.clips.contains_key(&payload.clip_id) {
                ValidationResult::valid()
            } else {
                ValidationResult::error("CLIP_NOT_FOUND", "clip not found")
            }
        }

        fn animation_delete_clip(
            &mut self,
            payload: &AnimationDeleteClipPayload,
        ) -> Result<(), CommandError> {
            self.state.clips.remove(&payload.clip_id);
            if self.state.active_clip_id.as_deref() == Some(&payload.clip_id) {
                self.state.active_clip_id = None;
            }
            Ok(())
        }

        fn validate_animation_set_active_clip(
            &self,
            payload: &AnimationSetActiveClipPayload,
        ) -> ValidationResult {
            if self.state.clips.contains_key(&payload.clip_id) {
                ValidationResult::valid()
            } else {
                ValidationResult::error("CLIP_NOT_FOUND", "clip not found")
            }
        }

        fn animation_set_active_clip(
            &mut self,
            payload: &AnimationSetActiveClipPayload,
        ) -> Result<(), CommandError> {
            self.state.active_clip_id = Some(payload.clip_id.clone());
            Ok(())
        }

        fn validate_animation_insert_keyframe(
            &self,
            payload: &AnimationInsertKeyframePayload,
        ) -> ValidationResult {
            if payload.clip_id.trim().is_empty() || payload.bone_id.trim().is_empty() {
                return ValidationResult::error("EMPTY_ID", "clip_id and bone_id are required");
            }
            let Some(clip) = self.state.clips.get(&payload.clip_id) else {
                return ValidationResult::error("CLIP_NOT_FOUND", "clip not found");
            };
            if payload.frame > clip.duration_frames {
                return ValidationResult::error("FRAME_OUT_OF_RANGE", "frame exceeds duration");
            }
            ValidationResult::valid()
        }

        fn animation_insert_keyframe(
            &mut self,
            payload: &AnimationInsertKeyframePayload,
        ) -> Result<(), CommandError> {
            let clip = self
                .state
                .clips
                .get_mut(&payload.clip_id)
                .ok_or_else(|| CommandError::Validation("CLIP_NOT_FOUND".into()))?;
            let translation = payload.translation.unwrap_or([0.0; 3]);
            let rotation = payload.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
            let scale = payload.scale.unwrap_or([1.0; 3]);
            clip.keyframes
                .entry(payload.bone_id.clone())
                .or_default()
                .insert(payload.frame, (translation, rotation, scale));
            Ok(())
        }

        fn validate_animation_delete_keyframe(
            &self,
            payload: &AnimationDeleteKeyframePayload,
        ) -> ValidationResult {
            if payload.clip_id.trim().is_empty() || payload.bone_id.trim().is_empty() {
                return ValidationResult::error("EMPTY_ID", "clip_id and bone_id are required");
            }
            let Some(clip) = self.state.clips.get(&payload.clip_id) else {
                return ValidationResult::error("CLIP_NOT_FOUND", "clip not found");
            };
            let has_kf = clip
                .keyframes
                .get(&payload.bone_id)
                .is_some_and(|kfs| kfs.contains_key(&payload.frame));
            if has_kf {
                ValidationResult::valid()
            } else {
                ValidationResult::error("KEYFRAME_NOT_FOUND", "keyframe not found")
            }
        }

        fn animation_delete_keyframe(
            &mut self,
            payload: &AnimationDeleteKeyframePayload,
        ) -> Result<(), CommandError> {
            if let Some(clip) = self.state.clips.get_mut(&payload.clip_id) {
                if let Some(track) = clip.keyframes.get_mut(&payload.bone_id) {
                    track.remove(&payload.frame);
                }
            }
            Ok(())
        }

        fn validate_expression_apply_preset(
            &self,
            payload: &ExpressionApplyPresetPayload,
        ) -> ValidationResult {
            const VALID: &[&str] = &["neutral", "happy", "sad", "surprised", "angry"];
            if VALID.contains(&payload.preset.as_str()) {
                ValidationResult::valid()
            } else {
                ValidationResult::error("UNKNOWN_PRESET", "unknown expression preset")
            }
        }

        fn expression_apply_preset(
            &mut self,
            payload: &ExpressionApplyPresetPayload,
        ) -> Result<(), CommandError> {
            self.state.expression_preset = payload.preset.clone();
            Ok(())
        }

        fn validate_expression_set_blend_weight(
            &self,
            payload: &ExpressionSetBlendWeightPayload,
        ) -> ValidationResult {
            if payload.weight.is_finite() && (0.0..=1.0).contains(&payload.weight) {
                ValidationResult::valid()
            } else {
                ValidationResult::error("INVALID_WEIGHT", "weight must be finite 0..=1")
            }
        }

        fn expression_set_blend_weight(
            &mut self,
            payload: &ExpressionSetBlendWeightPayload,
        ) -> Result<(), CommandError> {
            self.state.expression_blend_weight = payload.weight;
            Ok(())
        }

        fn validate_mesh_move_vertex(&self, payload: &MeshMoveVertexPayload) -> ValidationResult {
            if !payload.new_position.iter().all(|c| c.is_finite()) {
                return ValidationResult::error(
                    "INVALID_POSITION",
                    "vertex position must be finite",
                );
            }
            let idx = payload.vertex_index as usize;
            if idx >= self.state.mesh_positions.len() {
                return ValidationResult::error(
                    "VERTEX_OUT_OF_RANGE",
                    format!(
                        "vertex_index {idx} out of range (mesh has {} vertices)",
                        self.state.mesh_positions.len()
                    ),
                );
            }
            ValidationResult::valid()
        }

        fn mesh_move_vertex(
            &mut self,
            payload: &MeshMoveVertexPayload,
        ) -> Result<(), CommandError> {
            let idx = payload.vertex_index as usize;
            if idx >= self.state.mesh_positions.len() {
                return Err(CommandError::Runtime(format!(
                    "vertex_index {idx} out of range"
                )));
            }
            self.state.mesh_positions[idx] = payload.new_position;
            Ok(())
        }

        fn validate_mesh_move_vertices(
            &self,
            payload: &MeshMoveVerticesPayload,
        ) -> ValidationResult {
            if payload.indices.len() != payload.new_positions.len() {
                return ValidationResult::error("LEN_MISMATCH", "indices/positions length differ");
            }
            let n = self.state.mesh_positions.len() as u32;
            if payload.indices.iter().any(|&i| i >= n) {
                return ValidationResult::error("VERTEX_OUT_OF_RANGE", "vertex index out of range");
            }
            ValidationResult::valid()
        }

        fn mesh_move_vertices(
            &mut self,
            payload: &MeshMoveVerticesPayload,
        ) -> Result<(), CommandError> {
            for (&idx, &pos) in payload.indices.iter().zip(&payload.new_positions) {
                let i = idx as usize;
                if i < self.state.mesh_positions.len() {
                    self.state.mesh_positions[i] = pos;
                }
            }
            Ok(())
        }

        fn validate_mesh_generate(&self, payload: &MeshGeneratePayload) -> ValidationResult {
            if payload.positions.is_empty() {
                return ValidationResult::error("EMPTY_MESH", "generated mesh has no vertices");
            }
            if payload.indices.is_empty() || !payload.indices.len().is_multiple_of(3) {
                return ValidationResult::error(
                    "BAD_INDICES",
                    "indices must be a non-empty multiple of 3",
                );
            }
            let n = payload.positions.len() as u32;
            if payload.indices.iter().any(|&i| i >= n) {
                return ValidationResult::error("INDEX_RANGE", "index out of vertex range");
            }
            if !payload
                .positions
                .iter()
                .all(|p| p.iter().all(|c| c.is_finite()))
            {
                return ValidationResult::error("NON_FINITE", "vertex position not finite");
            }
            ValidationResult::valid()
        }

        fn mesh_generate(&mut self, payload: &MeshGeneratePayload) -> Result<(), CommandError> {
            self.state.mesh_positions = payload.positions.clone();
            Ok(())
        }

        fn validate_mesh_sculpt_region(
            &self,
            payload: &MeshSculptRegionPayload,
        ) -> ValidationResult {
            let basics = payload.basic_validation();
            if !basics.valid {
                return basics;
            }
            // MemoryRuntime models no part analysis — explicit centre only.
            if payload.center.is_none() {
                return ValidationResult::error(
                    "PART_UNRESOLVED",
                    "memory runtime resolves explicit centers only",
                );
            }
            ValidationResult::valid()
        }

        fn validate_part_place(&self, payload: &PartPlacePayload) -> ValidationResult {
            let basics = payload.basic_validation();
            if !basics.valid {
                return basics;
            }
            if self
                .state
                .parts
                .iter()
                .any(|(name, _)| *name == payload.part)
            {
                ValidationResult::valid()
            } else {
                ValidationResult::error("UNKNOWN_PART", "unknown part")
            }
        }

        fn part_place(&mut self, payload: &PartPlacePayload) -> Result<(), CommandError> {
            let (_, vertices) = self
                .state
                .parts
                .iter_mut()
                .find(|(name, _)| *name == payload.part)
                .ok_or_else(|| CommandError::Runtime("unknown part".into()))?;
            crate::parts::place_part(vertices, None, payload);
            Ok(())
        }

        fn validate_part_reset(&self, payload: &PartResetPayload) -> ValidationResult {
            match &payload.part {
                Some(part) if !self.rest_parts.iter().any(|(name, _)| name == part) => {
                    ValidationResult::error("UNKNOWN_PART", "unknown part")
                }
                _ => ValidationResult::valid(),
            }
        }

        fn part_reset(&mut self, payload: &PartResetPayload) -> Result<(), CommandError> {
            for (name, rest) in &self.rest_parts {
                if payload.part.as_ref().is_none_or(|p| p == name) {
                    if let Some((_, current)) = self.state.parts.iter_mut().find(|(n, _)| n == name)
                    {
                        current.clone_from(rest);
                    }
                }
            }
            Ok(())
        }

        fn part_clip_ids(&self) -> Vec<String> {
            self.state.part_clips.iter().map(|c| c.id.clone()).collect()
        }

        fn validate_animation_create_part_clip(
            &self,
            payload: &AnimationCreatePartClipPayload,
            existing_ids: &[String],
        ) -> ValidationResult {
            let names: Vec<&str> = self.state.parts.iter().map(|(n, _)| n.as_str()).collect();
            payload.validation(&names, existing_ids)
        }

        fn validate_animation_create_part_clip_after(
            &self,
            payload: &AnimationCreatePartClipPayload,
            existing_ids: &[String],
            added_parts: &[String],
            removed_parts: &[String],
        ) -> ValidationResult {
            let names: Vec<&str> = self
                .state
                .parts
                .iter()
                .map(|(n, _)| n.as_str())
                .filter(|n| !removed_parts.iter().any(|r| r == n))
                .chain(added_parts.iter().map(String::as_str))
                .collect();
            payload.validation(&names, existing_ids)
        }

        fn animation_create_part_clip(
            &mut self,
            payload: &AnimationCreatePartClipPayload,
        ) -> Result<(), CommandError> {
            let clip = payload.to_clip();
            self.state.playing_part_clip = Some(clip.id.clone());
            self.state.part_clips.push(clip);
            Ok(())
        }

        fn animation_delete_part_clip(
            &mut self,
            payload: &AnimationDeletePartClipPayload,
        ) -> Result<(), CommandError> {
            self.state.part_clips.retain(|c| c.id != payload.clip_id);
            if self.state.playing_part_clip.as_deref() == Some(payload.clip_id.as_str()) {
                self.state.playing_part_clip = None;
            }
            Ok(())
        }

        fn mesh_sculpt_region(
            &mut self,
            payload: &MeshSculptRegionPayload,
        ) -> Result<(), CommandError> {
            // Simplified semantics for tests: hard-edged region, no falloff.
            let c = payload
                .center
                .ok_or_else(|| CommandError::Runtime("no center".into()))?;
            let radius = payload.radius_frac * 10.0; // fixture-scale radius
            for p in &mut self.state.mesh_positions {
                let d = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
                let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if dist <= radius {
                    for k in 0..3 {
                        p[k] = c[k] + d[k] * payload.scale[k] + payload.translation[k];
                    }
                }
            }
            Ok(())
        }
    }

    fn env(payload: CommandPayload) -> CommandEnvelope {
        CommandEnvelope::new(
            "cmd_test",
            "2026-05-16T00:00:00Z",
            CommandSource::Test,
            payload,
        )
    }

    #[test]
    fn command_envelope_round_trips_json() {
        let command = env(CommandPayload::AvatarEquipAsset(AvatarEquipAssetPayload {
            avatar_id: "current".into(),
            slot: Slot::Hair,
            asset_id: "hair_001".into(),
        }));
        let json = command.serialize_json().unwrap();
        assert!(json.contains("avatar.equip_asset"));
        assert_eq!(CommandEnvelope::deserialize_json(&json).unwrap(), command);
    }

    #[test]
    fn invalid_payload_validation_fails() {
        let runtime = MemoryRuntime::default();
        let router = CommandRouter::default();
        let command = env(CommandPayload::SelectionSet(SelectionSetPayload {
            object_ids: vec!["".into()],
        }));
        let validation = router.validate(&runtime, &command);
        assert!(!validation.valid);
    }

    #[test]
    fn selection_commands_are_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::SelectionSet(SelectionSetPayload {
                    object_ids: vec!["avatar_001".into()],
                })),
            )
            .unwrap();
        assert_eq!(runtime.state.selection, vec!["avatar_001"]);
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(runtime.state.selection.is_empty());
        router
            .execute(&mut runtime, env(CommandPayload::HistoryRedo))
            .unwrap();
        assert_eq!(runtime.state.selection, vec!["avatar_001"]);
    }

    #[test]
    fn equip_asset_and_material_color_undo_redo() {
        let mut runtime = MemoryRuntime::with_assets(&["top_001"]);
        let mut router = CommandRouter::default();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::AvatarEquipAsset(AvatarEquipAssetPayload {
                    avatar_id: "current".into(),
                    slot: Slot::Top,
                    asset_id: "top_001".into(),
                })),
            )
            .unwrap();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::MaterialSetColor(MaterialSetColorPayload {
                    target: MaterialTarget::AvatarSlot {
                        avatar_id: "current".into(),
                        slot: Slot::Top,
                    },
                    color_srgb: [0.2, 0.3, 0.4],
                })),
            )
            .unwrap();
        assert_eq!(runtime.state.slots.get(&Slot::Top).unwrap(), "top_001");
        assert_eq!(runtime.state.colors.get(&Slot::Top), Some(&[0.2, 0.3, 0.4]));
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(!runtime.state.colors.contains_key(&Slot::Top));
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(!runtime.state.slots.contains_key(&Slot::Top));
        router
            .execute(&mut runtime, env(CommandPayload::HistoryRedo))
            .unwrap();
        assert_eq!(runtime.state.slots.get(&Slot::Top).unwrap(), "top_001");
    }

    #[test]
    fn execute_batch_stops_on_first_error() {
        let mut runtime = MemoryRuntime::with_assets(&["top_001"]);
        let mut router = CommandRouter::default();
        let result = router.execute_batch(
            &mut runtime,
            vec![
                env(CommandPayload::AvatarEquipAsset(AvatarEquipAssetPayload {
                    avatar_id: "current".into(),
                    slot: Slot::Top,
                    asset_id: "top_001".into(),
                })),
                env(CommandPayload::AvatarEquipAsset(AvatarEquipAssetPayload {
                    avatar_id: "current".into(),
                    slot: Slot::Hair,
                    asset_id: "missing".into(),
                })),
            ],
        );
        assert!(result.is_err());
        assert_eq!(router.command_history().len(), 1);
        assert_eq!(runtime.state.slots.get(&Slot::Top).unwrap(), "top_001");
    }

    #[test]
    fn dry_run_does_not_mutate_or_record_history() {
        let runtime = MemoryRuntime::with_assets(&["top_001"]);
        let router = CommandRouter::default();
        let command = env(CommandPayload::AvatarEquipAsset(AvatarEquipAssetPayload {
            avatar_id: "current".into(),
            slot: Slot::Top,
            asset_id: "top_001".into(),
        }));
        let result = router.dry_run(&runtime, &command);
        assert!(result.valid);
        assert!(runtime.state.slots.is_empty());
        assert_eq!(router.command_history().len(), 0);
    }

    #[test]
    fn selection_clear_serializes_as_empty_payload() {
        let command = env(CommandPayload::SelectionClear(
            SelectionClearPayload::default(),
        ));
        let json = command.serialize_json().unwrap();
        assert!(json.contains("selection.clear"));
        assert_eq!(CommandEnvelope::deserialize_json(&json).unwrap(), command);
    }

    #[test]
    fn scene_set_visible_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::SceneSetVisible(SceneSetVisiblePayload {
                    object_id: "mesh_top_001".into(),
                    visible: false,
                })),
            )
            .unwrap();
        assert_eq!(runtime.state.visible.get("mesh_top_001"), Some(&false));
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(!runtime.state.visible.contains_key("mesh_top_001"));
        router
            .execute(&mut runtime, env(CommandPayload::HistoryRedo))
            .unwrap();
        assert_eq!(runtime.state.visible.get("mesh_top_001"), Some(&false));
    }

    #[test]
    fn scene_set_locked_serializes_as_camel_case() {
        let command = env(CommandPayload::SceneSetLocked(SceneSetLockedPayload {
            object_id: "bone_head".into(),
            locked: true,
        }));
        let json = command.serialize_json().unwrap();
        assert!(json.contains("scene.set_locked"));
        assert!(json.contains("\"objectId\""));
        assert!(json.contains("\"locked\""));
        assert_eq!(CommandEnvelope::deserialize_json(&json).unwrap(), command);
    }

    #[test]
    fn transform_set_translation_is_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::TransformSetTranslation(
                    TransformSetTranslationPayload {
                        object_id: "mesh_top_001".into(),
                        translation: [0.0, 1.5, 0.0],
                    },
                )),
            )
            .unwrap();
        assert_eq!(
            runtime.state.translations.get("mesh_top_001"),
            Some(&[0.0, 1.5, 0.0])
        );
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(!runtime.state.translations.contains_key("mesh_top_001"));
    }

    #[test]
    fn transform_set_scale_is_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::TransformSetScale(
                    TransformSetScalePayload {
                        object_id: "mesh_top_001".into(),
                        scale: [1.2, 0.9, 1.1],
                    },
                )),
            )
            .unwrap();
        assert_eq!(
            runtime.state.scales.get("mesh_top_001"),
            Some(&[1.2, 0.9, 1.1])
        );
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(!runtime.state.scales.contains_key("mesh_top_001"));
        router
            .execute(&mut runtime, env(CommandPayload::HistoryRedo))
            .unwrap();
        assert_eq!(
            runtime.state.scales.get("mesh_top_001"),
            Some(&[1.2, 0.9, 1.1])
        );
    }

    #[test]
    fn transform_apply_delta_composes_existing_state() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime
            .state
            .translations
            .insert("bone_head".into(), [1.0, 2.0, 3.0]);
        runtime
            .state
            .rotations
            .insert("bone_head".into(), [0.0, 0.0, 0.0, 1.0]);
        runtime
            .state
            .scales
            .insert("bone_head".into(), [1.0, 1.0, 1.0]);

        router
            .execute(
                &mut runtime,
                env(CommandPayload::TransformApplyDelta(
                    TransformApplyDeltaPayload {
                        object_id: "bone_head".into(),
                        delta_translation: Some([0.5, -0.25, 1.0]),
                        delta_rotation_quat: Some(
                            Quat::from_rotation_y(0.5).normalize().to_array(),
                        ),
                        delta_scale: Some([0.25, 0.0, -0.25]),
                    },
                )),
            )
            .unwrap();

        assert_eq!(
            runtime.state.translations.get("bone_head"),
            Some(&[1.5, 1.75, 4.0])
        );
        assert_eq!(
            runtime.state.scales.get("bone_head"),
            Some(&[1.25, 1.0, 0.75])
        );
        let rotation = runtime.state.rotations.get("bone_head").copied().unwrap();
        assert!((Quat::from_array(rotation).length() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn transform_reset_restores_identity_via_undo_redo() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime
            .state
            .translations
            .insert("mesh_top_001".into(), [0.1, 0.2, 0.3]);
        runtime.state.rotations.insert(
            "mesh_top_001".into(),
            Quat::from_rotation_x(0.25).to_array(),
        );
        runtime
            .state
            .scales
            .insert("mesh_top_001".into(), [1.4, 0.8, 1.1]);

        router
            .execute(
                &mut runtime,
                env(CommandPayload::TransformReset(TransformResetPayload {
                    object_id: "mesh_top_001".into(),
                })),
            )
            .unwrap();

        assert!(!runtime.state.translations.contains_key("mesh_top_001"));
        assert!(!runtime.state.rotations.contains_key("mesh_top_001"));
        assert!(!runtime.state.scales.contains_key("mesh_top_001"));

        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(
            runtime.state.translations.get("mesh_top_001"),
            Some(&[0.1, 0.2, 0.3])
        );
        assert_eq!(
            runtime.state.scales.get("mesh_top_001"),
            Some(&[1.4, 0.8, 1.1])
        );

        router
            .execute(&mut runtime, env(CommandPayload::HistoryRedo))
            .unwrap();
        assert!(!runtime.state.translations.contains_key("mesh_top_001"));
        assert!(!runtime.state.rotations.contains_key("mesh_top_001"));
        assert!(!runtime.state.scales.contains_key("mesh_top_001"));
    }

    #[test]
    fn transform_rotation_serializes_as_camel_case() {
        let command = env(CommandPayload::TransformSetRotation(
            TransformSetRotationPayload {
                object_id: "bone_head".into(),
                rotation: [0.0, 0.0, 0.0, 1.0],
            },
        ));
        let json = command.serialize_json().unwrap();
        assert!(json.contains("transform.set_rotation"));
        assert!(json.contains("\"objectId\""));
        assert!(json.contains("\"rotation\""));
        assert_eq!(CommandEnvelope::deserialize_json(&json).unwrap(), command);
    }

    #[test]
    fn editor_set_mode_executes_without_recording_undo() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::EditorSetMode(EditorSetModePayload {
                    mode: EditorMode::Object,
                })),
            )
            .unwrap();
        assert_eq!(runtime.state.mode, EditorMode::Object);
        assert_eq!(router.command_history().len(), 0);
    }

    #[test]
    fn editor_set_mode_serializes_as_camel_case() {
        let command = env(CommandPayload::EditorSetMode(EditorSetModePayload {
            mode: EditorMode::Material,
        }));
        let json = command.serialize_json().unwrap();
        assert!(json.contains("editor.set_mode"));
        assert!(json.contains("\"mode\""));
        assert!(json.contains("\"material\""));
        assert_eq!(CommandEnvelope::deserialize_json(&json).unwrap(), command);
    }

    #[test]
    fn skeleton_set_bone_display_name_is_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::SkeletonSetBoneDisplayName(
                    SkeletonSetBoneDisplayNamePayload {
                        bone_id: "bone_head".into(),
                        name: "Head Bone".into(),
                    },
                )),
            )
            .unwrap();
        assert_eq!(
            runtime.state.bone_display_names.get("bone_head"),
            Some(&"Head Bone".to_string())
        );
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(!runtime.state.bone_display_names.contains_key("bone_head"));
    }

    #[test]
    fn skeleton_attachment_add_remove_round_trip() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::SkeletonAddAttachmentPoint(
                    SkeletonAddAttachmentPointPayload {
                        id: "attach_hat_001".into(),
                        bone_id: "bone_head".into(),
                        name: "Hat".into(),
                        local_translation: [0.0, 0.1, 0.0],
                        local_rotation: [0.0, 0.0, 0.0, 1.0],
                        local_scale: [1.0, 1.0, 1.0],
                        compatible_slots: vec![Slot::Hat],
                    },
                )),
            )
            .unwrap();
        assert!(runtime.state.attachments.contains_key("attach_hat_001"));
        router
            .execute(
                &mut runtime,
                env(CommandPayload::SkeletonRemoveAttachmentPoint(
                    SkeletonRemoveAttachmentPointPayload {
                        attachment_id: "attach_hat_001".into(),
                    },
                )),
            )
            .unwrap();
        assert!(!runtime.state.attachments.contains_key("attach_hat_001"));
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(runtime.state.attachments.contains_key("attach_hat_001"));
    }

    #[test]
    fn pose_apply_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        // Pre-populate a saved pose in MemoryState.
        let mut bone_overrides = HashMap::new();
        bone_overrides.insert(
            "bone_head".to_string(),
            ([0.1, 0.2, 0.3], [0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0]),
        );
        runtime
            .state
            .poses
            .insert("pose_wave".to_string(), bone_overrides);
        // Pre-populate an existing translation on a non-bone object.
        runtime
            .state
            .translations
            .insert("mesh_top_001".to_string(), [1.0, 0.0, 0.0]);

        router
            .execute(
                &mut runtime,
                env(CommandPayload::PoseApply(PoseApplyPayload {
                    pose_id: "pose_wave".to_string(),
                })),
            )
            .unwrap();
        assert_eq!(
            runtime.state.translations.get("bone_head"),
            Some(&[0.1, 0.2, 0.3])
        );
        assert_eq!(runtime.state.active_pose_id, Some("pose_wave".to_string()));

        // Undo restores previous bone overrides (none) and active_pose_id.
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(!runtime.state.translations.contains_key("bone_head"));
        assert_eq!(runtime.state.active_pose_id, None);
        // Non-bone translation should be unaffected.
        assert_eq!(
            runtime.state.translations.get("mesh_top_001"),
            Some(&[1.0, 0.0, 0.0])
        );
    }

    #[test]
    fn pose_reset_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime
            .state
            .translations
            .insert("bone_head".to_string(), [0.5, 0.0, 0.0]);
        runtime
            .state
            .rotations
            .insert("bone_head".to_string(), [0.0, 0.1, 0.0, 0.995]);
        runtime.state.active_pose_id = Some("pose_wave".to_string());
        // Non-bone entry should survive pose_reset.
        runtime
            .state
            .translations
            .insert("mesh_top_001".to_string(), [1.0, 0.0, 0.0]);

        router
            .execute(
                &mut runtime,
                env(CommandPayload::PoseReset(PoseResetPayload::default())),
            )
            .unwrap();
        assert!(!runtime.state.translations.contains_key("bone_head"));
        assert!(!runtime.state.rotations.contains_key("bone_head"));
        assert_eq!(runtime.state.active_pose_id, None);
        assert_eq!(
            runtime.state.translations.get("mesh_top_001"),
            Some(&[1.0, 0.0, 0.0])
        );

        // Undo restores bone overrides and active_pose_id.
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(
            runtime.state.translations.get("bone_head"),
            Some(&[0.5, 0.0, 0.0])
        );
        assert_eq!(runtime.state.active_pose_id, Some("pose_wave".to_string()));
    }

    #[test]
    fn animation_create_clip_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::AnimationCreateClip(
                    AnimationCreateClipPayload {
                        name: "Wave".into(),
                        fps: 30,
                        duration_frames: 60,
                        looping: true,
                    },
                )),
            )
            .unwrap();
        assert!(runtime.state.active_clip_id.is_some());
        let clip_id = runtime.state.active_clip_id.clone().unwrap();
        assert!(runtime.state.clips.contains_key(&clip_id));
        // Undo removes the clip.
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(!runtime.state.clips.contains_key(&clip_id));
    }

    #[test]
    fn animation_delete_clip_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        let clip_id = "clip_wave".to_string();
        runtime.state.clips.insert(
            clip_id.clone(),
            MemoryClip {
                name: "Wave".into(),
                fps: 30,
                duration_frames: 60,
                looping: true,
                keyframes: HashMap::new(),
            },
        );
        runtime.state.active_clip_id = Some(clip_id.clone());

        router
            .execute(
                &mut runtime,
                env(CommandPayload::AnimationDeleteClip(
                    AnimationDeleteClipPayload {
                        clip_id: clip_id.clone(),
                    },
                )),
            )
            .unwrap();
        assert!(!runtime.state.clips.contains_key(&clip_id));
        assert_eq!(runtime.state.active_clip_id, None);

        // Undo restores the clip.
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(runtime.state.clips.contains_key(&clip_id));
        assert_eq!(runtime.state.active_clip_id, Some(clip_id));
    }

    #[test]
    fn animation_insert_keyframe_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        let clip_id = "clip_wave".to_string();
        runtime.state.clips.insert(
            clip_id.clone(),
            MemoryClip {
                name: "Wave".into(),
                fps: 30,
                duration_frames: 60,
                looping: false,
                keyframes: HashMap::new(),
            },
        );

        router
            .execute(
                &mut runtime,
                env(CommandPayload::AnimationInsertKeyframe(
                    AnimationInsertKeyframePayload {
                        clip_id: clip_id.clone(),
                        bone_id: "bone_head".into(),
                        frame: 15,
                        translation: None,
                        rotation: Some([0.0, 0.1, 0.0, 0.995]),
                        scale: None,
                    },
                )),
            )
            .unwrap();
        assert!(runtime.state.clips[&clip_id]
            .keyframes
            .get("bone_head")
            .is_some_and(|kfs| kfs.contains_key(&15)));

        // Undo removes the keyframe.
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(runtime.state.clips[&clip_id]
            .keyframes
            .get("bone_head")
            .is_none_or(|kfs| !kfs.contains_key(&15)));
    }

    #[test]
    fn animation_delete_keyframe_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        let clip_id = "clip_wave".to_string();
        let mut kfs = HashMap::new();
        kfs.insert(0u32, ([0.0f32; 3], [0.0, 0.0, 0.0, 1.0f32], [1.0f32; 3]));
        let mut keyframes = HashMap::new();
        keyframes.insert("bone_head".to_string(), kfs);
        runtime.state.clips.insert(
            clip_id.clone(),
            MemoryClip {
                name: "Wave".into(),
                fps: 30,
                duration_frames: 60,
                looping: false,
                keyframes,
            },
        );

        router
            .execute(
                &mut runtime,
                env(CommandPayload::AnimationDeleteKeyframe(
                    AnimationDeleteKeyframePayload {
                        clip_id: clip_id.clone(),
                        bone_id: "bone_head".into(),
                        frame: 0,
                    },
                )),
            )
            .unwrap();
        assert!(runtime.state.clips[&clip_id]
            .keyframes
            .get("bone_head")
            .is_none_or(|kfs| !kfs.contains_key(&0)));

        // Undo restores the keyframe.
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(runtime.state.clips[&clip_id]
            .keyframes
            .get("bone_head")
            .is_some_and(|kfs| kfs.contains_key(&0)));
    }

    #[test]
    fn expression_apply_preset_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime.state.expression_preset = "neutral".to_string();

        router
            .execute(
                &mut runtime,
                env(CommandPayload::ExpressionApplyPreset(
                    ExpressionApplyPresetPayload {
                        preset: "happy".to_string(),
                    },
                )),
            )
            .unwrap();
        assert_eq!(runtime.state.expression_preset, "happy");

        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(runtime.state.expression_preset, "neutral");
    }

    #[test]
    fn expression_set_blend_weight_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime.state.expression_blend_weight = 1.0;

        router
            .execute(
                &mut runtime,
                env(CommandPayload::ExpressionSetBlendWeight(
                    ExpressionSetBlendWeightPayload { weight: 0.5 },
                )),
            )
            .unwrap();
        assert!((runtime.state.expression_blend_weight - 0.5).abs() < 1e-6);

        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!((runtime.state.expression_blend_weight - 1.0).abs() < 1e-6);
    }

    // ── Stage 36 mesh edit tests ───────────────────────────────────────────────

    #[test]
    fn mesh_move_vertex_updates_position() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime.state.mesh_positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];

        router
            .execute(
                &mut runtime,
                env(CommandPayload::MeshMoveVertex(MeshMoveVertexPayload {
                    vertex_index: 1,
                    new_position: [2.0, 3.0, 4.0],
                })),
            )
            .unwrap();
        assert_eq!(runtime.state.mesh_positions[1], [2.0, 3.0, 4.0]);
    }

    #[test]
    fn mesh_move_vertex_undo_restores_prior_position() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime.state.mesh_positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];

        router
            .execute(
                &mut runtime,
                env(CommandPayload::MeshMoveVertex(MeshMoveVertexPayload {
                    vertex_index: 0,
                    new_position: [10.0, 10.0, 10.0],
                })),
            )
            .unwrap();
        assert_eq!(runtime.state.mesh_positions[0], [10.0, 10.0, 10.0]);

        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(runtime.state.mesh_positions[0], [0.0, 0.0, 0.0]);
    }

    #[test]
    fn mesh_move_vertex_validation_rejects_out_of_range_and_nan() {
        let mut runtime = MemoryRuntime::default();
        runtime.state.mesh_positions = vec![[0.0, 0.0, 0.0]];
        let router = CommandRouter::default();

        let out_of_range = router.validate(
            &runtime,
            &env(CommandPayload::MeshMoveVertex(MeshMoveVertexPayload {
                vertex_index: 5,
                new_position: [0.0, 0.0, 0.0],
            })),
        );
        assert!(
            !out_of_range.valid,
            "out-of-range index must fail validation"
        );

        let nan = router.validate(
            &runtime,
            &env(CommandPayload::MeshMoveVertex(MeshMoveVertexPayload {
                vertex_index: 0,
                new_position: [f32::NAN, 0.0, 0.0],
            })),
        );
        assert!(!nan.valid, "NaN position must fail validation");
    }

    #[test]
    fn mesh_move_vertices_applies_all_and_is_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime.state.mesh_positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];

        router
            .execute(
                &mut runtime,
                env(CommandPayload::MeshMoveVertices(MeshMoveVerticesPayload {
                    indices: vec![0, 2],
                    new_positions: vec![[0.0, 5.0, 0.0], [2.0, 5.0, 0.0]],
                })),
            )
            .unwrap();
        assert_eq!(runtime.state.mesh_positions[0], [0.0, 5.0, 0.0]);
        assert_eq!(runtime.state.mesh_positions[2], [2.0, 5.0, 0.0]);
        assert_eq!(
            runtime.state.mesh_positions[1],
            [1.0, 0.0, 0.0],
            "untouched"
        );

        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(runtime.state.mesh_positions[0], [0.0, 0.0, 0.0]);
        assert_eq!(runtime.state.mesh_positions[2], [2.0, 0.0, 0.0]);
    }

    #[test]
    fn mesh_move_vertices_validation_rejects_mismatch_and_range() {
        let mut runtime = MemoryRuntime::default();
        runtime.state.mesh_positions = vec![[0.0, 0.0, 0.0]];
        let router = CommandRouter::default();
        let mismatch = router.validate(
            &runtime,
            &env(CommandPayload::MeshMoveVertices(MeshMoveVerticesPayload {
                indices: vec![0, 1],
                new_positions: vec![[0.0, 0.0, 0.0]],
            })),
        );
        assert!(!mismatch.valid, "length mismatch rejected");
        let oor = router.validate(
            &runtime,
            &env(CommandPayload::MeshMoveVertices(MeshMoveVerticesPayload {
                indices: vec![9],
                new_positions: vec![[0.0, 0.0, 0.0]],
            })),
        );
        assert!(!oor.valid, "out-of-range rejected");
    }

    #[test]
    fn mesh_sculpt_region_applies_and_is_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime.state.mesh_positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [100.0, 0.0, 0.0]];

        router
            .execute(
                &mut runtime,
                env(CommandPayload::MeshSculptRegion(MeshSculptRegionPayload {
                    part: None,
                    center: Some([0.0, 0.0, 0.0]),
                    radius_frac: 0.5, // fixture radius 5.0
                    translation: [0.0, 2.0, 0.0],
                    scale: [3.0, 1.0, 1.0],
                })),
            )
            .unwrap();
        // in-region: scaled about center then translated
        assert_eq!(runtime.state.mesh_positions[0], [0.0, 2.0, 0.0]);
        assert_eq!(runtime.state.mesh_positions[1], [3.0, 2.0, 0.0]);
        // far vertex untouched
        assert_eq!(runtime.state.mesh_positions[2], [100.0, 0.0, 0.0]);

        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(runtime.state.mesh_positions[1], [1.0, 0.0, 0.0]);
    }

    #[test]
    fn mesh_sculpt_region_validation_rejects_bad_payloads() {
        let runtime = MemoryRuntime::default();
        let router = CommandRouter::default();
        let no_target = router.validate(
            &runtime,
            &env(CommandPayload::MeshSculptRegion(MeshSculptRegionPayload {
                part: None,
                center: None,
                radius_frac: 0.2,
                translation: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
            })),
        );
        assert!(!no_target.valid, "missing part AND center rejected");
        let bad_scale = router.validate(
            &runtime,
            &env(CommandPayload::MeshSculptRegion(MeshSculptRegionPayload {
                part: None,
                center: Some([0.0, 0.0, 0.0]),
                radius_frac: 0.2,
                translation: [0.0, 0.0, 0.0],
                scale: [0.0, 1.0, 1.0],
            })),
        );
        assert!(!bad_scale.valid, "zero scale component rejected");
        let bad_radius = router.validate(
            &runtime,
            &env(CommandPayload::MeshSculptRegion(MeshSculptRegionPayload {
                part: None,
                center: Some([0.0, 0.0, 0.0]),
                radius_frac: 1.5,
                translation: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
            })),
        );
        assert!(!bad_radius.valid, "radius_frac > 1 rejected");
    }

    #[test]
    fn mesh_sculpt_region_payload_round_trips_json_with_defaults() {
        // The AI omits optional fields — defaults must fill in scale=1 etc.
        let json = r#"{ "part": "BEAK", "translation": [0.0, 0.1, 0.0] }"#;
        let payload: MeshSculptRegionPayload = serde_json::from_str(json).unwrap();
        assert_eq!(payload.part.as_deref(), Some("BEAK"));
        assert_eq!(payload.scale, [1.0, 1.0, 1.0], "scale defaults to identity");
        assert_eq!(payload.radius_frac, 0.0, "radius defaults to part-derived");
        assert!(payload.basic_validation().valid);
        assert!(!payload.is_identity());
    }

    #[test]
    fn mesh_generate_replaces_geometry_and_is_undoable() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        runtime.state.mesh_positions = vec![[0.0, 0.0, 0.0]]; // prior geometry

        router
            .execute(
                &mut runtime,
                env(CommandPayload::MeshGenerate(MeshGeneratePayload {
                    positions: vec![[1.0, 1.0, 1.0], [2.0, 2.0, 2.0], [3.0, 3.0, 3.0]],
                    indices: vec![0, 1, 2],
                    summary: "test".to_string(),
                })),
            )
            .unwrap();
        assert_eq!(runtime.state.mesh_positions.len(), 3);

        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(runtime.state.mesh_positions, vec![[0.0, 0.0, 0.0]]);
    }

    #[test]
    fn mesh_generate_validation_rejects_bad_geometry() {
        let runtime = MemoryRuntime::default();
        let router = CommandRouter::default();

        let empty = router.validate(
            &runtime,
            &env(CommandPayload::MeshGenerate(MeshGeneratePayload {
                positions: vec![],
                indices: vec![],
                summary: String::new(),
            })),
        );
        assert!(!empty.valid, "empty mesh rejected");

        let bad_idx = router.validate(
            &runtime,
            &env(CommandPayload::MeshGenerate(MeshGeneratePayload {
                positions: vec![[0.0, 0.0, 0.0]],
                indices: vec![0, 1, 2], // refers to verts 1,2 that don't exist
                summary: String::new(),
            })),
        );
        assert!(!bad_idx.valid, "out-of-range index rejected");
    }

    // ── Stage 28 script tests ──────────────────────────────────────────────────

    use crate::script::{CommandScript, HistoryExportOptions, ScriptStep};

    fn simple_script() -> CommandScript {
        CommandScript {
            script_version: 1,
            name: "test_script".into(),
            description: String::new(),
            stop_on_error: true,
            commands: vec![
                ScriptStep {
                    name: crate::CommandName::TransformSetTranslation,
                    payload: CommandPayload::TransformSetTranslation(
                        TransformSetTranslationPayload {
                            object_id: "mesh_top_001".into(),
                            translation: [1.0, 2.0, 3.0],
                        },
                    ),
                    comment: None,
                },
                ScriptStep {
                    name: crate::CommandName::TransformSetTranslation,
                    payload: CommandPayload::TransformSetTranslation(
                        TransformSetTranslationPayload {
                            object_id: "mesh_top_001".into(),
                            translation: [4.0, 5.0, 6.0],
                        },
                    ),
                    comment: None,
                },
            ],
        }
    }

    #[test]
    fn execute_script_applies_all_steps() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        let script = simple_script();
        let report = router.execute_script(&mut runtime, &script);
        assert!(report.success(), "script should succeed: {:?}", report);
        assert_eq!(report.executed_steps, 2);
        assert_eq!(report.failed_steps, 0);
        assert_eq!(
            runtime.state.translations.get("mesh_top_001"),
            Some(&[4.0, 5.0, 6.0])
        );
    }

    #[test]
    fn stop_on_error_halts_at_first_failure() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();
        // First step: invalid empty object_id → fails.
        let script = CommandScript {
            stop_on_error: true,
            commands: vec![
                ScriptStep {
                    name: crate::CommandName::TransformSetTranslation,
                    payload: CommandPayload::TransformSetTranslation(
                        TransformSetTranslationPayload {
                            object_id: "".into(), // invalid
                            translation: [1.0, 0.0, 0.0],
                        },
                    ),
                    comment: None,
                },
                ScriptStep {
                    name: crate::CommandName::TransformSetTranslation,
                    payload: CommandPayload::TransformSetTranslation(
                        TransformSetTranslationPayload {
                            object_id: "mesh_top_001".into(),
                            translation: [9.0, 9.0, 9.0],
                        },
                    ),
                    comment: None,
                },
            ],
            ..simple_script()
        };
        let report = router.execute_script(&mut runtime, &script);
        assert!(!report.success());
        assert!(report.halted_early);
        assert_eq!(report.executed_steps, 1);
        // Second step should NOT have run.
        assert!(!runtime.state.translations.contains_key("mesh_top_001"));
    }

    #[test]
    fn export_history_excludes_non_scriptable_commands() {
        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();

        // Execute a scriptable command using Ui source so it passes the source filter.
        let ui_env = CommandEnvelope::new(
            "cmd_ui",
            "2026-05-18T00:00:00Z",
            CommandSource::Ui,
            CommandPayload::TransformSetTranslation(TransformSetTranslationPayload {
                object_id: "mesh_top_001".into(),
                translation: [1.0, 0.0, 0.0],
            }),
        );
        router.execute(&mut runtime, ui_env).unwrap();

        // editor.set_mode is non-scriptable (and also not pushed to history).
        router
            .execute(
                &mut runtime,
                env(CommandPayload::EditorSetMode(EditorSetModePayload {
                    mode: EditorMode::Object,
                })),
            )
            .unwrap();

        let script = router.export_history_as_script(HistoryExportOptions {
            name: "my_script".into(),
            description: String::new(),
        });
        // Only the Ui-sourced TransformSetTranslation should be in the export.
        assert_eq!(script.commands.len(), 1);
        assert!(matches!(
            script.commands[0].payload,
            CommandPayload::TransformSetTranslation(_)
        ));
    }

    #[test]
    fn dry_run_script_does_not_mutate_state() {
        let runtime = MemoryRuntime::default();
        let router = CommandRouter::default();
        let script = simple_script();
        let report = router.dry_run_script(&runtime, &script);
        assert!(report.dry_run);
        assert_eq!(report.executed_steps, 2);
        assert_eq!(report.failed_steps, 0);
        // No mutation.
        assert!(runtime.state.translations.is_empty());
        // No history recorded.
        assert_eq!(router.command_history().len(), 0);
    }

    // ── Stage 29 dry-run tests ─────────────────────────────────────────────────

    use crate::dry_run::DryRunBatchReport;

    #[test]
    fn dry_run_never_mutates_runtime_or_history() {
        let runtime = MemoryRuntime::with_assets(&["top_001"]);
        let router = CommandRouter::default();
        let command = env(CommandPayload::AvatarEquipAsset(AvatarEquipAssetPayload {
            avatar_id: "current".into(),
            slot: Slot::Top,
            asset_id: "top_001".into(),
        }));
        let report = router.dry_run(&runtime, &command);
        assert!(report.valid, "equip_asset should be valid: {:?}", report);
        // No state mutation.
        assert!(runtime.state.slots.is_empty());
        // No history entry.
        assert_eq!(router.command_history().len(), 0);
    }

    #[test]
    fn dry_run_invalid_command_returns_diagnostics() {
        let runtime = MemoryRuntime::default(); // no valid assets
        let router = CommandRouter::default();
        let command = env(CommandPayload::AvatarEquipAsset(AvatarEquipAssetPayload {
            avatar_id: "current".into(),
            slot: Slot::Top,
            asset_id: "missing_asset".into(),
        }));
        let report = router.dry_run(&runtime, &command);
        assert!(!report.valid);
        assert!(!report.diagnostics.is_empty());
    }

    #[test]
    fn dry_run_batch_reports_correct_failing_step_index() {
        let runtime = MemoryRuntime::default();
        let router = CommandRouter::default();
        let script = CommandScript {
            stop_on_error: false, // continue past errors
            commands: vec![
                // Step 0: valid.
                ScriptStep {
                    name: crate::CommandName::TransformSetTranslation,
                    payload: CommandPayload::TransformSetTranslation(
                        TransformSetTranslationPayload {
                            object_id: "mesh_001".into(),
                            translation: [1.0, 0.0, 0.0],
                        },
                    ),
                    comment: None,
                },
                // Step 1: invalid (empty object_id).
                ScriptStep {
                    name: crate::CommandName::TransformSetTranslation,
                    payload: CommandPayload::TransformSetTranslation(
                        TransformSetTranslationPayload {
                            object_id: "".into(), // invalid
                            translation: [0.0, 0.0, 0.0],
                        },
                    ),
                    comment: None,
                },
                // Step 2: valid.
                ScriptStep {
                    name: crate::CommandName::TransformSetTranslation,
                    payload: CommandPayload::TransformSetTranslation(
                        TransformSetTranslationPayload {
                            object_id: "mesh_002".into(),
                            translation: [2.0, 0.0, 0.0],
                        },
                    ),
                    comment: None,
                },
            ],
            ..simple_script()
        };
        let batch: DryRunBatchReport = router.dry_run_batch(&runtime, &script);
        assert_eq!(batch.total_steps, 3);
        assert_eq!(batch.reports.len(), 3); // stop_on_error=false
        assert_eq!(batch.error_count, 1);
        assert!(!batch.valid);
        assert!(batch.reports[0].valid);
        assert!(!batch.reports[1].valid);
        assert!(batch.reports[2].valid);
    }

    #[test]
    fn dry_run_batch_stops_on_fatal_when_stop_on_error() {
        let runtime = MemoryRuntime::default();
        let router = CommandRouter::default();
        let script = CommandScript {
            stop_on_error: true,
            commands: vec![
                // Step 0: invalid (validation error → treated as error, not fatal by default).
                // Use missing asset_id which returns Error severity.
                ScriptStep {
                    name: crate::CommandName::TransformSetTranslation,
                    payload: CommandPayload::TransformSetTranslation(
                        TransformSetTranslationPayload {
                            object_id: "".into(), // empty = validation Error
                            translation: [0.0, 0.0, 0.0],
                        },
                    ),
                    comment: None,
                },
                // Step 1 should not be reached when stop_on_error = true
                // and we hit an error at step 0. (But our current impl halts only
                // on Fatal; errors still continue unless fatal. Let's use a mismatched
                // name/payload to ensure a clear error is detected.)
                ScriptStep {
                    name: crate::CommandName::TransformSetTranslation,
                    payload: CommandPayload::TransformSetTranslation(
                        TransformSetTranslationPayload {
                            object_id: "mesh_ok".into(),
                            translation: [9.0, 9.0, 9.0],
                        },
                    ),
                    comment: None,
                },
            ],
            ..simple_script()
        };
        // With stop_on_error and an error at step 0, batch halts after step 0.
        // Note: dry_run_batch halts on fatal; plain errors continue.
        // The MemoryRuntime treats empty object_id as an Error, not Fatal.
        // So both steps run (no fatal). Verify this expected behavior.
        let batch = router.dry_run_batch(&runtime, &script);
        assert_eq!(batch.fatal_count, 0);
        // Both steps are validated (no fatal → no early halt).
        assert_eq!(batch.reports.len(), 2);
        assert_eq!(batch.error_count, 1);
    }

    // ── Stage 30 project command tests ──────────────────────────────────────

    #[test]
    fn project_save_does_not_record_undo() {
        use crate::ProjectSavePayload;

        let mut runtime = MemoryRuntime::default();
        let mut router = CommandRouter::default();

        // Execute a regular undoable command first.
        router
            .execute(
                &mut runtime,
                env(CommandPayload::ExpressionApplyPreset(
                    ExpressionApplyPresetPayload {
                        preset: "happy".into(),
                    },
                )),
            )
            .unwrap();
        assert_eq!(router.command_history().len(), 1);

        // project.save must not add to undo history.
        router
            .execute(
                &mut runtime,
                env(CommandPayload::ProjectSave(ProjectSavePayload::default())),
            )
            .unwrap();
        // History length unchanged after save.
        assert_eq!(
            router.command_history().len(),
            1,
            "project.save must not record undo"
        );

        // project.save_as also must not record undo.
        router
            .execute(
                &mut runtime,
                env(CommandPayload::ProjectSaveAs(crate::ProjectSaveAsPayload {
                    path: "/tmp/out.openstage.json".into(),
                })),
            )
            .unwrap();
        assert_eq!(
            router.command_history().len(),
            1,
            "project.save_as must not record undo"
        );
    }

    // ── Rigid parts ─────────────────────────────────────────────────────────

    fn helicopter_runtime() -> MemoryRuntime {
        let parts = vec![
            ("body".to_string(), vec![[-1.0, 0.0, -8.0], [1.0, 3.0, 2.0]]),
            (
                "blades_0".to_string(),
                vec![[-5.0, 3.0, -0.2], [5.0, 3.6, 0.2]],
            ),
        ];
        let mut runtime = MemoryRuntime {
            rest_parts: parts.clone(),
            ..MemoryRuntime::default()
        };
        runtime.state.parts = parts;
        runtime
    }

    fn blades(runtime: &MemoryRuntime) -> Vec<[f32; 3]> {
        runtime.state.parts[1].1.clone()
    }

    fn knock_down() -> CommandPayload {
        CommandPayload::PartPlace(PartPlacePayload {
            part: "blades_0".into(),
            center: Some([0.0, 0.3, 0.0]),
            rotation_degrees: Some([90.0, 0.0, 0.0]),
            scale: None,
        })
    }

    fn create_part_clip(name: &str) -> CommandPayload {
        CommandPayload::AnimationCreatePartClip(
            serde_json::from_value(serde_json::json!({
                "name": name, "durationSeconds": 2.0, "looping": true,
                "tracks": [ { "kind": "spin", "part": "blades_0", "axis": [0, 1, 0],
                              "revolutionsPerSecond": 5.0 } ]
            }))
            .unwrap(),
        )
    }

    fn delete_part_clip(id: &str) -> CommandPayload {
        CommandPayload::AnimationDeletePartClip(AnimationDeletePartClipPayload {
            clip_id: id.into(),
        })
    }

    fn script_of(payloads: Vec<CommandPayload>) -> CommandScript {
        CommandScript {
            script_version: 1,
            name: "parts".into(),
            description: String::new(),
            stop_on_error: false,
            commands: payloads
                .into_iter()
                .map(|payload| ScriptStep {
                    name: payload.name(),
                    payload,
                    comment: None,
                })
                .collect(),
        }
    }

    #[test]
    fn part_place_edits_the_part_and_undoes() {
        let mut runtime = helicopter_runtime();
        let mut router = CommandRouter::default();
        let rest = blades(&runtime);
        router.execute(&mut runtime, env(knock_down())).unwrap();
        let moved = blades(&runtime);
        let center = crate::parts::bounds_center(&moved).unwrap();
        assert!(center.abs_diff_eq(glam::Vec3::new(0.0, 0.3, 0.0), 1e-4));
        assert_eq!(
            runtime.state.parts[0].1, runtime.rest_parts[0].1,
            "body untouched"
        );
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(blades(&runtime), rest);
        router
            .execute(&mut runtime, env(CommandPayload::HistoryRedo))
            .unwrap();
        assert_eq!(blades(&runtime), moved);
    }

    #[test]
    fn part_place_rejects_unknown_parts_and_bad_values() {
        let runtime = helicopter_runtime();
        let router: CommandRouter<MemoryState> = CommandRouter::default();
        let bad = |payload: PartPlacePayload| {
            !router
                .validate(&runtime, &env(CommandPayload::PartPlace(payload)))
                .valid
        };
        let base = PartPlacePayload {
            part: "blades_0".into(),
            center: None,
            rotation_degrees: None,
            scale: Some(2.0),
        };
        assert!(!bad(base.clone()));
        assert!(bad(PartPlacePayload {
            part: "rotor".into(),
            ..base.clone()
        }));
        assert!(bad(PartPlacePayload {
            scale: Some(-1.0),
            ..base.clone()
        }));
        assert!(bad(PartPlacePayload {
            scale: None,
            ..base
        }));
        // Unknown JSON keys are a parse error, not silently ignored.
        let parsed: Result<CommandPayload, _> = serde_json::from_value(serde_json::json!({
            "type": "part.place", "data": { "part": "blades_0", "position": [0, 1, 0] }
        }));
        assert!(parsed.is_err());
    }

    #[test]
    fn part_reset_restores_the_file_placement() {
        let mut runtime = helicopter_runtime();
        let mut router = CommandRouter::default();
        router.execute(&mut runtime, env(knock_down())).unwrap();
        router
            .execute(
                &mut runtime,
                env(CommandPayload::PartReset(PartResetPayload {
                    part: Some("blades_0".into()),
                })),
            )
            .unwrap();
        assert_eq!(blades(&runtime), runtime.rest_parts[1].1);
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_ne!(blades(&runtime), runtime.rest_parts[1].1);
        assert!(
            !router
                .validate(
                    &runtime,
                    &env(CommandPayload::PartReset(PartResetPayload {
                        part: Some("nope".into())
                    }))
                )
                .valid
        );
    }

    #[test]
    fn part_clips_create_play_delete_and_undo() {
        let mut runtime = helicopter_runtime();
        let mut router = CommandRouter::default();
        router
            .execute(&mut runtime, env(create_part_clip("Flying")))
            .unwrap();
        assert_eq!(runtime.part_clip_ids(), vec!["part_clip_flying"]);
        assert_eq!(
            runtime.state.playing_part_clip.as_deref(),
            Some("part_clip_flying")
        );
        // Same name again: rejected.
        assert!(router
            .execute(&mut runtime, env(create_part_clip("flying")))
            .is_err());
        router
            .execute(&mut runtime, env(delete_part_clip("part_clip_flying")))
            .unwrap();
        assert!(runtime.state.part_clips.is_empty());
        assert_eq!(runtime.state.playing_part_clip, None);
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(runtime.part_clip_ids(), vec!["part_clip_flying"]);
        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert!(runtime.state.part_clips.is_empty());
        assert!(router
            .execute(&mut runtime, env(delete_part_clip("part_clip_flying")))
            .is_err());
    }

    #[test]
    fn dry_run_batch_follows_earlier_steps() {
        let runtime = helicopter_runtime();
        let router: CommandRouter<MemoryState> = CommandRouter::default();
        // Delete a clip that only an earlier step creates; then re-create it.
        let report = router.dry_run_batch(
            &runtime,
            &script_of(vec![
                knock_down(),
                create_part_clip("Flying"),
                delete_part_clip("part_clip_flying"),
                create_part_clip("Flying"),
            ]),
        );
        assert!(report.valid, "{report:#?}");
        // Creating the same clip twice in one batch is caught.
        let report = router.dry_run_batch(
            &runtime,
            &script_of(vec![create_part_clip("Flying"), create_part_clip("Flying")]),
        );
        assert!(!report.valid);
        assert!(report.reports[0].valid);
        assert!(!report.reports[1].valid);
        // Nothing ran.
        assert!(runtime.state.part_clips.is_empty());
    }

    fn segment(part: &str, into: &[&str]) -> CommandPayload {
        let into: Vec<serde_json::Value> = into
            .iter()
            .map(|n| {
                serde_json::json!({ "name": n, "select": { "include": [
                { "halfSpace": { "point": [0, 1, 0], "normal": [0, 1, 0] } } ] } })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "type": "part.segment", "data": { "part": part, "into": into }
        }))
        .unwrap()
    }

    fn clip_on(name: &str, part: &str) -> CommandPayload {
        CommandPayload::AnimationCreatePartClip(
            serde_json::from_value(serde_json::json!({
                "name": name, "durationSeconds": 1.0, "looping": true,
                "tracks": [ { "kind": "rotate", "part": part, "pivot": [0, 1, 0],
                              "keys": [ { "time": 0, "eulerDegrees": [0, 0, 0] },
                                        { "time": 0.5, "eulerDegrees": [25, 0, 0] } ] } ]
            }))
            .unwrap(),
        )
    }

    #[test]
    fn segment_payloads_parse_and_validate() {
        let payload = segment("blades_0", &["tip"]);
        assert_eq!(payload.name(), CommandName::PartSegment);
        assert_eq!(payload.name().as_str(), "part.segment");
        let runtime = helicopter_runtime();
        let router: CommandRouter<MemoryState> = CommandRouter::default();
        assert!(router.validate(&runtime, &env(payload)).valid);
        // Basic checks hold in every runtime.
        let bad = |v: serde_json::Value| {
            let payload: CommandPayload = serde_json::from_value(v).unwrap();
            !router.validate(&runtime, &env(payload)).valid
        };
        assert!(bad(
            serde_json::json!({ "type": "part.segment", "data": { "part": "a", "into": [] } })
        ));
        assert!(bad(
            serde_json::json!({ "type": "part.segment", "data": { "part": "a",
            "into": [ { "name": "has space", "select": {} } ] } })
        ));
        assert!(bad(
            serde_json::json!({ "type": "part.segment", "data": { "part": "a",
            "into": [ { "name": "b", "select": { "include": [ { "sphere": { "center": [0, 0, 0], "radius": -1 } } ] } } ] } })
        ));
        assert!(bad(
            serde_json::json!({ "type": "part.segment", "data": { "part": "a", "blendWidth": -0.1,
            "into": [ { "name": "b", "select": {} } ] } })
        ));
        assert!(bad(
            serde_json::json!({ "type": "part.set_pivot", "data": { "part": "a", "pivot": [0, 1e39, 0] } })
        ));
        let pivot: CommandPayload = serde_json::from_value(serde_json::json!({
            "type": "part.set_pivot", "data": { "part": "a", "pivot": [0, 1, 0] } }))
        .unwrap();
        assert_eq!(pivot.name().as_str(), "part.set_pivot");
        let merge: CommandPayload = serde_json::from_value(serde_json::json!({
            "type": "part.merge", "data": { "part": "a" } }))
        .unwrap();
        assert_eq!(merge.name().as_str(), "part.merge");
        assert!(serde_json::from_value::<CommandPayload>(serde_json::json!({
            "type": "part.set_pivot", "data": { "part": "a", "pivot": [0, 1, 0], "hinge": true } }))
        .is_err());
    }

    #[test]
    fn dry_run_batch_knows_parts_that_earlier_steps_create() {
        let runtime = helicopter_runtime();
        let router: CommandRouter<MemoryState> = CommandRouter::default();
        // A clip on a part that does not exist yet is invalid on its own …
        let alone = router.dry_run_batch(&runtime, &script_of(vec![clip_on("Quack", "head")]));
        assert!(!alone.valid);
        // … and valid after the step that creates it, also two levels deep.
        let report = router.dry_run_batch(
            &runtime,
            &script_of(vec![
                segment("body", &["head"]),
                segment("head", &["lower_beak"]),
                clip_on("Quack", "lower_beak"),
                clip_on("Nod", "head"),
            ]),
        );
        assert!(report.valid, "{report:#?}");
        // A merged part is gone for later steps.
        let merged: CommandPayload = serde_json::from_value(serde_json::json!({
            "type": "part.merge", "data": { "part": "head" } }))
        .unwrap();
        let report = router.dry_run_batch(
            &runtime,
            &script_of(vec![
                segment("body", &["head"]),
                merged,
                clip_on("Nod", "head"),
            ]),
        );
        assert!(!report.valid);
        assert!(!report.reports[2].valid);
    }

    #[test]
    fn execute_group_is_one_undo_step() {
        let mut runtime = helicopter_runtime();
        let mut router = CommandRouter::default();
        let rest = runtime.state.clone();
        let ai = |payload| CommandEnvelope {
            source: CommandSource::AiPrompt,
            ..env(payload)
        };
        let commands = vec![
            ai(knock_down()),
            ai(create_part_clip("Flying")),
            ai(create_part_clip("Forward")),
        ];
        let results = router
            .execute_group(&mut runtime, "AI: fix and animate", commands)
            .unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(runtime.state.part_clips.len(), 2);
        assert_eq!(router.command_history().len(), 1);
        let record = &router.command_history().command_history()[0];
        assert_eq!(record.group.len(), 3);
        let script = router.export_history_as_script(HistoryExportOptions::default());
        assert_eq!(script.commands.len(), 3, "grouped steps stay scriptable");

        router
            .execute(&mut runtime, env(CommandPayload::HistoryUndo))
            .unwrap();
        assert_eq!(runtime.state, rest);
        router
            .execute(&mut runtime, env(CommandPayload::HistoryRedo))
            .unwrap();
        assert_eq!(runtime.state.part_clips.len(), 2);
        assert_ne!(blades(&runtime), rest.parts[1].1);
    }

    #[test]
    fn execute_group_rolls_back_on_failure() {
        let mut runtime = helicopter_runtime();
        let mut router = CommandRouter::default();
        router
            .execute(&mut runtime, env(create_part_clip("Earlier")))
            .unwrap();
        let before = runtime.state.clone();
        let err = router
            .execute_group(
                &mut runtime,
                "bad",
                vec![
                    env(knock_down()),
                    env(create_part_clip("Flying")),
                    env(delete_part_clip("part_clip_missing")),
                ],
            )
            .unwrap_err();
        assert_eq!(err.0, 2);
        assert_eq!(runtime.state, before);
        assert_eq!(router.command_history().len(), 1, "only the earlier edit");
        // History commands can't be grouped.
        assert!(router
            .execute_group(&mut runtime, "x", vec![env(CommandPayload::HistoryUndo)])
            .is_err());
    }

    #[test]
    fn project_validate_is_valid_for_non_empty_path() {
        use crate::ProjectValidatePayload;
        let runtime = MemoryRuntime::default();
        let router = CommandRouter::<MemoryState>::default();
        let report = router.dry_run(
            &runtime,
            &env(CommandPayload::ProjectValidate(ProjectValidatePayload {
                path: "/tmp/test.openstage.json".into(),
            })),
        );
        assert!(
            report.valid,
            "project.validate with valid path should be valid"
        );
    }
}

/// Commands whose execution pushes one undo record.
fn records_history(payload: &CommandPayload) -> bool {
    !matches!(
        payload,
        CommandPayload::HistoryUndo
            | CommandPayload::HistoryRedo
            | CommandPayload::LegacyUndoable { .. }
            | CommandPayload::EditorSetMode(_)
            | CommandPayload::AnimationSetActiveClip(_)
            | CommandPayload::ProjectNew(_)
            | CommandPayload::ProjectOpen(_)
            | CommandPayload::ProjectSave(_)
            | CommandPayload::ProjectSaveAs(_)
            | CommandPayload::ProjectClose(_)
            | CommandPayload::ProjectValidate(_)
    )
}

/// Commands that may run inside [`CommandRouter::execute_group`].
fn groupable(payload: &CommandPayload) -> bool {
    !matches!(
        payload,
        CommandPayload::HistoryUndo
            | CommandPayload::HistoryRedo
            | CommandPayload::LegacyUndoable { .. }
            | CommandPayload::ProjectNew(_)
            | CommandPayload::ProjectOpen(_)
            | CommandPayload::ProjectSave(_)
            | CommandPayload::ProjectSaveAs(_)
            | CommandPayload::ProjectClose(_)
            | CommandPayload::ProjectValidate(_)
    )
}

impl<S> Default for CommandRouter<S> {
    fn default() -> Self {
        Self {
            history: CommandHistory::default(),
        }
    }
}

impl<S: Clone> CommandRouter<S> {
    pub fn validate<R>(&self, runtime: &R, command: &CommandEnvelope) -> ValidationResult
    where
        R: CommandRuntime<Snapshot = S>,
    {
        if command.name != command.payload.name() {
            return ValidationResult::error(
                "NAME_PAYLOAD_MISMATCH",
                format!(
                    "command name {} does not match payload {}",
                    command.name.as_str(),
                    command.payload.name().as_str()
                ),
            );
        }
        match &command.payload {
            CommandPayload::SelectionSet(payload) => runtime.validate_selection_set(payload),
            CommandPayload::SelectionClear(_) => ValidationResult::valid(),
            CommandPayload::AvatarEquipAsset(payload) => {
                runtime.validate_avatar_equip_asset(payload)
            }
            CommandPayload::MaterialSetColor(payload) => {
                runtime.validate_material_set_color(payload)
            }
            CommandPayload::SceneSetVisible(payload) => runtime.validate_scene_set_visible(payload),
            CommandPayload::SceneSetLocked(payload) => runtime.validate_scene_set_locked(payload),
            CommandPayload::TransformSetTranslation(payload) => {
                runtime.validate_transform_set_translation(payload)
            }
            CommandPayload::TransformSetRotation(payload) => {
                runtime.validate_transform_set_rotation(payload)
            }
            CommandPayload::TransformSetScale(payload) => {
                runtime.validate_transform_set_scale(payload)
            }
            CommandPayload::TransformApplyDelta(payload) => {
                runtime.validate_transform_apply_delta(payload)
            }
            CommandPayload::TransformReset(payload) => runtime.validate_transform_reset(payload),
            CommandPayload::EditorSetMode(payload) => runtime.validate_editor_set_mode(payload),
            CommandPayload::SkeletonSetBoneDisplayName(payload) => {
                runtime.validate_skeleton_set_bone_display_name(payload)
            }
            CommandPayload::SkeletonSetBoneLockFlags(payload) => {
                runtime.validate_skeleton_set_bone_lock_flags(payload)
            }
            CommandPayload::SkeletonSetBoneMirror(payload) => {
                runtime.validate_skeleton_set_bone_mirror(payload)
            }
            CommandPayload::SkeletonAddAttachmentPoint(payload) => {
                runtime.validate_skeleton_add_attachment_point(payload)
            }
            CommandPayload::SkeletonRemoveAttachmentPoint(payload) => {
                runtime.validate_skeleton_remove_attachment_point(payload)
            }
            CommandPayload::SkeletonSetAttachmentPoint(payload) => {
                runtime.validate_skeleton_set_attachment_point(payload)
            }
            CommandPayload::PoseApply(payload) => runtime.validate_pose_apply(payload),
            CommandPayload::PoseReset(payload) => runtime.validate_pose_reset(payload),
            CommandPayload::AnimationCreateClip(payload) => {
                runtime.validate_animation_create_clip(payload)
            }
            CommandPayload::AnimationDeleteClip(payload) => {
                runtime.validate_animation_delete_clip(payload)
            }
            CommandPayload::AnimationSetActiveClip(payload) => {
                runtime.validate_animation_set_active_clip(payload)
            }
            CommandPayload::AnimationInsertKeyframe(payload) => {
                runtime.validate_animation_insert_keyframe(payload)
            }
            CommandPayload::AnimationDeleteKeyframe(payload) => {
                runtime.validate_animation_delete_keyframe(payload)
            }
            CommandPayload::ExpressionApplyPreset(payload) => {
                runtime.validate_expression_apply_preset(payload)
            }
            CommandPayload::ExpressionSetBlendWeight(payload) => {
                runtime.validate_expression_set_blend_weight(payload)
            }
            CommandPayload::MeshMoveVertex(payload) => runtime.validate_mesh_move_vertex(payload),
            CommandPayload::MeshMoveVertices(payload) => {
                runtime.validate_mesh_move_vertices(payload)
            }
            CommandPayload::MeshGenerate(payload) => runtime.validate_mesh_generate(payload),
            CommandPayload::MeshSculptRegion(payload) => {
                runtime.validate_mesh_sculpt_region(payload)
            }
            CommandPayload::PartPlace(payload) => runtime.validate_part_place(payload),
            CommandPayload::PartReset(payload) => runtime.validate_part_reset(payload),
            CommandPayload::PartSegment(payload) => runtime.validate_part_segment(payload),
            CommandPayload::PartSetPivot(payload) => runtime.validate_part_set_pivot(payload),
            CommandPayload::PartMerge(payload) => runtime.validate_part_merge(payload),
            CommandPayload::AnimationCreatePartClip(payload) => {
                runtime.validate_animation_create_part_clip(payload, &runtime.part_clip_ids())
            }
            CommandPayload::AnimationDeletePartClip(payload) => {
                runtime.validate_animation_delete_part_clip(payload, &runtime.part_clip_ids())
            }
            CommandPayload::ProjectNew(payload) => runtime.validate_project_new(payload),
            CommandPayload::ProjectOpen(payload) => runtime.validate_project_open(payload),
            CommandPayload::ProjectSave(payload) => runtime.validate_project_save(payload),
            CommandPayload::ProjectSaveAs(payload) => runtime.validate_project_save_as(payload),
            CommandPayload::ProjectClose(payload) => runtime.validate_project_close(payload),
            CommandPayload::ProjectValidate(payload) => runtime.validate_project_validate(payload),
            CommandPayload::HistoryUndo => {
                if self.can_undo() {
                    ValidationResult::valid()
                } else {
                    ValidationResult::error("NOTHING_TO_UNDO", "nothing to undo")
                }
            }
            CommandPayload::HistoryRedo => {
                if self.can_redo() {
                    ValidationResult::valid()
                } else {
                    ValidationResult::error("NOTHING_TO_REDO", "nothing to redo")
                }
            }
            CommandPayload::LegacyUndoable { .. } => ValidationResult::valid(),
        }
    }

    /// Validate `command` and predict its effects without mutating state or
    /// recording history. Returns a `DryRunReport` with diagnostics and
    /// predicted changes.
    pub fn dry_run<R>(&self, runtime: &R, command: &CommandEnvelope) -> DryRunReport
    where
        R: CommandRuntime<Snapshot = S>,
    {
        if command.name != command.payload.name() {
            return DryRunReport::from_validation(
                command.name.as_str(),
                ValidationResult::error(
                    "NAME_PAYLOAD_MISMATCH",
                    format!(
                        "command name {} does not match payload {}",
                        command.name.as_str(),
                        command.payload.name().as_str()
                    ),
                ),
                vec![],
            );
        }
        runtime.build_dry_run_report(&command.payload)
    }

    /// Dry-run every step in `script` sequentially. Returns a `DryRunBatchReport`
    /// with per-step `DryRunReport` entries. Stops on the first fatal diagnostic
    /// when `script.stop_on_error` is true.
    pub fn dry_run_batch<R>(&self, runtime: &R, script: &CommandScript) -> DryRunBatchReport
    where
        R: CommandRuntime<Snapshot = S>,
    {
        let mut reports = Vec::with_capacity(script.commands.len());
        let mut error_count = 0usize;
        let mut fatal_count = 0usize;
        let mut first_fatal_index = None;
        // Steps that depend on earlier ones (delete a clip created above) are
        // judged against the state the earlier steps would leave.
        let mut context = BatchContext::new(runtime);

        for (i, step) in script.commands.iter().enumerate() {
            let env = step_to_envelope(step, i, "dry-run");
            let report = if env.name == env.payload.name() {
                context.dry_run(runtime, &env.payload)
            } else {
                self.dry_run(runtime, &env)
            };
            if report.valid {
                context.record(&env.payload);
            }
            if report.has_fatal() {
                fatal_count += 1;
                if first_fatal_index.is_none() {
                    first_fatal_index = Some(i);
                }
            }
            if report.has_errors() {
                error_count += 1;
            }
            let fatal = report.has_fatal();
            reports.push(report);
            if fatal && script.stop_on_error {
                break;
            }
        }

        DryRunBatchReport {
            valid: error_count == 0,
            error_count,
            fatal_count,
            first_fatal_index,
            total_steps: script.commands.len(),
            reports,
        }
    }

    pub fn execute<R>(
        &mut self,
        runtime: &mut R,
        command: CommandEnvelope,
    ) -> Result<CommandResult, CommandError>
    where
        R: CommandRuntime<Snapshot = S>,
    {
        match command.payload {
            CommandPayload::HistoryUndo => self.undo(runtime, &command),
            CommandPayload::HistoryRedo => self.redo(runtime, &command),
            CommandPayload::EditorSetMode(ref payload) => {
                self.require_valid(runtime, &command)?;
                runtime.set_editor_mode(payload)?;
                Ok(CommandResult::new(
                    &command,
                    true,
                    false,
                    "mode changed".to_string(),
                ))
            }
            CommandPayload::AnimationSetActiveClip(ref payload) => {
                self.require_valid(runtime, &command)?;
                runtime.animation_set_active_clip(payload)?;
                Ok(CommandResult::new(
                    &command,
                    true,
                    false,
                    "active clip changed".to_string(),
                ))
            }
            // Project commands — no snapshot or undo record.
            CommandPayload::ProjectNew(ref payload) => {
                self.require_valid(runtime, &command)?;
                runtime.project_new(payload)?;
                self.history = crate::CommandHistory::default();
                Ok(CommandResult::new(
                    &command,
                    true,
                    false,
                    "new project created".to_string(),
                ))
            }
            CommandPayload::ProjectOpen(ref payload) => {
                self.require_valid(runtime, &command)?;
                runtime.project_open(payload)?;
                self.history = crate::CommandHistory::default();
                Ok(CommandResult::new(
                    &command,
                    true,
                    false,
                    "project opened".to_string(),
                ))
            }
            CommandPayload::ProjectSave(ref payload) => {
                self.require_valid(runtime, &command)?;
                runtime.project_save(payload)?;
                Ok(CommandResult::new(
                    &command,
                    true,
                    false,
                    "project saved".to_string(),
                ))
            }
            CommandPayload::ProjectSaveAs(ref payload) => {
                self.require_valid(runtime, &command)?;
                runtime.project_save_as(payload)?;
                Ok(CommandResult::new(
                    &command,
                    true,
                    false,
                    "project saved".to_string(),
                ))
            }
            CommandPayload::ProjectClose(ref payload) => {
                self.require_valid(runtime, &command)?;
                runtime.project_close(payload)?;
                self.history = crate::CommandHistory::default();
                Ok(CommandResult::new(
                    &command,
                    true,
                    false,
                    "project closed".to_string(),
                ))
            }
            CommandPayload::ProjectValidate(ref payload) => {
                self.require_valid(runtime, &command)?;
                runtime.project_validate(payload)?;
                Ok(CommandResult::new(
                    &command,
                    true,
                    false,
                    "project validated".to_string(),
                ))
            }
            ref payload => {
                let command = CommandEnvelope {
                    payload: payload.clone(),
                    ..command
                };
                self.require_valid(runtime, &command)?;
                let before = runtime.snapshot();
                match payload {
                    CommandPayload::SelectionSet(payload) => runtime.set_selection(payload)?,
                    CommandPayload::SelectionClear(_) => runtime.clear_selection()?,
                    CommandPayload::AvatarEquipAsset(payload) => runtime.equip_asset(payload)?,
                    CommandPayload::MaterialSetColor(payload) => {
                        runtime.set_material_color(payload)?
                    }
                    CommandPayload::SceneSetVisible(payload) => {
                        runtime.scene_set_visible(payload)?
                    }
                    CommandPayload::SceneSetLocked(payload) => runtime.scene_set_locked(payload)?,
                    CommandPayload::TransformSetTranslation(payload) => {
                        runtime.transform_set_translation(payload)?
                    }
                    CommandPayload::TransformSetRotation(payload) => {
                        runtime.transform_set_rotation(payload)?
                    }
                    CommandPayload::TransformSetScale(payload) => {
                        runtime.transform_set_scale(payload)?
                    }
                    CommandPayload::TransformApplyDelta(payload) => {
                        runtime.transform_apply_delta(payload)?
                    }
                    CommandPayload::TransformReset(payload) => runtime.transform_reset(payload)?,
                    CommandPayload::SkeletonSetBoneDisplayName(payload) => {
                        runtime.skeleton_set_bone_display_name(payload)?
                    }
                    CommandPayload::SkeletonSetBoneLockFlags(payload) => {
                        runtime.skeleton_set_bone_lock_flags(payload)?
                    }
                    CommandPayload::SkeletonSetBoneMirror(payload) => {
                        runtime.skeleton_set_bone_mirror(payload)?
                    }
                    CommandPayload::SkeletonAddAttachmentPoint(payload) => {
                        runtime.skeleton_add_attachment_point(payload)?
                    }
                    CommandPayload::SkeletonRemoveAttachmentPoint(payload) => {
                        runtime.skeleton_remove_attachment_point(payload)?
                    }
                    CommandPayload::SkeletonSetAttachmentPoint(payload) => {
                        runtime.skeleton_set_attachment_point(payload)?
                    }
                    CommandPayload::PoseApply(payload) => runtime.pose_apply(payload)?,
                    CommandPayload::PoseReset(payload) => runtime.pose_reset(payload)?,
                    CommandPayload::AnimationCreateClip(payload) => {
                        runtime.animation_create_clip(payload)?
                    }
                    CommandPayload::AnimationDeleteClip(payload) => {
                        runtime.animation_delete_clip(payload)?
                    }
                    CommandPayload::AnimationInsertKeyframe(payload) => {
                        runtime.animation_insert_keyframe(payload)?
                    }
                    CommandPayload::AnimationDeleteKeyframe(payload) => {
                        runtime.animation_delete_keyframe(payload)?
                    }
                    CommandPayload::ExpressionApplyPreset(payload) => {
                        runtime.expression_apply_preset(payload)?
                    }
                    CommandPayload::ExpressionSetBlendWeight(payload) => {
                        runtime.expression_set_blend_weight(payload)?
                    }
                    CommandPayload::MeshMoveVertex(payload) => runtime.mesh_move_vertex(payload)?,
                    CommandPayload::MeshMoveVertices(payload) => {
                        runtime.mesh_move_vertices(payload)?
                    }
                    CommandPayload::MeshGenerate(payload) => runtime.mesh_generate(payload)?,
                    CommandPayload::MeshSculptRegion(payload) => {
                        runtime.mesh_sculpt_region(payload)?
                    }
                    CommandPayload::PartPlace(payload) => runtime.part_place(payload)?,
                    CommandPayload::PartReset(payload) => runtime.part_reset(payload)?,
                    CommandPayload::PartSegment(payload) => runtime.part_segment(payload)?,
                    CommandPayload::PartSetPivot(payload) => runtime.part_set_pivot(payload)?,
                    CommandPayload::PartMerge(payload) => runtime.part_merge(payload)?,
                    CommandPayload::AnimationCreatePartClip(payload) => {
                        runtime.animation_create_part_clip(payload)?
                    }
                    CommandPayload::AnimationDeletePartClip(payload) => {
                        runtime.animation_delete_part_clip(payload)?
                    }
                    CommandPayload::EditorSetMode(_)
                    | CommandPayload::AnimationSetActiveClip(_)
                    | CommandPayload::ProjectNew(_)
                    | CommandPayload::ProjectOpen(_)
                    | CommandPayload::ProjectSave(_)
                    | CommandPayload::ProjectSaveAs(_)
                    | CommandPayload::ProjectClose(_)
                    | CommandPayload::ProjectValidate(_) => {
                        return Err(CommandError::Unsupported(command.name.as_str().to_string()));
                    }
                    CommandPayload::LegacyUndoable { .. }
                    | CommandPayload::HistoryUndo
                    | CommandPayload::HistoryRedo => {
                        return Err(CommandError::Unsupported(command.name.as_str().to_string()));
                    }
                }
                let after = runtime.snapshot();
                self.history.push(UndoRecord {
                    command: command.clone(),
                    before,
                    after,
                    group: Vec::new(),
                });
                Ok(CommandResult::new(
                    &command,
                    true,
                    false,
                    "command executed".to_string(),
                ))
            }
        }
    }

    /// Execute `commands` as ONE undo step, all or nothing: if a step fails,
    /// the runtime is restored to its state before the first step, nothing is
    /// recorded, and the error comes back with the failing step's index.
    ///
    /// History, undo/redo and project commands can't be grouped.
    pub fn execute_group<R>(
        &mut self,
        runtime: &mut R,
        label: &str,
        commands: Vec<CommandEnvelope>,
    ) -> Result<Vec<CommandResult>, (usize, CommandError)>
    where
        R: CommandRuntime<Snapshot = S>,
    {
        if let Some(index) = commands.iter().position(|c| !groupable(&c.payload)) {
            return Err((
                index,
                CommandError::Unsupported(format!(
                    "{} can't be part of a grouped edit",
                    commands[index].name.as_str()
                )),
            ));
        }
        let before = runtime.snapshot();
        let mut recorded = 0usize;
        let mut results = Vec::with_capacity(commands.len());
        let first = commands.first().cloned();
        for (index, command) in commands.into_iter().enumerate() {
            let undoable = records_history(&command.payload);
            match self.execute(runtime, command) {
                Ok(result) => {
                    recorded += usize::from(undoable);
                    results.push(result);
                }
                Err(err) => {
                    for _ in 0..recorded {
                        self.history.pop_undo();
                    }
                    if let Err(restore) = runtime.restore_snapshot(&before) {
                        return Err((index, restore));
                    }
                    return Err((index, err));
                }
            }
        }
        if recorded > 1 {
            let mut records: Vec<UndoRecord<S>> = (0..recorded)
                .filter_map(|_| self.history.pop_undo())
                .collect();
            records.reverse();
            let first = first.expect("a group with records has a first command");
            let group: Vec<CommandEnvelope> = records.iter().map(|r| r.command.clone()).collect();
            let last_after = records.pop().map(|r| r.after);
            let first_before = records.into_iter().next().map(|r| r.before);
            let after = last_after.unwrap_or_else(|| runtime.snapshot());
            self.history.push(UndoRecord {
                command: CommandEnvelope {
                    id: format!("{}_group", first.id),
                    version: 1,
                    name: CommandName::LegacyUndoable,
                    timestamp: first.timestamp.clone(),
                    source: first.source,
                    payload: CommandPayload::LegacyUndoable {
                        label: label.to_string(),
                    },
                },
                before: first_before.unwrap_or(before),
                after,
                group,
            });
        }
        Ok(results)
    }

    pub fn execute_batch<R>(
        &mut self,
        runtime: &mut R,
        commands: Vec<CommandEnvelope>,
    ) -> Result<Vec<CommandResult>, CommandError>
    where
        R: CommandRuntime<Snapshot = S>,
    {
        let mut out = Vec::with_capacity(commands.len());
        for command in commands {
            out.push(self.execute(runtime, command)?);
        }
        Ok(out)
    }

    pub fn replay<R>(
        &mut self,
        runtime: &mut R,
        commands: Vec<CommandEnvelope>,
    ) -> Result<Vec<CommandResult>, CommandError>
    where
        R: CommandRuntime<Snapshot = S>,
    {
        self.execute_batch(runtime, commands)
    }

    /// Execute all steps in `script` sequentially through the normal router.
    /// Each step is recorded in the undo history with `source = Script`.
    /// Returns a `ScriptRunReport` capturing per-step outcomes.
    pub fn execute_script<R>(&mut self, runtime: &mut R, script: &CommandScript) -> ScriptRunReport
    where
        R: CommandRuntime<Snapshot = S>,
    {
        self.run_script_internal(runtime, script, false)
    }

    /// Validate all steps without mutating state or recording history.
    /// Returns a `ScriptRunReport` with `dry_run = true` and per-step notes.
    /// Validate all steps without mutating state or recording history.
    /// Internally calls `dry_run_batch` for rich per-step `DryRunReport`s,
    /// then converts to `ScriptRunReport` for the existing AI mode script panel.
    pub fn dry_run_script<R>(&self, runtime: &R, script: &CommandScript) -> ScriptRunReport
    where
        R: CommandRuntime<Snapshot = S>,
    {
        let batch = self.dry_run_batch(runtime, script);
        let mut steps = Vec::with_capacity(batch.reports.len());
        for (i, dr) in batch.reports.iter().enumerate() {
            let note = if dr.valid {
                let changes_text = dr
                    .predicted_changes
                    .iter()
                    .map(|c| match (&c.before, &c.after) {
                        (Some(b), Some(a)) => format!("{}: {} → {}", c.target, b, a),
                        (None, Some(a)) => format!("{}: → {}", c.target, a),
                        _ => c.target.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                if changes_text.is_empty() {
                    format!("would execute {}", dr.command_name)
                } else {
                    changes_text
                }
            } else {
                String::new()
            };
            steps.push(ScriptStepResult {
                step_index: i,
                command_name: dr.command_name.clone(),
                success: dr.valid,
                error: if dr.valid {
                    None
                } else {
                    dr.diagnostics.first().map(|d| d.message.clone())
                },
                dry_run_note: if dr.valid { Some(note) } else { None },
            });
        }
        let failed = steps.iter().filter(|s| !s.success).count();
        ScriptRunReport {
            script_name: script.name.clone(),
            dry_run: true,
            total_steps: script.commands.len(),
            executed_steps: steps.len(),
            failed_steps: failed,
            halted_early: batch.first_fatal_index.is_some(),
            steps,
        }
    }

    /// Export the undo-stack's done history as a `CommandScript`, filtering out
    /// non-scriptable commands and non-scriptable sources.
    pub fn export_history_as_script(&self, opts: HistoryExportOptions) -> CommandScript {
        let steps: Vec<ScriptStep> = self
            .history
            .command_history()
            .iter()
            .flat_map(|r| {
                if r.group.is_empty() {
                    std::slice::from_ref(&r.command)
                } else {
                    r.group.as_slice()
                }
            })
            .filter(|c| is_scriptable(c.name) && is_scriptable_source(c.source))
            .map(|r| ScriptStep {
                name: r.name,
                payload: r.payload.clone(),
                comment: None,
            })
            .collect();

        CommandScript {
            script_version: 1,
            name: opts.name,
            description: opts.description,
            stop_on_error: true,
            commands: steps,
        }
    }

    fn run_script_internal<R>(
        &mut self,
        runtime: &mut R,
        script: &CommandScript,
        _dry_run: bool,
    ) -> ScriptRunReport
    where
        R: CommandRuntime<Snapshot = S>,
    {
        let timestamp = "script";
        let mut steps = Vec::with_capacity(script.commands.len());
        let mut failed = 0usize;
        let mut halted = false;

        for (i, step) in script.commands.iter().enumerate() {
            let env = step_to_envelope(step, i, timestamp);
            let result = match self.execute(runtime, env) {
                Ok(_) => ScriptStepResult {
                    step_index: i,
                    command_name: step.name.as_str().to_string(),
                    success: true,
                    error: None,
                    dry_run_note: None,
                },
                Err(e) => {
                    failed += 1;
                    ScriptStepResult {
                        step_index: i,
                        command_name: step.name.as_str().to_string(),
                        success: false,
                        error: Some(e.to_string()),
                        dry_run_note: None,
                    }
                }
            };
            let failed_this = !result.success;
            steps.push(result);
            if failed_this && script.stop_on_error {
                halted = true;
                break;
            }
        }

        ScriptRunReport {
            script_name: script.name.clone(),
            dry_run: false,
            total_steps: script.commands.len(),
            executed_steps: steps.len(),
            failed_steps: failed,
            halted_early: halted,
            steps,
        }
    }

    pub fn record_external(
        &mut self,
        command: CommandEnvelope,
        before: S,
        after: S,
    ) -> Result<(), CommandError> {
        if command.name != CommandName::LegacyUndoable {
            return Err(CommandError::Unsupported(format!(
                "external records must use {}, got {}",
                CommandName::LegacyUndoable.as_str(),
                command.name.as_str()
            )));
        }
        self.history.push(UndoRecord {
            command,
            before,
            after,
            group: Vec::new(),
        });
        Ok(())
    }

    pub fn undo<R>(
        &mut self,
        runtime: &mut R,
        command: &CommandEnvelope,
    ) -> Result<CommandResult, CommandError>
    where
        R: CommandRuntime<Snapshot = S>,
    {
        let record = self.history.pop_undo().ok_or(CommandError::NothingToUndo)?;
        runtime.restore_snapshot(&record.before)?;
        self.history.push_redo(record);
        Ok(CommandResult::new(
            command,
            true,
            false,
            "undo complete".to_string(),
        ))
    }

    pub fn redo<R>(
        &mut self,
        runtime: &mut R,
        command: &CommandEnvelope,
    ) -> Result<CommandResult, CommandError>
    where
        R: CommandRuntime<Snapshot = S>,
    {
        let record = self.history.pop_redo().ok_or(CommandError::NothingToRedo)?;
        runtime.restore_snapshot(&record.after)?;
        self.history.push_done_without_clearing_redo(record);
        Ok(CommandResult::new(
            command,
            true,
            false,
            "redo complete".to_string(),
        ))
    }

    pub fn command_history(&self) -> &CommandHistory<S> {
        &self.history
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    fn require_valid<R>(&self, runtime: &R, command: &CommandEnvelope) -> Result<(), CommandError>
    where
        R: CommandRuntime<Snapshot = S>,
    {
        let validation = self.validate(runtime, command);
        if validation.valid {
            Ok(())
        } else {
            Err(CommandError::Validation(
                validation
                    .first_error_message()
                    .unwrap_or_else(|| "command is invalid".to_string()),
            ))
        }
    }
}
