//! UI crate. Pure egui — no rendering backend assumptions; the desktop app
//! wires this into `egui-wgpu`.
//!
//! The app calls [`draw_editor`] once per frame and draws the 3D scene in
//! the viewport rect it returns.

mod assistant;
pub mod clip_gallery;
pub mod components;
pub mod editor;
pub mod export;
pub mod expression_gallery;
pub mod fonts;
pub mod gallery;
pub mod icons;
pub mod inspector;
pub mod layout;
pub mod left_panel;
pub mod modes;
pub mod pose_gallery;
pub mod shell;
pub mod skeleton_tree;
pub mod theme;
pub mod timeline_widget;
pub mod tools;
pub mod widgets;

pub use avatar::{Expression, Slot};
pub use clip_gallery::{build_clip_gallery, ClipGalleryRow};
pub use expression_gallery::{build_expression_gallery, ExpressionPresetRow};
pub use inspector::{
    build_inspector_status, kind_label, InspectorAvatar, InspectorBasic, InspectorBlendshapeSet,
    InspectorBone, InspectorClip, InspectorDetail, InspectorMaterial, InspectorMesh,
    InspectorObjectRow, InspectorSkeleton, InspectorStatus,
};
pub use layout::{
    asset_categories_for, AiProposalCommandRow, AssetSearchDisplayRow, EditorCategory,
    EquippedSlotRow, PartClipRow, PartRow, SavedCharacterRow, ScriptRunStepRow, SidePanelAction,
    SidePanelStatus, INSPECTOR_PANEL_WIDTH, MODE_BAR_HEIGHT, RESERVED_PANEL_WIDTH,
    SIDE_PANEL_WIDTH,
};
pub use left_panel::draw_side_panel;
pub use modes::{mode_layout, EditorMode, LeftSection, ModeLayout};
pub use pose_gallery::{build_pose_gallery, PoseGalleryRow};
pub use shell::{draw_editor, EditorFrame};
pub use skeleton_tree::{build_skeleton_tree, SkeletonTreeNode};
pub use timeline_widget::{build_timeline, TimelineInput, TimelineTrack};
pub use tools::{AxisConstraint, EditorTool, ToolState};
