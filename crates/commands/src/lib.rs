//! Serializable command layer for human UI, scripts, and future agent/MCP use.

mod command;
mod context;
pub mod dry_run;
mod error;
mod history;
pub mod parts;
mod router;
pub mod script;
mod validation;

pub use command::{
    AnimationCreateClipPayload, AnimationDeleteClipPayload, AnimationDeleteKeyframePayload,
    AnimationInsertKeyframePayload, AnimationSetActiveClipPayload, AvatarEquipAssetPayload,
    CommandEnvelope, CommandName, CommandPayload, CommandResult, CommandSource,
    EditorSetModePayload, ExpressionApplyPresetPayload, ExpressionSetBlendWeightPayload,
    MaterialSetColorPayload, MaterialTarget, MeshGeneratePayload, MeshMoveVertexPayload,
    MeshMoveVerticesPayload, MeshSculptRegionPayload, PoseApplyPayload, PoseResetPayload,
    ProjectClosePayload, ProjectNewPayload, ProjectOpenPayload, ProjectSaveAsPayload,
    ProjectSavePayload, ProjectValidatePayload, SceneSetLockedPayload, SceneSetVisiblePayload,
    SelectionClearPayload, SelectionSetPayload, SkeletonAddAttachmentPointPayload,
    SkeletonRemoveAttachmentPointPayload, SkeletonSetAttachmentPointPayload,
    SkeletonSetBoneDisplayNamePayload, SkeletonSetBoneLockFlagsPayload,
    SkeletonSetBoneMirrorPayload, TransformApplyDeltaPayload, TransformResetPayload,
    TransformSetRotationPayload, TransformSetScalePayload, TransformSetTranslationPayload,
};
pub use context::CommandRuntime;
pub use dry_run::{BatchContext, DryRunBatchReport, DryRunReport, PredictedChange};
pub use error::CommandError;
pub use history::{CommandHistory, UndoRecord};
pub use parts::{
    part_clip_id, segment_basic_validation, AnimationCreatePartClipPayload,
    AnimationDeletePartClipPayload, PartMergePayload, PartPlacePayload, PartResetPayload,
    PartSegmentPayload, PartSetPivotPayload,
};
pub use router::CommandRouter;
pub use script::{
    CommandScript, HistoryExportOptions, ScriptRunReport, ScriptStep, ScriptStepResult,
};
pub use validation::{ValidationResult, ValidationSeverity, ValidationWarning};
