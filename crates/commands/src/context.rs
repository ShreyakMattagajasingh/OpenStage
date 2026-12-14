use crate::parts::{
    AnimationCreatePartClipPayload, AnimationDeletePartClipPayload, PartMergePayload,
    PartPlacePayload, PartResetPayload, PartSegmentPayload, PartSetPivotPayload,
};
use crate::{
    dry_run::{DryRunReport, PredictedChange},
    AnimationCreateClipPayload, AnimationDeleteClipPayload, AnimationDeleteKeyframePayload,
    AnimationInsertKeyframePayload, AnimationSetActiveClipPayload, AvatarEquipAssetPayload,
    CommandError, CommandPayload, EditorSetModePayload, ExpressionApplyPresetPayload,
    ExpressionSetBlendWeightPayload, MaterialSetColorPayload, MeshGeneratePayload,
    MeshMoveVertexPayload, MeshMoveVerticesPayload, MeshSculptRegionPayload, PoseApplyPayload,
    PoseResetPayload, ProjectClosePayload, ProjectNewPayload, ProjectOpenPayload,
    ProjectSaveAsPayload, ProjectSavePayload, ProjectValidatePayload, SceneSetLockedPayload,
    SceneSetVisiblePayload, SelectionSetPayload, SkeletonAddAttachmentPointPayload,
    SkeletonRemoveAttachmentPointPayload, SkeletonSetAttachmentPointPayload,
    SkeletonSetBoneDisplayNamePayload, SkeletonSetBoneLockFlagsPayload,
    SkeletonSetBoneMirrorPayload, TransformApplyDeltaPayload, TransformResetPayload,
    TransformSetRotationPayload, TransformSetScalePayload, TransformSetTranslationPayload,
    ValidationResult,
};

pub trait CommandRuntime {
    type Snapshot: Clone;

    fn snapshot(&self) -> Self::Snapshot;
    fn restore_snapshot(&mut self, snapshot: &Self::Snapshot) -> Result<(), CommandError>;

    /// Predict what `payload` would change without mutating state.
    /// Override to provide rich before/after entries for each command family.
    /// The default implementation returns an empty change list.
    fn preview_command_payload(&self, _payload: &CommandPayload) -> Vec<PredictedChange> {
        Vec::new()
    }

    /// Build a full `DryRunReport` for `payload` by validating + predicting.
    /// The router calls this inside `dry_run`; override `preview_command_payload`
    /// rather than this method.
    fn build_dry_run_report(&self, payload: &CommandPayload) -> DryRunReport
    where
        Self: Sized,
    {
        let validation = self.dispatch_validate(payload);
        let changes = if validation.valid {
            self.preview_command_payload(payload)
        } else {
            Vec::new()
        };
        DryRunReport::from_validation(payload.name().as_str(), validation, changes)
    }

    /// Internal: dispatch validate methods by payload type. Used by `build_dry_run_report`.
    fn dispatch_validate(&self, payload: &CommandPayload) -> ValidationResult {
        match payload {
            CommandPayload::SelectionSet(p) => self.validate_selection_set(p),
            CommandPayload::SelectionClear(_) => ValidationResult::valid(),
            CommandPayload::AvatarEquipAsset(p) => self.validate_avatar_equip_asset(p),
            CommandPayload::MaterialSetColor(p) => self.validate_material_set_color(p),
            CommandPayload::SceneSetVisible(p) => self.validate_scene_set_visible(p),
            CommandPayload::SceneSetLocked(p) => self.validate_scene_set_locked(p),
            CommandPayload::TransformSetTranslation(p) => {
                self.validate_transform_set_translation(p)
            }
            CommandPayload::TransformSetRotation(p) => self.validate_transform_set_rotation(p),
            CommandPayload::TransformSetScale(p) => self.validate_transform_set_scale(p),
            CommandPayload::TransformApplyDelta(p) => self.validate_transform_apply_delta(p),
            CommandPayload::TransformReset(p) => self.validate_transform_reset(p),
            CommandPayload::EditorSetMode(p) => self.validate_editor_set_mode(p),
            CommandPayload::SkeletonSetBoneDisplayName(p) => {
                self.validate_skeleton_set_bone_display_name(p)
            }
            CommandPayload::SkeletonSetBoneLockFlags(p) => {
                self.validate_skeleton_set_bone_lock_flags(p)
            }
            CommandPayload::SkeletonSetBoneMirror(p) => self.validate_skeleton_set_bone_mirror(p),
            CommandPayload::SkeletonAddAttachmentPoint(p) => {
                self.validate_skeleton_add_attachment_point(p)
            }
            CommandPayload::SkeletonRemoveAttachmentPoint(p) => {
                self.validate_skeleton_remove_attachment_point(p)
            }
            CommandPayload::SkeletonSetAttachmentPoint(p) => {
                self.validate_skeleton_set_attachment_point(p)
            }
            CommandPayload::PoseApply(p) => self.validate_pose_apply(p),
            CommandPayload::PoseReset(p) => self.validate_pose_reset(p),
            CommandPayload::AnimationCreateClip(p) => self.validate_animation_create_clip(p),
            CommandPayload::AnimationDeleteClip(p) => self.validate_animation_delete_clip(p),
            CommandPayload::AnimationSetActiveClip(p) => self.validate_animation_set_active_clip(p),
            CommandPayload::AnimationInsertKeyframe(p) => {
                self.validate_animation_insert_keyframe(p)
            }
            CommandPayload::AnimationDeleteKeyframe(p) => {
                self.validate_animation_delete_keyframe(p)
            }
            CommandPayload::ExpressionApplyPreset(p) => self.validate_expression_apply_preset(p),
            CommandPayload::ExpressionSetBlendWeight(p) => {
                self.validate_expression_set_blend_weight(p)
            }
            CommandPayload::MeshMoveVertex(p) => self.validate_mesh_move_vertex(p),
            CommandPayload::MeshMoveVertices(p) => self.validate_mesh_move_vertices(p),
            CommandPayload::MeshGenerate(p) => self.validate_mesh_generate(p),
            CommandPayload::MeshSculptRegion(p) => self.validate_mesh_sculpt_region(p),
            CommandPayload::PartPlace(p) => self.validate_part_place(p),
            CommandPayload::PartReset(p) => self.validate_part_reset(p),
            CommandPayload::PartSegment(p) => self.validate_part_segment(p),
            CommandPayload::PartSetPivot(p) => self.validate_part_set_pivot(p),
            CommandPayload::PartMerge(p) => self.validate_part_merge(p),
            CommandPayload::AnimationCreatePartClip(p) => {
                self.validate_animation_create_part_clip(p, &self.part_clip_ids())
            }
            CommandPayload::AnimationDeletePartClip(p) => {
                self.validate_animation_delete_part_clip(p, &self.part_clip_ids())
            }
            CommandPayload::ProjectNew(p) => self.validate_project_new(p),
            CommandPayload::ProjectOpen(p) => self.validate_project_open(p),
            CommandPayload::ProjectSave(p) => self.validate_project_save(p),
            CommandPayload::ProjectSaveAs(p) => self.validate_project_save_as(p),
            CommandPayload::ProjectClose(p) => self.validate_project_close(p),
            CommandPayload::ProjectValidate(p) => self.validate_project_validate(p),
            CommandPayload::HistoryUndo
            | CommandPayload::HistoryRedo
            | CommandPayload::LegacyUndoable { .. } => ValidationResult::valid(),
        }
    }

    fn validate_selection_set(&self, payload: &SelectionSetPayload) -> ValidationResult;
    fn set_selection(&mut self, payload: &SelectionSetPayload) -> Result<(), CommandError>;
    fn clear_selection(&mut self) -> Result<(), CommandError>;

    fn validate_avatar_equip_asset(&self, payload: &AvatarEquipAssetPayload) -> ValidationResult;
    fn equip_asset(&mut self, payload: &AvatarEquipAssetPayload) -> Result<(), CommandError>;

    fn validate_material_set_color(&self, payload: &MaterialSetColorPayload) -> ValidationResult;
    fn set_material_color(&mut self, payload: &MaterialSetColorPayload)
        -> Result<(), CommandError>;

    fn validate_scene_set_visible(&self, payload: &SceneSetVisiblePayload) -> ValidationResult;
    fn scene_set_visible(&mut self, payload: &SceneSetVisiblePayload) -> Result<(), CommandError>;

    fn validate_scene_set_locked(&self, payload: &SceneSetLockedPayload) -> ValidationResult;
    fn scene_set_locked(&mut self, payload: &SceneSetLockedPayload) -> Result<(), CommandError>;

    fn validate_transform_set_translation(
        &self,
        payload: &TransformSetTranslationPayload,
    ) -> ValidationResult;
    fn transform_set_translation(
        &mut self,
        payload: &TransformSetTranslationPayload,
    ) -> Result<(), CommandError>;

    fn validate_transform_set_rotation(
        &self,
        payload: &TransformSetRotationPayload,
    ) -> ValidationResult;
    fn transform_set_rotation(
        &mut self,
        payload: &TransformSetRotationPayload,
    ) -> Result<(), CommandError>;

    fn validate_transform_set_scale(&self, payload: &TransformSetScalePayload) -> ValidationResult;
    fn transform_set_scale(
        &mut self,
        payload: &TransformSetScalePayload,
    ) -> Result<(), CommandError>;

    fn validate_transform_apply_delta(
        &self,
        payload: &TransformApplyDeltaPayload,
    ) -> ValidationResult;
    fn transform_apply_delta(
        &mut self,
        payload: &TransformApplyDeltaPayload,
    ) -> Result<(), CommandError>;

    fn validate_transform_reset(&self, payload: &TransformResetPayload) -> ValidationResult;
    fn transform_reset(&mut self, payload: &TransformResetPayload) -> Result<(), CommandError>;

    fn validate_editor_set_mode(&self, payload: &EditorSetModePayload) -> ValidationResult;
    fn set_editor_mode(&mut self, payload: &EditorSetModePayload) -> Result<(), CommandError>;

    fn validate_skeleton_set_bone_display_name(
        &self,
        payload: &SkeletonSetBoneDisplayNamePayload,
    ) -> ValidationResult;
    fn skeleton_set_bone_display_name(
        &mut self,
        payload: &SkeletonSetBoneDisplayNamePayload,
    ) -> Result<(), CommandError>;

    fn validate_skeleton_set_bone_lock_flags(
        &self,
        payload: &SkeletonSetBoneLockFlagsPayload,
    ) -> ValidationResult;
    fn skeleton_set_bone_lock_flags(
        &mut self,
        payload: &SkeletonSetBoneLockFlagsPayload,
    ) -> Result<(), CommandError>;

    fn validate_skeleton_set_bone_mirror(
        &self,
        payload: &SkeletonSetBoneMirrorPayload,
    ) -> ValidationResult;
    fn skeleton_set_bone_mirror(
        &mut self,
        payload: &SkeletonSetBoneMirrorPayload,
    ) -> Result<(), CommandError>;

    fn validate_skeleton_add_attachment_point(
        &self,
        payload: &SkeletonAddAttachmentPointPayload,
    ) -> ValidationResult;
    fn skeleton_add_attachment_point(
        &mut self,
        payload: &SkeletonAddAttachmentPointPayload,
    ) -> Result<(), CommandError>;

    fn validate_skeleton_remove_attachment_point(
        &self,
        payload: &SkeletonRemoveAttachmentPointPayload,
    ) -> ValidationResult;
    fn skeleton_remove_attachment_point(
        &mut self,
        payload: &SkeletonRemoveAttachmentPointPayload,
    ) -> Result<(), CommandError>;

    fn validate_skeleton_set_attachment_point(
        &self,
        payload: &SkeletonSetAttachmentPointPayload,
    ) -> ValidationResult;
    fn skeleton_set_attachment_point(
        &mut self,
        payload: &SkeletonSetAttachmentPointPayload,
    ) -> Result<(), CommandError>;

    fn validate_pose_apply(&self, payload: &PoseApplyPayload) -> ValidationResult;
    fn pose_apply(&mut self, payload: &PoseApplyPayload) -> Result<(), CommandError>;

    fn validate_pose_reset(&self, payload: &PoseResetPayload) -> ValidationResult;
    fn pose_reset(&mut self, payload: &PoseResetPayload) -> Result<(), CommandError>;

    fn validate_animation_create_clip(
        &self,
        payload: &AnimationCreateClipPayload,
    ) -> ValidationResult;
    fn animation_create_clip(
        &mut self,
        payload: &AnimationCreateClipPayload,
    ) -> Result<(), CommandError>;

    fn validate_animation_delete_clip(
        &self,
        payload: &AnimationDeleteClipPayload,
    ) -> ValidationResult;
    fn animation_delete_clip(
        &mut self,
        payload: &AnimationDeleteClipPayload,
    ) -> Result<(), CommandError>;

    fn validate_animation_set_active_clip(
        &self,
        payload: &AnimationSetActiveClipPayload,
    ) -> ValidationResult;
    fn animation_set_active_clip(
        &mut self,
        payload: &AnimationSetActiveClipPayload,
    ) -> Result<(), CommandError>;

    fn validate_animation_insert_keyframe(
        &self,
        payload: &AnimationInsertKeyframePayload,
    ) -> ValidationResult;
    fn animation_insert_keyframe(
        &mut self,
        payload: &AnimationInsertKeyframePayload,
    ) -> Result<(), CommandError>;

    fn validate_animation_delete_keyframe(
        &self,
        payload: &AnimationDeleteKeyframePayload,
    ) -> ValidationResult;
    fn animation_delete_keyframe(
        &mut self,
        payload: &AnimationDeleteKeyframePayload,
    ) -> Result<(), CommandError>;

    fn validate_expression_apply_preset(
        &self,
        payload: &ExpressionApplyPresetPayload,
    ) -> ValidationResult;
    fn expression_apply_preset(
        &mut self,
        payload: &ExpressionApplyPresetPayload,
    ) -> Result<(), CommandError>;

    fn validate_expression_set_blend_weight(
        &self,
        payload: &ExpressionSetBlendWeightPayload,
    ) -> ValidationResult;
    fn expression_set_blend_weight(
        &mut self,
        payload: &ExpressionSetBlendWeightPayload,
    ) -> Result<(), CommandError>;

    // ── Mesh edit (Stage 36) ────────────────────────────────────────────────
    // Default no-op impl so test runtimes that don't model an editable mesh
    // (e.g. older fixtures) compile without churn.

    fn validate_mesh_move_vertex(&self, _payload: &MeshMoveVertexPayload) -> ValidationResult {
        ValidationResult::valid()
    }
    fn mesh_move_vertex(&mut self, _payload: &MeshMoveVertexPayload) -> Result<(), CommandError> {
        Ok(())
    }

    fn validate_mesh_move_vertices(&self, _payload: &MeshMoveVerticesPayload) -> ValidationResult {
        ValidationResult::valid()
    }
    fn mesh_move_vertices(
        &mut self,
        _payload: &MeshMoveVerticesPayload,
    ) -> Result<(), CommandError> {
        Ok(())
    }

    fn validate_mesh_generate(&self, _payload: &MeshGeneratePayload) -> ValidationResult {
        ValidationResult::valid()
    }
    fn mesh_generate(&mut self, _payload: &MeshGeneratePayload) -> Result<(), CommandError> {
        Ok(())
    }

    /// AI sculpt — runtimes that own an editable mesh override both methods to
    /// resolve the part/centre target and apply the tapered region transform.
    fn validate_mesh_sculpt_region(&self, payload: &MeshSculptRegionPayload) -> ValidationResult {
        payload.basic_validation()
    }
    fn mesh_sculpt_region(
        &mut self,
        _payload: &MeshSculptRegionPayload,
    ) -> Result<(), CommandError> {
        Ok(())
    }

    // ── Rigid parts ─────────────────────────────────────────────────────────
    // Defaults model no parts; runtimes with a part-aware model override them.

    /// Move / rotate / scale one part of the loaded model (vertex edit).
    fn validate_part_place(&self, payload: &PartPlacePayload) -> ValidationResult {
        payload.basic_validation()
    }
    fn part_place(&mut self, _payload: &PartPlacePayload) -> Result<(), CommandError> {
        Ok(())
    }

    /// Put one part (or all) back where the file has it.
    fn validate_part_reset(&self, _payload: &PartResetPayload) -> ValidationResult {
        ValidationResult::valid()
    }
    fn part_reset(&mut self, _payload: &PartResetPayload) -> Result<(), CommandError> {
        Ok(())
    }

    /// Split a part into new animatable parts (`part.segment`).
    fn validate_part_segment(&self, payload: &PartSegmentPayload) -> ValidationResult {
        crate::parts::segment_basic_validation(payload)
    }
    fn part_segment(&mut self, _payload: &PartSegmentPayload) -> Result<(), CommandError> {
        Ok(())
    }

    /// Move a part's rotation pivot.
    fn validate_part_set_pivot(&self, payload: &PartSetPivotPayload) -> ValidationResult {
        payload.basic_validation()
    }
    fn part_set_pivot(&mut self, _payload: &PartSetPivotPayload) -> Result<(), CommandError> {
        Ok(())
    }

    /// Fold a segmented part back into the part it was carved from.
    fn validate_part_merge(&self, payload: &PartMergePayload) -> ValidationResult {
        if payload.part.trim().is_empty() {
            ValidationResult::error("EMPTY_PART", "`part` must name a part")
        } else {
            ValidationResult::valid()
        }
    }
    fn part_merge(&mut self, _payload: &PartMergePayload) -> Result<(), CommandError> {
        Ok(())
    }

    /// Like [`Self::validate_animation_create_part_clip`], for a step of a
    /// batch whose earlier steps add (`part.segment`) or remove
    /// (`part.merge`) parts. Runtimes with parts override it; the default
    /// ignores the changes.
    fn validate_animation_create_part_clip_after(
        &self,
        payload: &AnimationCreatePartClipPayload,
        existing_ids: &[String],
        _added_parts: &[String],
        _removed_parts: &[String],
    ) -> ValidationResult {
        self.validate_animation_create_part_clip(payload, existing_ids)
    }

    /// Ids of the part clips that exist now.
    fn part_clip_ids(&self) -> Vec<String> {
        Vec::new()
    }

    /// `existing_ids` are the part clips that will exist when this step runs
    /// (the current ones, or as left by earlier steps of a dry-run batch).
    fn validate_animation_create_part_clip(
        &self,
        payload: &AnimationCreatePartClipPayload,
        existing_ids: &[String],
    ) -> ValidationResult {
        payload.validation(&[], existing_ids)
    }
    fn animation_create_part_clip(
        &mut self,
        _payload: &AnimationCreatePartClipPayload,
    ) -> Result<(), CommandError> {
        Ok(())
    }

    fn validate_animation_delete_part_clip(
        &self,
        payload: &AnimationDeletePartClipPayload,
        existing_ids: &[String],
    ) -> ValidationResult {
        payload.validation(existing_ids)
    }
    fn animation_delete_part_clip(
        &mut self,
        _payload: &AnimationDeletePartClipPayload,
    ) -> Result<(), CommandError> {
        Ok(())
    }

    // ── Project commands (Stage 30) ─────────────────────────────────────────
    // All project methods have default implementations so that test runtimes
    // (MemoryRuntime) do not need to implement them.

    fn validate_project_new(&self, _payload: &ProjectNewPayload) -> ValidationResult {
        ValidationResult::valid()
    }
    fn project_new(&mut self, _payload: &ProjectNewPayload) -> Result<(), CommandError> {
        Ok(())
    }

    fn validate_project_open(&self, payload: &ProjectOpenPayload) -> ValidationResult {
        if payload.path.trim().is_empty() {
            ValidationResult::error("EMPTY_PATH", "project path must not be empty")
        } else {
            ValidationResult::valid()
        }
    }
    fn project_open(&mut self, _payload: &ProjectOpenPayload) -> Result<(), CommandError> {
        Ok(())
    }

    fn validate_project_save(&self, _payload: &ProjectSavePayload) -> ValidationResult {
        ValidationResult::valid()
    }
    fn project_save(&mut self, _payload: &ProjectSavePayload) -> Result<(), CommandError> {
        Ok(())
    }

    fn validate_project_save_as(&self, payload: &ProjectSaveAsPayload) -> ValidationResult {
        if payload.path.trim().is_empty() {
            ValidationResult::error("EMPTY_PATH", "project path must not be empty")
        } else {
            ValidationResult::valid()
        }
    }
    fn project_save_as(&mut self, _payload: &ProjectSaveAsPayload) -> Result<(), CommandError> {
        Ok(())
    }

    fn validate_project_close(&self, _payload: &ProjectClosePayload) -> ValidationResult {
        ValidationResult::valid()
    }
    fn project_close(&mut self, _payload: &ProjectClosePayload) -> Result<(), CommandError> {
        Ok(())
    }

    fn validate_project_validate(&self, payload: &ProjectValidatePayload) -> ValidationResult {
        if payload.path.trim().is_empty() {
            ValidationResult::error("EMPTY_PATH", "project path must not be empty")
        } else {
            ValidationResult::valid()
        }
    }
    fn project_validate(&mut self, _payload: &ProjectValidatePayload) -> Result<(), CommandError> {
        Ok(())
    }
}
