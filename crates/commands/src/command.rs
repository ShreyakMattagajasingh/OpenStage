use avatar::Slot;
use serde::{Deserialize, Serialize};
use ui::EditorMode;

use crate::parts::{
    AnimationCreatePartClipPayload, AnimationDeletePartClipPayload, PartMergePayload,
    PartPlacePayload, PartResetPayload, PartSegmentPayload, PartSetPivotPayload,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandSource {
    Ui,
    AiPrompt,
    Mcp,
    Script,
    Test,
    Replay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandName {
    #[serde(rename = "selection.set")]
    SelectionSet,
    #[serde(rename = "selection.clear")]
    SelectionClear,
    #[serde(rename = "avatar.equip_asset")]
    AvatarEquipAsset,
    #[serde(rename = "material.set_color")]
    MaterialSetColor,
    #[serde(rename = "scene.set_visible")]
    SceneSetVisible,
    #[serde(rename = "scene.set_locked")]
    SceneSetLocked,
    #[serde(rename = "transform.set_translation")]
    TransformSetTranslation,
    #[serde(rename = "transform.set_rotation")]
    TransformSetRotation,
    #[serde(rename = "transform.set_scale")]
    TransformSetScale,
    #[serde(rename = "transform.apply_delta")]
    TransformApplyDelta,
    #[serde(rename = "transform.reset")]
    TransformReset,
    #[serde(rename = "editor.set_mode")]
    EditorSetMode,
    #[serde(rename = "skeleton.set_bone_display_name")]
    SkeletonSetBoneDisplayName,
    #[serde(rename = "skeleton.set_bone_lock_flags")]
    SkeletonSetBoneLockFlags,
    #[serde(rename = "skeleton.set_bone_mirror")]
    SkeletonSetBoneMirror,
    #[serde(rename = "skeleton.add_attachment_point")]
    SkeletonAddAttachmentPoint,
    #[serde(rename = "skeleton.remove_attachment_point")]
    SkeletonRemoveAttachmentPoint,
    #[serde(rename = "skeleton.set_attachment_point")]
    SkeletonSetAttachmentPoint,
    #[serde(rename = "pose.apply")]
    PoseApply,
    #[serde(rename = "pose.reset")]
    PoseReset,
    #[serde(rename = "expression.apply_preset")]
    ExpressionApplyPreset,
    #[serde(rename = "expression.set_blend_weight")]
    ExpressionSetBlendWeight,
    #[serde(rename = "animation.create_clip")]
    AnimationCreateClip,
    #[serde(rename = "animation.delete_clip")]
    AnimationDeleteClip,
    #[serde(rename = "animation.set_active_clip")]
    AnimationSetActiveClip,
    #[serde(rename = "animation.insert_keyframe")]
    AnimationInsertKeyframe,
    #[serde(rename = "animation.delete_keyframe")]
    AnimationDeleteKeyframe,
    #[serde(rename = "mesh.move_vertex")]
    MeshMoveVertex,
    #[serde(rename = "mesh.move_vertices")]
    MeshMoveVertices,
    #[serde(rename = "mesh.generate")]
    MeshGenerate,
    #[serde(rename = "mesh.sculpt_region")]
    MeshSculptRegion,
    #[serde(rename = "part.place")]
    PartPlace,
    #[serde(rename = "part.reset")]
    PartReset,
    #[serde(rename = "part.segment")]
    PartSegment,
    #[serde(rename = "part.set_pivot")]
    PartSetPivot,
    #[serde(rename = "part.merge")]
    PartMerge,
    #[serde(rename = "animation.create_part_clip")]
    AnimationCreatePartClip,
    #[serde(rename = "animation.delete_part_clip")]
    AnimationDeletePartClip,
    #[serde(rename = "history.undo")]
    HistoryUndo,
    #[serde(rename = "history.redo")]
    HistoryRedo,
    #[serde(rename = "legacy.undoable")]
    LegacyUndoable,
    #[serde(rename = "project.new")]
    ProjectNew,
    #[serde(rename = "project.open")]
    ProjectOpen,
    #[serde(rename = "project.save")]
    ProjectSave,
    #[serde(rename = "project.save_as")]
    ProjectSaveAs,
    #[serde(rename = "project.close")]
    ProjectClose,
    #[serde(rename = "project.validate")]
    ProjectValidate,
}

impl CommandName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SelectionSet => "selection.set",
            Self::SelectionClear => "selection.clear",
            Self::AvatarEquipAsset => "avatar.equip_asset",
            Self::MaterialSetColor => "material.set_color",
            Self::SceneSetVisible => "scene.set_visible",
            Self::SceneSetLocked => "scene.set_locked",
            Self::TransformSetTranslation => "transform.set_translation",
            Self::TransformSetRotation => "transform.set_rotation",
            Self::TransformSetScale => "transform.set_scale",
            Self::TransformApplyDelta => "transform.apply_delta",
            Self::TransformReset => "transform.reset",
            Self::EditorSetMode => "editor.set_mode",
            Self::SkeletonSetBoneDisplayName => "skeleton.set_bone_display_name",
            Self::SkeletonSetBoneLockFlags => "skeleton.set_bone_lock_flags",
            Self::SkeletonSetBoneMirror => "skeleton.set_bone_mirror",
            Self::SkeletonAddAttachmentPoint => "skeleton.add_attachment_point",
            Self::SkeletonRemoveAttachmentPoint => "skeleton.remove_attachment_point",
            Self::SkeletonSetAttachmentPoint => "skeleton.set_attachment_point",
            Self::PoseApply => "pose.apply",
            Self::PoseReset => "pose.reset",
            Self::ExpressionApplyPreset => "expression.apply_preset",
            Self::ExpressionSetBlendWeight => "expression.set_blend_weight",
            Self::AnimationCreateClip => "animation.create_clip",
            Self::AnimationDeleteClip => "animation.delete_clip",
            Self::AnimationSetActiveClip => "animation.set_active_clip",
            Self::AnimationInsertKeyframe => "animation.insert_keyframe",
            Self::AnimationDeleteKeyframe => "animation.delete_keyframe",
            Self::MeshMoveVertex => "mesh.move_vertex",
            Self::MeshMoveVertices => "mesh.move_vertices",
            Self::MeshGenerate => "mesh.generate",
            Self::MeshSculptRegion => "mesh.sculpt_region",
            Self::PartPlace => "part.place",
            Self::PartReset => "part.reset",
            Self::PartSegment => "part.segment",
            Self::PartSetPivot => "part.set_pivot",
            Self::PartMerge => "part.merge",
            Self::AnimationCreatePartClip => "animation.create_part_clip",
            Self::AnimationDeletePartClip => "animation.delete_part_clip",
            Self::HistoryUndo => "history.undo",
            Self::HistoryRedo => "history.redo",
            Self::LegacyUndoable => "legacy.undoable",
            Self::ProjectNew => "project.new",
            Self::ProjectOpen => "project.open",
            Self::ProjectSave => "project.save",
            Self::ProjectSaveAs => "project.save_as",
            Self::ProjectClose => "project.close",
            Self::ProjectValidate => "project.validate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandEnvelope {
    pub id: String,
    pub version: u32,
    pub name: CommandName,
    pub timestamp: String,
    pub source: CommandSource,
    pub payload: CommandPayload,
}

impl CommandEnvelope {
    pub fn new(
        id: impl Into<String>,
        timestamp: impl Into<String>,
        source: CommandSource,
        payload: CommandPayload,
    ) -> Self {
        Self {
            id: id.into(),
            version: 1,
            name: payload.name(),
            timestamp: timestamp.into(),
            source,
            payload,
        }
    }

    pub fn serialize_json(&self) -> Result<String, crate::CommandError> {
        serde_json::to_string_pretty(self)
            .map_err(|e| crate::CommandError::Serialize(e.to_string()))
    }

    pub fn deserialize_json(json: &str) -> Result<Self, crate::CommandError> {
        serde_json::from_str(json).map_err(|e| crate::CommandError::Deserialize(e.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum CommandPayload {
    #[serde(rename = "selection.set")]
    SelectionSet(SelectionSetPayload),
    #[serde(rename = "selection.clear")]
    SelectionClear(SelectionClearPayload),
    #[serde(rename = "avatar.equip_asset")]
    AvatarEquipAsset(AvatarEquipAssetPayload),
    #[serde(rename = "material.set_color")]
    MaterialSetColor(MaterialSetColorPayload),
    #[serde(rename = "scene.set_visible")]
    SceneSetVisible(SceneSetVisiblePayload),
    #[serde(rename = "scene.set_locked")]
    SceneSetLocked(SceneSetLockedPayload),
    #[serde(rename = "transform.set_translation")]
    TransformSetTranslation(TransformSetTranslationPayload),
    #[serde(rename = "transform.set_rotation")]
    TransformSetRotation(TransformSetRotationPayload),
    #[serde(rename = "transform.set_scale")]
    TransformSetScale(TransformSetScalePayload),
    #[serde(rename = "transform.apply_delta")]
    TransformApplyDelta(TransformApplyDeltaPayload),
    #[serde(rename = "transform.reset")]
    TransformReset(TransformResetPayload),
    #[serde(rename = "editor.set_mode")]
    EditorSetMode(EditorSetModePayload),
    #[serde(rename = "skeleton.set_bone_display_name")]
    SkeletonSetBoneDisplayName(SkeletonSetBoneDisplayNamePayload),
    #[serde(rename = "skeleton.set_bone_lock_flags")]
    SkeletonSetBoneLockFlags(SkeletonSetBoneLockFlagsPayload),
    #[serde(rename = "skeleton.set_bone_mirror")]
    SkeletonSetBoneMirror(SkeletonSetBoneMirrorPayload),
    #[serde(rename = "skeleton.add_attachment_point")]
    SkeletonAddAttachmentPoint(SkeletonAddAttachmentPointPayload),
    #[serde(rename = "skeleton.remove_attachment_point")]
    SkeletonRemoveAttachmentPoint(SkeletonRemoveAttachmentPointPayload),
    #[serde(rename = "skeleton.set_attachment_point")]
    SkeletonSetAttachmentPoint(SkeletonSetAttachmentPointPayload),
    #[serde(rename = "pose.apply")]
    PoseApply(PoseApplyPayload),
    #[serde(rename = "pose.reset")]
    PoseReset(PoseResetPayload),
    #[serde(rename = "expression.apply_preset")]
    ExpressionApplyPreset(ExpressionApplyPresetPayload),
    #[serde(rename = "expression.set_blend_weight")]
    ExpressionSetBlendWeight(ExpressionSetBlendWeightPayload),
    #[serde(rename = "animation.create_clip")]
    AnimationCreateClip(AnimationCreateClipPayload),
    #[serde(rename = "animation.delete_clip")]
    AnimationDeleteClip(AnimationDeleteClipPayload),
    #[serde(rename = "animation.set_active_clip")]
    AnimationSetActiveClip(AnimationSetActiveClipPayload),
    #[serde(rename = "animation.insert_keyframe")]
    AnimationInsertKeyframe(AnimationInsertKeyframePayload),
    #[serde(rename = "animation.delete_keyframe")]
    AnimationDeleteKeyframe(AnimationDeleteKeyframePayload),
    #[serde(rename = "mesh.move_vertex")]
    MeshMoveVertex(MeshMoveVertexPayload),
    #[serde(rename = "mesh.move_vertices")]
    MeshMoveVertices(MeshMoveVerticesPayload),
    #[serde(rename = "mesh.generate")]
    MeshGenerate(MeshGeneratePayload),
    #[serde(rename = "mesh.sculpt_region")]
    MeshSculptRegion(MeshSculptRegionPayload),
    #[serde(rename = "part.place")]
    PartPlace(PartPlacePayload),
    #[serde(rename = "part.reset")]
    PartReset(PartResetPayload),
    #[serde(rename = "part.segment")]
    PartSegment(PartSegmentPayload),
    #[serde(rename = "part.set_pivot")]
    PartSetPivot(PartSetPivotPayload),
    #[serde(rename = "part.merge")]
    PartMerge(PartMergePayload),
    #[serde(rename = "animation.create_part_clip")]
    AnimationCreatePartClip(AnimationCreatePartClipPayload),
    #[serde(rename = "animation.delete_part_clip")]
    AnimationDeletePartClip(AnimationDeletePartClipPayload),
    #[serde(rename = "history.undo")]
    HistoryUndo,
    #[serde(rename = "history.redo")]
    HistoryRedo,
    #[serde(rename = "legacy.undoable")]
    LegacyUndoable { label: String },
    #[serde(rename = "project.new")]
    ProjectNew(ProjectNewPayload),
    #[serde(rename = "project.open")]
    ProjectOpen(ProjectOpenPayload),
    #[serde(rename = "project.save")]
    ProjectSave(ProjectSavePayload),
    #[serde(rename = "project.save_as")]
    ProjectSaveAs(ProjectSaveAsPayload),
    #[serde(rename = "project.close")]
    ProjectClose(ProjectClosePayload),
    #[serde(rename = "project.validate")]
    ProjectValidate(ProjectValidatePayload),
}

impl CommandPayload {
    pub fn name(&self) -> CommandName {
        match self {
            Self::SelectionSet(_) => CommandName::SelectionSet,
            Self::SelectionClear(_) => CommandName::SelectionClear,
            Self::AvatarEquipAsset(_) => CommandName::AvatarEquipAsset,
            Self::MaterialSetColor(_) => CommandName::MaterialSetColor,
            Self::SceneSetVisible(_) => CommandName::SceneSetVisible,
            Self::SceneSetLocked(_) => CommandName::SceneSetLocked,
            Self::TransformSetTranslation(_) => CommandName::TransformSetTranslation,
            Self::TransformSetRotation(_) => CommandName::TransformSetRotation,
            Self::TransformSetScale(_) => CommandName::TransformSetScale,
            Self::TransformApplyDelta(_) => CommandName::TransformApplyDelta,
            Self::TransformReset(_) => CommandName::TransformReset,
            Self::EditorSetMode(_) => CommandName::EditorSetMode,
            Self::SkeletonSetBoneDisplayName(_) => CommandName::SkeletonSetBoneDisplayName,
            Self::SkeletonSetBoneLockFlags(_) => CommandName::SkeletonSetBoneLockFlags,
            Self::SkeletonSetBoneMirror(_) => CommandName::SkeletonSetBoneMirror,
            Self::SkeletonAddAttachmentPoint(_) => CommandName::SkeletonAddAttachmentPoint,
            Self::SkeletonRemoveAttachmentPoint(_) => CommandName::SkeletonRemoveAttachmentPoint,
            Self::SkeletonSetAttachmentPoint(_) => CommandName::SkeletonSetAttachmentPoint,
            Self::PoseApply(_) => CommandName::PoseApply,
            Self::PoseReset(_) => CommandName::PoseReset,
            Self::ExpressionApplyPreset(_) => CommandName::ExpressionApplyPreset,
            Self::ExpressionSetBlendWeight(_) => CommandName::ExpressionSetBlendWeight,
            Self::AnimationCreateClip(_) => CommandName::AnimationCreateClip,
            Self::AnimationDeleteClip(_) => CommandName::AnimationDeleteClip,
            Self::AnimationSetActiveClip(_) => CommandName::AnimationSetActiveClip,
            Self::AnimationInsertKeyframe(_) => CommandName::AnimationInsertKeyframe,
            Self::AnimationDeleteKeyframe(_) => CommandName::AnimationDeleteKeyframe,
            Self::MeshMoveVertex(_) => CommandName::MeshMoveVertex,
            Self::MeshMoveVertices(_) => CommandName::MeshMoveVertices,
            Self::MeshGenerate(_) => CommandName::MeshGenerate,
            Self::MeshSculptRegion(_) => CommandName::MeshSculptRegion,
            Self::PartPlace(_) => CommandName::PartPlace,
            Self::PartReset(_) => CommandName::PartReset,
            Self::PartSegment(_) => CommandName::PartSegment,
            Self::PartSetPivot(_) => CommandName::PartSetPivot,
            Self::PartMerge(_) => CommandName::PartMerge,
            Self::AnimationCreatePartClip(_) => CommandName::AnimationCreatePartClip,
            Self::AnimationDeletePartClip(_) => CommandName::AnimationDeletePartClip,
            Self::HistoryUndo => CommandName::HistoryUndo,
            Self::HistoryRedo => CommandName::HistoryRedo,
            Self::LegacyUndoable { .. } => CommandName::LegacyUndoable,
            Self::ProjectNew(_) => CommandName::ProjectNew,
            Self::ProjectOpen(_) => CommandName::ProjectOpen,
            Self::ProjectSave(_) => CommandName::ProjectSave,
            Self::ProjectSaveAs(_) => CommandName::ProjectSaveAs,
            Self::ProjectClose(_) => CommandName::ProjectClose,
            Self::ProjectValidate(_) => CommandName::ProjectValidate,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionSetPayload {
    pub object_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SelectionClearPayload {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarEquipAssetPayload {
    pub avatar_id: String,
    pub slot: Slot,
    pub asset_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterialSetColorPayload {
    pub target: MaterialTarget,
    pub color_srgb: [f32; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MaterialTarget {
    AvatarSlot { avatar_id: String, slot: Slot },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneSetVisiblePayload {
    pub object_id: String,
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneSetLockedPayload {
    pub object_id: String,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransformSetTranslationPayload {
    pub object_id: String,
    pub translation: [f32; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransformSetRotationPayload {
    pub object_id: String,
    pub rotation: [f32; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransformSetScalePayload {
    pub object_id: String,
    pub scale: [f32; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransformApplyDeltaPayload {
    pub object_id: String,
    pub delta_translation: Option<[f32; 3]>,
    pub delta_rotation_quat: Option<[f32; 4]>,
    pub delta_scale: Option<[f32; 3]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransformResetPayload {
    pub object_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorSetModePayload {
    pub mode: EditorMode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkeletonSetBoneDisplayNamePayload {
    pub bone_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkeletonSetBoneLockFlagsPayload {
    pub bone_id: String,
    pub translation_locked: bool,
    pub rotation_locked: bool,
    pub scale_locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkeletonSetBoneMirrorPayload {
    pub bone_id: String,
    pub mirror_bone_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkeletonAddAttachmentPointPayload {
    pub id: String,
    pub bone_id: String,
    pub name: String,
    pub local_translation: [f32; 3],
    pub local_rotation: [f32; 4],
    pub local_scale: [f32; 3],
    pub compatible_slots: Vec<Slot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkeletonRemoveAttachmentPointPayload {
    pub attachment_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkeletonSetAttachmentPointPayload {
    pub attachment_id: String,
    pub bone_id: String,
    pub name: String,
    pub local_translation: [f32; 3],
    pub local_rotation: [f32; 4],
    pub local_scale: [f32; 3],
    pub compatible_slots: Vec<Slot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionApplyPresetPayload {
    /// Snake-case preset id: "neutral" | "happy" | "sad" | "surprised" | "angry".
    pub preset: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionSetBlendWeightPayload {
    /// Blend weight in 0.0..=1.0. 0 = full Neutral, 1 = full preset.
    pub weight: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationCreateClipPayload {
    pub name: String,
    pub fps: u32,
    pub duration_frames: u32,
    pub looping: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationDeleteClipPayload {
    pub clip_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationSetActiveClipPayload {
    pub clip_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationInsertKeyframePayload {
    pub clip_id: String,
    pub bone_id: String,
    pub frame: u32,
    pub translation: Option<[f32; 3]>,
    pub rotation: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimationDeleteKeyframePayload {
    pub clip_id: String,
    pub bone_id: String,
    pub frame: u32,
}

/// Stage 36 — move a single vertex of the loaded editable mesh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshMoveVertexPayload {
    pub vertex_index: u32,
    pub new_position: [f32; 3],
}

/// Proportional sculpt — move many vertices at once (soft selection). Parallel
/// arrays: `indices[k]` moves to `new_positions[k]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshMoveVerticesPayload {
    pub indices: Vec<u32>,
    pub new_positions: Vec<[f32; 3]>,
}

/// AI mesh generation — replace the editable mesh with freshly generated
/// geometry (positions + triangle indices). Built app-side from AI primitives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshGeneratePayload {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    /// Short label describing what was generated (e.g. "duck (4 primitives)").
    #[serde(default)]
    pub summary: String,
}

/// AI sculpt — apply a tapered translate + per-axis scale to a spherical
/// region of the editable mesh. The region is targeted either by a detected
/// `part` name (resolved by the runtime from mesh-part analysis, e.g. "BEAK")
/// or by an explicit world-space `center`. The effect falls off smoothly
/// toward the region edge, so the change blends into the surrounding mesh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshSculptRegionPayload {
    /// Detected part name (case-insensitive). Takes precedence over `center`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// Explicit world-space region centre. Required when `part` is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center: Option<[f32; 3]>,
    /// Region radius as a fraction (0..=1] of the mesh bbox diagonal.
    /// 0 = let the runtime derive the radius from the part's own bounds.
    #[serde(default)]
    pub radius_frac: f32,
    /// World-space translation applied to the region (tapered by falloff).
    #[serde(default)]
    pub translation: [f32; 3],
    /// Per-axis scale about the region centre. 1.0 = unchanged.
    #[serde(default = "unit_scale")]
    pub scale: [f32; 3],
}

fn unit_scale() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

impl MeshSculptRegionPayload {
    /// Runtime-independent validation: target present, finite numbers,
    /// positive scale, radius fraction in range. Runtimes layer mesh-aware
    /// checks (e.g. "part not found") on top of this.
    pub fn basic_validation(&self) -> crate::ValidationResult {
        let part_given = self
            .part
            .as_deref()
            .map(|p| !p.trim().is_empty())
            .unwrap_or(false);
        if !part_given && self.center.is_none() {
            return crate::ValidationResult::error(
                "NO_TARGET",
                "either `part` or `center` must be provided",
            );
        }
        let mut nums = self
            .center
            .iter()
            .flatten()
            .chain(self.translation.iter())
            .chain(self.scale.iter())
            .chain(std::iter::once(&self.radius_frac));
        if !nums.all(|v| v.is_finite()) {
            return crate::ValidationResult::error("NON_FINITE", "all values must be finite");
        }
        if self.scale.iter().any(|&s| s <= 0.0) {
            return crate::ValidationResult::error(
                "BAD_SCALE",
                "scale components must be > 0 (1.0 = unchanged)",
            );
        }
        if !(0.0..=1.0).contains(&self.radius_frac) {
            return crate::ValidationResult::error(
                "BAD_RADIUS",
                "radiusFrac must be within 0.0..=1.0 (fraction of mesh size)",
            );
        }
        crate::ValidationResult::valid()
    }

    /// True when the payload would not move any vertex (identity edit).
    pub fn is_identity(&self) -> bool {
        self.translation == [0.0, 0.0, 0.0] && self.scale == [1.0, 1.0, 1.0]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoseApplyPayload {
    pub pose_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PoseResetPayload {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectNewPayload {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOpenPayload {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSavePayload {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSaveAsPayload {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectClosePayload {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectValidatePayload {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandResult {
    pub command_id: String,
    pub command_name: CommandName,
    pub executed: bool,
    pub dry_run: bool,
    pub message: String,
}

impl CommandResult {
    pub fn new(command: &CommandEnvelope, executed: bool, dry_run: bool, message: String) -> Self {
        Self {
            command_id: command.id.clone(),
            command_name: command.name,
            executed,
            dry_run,
            message,
        }
    }
}
