//! Editor screen data types (actions, status) and the Inspector.
//!
//! The screen itself is assembled in [`crate::shell::draw_editor`]: top bar,
//! left panel ([`crate::left_panel`]), right panel (assistant + inspector)
//! and status bar around the 3D viewport.

use assets::AssetCategory;
use avatar::{Expression, Slot};
use egui::{Color32, RichText};
use glam::{EulerRot, Quat};

use crate::{
    components, icons, theme, AxisConstraint, ClipGalleryRow, EditorMode, EditorTool,
    ExpressionPresetRow, PoseGalleryRow, SkeletonTreeNode, TimelineTrack,
};

/// Default logical width of the left panel (it is resizable; the app reads
/// the real viewport rect from [`crate::shell::EditorFrame`]).
pub const SIDE_PANEL_WIDTH: f32 = theme::size::LEFT_PANEL_DEFAULT;

/// Default logical width of the right panel (assistant + inspector).
pub const INSPECTOR_PANEL_WIDTH: f32 = theme::size::RIGHT_PANEL_DEFAULT;
pub const MODE_BAR_HEIGHT: f32 = theme::size::TOP_BAR;

/// Default horizontal space taken by both side panels.
pub const RESERVED_PANEL_WIDTH: f32 = SIDE_PANEL_WIDTH + INSPECTOR_PANEL_WIDTH;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditorCategory {
    Character,
    Hair,
    Outfit,
    Accessories,
    Animations,
    Export,
}

impl EditorCategory {
    pub const ALL: [Self; 6] = [
        Self::Character,
        Self::Hair,
        Self::Outfit,
        Self::Accessories,
        Self::Animations,
        Self::Export,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Character => "Character",
            Self::Hair => "Hair",
            Self::Outfit => "Outfit",
            Self::Accessories => "Accessories",
            Self::Animations => "Animations",
            Self::Export => "Export",
        }
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Character => icons::USER_CIRCLE,
            Self::Hair => icons::PALETTE,
            Self::Outfit => icons::SHIRT,
            Self::Accessories => icons::SNEAKER,
            Self::Animations => icons::FILM,
            Self::Export => icons::FILE_ARROW_DOWN,
        }
    }
}

pub fn asset_categories_for(ec: EditorCategory) -> &'static [AssetCategory] {
    match ec {
        EditorCategory::Character => &[AssetCategory::Body, AssetCategory::Head],
        EditorCategory::Hair => &[AssetCategory::Hair],
        EditorCategory::Outfit => &[
            AssetCategory::Top,
            AssetCategory::Bottom,
            AssetCategory::Shoes,
        ],
        EditorCategory::Accessories => &[
            AssetCategory::Hat,
            AssetCategory::Glasses,
            AssetCategory::Accessory,
        ],
        EditorCategory::Animations => &[AssetCategory::Animation, AssetCategory::Pose],
        EditorCategory::Export => &[],
    }
}

/// One row in the script run results table.
#[derive(Debug, Clone)]
pub struct ScriptRunStepRow {
    pub step_index: usize,
    pub command_name: String,
    pub success: bool,
    pub note: String,
}

/// One row in the asset search results list.
#[derive(Debug, Clone)]
pub struct AssetSearchDisplayRow {
    pub id: String,
    pub display_name: String,
    pub score: i32,
    pub top_reason: String,
}

/// One command row inside an AI proposal preview.
#[derive(Debug, Clone)]
pub struct AiProposalCommandRow {
    pub command_name: String,
    pub comment: String,
}

/// One rigid part of the loaded model, for the Parts panel (model space).
#[derive(Debug, Clone, PartialEq)]
pub struct PartRow {
    pub name: String,
    pub center: [f32; 3],
    pub size: [f32; 3],
    /// Rotation relative to the file, `[x, y, z]` degrees (`Ry * Rx * Rz`).
    pub rotation_degrees: [f32; 3],
    /// Uniform scale relative to the file.
    pub scale: f32,
    /// Moved away from where the file has it.
    pub moved: bool,
    /// False for skinned parts.
    pub movable: bool,
}

/// One part animation clip.
#[derive(Debug, Clone, PartialEq)]
pub struct PartClipRow {
    pub id: String,
    pub name: String,
    pub duration_seconds: f32,
    pub looping: bool,
    pub track_count: usize,
    pub playing: bool,
}

/// One row in the "Equipped" panel.
#[derive(Debug, Clone)]
pub struct EquippedSlotRow {
    pub slot: Slot,
    pub display_name: String,
    /// User-facing sRGB tint applied to this slot's material. Drives the
    /// color swatch + picker.
    pub color_srgb: [f32; 3],
    /// If false, the swatch renders as a static read-only preview.
    pub supports_color: bool,
}

#[derive(Debug, Clone)]
pub struct SavedCharacterRow {
    pub id: String,
    pub name: String,
    pub updated_at: String,
    /// `file://` URI of the per-character thumbnail PNG, if one exists.
    pub thumb_uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SidePanelAction {
    LoadAsset(String),
    LoadCustomGlb,
    ResetToCube,
    Undo,
    Redo,
    SaveCharacter,
    LoadCharacter(String),
    RefreshGallery,
    SetExportSize(u32),
    SetExportPortrait(bool),
    SetExportTransparent(bool),
    ExportPng,
    ExportGif,
    /// Write the loaded model, with any sculpting, to a .glb file.
    ExportGlb,
    UnequipSlot(Slot),
    /// User dragged the color picker for `slot`. Value is sRGB.
    SetSlotColor(Slot, [f32; 3]),
    /// User picked an expression preset for the face.
    SetExpression(Expression),
    SetShowSkeleton(bool),
    SetDebugPose(bool),
    SetAnimationPlaying(bool),
    SetAnimationLooping(bool),
    SeekAnimation(f32),
    /// Stage 20: outliner row clicked. Dispatches `selection.set`.
    SelectObject(String),
    /// Stage 20: outliner "Clear" button. Dispatches `selection.clear`.
    DeselectAll,
    /// Stage 20: inspector filter text changed.
    SetInspectorFilter(String),
    /// Stage 20: inspector toggled the Visible flag on a mesh.
    SetSceneObjectVisible {
        id: String,
        visible: bool,
    },
    /// Stage 20: inspector toggled the Locked flag.
    SetSceneObjectLocked {
        id: String,
        locked: bool,
    },
    SetActiveTool(EditorTool),
    SetAxisConstraint(AxisConstraint),
    SetObjectTranslation {
        id: String,
        translation: [f32; 3],
    },
    SetObjectRotation {
        id: String,
        rotation_quat: [f32; 4],
    },
    SetObjectScale {
        id: String,
        scale: [f32; 3],
    },
    ResetObjectTransform(String),
    SetEditorMode(EditorMode),
    ToggleBoneCollapsed(String),
    SetBoneDisplayName {
        bone_id: String,
        display_name: String,
    },
    SetBoneLockFlags {
        bone_id: String,
        translation_locked: bool,
        rotation_locked: bool,
        scale_locked: bool,
    },
    SetBoneMirror {
        bone_id: String,
        mirror_bone_id: Option<String>,
    },
    AddAttachmentPoint {
        bone_id: String,
    },
    RemoveAttachmentPoint {
        attachment_id: String,
    },
    SetAttachmentPoint {
        attachment_id: String,
        bone_id: String,
        name: String,
        translation: [f32; 3],
        rotation: [f32; 4],
        scale: [f32; 3],
        compatible_slots: Vec<Slot>,
    },
    /// Stage 24: apply a saved pose (dispatches `pose.apply`).
    ApplyPose(String),
    /// Stage 24: save current bone overrides as a new named pose.
    SavePose {
        name: String,
    },
    /// Stage 24: delete a saved pose by id.
    DeletePose(String),
    /// Stage 24: clear all bone overrides (dispatches `pose.reset`).
    ResetPose,
    /// Stage 25: create a new authored animation clip.
    CreateClip {
        name: String,
        fps: u32,
        duration_frames: u32,
        looping: bool,
    },
    /// Stage 25: delete an authored clip by id.
    DeleteClip(String),
    /// Stage 25: set the active clip for editing/playback.
    ApplyClip(String),
    /// Stage 25: insert a keyframe at the current frame for the given bone.
    InsertKeyframe {
        bone_id: String,
    },
    /// Stage 25: delete a specific keyframe.
    DeleteKeyframe {
        clip_id: String,
        bone_id: String,
        frame: u32,
    },
    /// Stage 25: seek the player to a specific frame.
    SeekToFrame(u32),
    /// Stage 26: apply an expression preset (dispatches `expression.apply_preset`).
    ApplyExpressionPreset(String),
    /// Stage 26: set the expression blend weight (dispatches `expression.set_blend_weight`).
    SetBlendWeight(f32),
    /// Generate a mesh from the loaded model via AI. `Some(text)` is a
    /// refinement instruction; `None` is a fresh generation.
    GenerateMeshFromModel(Option<String>),
    /// The mesh-gen refine text field changed.
    SetMeshGenRefineText(String),
    /// Proportional sculpt brush radius changed (0..1 fraction of model size).
    SetMeshBrushRadius(f32),
    /// Stage 27: asset search query text changed.
    SetAssetSearchQuery(String),
    /// Stage 27: compatible-only filter toggled.
    SetAssetSearchCompatibleOnly(bool),
    /// Stage 28: user pressed "Load Script" — file path to load.
    LoadScript(String),
    /// Stage 28: user pressed "Dry-Run" on the loaded script.
    DryRunScript,
    /// Stage 28: user pressed "Execute" on the loaded script.
    ExecuteScript,
    /// Stage 28: user pressed "Export History as Script".
    ExportHistoryAsScript,
    /// Stage 30: user pressed "New Project".
    NewProject,
    /// Stage 30: user pressed "Open Project" and chose a path.
    OpenProject(String),
    /// Stage 30: user pressed "Save Project".
    SaveProject,
    /// Stage 30: user pressed "Save Project As" and chose a path.
    SaveProjectAs(String),
    /// Stage 31: user submitted a chat message to the AI.
    AiSendMessage(String),
    /// Stage 31: user cleared the chat history.
    AiClearChat,
    /// Stage 31: user changed the model override string.
    AiSetModel(String),
    /// "Continue with ChatGPT": start the browser sign-in.
    AiSignIn,
    /// Cancel a sign-in that is waiting for the browser.
    AiCancelSignIn,
    AiSignOut,
    /// Open ChatGPT's usage settings in the browser.
    AiOpenManageUsage,
    /// Dismiss the one-time "You're using your ChatGPT plan" notice.
    AiDismissPlanNotice,
    /// Parts panel: select a part (None = clear).
    SelectPart(Option<String>),
    /// Parts panel: place a part. `rotation_degrees` and `scale` are the
    /// wanted values relative to the file (the app turns them into a
    /// `part.place` delta); `center` is the wanted model-space centre.
    PlacePart {
        part: String,
        center: Option<[f32; 3]>,
        rotation_degrees: Option<[f32; 3]>,
        scale: Option<f32>,
    },
    /// Put a part (None = every part) back where the file has it.
    ResetPart(Option<String>),
    PlayPartClip(String),
    StopPartClip,
    DeletePartClip(String),
    /// Stage 32: rerun dry-run for the current AI proposal.
    AiDryRunProposal,
    /// Stage 32: apply the current AI proposal through the command stack.
    AiApplyProposal,
    /// Stage 32: save the current AI proposal as a script file.
    AiSaveProposalAsScript,
    /// Stage 32: discard the current AI proposal.
    AiRejectProposal,
}

#[derive(Debug, Default, Clone)]
pub struct SidePanelStatus {
    pub current_mesh_label: String,
    pub skeleton_label: String,
    pub has_skeleton: bool,
    pub show_skeleton: bool,
    pub is_skinned: bool,
    pub debug_pose: bool,
    pub animation_label: String,
    pub has_animation: bool,
    pub animation_playing: bool,
    pub animation_looping: bool,
    pub animation_time: f32,
    pub animation_duration: f32,
    pub skeleton_warnings: Vec<String>,
    pub last_error: Option<String>,
    pub gallery_rows: Vec<SavedCharacterRow>,
    pub can_save_character: bool,
    pub last_save_label: Option<String>,
    pub export_size: u32,
    pub export_portrait: bool,
    pub export_transparent: bool,
    pub last_export_label: Option<String>,
    pub can_undo: bool,
    pub can_redo: bool,
    /// True when a body asset is equipped; false when static fallback is active.
    pub avatar_mode: bool,
    /// Sorted in [`Slot::ALL`] order; the app fills this before each frame.
    pub equipped_rows: Vec<EquippedSlotRow>,
    /// True when an avatar with a face quad is in scene.
    pub has_face: bool,
    pub current_expression: Expression,
    pub show_diagnostics: bool,
    pub diagnostics: DiagnosticsStatus,
    /// Stage 20 inspector data; populated each frame from the SceneGraph.
    pub inspector: crate::inspector::InspectorStatus,
    /// Reserved for a future collapse toggle; today the panel is always shown.
    pub inspector_visible: bool,
    pub active_tool: EditorTool,
    pub axis_constraint: AxisConstraint,
    pub show_gizmo: bool,
    pub skeleton_tree: Vec<SkeletonTreeNode>,
    pub skeleton_validation: Option<scene::SkeletonValidationReport>,
    /// Stage 24: pose gallery rows for Pose mode left panel.
    pub pose_gallery: Vec<PoseGalleryRow>,
    /// Stage 24: id of the currently applied pose, if any.
    pub active_pose_id: Option<String>,
    /// Stage 25: clip gallery rows for Animation mode left panel.
    pub clip_gallery: Vec<ClipGalleryRow>,
    /// Stage 25: id of the currently active authored clip, if any.
    pub active_clip_id: Option<String>,
    /// Stage 25: timeline tracks for the active clip.
    pub timeline_tracks: Vec<TimelineTrack>,
    /// Stage 25: current frame in the active clip.
    pub current_frame: u32,
    /// Stage 25: FPS of the active clip (or player default).
    pub animation_fps: u32,
    /// Stage 26: expression preset gallery rows for Expression mode left panel.
    pub expression_gallery: Vec<ExpressionPresetRow>,
    /// Stage 26: blend weight for the active expression (0.0–1.0).
    pub expression_blend_weight: f32,
    /// Stage 27: current text in the asset search box.
    pub asset_search_query: String,
    /// Stage 27: whether "compatible with current avatar" filter is active.
    pub asset_search_compatible_only: bool,
    /// Stage 27: ranked search results to display (populated by the app).
    pub asset_search_results: Vec<AssetSearchDisplayRow>,
    /// Stage 28: name of the currently loaded script (empty = none loaded).
    pub script_name: String,
    /// Stage 28: number of steps in the loaded script.
    pub script_step_count: usize,
    /// Stage 28: results from the last script run or dry-run (empty = not run yet).
    pub script_run_results: Vec<ScriptRunStepRow>,
    /// Stage 28: whether the last script run was a dry-run.
    pub script_last_dry_run: bool,
    /// Stage 28: summary line from last run ("3/3 OK", "1/3 FAILED", …).
    pub script_run_summary: String,
    /// Stage 30: path of the currently open project file (empty = no file).
    pub current_project_path: String,
    /// Stage 30: display names of recently opened projects.
    pub recent_projects: Vec<String>,
    /// Stage 31: chat messages as (role, content) pairs — "user" or "assistant".
    pub ai_messages: Vec<(String, String)>,
    /// Stage 31: true while waiting for an AI response.
    pub ai_loading: bool,
    /// Stage 31: last API error, if any.
    pub ai_last_error: Option<String>,
    /// Stage 31: current model override (empty = provider default).
    pub ai_model: String,
    /// Stage 32: current parsed response kind ("chat" / "command_proposal" / "parse_error").
    pub ai_response_kind: String,
    /// Stage 32: short proposal summary.
    pub ai_proposal_summary: String,
    /// Stage 32: true when a parsed command proposal is ready.
    pub ai_has_proposal: bool,
    /// Stage 32: dry-run validity of the current proposal.
    pub ai_proposal_valid: bool,
    /// Stage 32: whether the proposal still expects an explicit approval click.
    pub ai_proposal_requires_approval: bool,
    /// Stage 32: optional confidence score from the model.
    pub ai_proposal_confidence: Option<f32>,
    /// Stage 32: commands in the current proposal.
    pub ai_proposal_commands: Vec<AiProposalCommandRow>,
    /// Stage 32: flattened predicted changes from the proposal dry-run.
    pub ai_proposal_changes: Vec<String>,
    /// Stage 32: warnings from parsing or dry-run validation.
    pub ai_proposal_warnings: Vec<String>,
    /// Stage 32: errors from parsing or dry-run validation.
    pub ai_proposal_errors: Vec<String>,
    /// Stage 32: parse failure details for malformed proposal JSON.
    pub ai_proposal_parse_error: Option<String>,
    /// Stage 36: number of editable vertices in the loaded mesh (0 = not editable).
    pub mesh_edit_vertex_count: usize,
    /// Stage 36: currently selected vertex index, if any.
    pub mesh_edit_selected: Option<u32>,
    /// AI mesh gen: detected character label (e.g. "bird / duck") or empty.
    pub mesh_gen_character: String,
    /// AI mesh gen: number of detected visual parts on the loaded model.
    pub mesh_gen_part_count: usize,
    /// AI mesh gen: true while a generation request is in flight.
    pub mesh_gen_loading: bool,
    /// AI mesh gen: current text in the refine box.
    pub mesh_gen_refine_text: String,
    /// Proportional sculpt brush radius (0..1 fraction of model size).
    pub mesh_edit_brush_frac: f32,
    /// ChatGPT sign-in is usable (the credential store opened).
    pub chatgpt_available: bool,
    pub chatgpt_signed_in: bool,
    /// Signed in with plan usage granted (inference allowed).
    pub chatgpt_plan_usage: bool,
    pub chatgpt_account_label: String,
    /// A browser sign-in is in progress.
    pub chatgpt_signing_in: bool,
    /// Last sign-in / account message to show.
    pub chatgpt_status: Option<String>,
    /// Models the account may use: `(slug, display name)`.
    pub ai_models: Vec<(String, String)>,
    pub ai_models_loading: bool,
    /// Show the one-time "You're using your ChatGPT plan" notice.
    pub ai_plan_notice: bool,
    /// What the assistant just applied (auto fix), shown under the chat.
    pub ai_notice: Option<String>,
    /// The applied edit is the newest undo step.
    pub ai_notice_can_undo: bool,
    /// The current proposal has been applied already.
    pub ai_proposal_applied: bool,
    /// Rigid parts of the loaded model.
    pub parts: Vec<PartRow>,
    pub selected_part: Option<String>,
    /// Part animation clips.
    pub part_clips: Vec<PartClipRow>,
    /// A part clip is playing (vertex editing is paused).
    pub part_clip_playing: bool,
}

#[derive(Debug, Default, Clone)]
pub struct DiagnosticsStatus {
    pub current_fps: f32,
    pub average_fps: f32,
    pub last_frame_ms: f32,
    pub p95_frame_ms: f32,
    pub total_frame_ms: f32,
    pub egui_ms: f32,
    pub tessellate_ms: f32,
    pub pose_ms: f32,
    pub scene_build_ms: f32,
    pub render_submit_ms: f32,
    /// Average GPU frame time over the rolling window (when supported).
    pub gpu_ms: Option<f32>,
    pub instance_count: u32,
    pub sample_count: u32,
}

/// The Inspector: transform tool + axis, outliner and the selected
/// object's details. Drawn inside the right panel's Inspector tab.
pub(crate) fn draw_inspector_contents(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    use theme::{size, space, TOKENS};
    components::section(ui, "Transform tool", icons::CURSOR, |ui| {
        let width = ui.available_width();
        components::tab_strip(ui, |ui| {
            let w = ((width - 4.0 - 3.0 * 2.0) / 4.0).floor().max(40.0);
            for tool in EditorTool::ALL {
                let tip = match tool {
                    EditorTool::Select => "Select (Q)",
                    EditorTool::Move => "Move (W)",
                    EditorTool::Rotate => "Rotate (E)",
                    EditorTool::Scale => "Scale (R)",
                };
                if components::tab_sized(ui, "", tool.label(), status.active_tool == tool, w)
                    .on_hover_text(tip)
                    .clicked()
                {
                    *action = Some(SidePanelAction::SetActiveTool(tool));
                }
            }
        });
        ui.add_space(space::S1);
        components::labeled_row_with_height(ui, "Axis", size::CONTROL + 6.0, |ui| {
            let width = ui.available_width();
            components::tab_strip(ui, |ui| {
                let w = ((width - 4.0 - 3.0 * 2.0) / 4.0).floor().max(30.0);
                for axis in [
                    AxisConstraint::None,
                    AxisConstraint::X,
                    AxisConstraint::Y,
                    AxisConstraint::Z,
                ] {
                    if components::tab_sized(
                        ui,
                        "",
                        axis.label(),
                        status.axis_constraint == axis,
                        w,
                    )
                    .clicked()
                    {
                        *action = Some(SidePanelAction::SetAxisConstraint(axis));
                    }
                }
            });
        });
    });
    ui.add_space(space::S2);

    let count = status.inspector.objects.len().to_string();
    components::collapsible_section(
        ui,
        "inspector-outliner",
        "Outliner",
        icons::LIST,
        Some(count.as_str()),
        true,
        |ui| {
            let mut filter = status.inspector.filter.clone();
            let response = ui.add(
                egui::TextEdit::singleline(&mut filter)
                    .hint_text(components::placeholder(format!(
                        "{}  Filter by name or id",
                        icons::MAGNIFYING_GLASS
                    )))
                    .desired_width(f32::INFINITY)
                    .min_size(egui::vec2(0.0, size::CONTROL))
                    .margin(egui::vec2(8.0, 5.0)),
            );
            if response.changed() && filter != status.inspector.filter {
                *action = Some(SidePanelAction::SetInspectorFilter(filter.clone()));
            }
            ui.add_space(space::S1);

            if status.inspector.objects.is_empty() {
                components::empty_state(ui, icons::IMAGE, "No objects match this filter.");
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("inspector-outliner")
                    .max_height(200.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for row in &status.inspector.objects {
                            let active =
                                status.inspector.active.as_deref() == Some(row.id.as_str());
                            ui.horizontal(|ui| {
                                ui.add_space(row.depth as f32 * 12.0);
                                let kind = crate::inspector::kind_label(row.kind);
                                if components::item_row(
                                    ui,
                                    icon_for(row.kind),
                                    &row.name,
                                    Some((kind, TOKENS.text_subtle)),
                                    active,
                                )
                                .clicked()
                                {
                                    *action = Some(SidePanelAction::SelectObject(row.id.clone()));
                                }
                            });
                        }
                    });
                if status.inspector.active.is_some() {
                    ui.add_space(space::S1);
                    if components::secondary_button(ui, icons::X, "Clear selection").clicked() {
                        *action = Some(SidePanelAction::DeselectAll);
                    }
                }
            }
        },
    );
    ui.add_space(space::S2);

    components::section(ui, "Details", icons::INFO, |ui| {
        match status.inspector.detail.as_ref() {
            None => {
                components::empty_state(ui, icons::CURSOR, "Select an object in the outliner.");
            }
            Some(detail) => {
                if let Some(a) =
                    draw_inspector_detail(ui, detail, status.active_tool, status.axis_constraint)
                {
                    *action = Some(a);
                }
            }
        }
    });
}

fn icon_for(kind: scene::SceneObjectKind) -> &'static str {
    use scene::SceneObjectKind as K;
    match kind {
        K::Avatar => icons::USER_CIRCLE,
        K::MeshInstance | K::SkinnedMeshInstance => icons::CUBE,
        K::Skeleton => icons::SLIDERS,
        K::Bone => icons::SPARKLE,
        K::Material => icons::PALETTE,
        K::AnimationClip => icons::PLAY,
        K::Camera => icons::EYE,
        K::Light => icons::SPARKLE,
        K::Accessory => icons::SNEAKER,
        K::AttachmentPoint => icons::SPARKLE,
        K::Empty => icons::CUBE,
        K::Constraint => icons::SPARKLE,
        K::Pose => icons::SMILEY,
        K::BlendshapeSet => icons::SMILEY,
    }
}

fn draw_inspector_detail(
    ui: &mut egui::Ui,
    detail: &crate::inspector::InspectorDetail,
    active_tool: EditorTool,
    axis_constraint: AxisConstraint,
) -> Option<SidePanelAction> {
    use crate::inspector::InspectorDetail;
    let mut action: Option<SidePanelAction> = None;
    match detail {
        InspectorDetail::Avatar(a) => {
            field_row(ui, "ID", &a.id);
            field_row(ui, "Name", &a.name);
            if let Some(body) = &a.body {
                field_row(ui, "Body", body);
            }
            field_row(ui, "Slots", &a.slot_count.to_string());
            if let Some(s) = &a.skeleton {
                field_row(ui, "Skeleton", s);
            }
            if let Some(clip) = &a.current_clip {
                field_row(ui, "Animation", clip);
            }
            if let Some(expr) = &a.expression {
                field_row(ui, "Expression", expr);
            }
            action = transform_section(
                ui,
                &a.id,
                a.translation,
                a.rotation,
                a.scale,
                a.locked,
                active_tool,
                axis_constraint,
            );
        }
        InspectorDetail::MeshInstance(m) => {
            field_row(ui, "ID", &m.id);
            field_row(ui, "Name", &m.name);
            if let Some(asset) = &m.asset_id {
                field_row(ui, "Asset", asset);
            }
            if let Some(parent) = &m.parent {
                field_row(ui, "Parent", parent);
            }
            field_row(ui, "Skinned", if m.skinned { "yes" } else { "no" });
            action = transform_section(
                ui,
                &m.id,
                m.translation,
                m.rotation,
                m.scale,
                m.locked,
                active_tool,
                axis_constraint,
            );
            let mut visible = m.visible;
            if ui.checkbox(&mut visible, "Visible").changed() {
                action = Some(SidePanelAction::SetSceneObjectVisible {
                    id: m.id.clone(),
                    visible,
                });
            }
            let mut locked = m.locked;
            if ui.checkbox(&mut locked, "Locked").changed() {
                action = Some(SidePanelAction::SetSceneObjectLocked {
                    id: m.id.clone(),
                    locked,
                });
            }
        }
        InspectorDetail::Skeleton(s) => {
            field_row(ui, "ID", &s.id);
            field_row(ui, "Name", &s.name);
            field_row(ui, "Bones", &s.bone_count.to_string());
            if let Some(root) = &s.root_bone {
                field_row(ui, "Root", root);
            }
            ui.add_space(theme::space::S1);
            draw_validation_summary(ui, s.validation.as_ref());
            ui.add_space(theme::space::S1);
            action = transform_section(
                ui,
                &s.id,
                s.translation,
                s.rotation,
                s.scale,
                s.locked,
                active_tool,
                axis_constraint,
            );
            ui.separator();
            ui.label(
                RichText::new("Attachment Points")
                    .small()
                    .strong()
                    .color(theme::TOKENS.text_muted),
            );
            if s.attachment_points.is_empty() {
                ui.label(
                    RichText::new("No attachment points yet.")
                        .small()
                        .color(theme::TOKENS.text_subtle),
                );
            }
            for attachment in &s.attachment_points {
                if let Some(next) = draw_attachment_editor(
                    ui,
                    attachment,
                    &s.available_bones,
                    active_tool,
                    axis_constraint,
                ) {
                    action = Some(next);
                }
            }
            if let Some(default_bone) = s.available_bones.first().map(|bone| bone.id.clone()) {
                if components::secondary_button(ui, icons::SPARKLE, "Add attachment point")
                    .clicked()
                {
                    action = Some(SidePanelAction::AddAttachmentPoint {
                        bone_id: default_bone,
                    });
                }
            }
        }
        InspectorDetail::Bone(b) => {
            field_row(ui, "ID", &b.id);
            field_row(ui, "Name", &b.name);
            if let Some(parent) = &b.parent {
                field_row(ui, "Parent", parent);
            }
            ui.add_space(theme::space::S1);
            let mut display_name = b.display_name.clone().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Display")
                        .small()
                        .color(theme::TOKENS.text_subtle),
                );
                if ui.text_edit_singleline(&mut display_name).changed() {
                    action = Some(SidePanelAction::SetBoneDisplayName {
                        bone_id: b.id.clone(),
                        display_name: display_name.clone(),
                    });
                }
            });
            let mut translation_locked = b.translation_locked;
            let mut rotation_locked = b.rotation_locked;
            let mut scale_locked = b.scale_locked;
            ui.horizontal(|ui| {
                let changed = ui.checkbox(&mut translation_locked, "Lock T").changed()
                    || ui.checkbox(&mut rotation_locked, "Lock R").changed()
                    || ui.checkbox(&mut scale_locked, "Lock S").changed();
                if changed {
                    action = Some(SidePanelAction::SetBoneLockFlags {
                        bone_id: b.id.clone(),
                        translation_locked,
                        rotation_locked,
                        scale_locked,
                    });
                }
            });
            let mut mirror = b.mirror_bone.clone();
            egui::ComboBox::from_label("Mirror bone")
                .selected_text(
                    mirror
                        .as_ref()
                        .and_then(|id| {
                            b.available_mirror_bones
                                .iter()
                                .find(|choice| &choice.id == id)
                                .map(|choice| choice.label.clone())
                        })
                        .unwrap_or_else(|| "None".to_string()),
                )
                .show_ui(ui, |ui| {
                    if ui.selectable_value(&mut mirror, None, "None").changed() {
                        action = Some(SidePanelAction::SetBoneMirror {
                            bone_id: b.id.clone(),
                            mirror_bone_id: None,
                        });
                    }
                    for choice in &b.available_mirror_bones {
                        if ui
                            .selectable_value(
                                &mut mirror,
                                Some(choice.id.clone()),
                                choice.label.as_str(),
                            )
                            .changed()
                        {
                            action = Some(SidePanelAction::SetBoneMirror {
                                bone_id: b.id.clone(),
                                mirror_bone_id: Some(choice.id.clone()),
                            });
                        }
                    }
                });
            action = transform_section(
                ui,
                &b.id,
                b.translation,
                b.rotation,
                b.scale,
                b.locked,
                active_tool,
                axis_constraint,
            );
        }
        InspectorDetail::Material(m) => {
            field_row(ui, "ID", &m.id);
            field_row(ui, "Name", &m.name);
            if let Some(c) = m.base_color {
                let color = Color32::from_rgb(
                    (c[0].clamp(0.0, 1.0) * 255.0) as u8,
                    (c[1].clamp(0.0, 1.0) * 255.0) as u8,
                    (c[2].clamp(0.0, 1.0) * 255.0) as u8,
                );
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Base color")
                            .small()
                            .color(theme::TOKENS.text_subtle),
                    );
                    components::swatch(ui, color, false);
                });
            }
        }
        InspectorDetail::AnimationClip(c) => {
            field_row(ui, "ID", &c.id);
            field_row(ui, "Name", &c.name);
            if let Some(fps) = c.fps {
                field_row(ui, "FPS", &format!("{fps:.1}"));
            }
            if let Some(d) = c.duration_frames {
                field_row(ui, "Duration", &format!("{d} frames"));
            }
            if let Some(l) = c.looping {
                field_row(ui, "Looping", if l { "yes" } else { "no" });
            }
        }
        InspectorDetail::BlendshapeSet(bs) => {
            field_row(ui, "ID", &bs.id);
            field_row(ui, "Preset", &bs.current_preset);
            field_row(ui, "Blend weight", &format!("{:.2}", bs.blend_weight));
        }
        InspectorDetail::Camera(b) | InspectorDetail::Light(b) | InspectorDetail::Other(b) => {
            field_row(ui, "ID", &b.id);
            field_row(ui, "Name", &b.name);
            field_row(ui, "Kind", &b.kind);
            if matches!(detail, InspectorDetail::Other(_)) {
                action = transform_section(
                    ui,
                    &b.id,
                    b.translation,
                    b.rotation,
                    b.scale,
                    b.locked,
                    active_tool,
                    axis_constraint,
                );
            } else {
                field_row(ui, "Translation", &format_vec3(b.translation));
                field_row(ui, "Rotation", &format_vec4(b.rotation));
                field_row(ui, "Scale", &format_vec3(b.scale));
            }
            field_row(ui, "Visible", if b.visible { "yes" } else { "no" });
            field_row(ui, "Locked", if b.locked { "yes" } else { "no" });
        }
    }
    action
}

pub(crate) fn draw_validation_summary(
    ui: &mut egui::Ui,
    validation: Option<&scene::SkeletonValidationReport>,
) {
    let Some(validation) = validation else {
        ui.label(
            RichText::new("No skeleton validation available.")
                .small()
                .color(theme::TOKENS.text_subtle),
        );
        return;
    };
    if validation.errors.is_empty() && validation.warnings.is_empty() {
        ui.label(
            RichText::new("Validation: OK")
                .small()
                .color(theme::TOKENS.success),
        );
        return;
    }
    for error in &validation.errors {
        ui.label(
            RichText::new(format!("Error: {error}"))
                .small()
                .color(theme::TOKENS.error),
        );
    }
    for warning in &validation.warnings {
        ui.label(
            RichText::new(format!("Warning: {warning}"))
                .small()
                .color(theme::TOKENS.warning),
        );
    }
}

fn draw_attachment_editor(
    ui: &mut egui::Ui,
    attachment: &crate::inspector::InspectorAttachmentPoint,
    available_bones: &[crate::inspector::InspectorBoneChoice],
    active_tool: EditorTool,
    axis_constraint: AxisConstraint,
) -> Option<SidePanelAction> {
    let mut action = None;
    ui.separator();
    ui.label(
        RichText::new(&attachment.id)
            .small()
            .strong()
            .color(theme::TOKENS.text),
    );
    let mut name = attachment.name.clone();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Name")
                .small()
                .color(theme::TOKENS.text_subtle),
        );
        if ui.text_edit_singleline(&mut name).changed() {
            action = Some(SidePanelAction::SetAttachmentPoint {
                attachment_id: attachment.id.clone(),
                bone_id: attachment.bone_id.clone(),
                name: name.clone(),
                translation: attachment.translation,
                rotation: attachment.rotation,
                scale: attachment.scale,
                compatible_slots: attachment.compatible_slots.clone(),
            });
        }
    });
    let mut bone_id = attachment.bone_id.clone();
    egui::ComboBox::from_label("Bone")
        .selected_text(
            available_bones
                .iter()
                .find(|choice| choice.id == bone_id)
                .map(|choice| choice.label.clone())
                .unwrap_or_else(|| bone_id.clone()),
        )
        .show_ui(ui, |ui| {
            for choice in available_bones {
                if ui
                    .selectable_value(&mut bone_id, choice.id.clone(), choice.label.as_str())
                    .changed()
                {
                    action = Some(SidePanelAction::SetAttachmentPoint {
                        attachment_id: attachment.id.clone(),
                        bone_id: bone_id.clone(),
                        name: attachment.name.clone(),
                        translation: attachment.translation,
                        rotation: attachment.rotation,
                        scale: attachment.scale,
                        compatible_slots: attachment.compatible_slots.clone(),
                    });
                }
            }
        });
    let mut compatible_slots = attachment.compatible_slots.clone();
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("Slots")
                .small()
                .color(theme::TOKENS.text_subtle),
        );
        let mut changed = false;
        for &slot in Slot::ALL.iter() {
            if matches!(slot, Slot::Body | Slot::Head) {
                continue;
            }
            let mut selected = compatible_slots.contains(&slot);
            if ui.checkbox(&mut selected, slot.label()).changed() {
                changed = true;
                if selected {
                    if !compatible_slots.contains(&slot) {
                        compatible_slots.push(slot);
                    }
                } else {
                    compatible_slots.retain(|value| *value != slot);
                }
            }
        }
        if changed {
            action = Some(SidePanelAction::SetAttachmentPoint {
                attachment_id: attachment.id.clone(),
                bone_id: attachment.bone_id.clone(),
                name: attachment.name.clone(),
                translation: attachment.translation,
                rotation: attachment.rotation,
                scale: attachment.scale,
                compatible_slots: compatible_slots.clone(),
            });
        }
    });

    let translation_axis = if matches!(active_tool, EditorTool::Move) {
        axis_constraint
    } else {
        AxisConstraint::None
    };
    let rotation_axis = if matches!(active_tool, EditorTool::Rotate) {
        axis_constraint
    } else {
        AxisConstraint::None
    };
    let scale_axis = if matches!(active_tool, EditorTool::Scale) {
        axis_constraint
    } else {
        AxisConstraint::None
    };
    let mut translation = attachment.translation;
    if vec3_drag_row(ui, "Offset", &mut translation, translation_axis, false).changed() {
        action = Some(SidePanelAction::SetAttachmentPoint {
            attachment_id: attachment.id.clone(),
            bone_id: attachment.bone_id.clone(),
            name: attachment.name.clone(),
            translation,
            rotation: attachment.rotation,
            scale: attachment.scale,
            compatible_slots: attachment.compatible_slots.clone(),
        });
    }
    let mut rotation_deg = quat_to_euler_deg(attachment.rotation);
    if vec3_drag_row(ui, "Rotation", &mut rotation_deg, rotation_axis, false).changed() {
        action = Some(SidePanelAction::SetAttachmentPoint {
            attachment_id: attachment.id.clone(),
            bone_id: attachment.bone_id.clone(),
            name: attachment.name.clone(),
            translation: attachment.translation,
            rotation: euler_deg_to_quat(rotation_deg),
            scale: attachment.scale,
            compatible_slots: attachment.compatible_slots.clone(),
        });
    }
    let mut scale = attachment.scale;
    if vec3_drag_row(ui, "Scale", &mut scale, scale_axis, false).changed() {
        action = Some(SidePanelAction::SetAttachmentPoint {
            attachment_id: attachment.id.clone(),
            bone_id: attachment.bone_id.clone(),
            name: attachment.name.clone(),
            translation: attachment.translation,
            rotation: attachment.rotation,
            scale: [
                scale[0].max(0.001),
                scale[1].max(0.001),
                scale[2].max(0.001),
            ],
            compatible_slots: attachment.compatible_slots.clone(),
        });
    }
    if components::secondary_button(ui, icons::TRASH, "Delete attachment").clicked() {
        action = Some(SidePanelAction::RemoveAttachmentPoint {
            attachment_id: attachment.id.clone(),
        });
    }
    action
}

#[allow(clippy::too_many_arguments)]
fn transform_section(
    ui: &mut egui::Ui,
    id: &str,
    translation: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
    locked: bool,
    active_tool: EditorTool,
    axis_constraint: AxisConstraint,
) -> Option<SidePanelAction> {
    let mut action = None;
    let rotation_euler = quat_to_euler_deg(rotation);
    let axis_for_translate = if matches!(active_tool, EditorTool::Move) {
        axis_constraint
    } else {
        AxisConstraint::None
    };
    let axis_for_rotate = if matches!(active_tool, EditorTool::Rotate) {
        axis_constraint
    } else {
        AxisConstraint::None
    };
    let axis_for_scale = if matches!(active_tool, EditorTool::Scale) {
        axis_constraint
    } else {
        AxisConstraint::None
    };

    let mut translation = translation;
    if vec3_drag_row(
        ui,
        "Translation",
        &mut translation,
        axis_for_translate,
        locked,
    )
    .changed()
    {
        action = Some(SidePanelAction::SetObjectTranslation {
            id: id.to_string(),
            translation,
        });
    }
    let mut rotation_deg = rotation_euler;
    if vec3_drag_row(ui, "Rotation", &mut rotation_deg, axis_for_rotate, locked).changed() {
        action = Some(SidePanelAction::SetObjectRotation {
            id: id.to_string(),
            rotation_quat: euler_deg_to_quat(rotation_deg),
        });
    }
    let mut scale = scale;
    if vec3_drag_row(ui, "Scale", &mut scale, axis_for_scale, locked)
        .on_hover_text("Scale values stay positive")
        .changed()
    {
        let clamped = [
            scale[0].max(0.001),
            scale[1].max(0.001),
            scale[2].max(0.001),
        ];
        action = Some(SidePanelAction::SetObjectScale {
            id: id.to_string(),
            scale: clamped,
        });
    }
    if locked {
        ui.label(
            RichText::new("Transform editing disabled while locked")
                .small()
                .color(theme::TOKENS.warning),
        );
    } else if components::secondary_button(ui, icons::ARROW_COUNTER_CLOCKWISE, "Reset transform")
        .clicked()
    {
        action = Some(SidePanelAction::ResetObjectTransform(id.to_string()));
    }
    action
}

fn field_row(ui: &mut egui::Ui, label: &str, value: &str) {
    components::field_row(ui, label, value);
}

fn format_vec3(v: [f32; 3]) -> String {
    format!("{:.3}, {:.3}, {:.3}", v[0], v[1], v[2])
}

fn format_vec4(v: [f32; 4]) -> String {
    format!("{:.3}, {:.3}, {:.3}, {:.3}", v[0], v[1], v[2], v[3])
}

fn vec3_drag_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut [f32; 3],
    axis: AxisConstraint,
    locked: bool,
) -> egui::Response {
    let enabled = [0, 1, 2].map(|index| !locked && axis_channel_enabled(axis, index));
    components::vec3_row(ui, label, value, 0.01, 3, -100.0..=100.0, enabled)
}

fn axis_channel_enabled(axis: AxisConstraint, index: usize) -> bool {
    match axis {
        AxisConstraint::None => true,
        AxisConstraint::X => index == 0,
        AxisConstraint::Y => index == 1,
        AxisConstraint::Z => index == 2,
    }
}

fn quat_to_euler_deg(rotation: [f32; 4]) -> [f32; 3] {
    let quat = Quat::from_array(rotation).normalize();
    let (x, y, z) = quat.to_euler(EulerRot::XYZ);
    [x.to_degrees(), y.to_degrees(), z.to_degrees()]
}

fn euler_deg_to_quat(rotation_deg: [f32; 3]) -> [f32; 4] {
    Quat::from_euler(
        EulerRot::XYZ,
        rotation_deg[0].to_radians(),
        rotation_deg[1].to_radians(),
        rotation_deg[2].to_radians(),
    )
    .normalize()
    .to_array()
}
