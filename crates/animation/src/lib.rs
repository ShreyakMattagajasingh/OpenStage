//! Skeleton, clips, GPU skinning.
//!
//! TODO(phase-4): `Skeleton` (avatar_skeleton_v1 — see docs/skeleton_standard.md).
//! TODO(phase-5): `SkinnedMesh`, inverse bind matrices, GPU skinning.
//! TODO(phase-6): `Clip`, T/R/S tracks, slerp, `Player` with play/pause/loop.

pub mod clip;
pub mod debug;
pub mod model_part;
pub mod part_clip;
pub mod player;
pub mod segment;
pub mod skeleton;
pub mod skinning;

pub use clip::{AnimationChannel, AnimationClip, Interpolation, Keyframe, Pose, TransformTrack};
pub use model_part::{ModelPart, PrimitiveSpan};
pub use part_clip::{
    part_palette_slot, part_skinning_palette, sample_part_clip, EulerKey, OffsetKey, PartClip,
    PartClipError, PartPivot, PartTrack,
};
pub use player::AnimationPlayer;
pub use segment::{
    compute_skin, merge_segment, segment_part, ComponentRef, NewPartSpec, PartRig, RegionMap,
    RigPart, SegmentError, SegmentOutcome, SegmentPart, SegmentRequest, Selection, Shape,
    VertexSkin,
};
pub use skeleton::{Bone, BoneIndex, Skeleton, SkeletonParseError};
pub use skinning::{SkinningError, SkinningPalette, MAX_BONES};
