//! Top-level layout for the editor screen.

use std::path::Path;

use assets::{AssetCategory, AssetMeta};
use avatar::{Expression, Slot};
use egui::{Color32, Context, RichText};
use glam::{EulerRot, Quat};

use crate::{
    components, icons, mode_layout, theme, AxisConstraint, ClipGalleryRow, EditorMode, EditorTool,
    ExpressionPresetRow, LeftSection, PoseGalleryRow, SkeletonTreeNode, TimelineTrack,
};

/// Logical-pixel width of the left side panel. Shared so the app can offset
/// the 3D scene viewport by the same amount.
pub const SIDE_PANEL_WIDTH: f32 = 232.0;

/// Logical-pixel width of the right-side Inspector panel (Stage 20).
pub const INSPECTOR_PANEL_WIDTH: f32 = 280.0;
pub const MODE_BAR_HEIGHT: f32 = 32.0;

/// Total horizontal space reserved by both side panels. Used by the
/// viewport-carve math so the 3D scene sits between them.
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

    fn icon(self) -> &'static str {
        match self {
            Self::Character => icons::USER_CIRCLE,
            Self::Hair => icons::PALETTE,
            Self::Outfit => icons::SHIRT,
            Self::Accessories => icons::SNEAKER,
            Self::Animations => icons::SLIDERS,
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
    /// Stage 31: user changed the AI provider ("anthropic" | "openai").
    AiSetProvider(String),
    /// Stage 31: user changed the model override string.
    AiSetModel(String),
    /// Stage 31: user typed/pasted an API key (not stored to disk).
    AiSetApiKey(String),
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
    /// Stage 31: active provider label ("Anthropic (Claude)" / "OpenAI (GPT-4o)").
    pub ai_provider_label: String,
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

pub fn draw_side_panel(
    ctx: &Context,
    selected: &mut EditorCategory,
    current_mode: EditorMode,
    status: &SidePanelStatus,
    assets: &[AssetMeta],
) -> Option<SidePanelAction> {
    let mut action: Option<SidePanelAction> = None;
    let layout = mode_layout(current_mode);

    egui::SidePanel::left("avatar_studio.side_panel")
        .resizable(false)
        .exact_width(SIDE_PANEL_WIDTH)
        .frame(egui::Frame::none().fill(theme::TOKENS.bg))
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("side-panel-root")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(theme::space::S2);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Avatar Studio")
                                .heading()
                                .color(theme::TOKENS.text),
                        );
                        ui.label(RichText::new(icons::SPARKLE).color(theme::TOKENS.accent));
                    });
                    ui.add_space(theme::space::S2);

                    if !current_mode.implemented() {
                        components::section(ui, current_mode.label(), current_mode.icon(), |ui| {
                            let stage = current_mode.coming_soon_stage().unwrap_or(0);
                            components::empty_state(
                                ui,
                                current_mode.icon(),
                                &format!(
                                    "{} editor - coming in Stage {}",
                                    current_mode.label(),
                                    stage
                                ),
                            );
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::Categories) {
                        components::section(ui, "Categories", icons::SLIDERS, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                for cat in EditorCategory::ALL {
                                    if components::tab(
                                        ui,
                                        cat.icon(),
                                        cat.label(),
                                        *selected == cat,
                                    )
                                    .clicked()
                                    {
                                        *selected = cat;
                                    }
                                }
                            });
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::AssetList) {
                        components::section(ui, selected.label(), selected.icon(), |ui| {
                            components::subheader(ui, &format!("{} assets", assets.len()));
                            ui.add_space(theme::space::S1);
                            egui::ScrollArea::vertical()
                                .id_salt("assets-list")
                                .max_height(144.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    if assets.is_empty() {
                                        components::empty_state(
                                            ui,
                                            icons::IMAGE,
                                            "No assets in this category yet.",
                                        );
                                    } else {
                                        for asset in assets {
                                            let thumb_uri =
                                                thumbnail_uri(asset.thumbnail.as_deref());
                                            if components::asset_row(
                                                ui,
                                                thumb_uri.as_deref(),
                                                category_icon(asset.category),
                                                &asset.display_name,
                                                false,
                                            )
                                            .clicked()
                                            {
                                                action = Some(SidePanelAction::LoadAsset(
                                                    asset.id.clone(),
                                                ));
                                            }
                                        }
                                    }
                                });
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::Equipped) {
                        components::section(ui, "Equipped", icons::USER, |ui| {
                            if !status.avatar_mode {
                                components::empty_state(
                                    ui,
                                    icons::USER_CIRCLE,
                                    "Load a body to start equipping.",
                                );
                            } else if status.equipped_rows.is_empty() {
                                components::empty_state(ui, icons::USER, "Nothing equipped.");
                            } else {
                                egui::ScrollArea::vertical()
                                    .id_salt("equipped-list")
                                    .max_height(132.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        for row in &status.equipped_rows {
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(row.slot.label())
                                                        .strong()
                                                        .color(theme::TOKENS.text),
                                                );
                                                ui.weak(&row.display_name);
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        let unequip_enabled =
                                                            row.slot != Slot::Body;
                                                        if ui
                                                            .add_enabled_ui(unequip_enabled, |ui| {
                                                                components::icon_button(
                                                                    ui,
                                                                    icons::X,
                                                                    "Unequip slot",
                                                                )
                                                            })
                                                            .inner
                                                            .clicked()
                                                        {
                                                            action =
                                                                Some(SidePanelAction::UnequipSlot(
                                                                    row.slot,
                                                                ));
                                                        }
                                                        let color = Color32::from_rgb(
                                                            (row.color_srgb[0] * 255.0) as u8,
                                                            (row.color_srgb[1] * 255.0) as u8,
                                                            (row.color_srgb[2] * 255.0) as u8,
                                                        );
                                                        if row.supports_color {
                                                            let mut srgb = row.color_srgb;
                                                            let resp =
                                                                ui.color_edit_button_rgb(&mut srgb);
                                                            if resp.changed() {
                                                                action = Some(
                                                                    SidePanelAction::SetSlotColor(
                                                                        row.slot, srgb,
                                                                    ),
                                                                );
                                                            }
                                                        } else {
                                                            components::swatch(ui, color, false)
                                                                .on_hover_text("Color locked");
                                                        }
                                                    },
                                                );
                                            });
                                        }
                                    });
                            }
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::Gallery) {
                        components::section(ui, "Gallery", icons::IMAGE, |ui| {
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled_ui(status.can_save_character, |ui| {
                                        components::primary_button(ui, icons::FLOPPY_DISK, "Save")
                                    })
                                    .inner
                                    .clicked()
                                {
                                    action = Some(SidePanelAction::SaveCharacter);
                                }
                                if components::secondary_button(
                                    ui,
                                    icons::ARROW_CLOCKWISE,
                                    "Refresh",
                                )
                                .clicked()
                                {
                                    action = Some(SidePanelAction::RefreshGallery);
                                }
                            });
                            if let Some(label) = &status.last_save_label {
                                ui.label(
                                    RichText::new(label)
                                        .small()
                                        .color(theme::TOKENS.text_subtle),
                                );
                            }
                            if status.gallery_rows.is_empty() {
                                components::empty_state(
                                    ui,
                                    icons::IMAGE,
                                    "No saved characters yet.",
                                );
                            } else {
                                egui::ScrollArea::vertical()
                                    .id_salt("gallery-list")
                                    .max_height(104.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        for row in &status.gallery_rows {
                                            if components::gallery_row(
                                                ui,
                                                row.thumb_uri.as_deref(),
                                                &row.name,
                                                &row.updated_at,
                                            )
                                            .clicked()
                                            {
                                                action = Some(SidePanelAction::LoadCharacter(
                                                    row.id.clone(),
                                                ));
                                            }
                                        }
                                    });
                            }
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::Model) {
                        components::section(ui, "Model", icons::CUBE, |ui| {
                            ui.label(
                                RichText::new(if status.current_mesh_label.is_empty() {
                                    "cube (placeholder)"
                                } else {
                                    status.current_mesh_label.as_str()
                                })
                                .color(theme::TOKENS.text_muted),
                            );
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .add_enabled_ui(status.can_undo, |ui| {
                                        components::secondary_button(
                                            ui,
                                            icons::ARROW_COUNTER_CLOCKWISE,
                                            "Undo",
                                        )
                                    })
                                    .inner
                                    .clicked()
                                {
                                    action = Some(SidePanelAction::Undo);
                                }
                                if ui
                                    .add_enabled_ui(status.can_redo, |ui| {
                                        components::secondary_button(
                                            ui,
                                            icons::ARROW_CLOCKWISE,
                                            "Redo",
                                        )
                                    })
                                    .inner
                                    .clicked()
                                {
                                    action = Some(SidePanelAction::Redo);
                                }
                                if components::secondary_button(ui, icons::FOLDER_OPEN, "Load GLB")
                                    .clicked()
                                {
                                    action = Some(SidePanelAction::LoadCustomGlb);
                                }
                                if components::secondary_button(
                                    ui,
                                    icons::ARROW_COUNTER_CLOCKWISE,
                                    "Reset",
                                )
                                .clicked()
                                {
                                    action = Some(SidePanelAction::ResetToCube);
                                }
                            });
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::MeshEditPanel) {
                        draw_mesh_edit_section(ui, status, &mut action);
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::AiChat) {
                        draw_ai_chat_section(ui, status, &mut action);
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::ProjectPanel) {
                        draw_project_panel_section(ui, status, &mut action);
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::ScriptPanel) {
                        draw_script_panel_section(ui, status, &mut action);
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::AssetSearch) {
                        draw_asset_search_section(ui, status, &mut action);
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::ExpressionGallery) {
                        draw_expression_gallery_section(ui, status, &mut action);
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::ClipGallery) {
                        draw_clip_gallery_section(ui, status, &mut action);
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::ClipTimeline) {
                        draw_clip_timeline_section(ui, status, &mut action);
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::PoseGallery) {
                        draw_pose_gallery_section(ui, status, &mut action);
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::SkeletonTree) {
                        components::section(ui, "Skeleton", icons::SPARKLE, |ui| {
                            draw_validation_summary(ui, status.skeleton_validation.as_ref());
                            ui.add_space(theme::space::S1);
                            if status.skeleton_tree.is_empty() {
                                components::empty_state(
                                    ui,
                                    icons::SPARKLE,
                                    "Load a rigged avatar to inspect bones.",
                                );
                            } else {
                                egui::ScrollArea::vertical()
                                    .id_salt("skeleton-tree")
                                    .max_height(220.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        for node in &status.skeleton_tree {
                                            ui.horizontal(|ui| {
                                                ui.add_space(node.depth as f32 * 12.0);
                                                if node.has_children {
                                                    let arrow =
                                                        if node.collapsed { "▶" } else { "▼" };
                                                    if ui.small_button(arrow).clicked() {
                                                        action = Some(
                                                            SidePanelAction::ToggleBoneCollapsed(
                                                                node.id.clone(),
                                                            ),
                                                        );
                                                    }
                                                } else {
                                                    ui.add_space(18.0);
                                                }
                                                let icon = if node.is_attachment {
                                                    icons::SPARKLE
                                                } else {
                                                    icons::USER
                                                };
                                                if components::asset_row(
                                                    ui,
                                                    None,
                                                    icon,
                                                    &node.name,
                                                    status.inspector.active.as_deref()
                                                        == Some(node.id.as_str()),
                                                )
                                                .clicked()
                                                {
                                                    action = Some(SidePanelAction::SelectObject(
                                                        node.id.clone(),
                                                    ));
                                                }
                                            });
                                        }
                                    });
                            }
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::Export) {
                        components::section(ui, "Export", icons::FILE_ARROW_DOWN, |ui| {
                            ui.horizontal(|ui| {
                                let mut size = status.export_size.max(512);
                                egui::ComboBox::from_id_salt("png-size")
                                    .selected_text(size.to_string())
                                    .show_ui(ui, |ui| {
                                        for candidate in [512, 1024, 2048] {
                                            if ui
                                                .selectable_value(
                                                    &mut size,
                                                    candidate,
                                                    candidate.to_string(),
                                                )
                                                .changed()
                                            {
                                                action =
                                                    Some(SidePanelAction::SetExportSize(candidate));
                                            }
                                        }
                                    });
                                let mut portrait = status.export_portrait;
                                egui::ComboBox::from_id_salt("png-view")
                                    .selected_text(if portrait { "Portrait" } else { "Full body" })
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_value(&mut portrait, false, "Full body")
                                            .changed()
                                        {
                                            action =
                                                Some(SidePanelAction::SetExportPortrait(false));
                                        }
                                        if ui
                                            .selectable_value(&mut portrait, true, "Portrait")
                                            .changed()
                                        {
                                            action = Some(SidePanelAction::SetExportPortrait(true));
                                        }
                                    });
                            });
                            let mut transparent = status.export_transparent;
                            if ui
                                .checkbox(&mut transparent, "Transparent background")
                                .changed()
                            {
                                action = Some(SidePanelAction::SetExportTransparent(transparent));
                            }
                            if components::primary_button(ui, icons::FILE_ARROW_DOWN, "Export PNG")
                                .clicked()
                            {
                                action = Some(SidePanelAction::ExportPng);
                            }
                            if components::secondary_button(
                                ui,
                                icons::FILE_ARROW_DOWN,
                                "Export GIF",
                            )
                            .clicked()
                            {
                                action = Some(SidePanelAction::ExportGif);
                            }
                            if let Some(label) = &status.last_export_label {
                                ui.label(
                                    RichText::new(label)
                                        .small()
                                        .color(theme::TOKENS.text_subtle),
                                );
                            }
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::Animation) {
                        components::section(ui, "Animation", icons::SLIDERS, |ui| {
                            ui.label(
                                RichText::new(if status.animation_label.is_empty() {
                                    "No animation"
                                } else {
                                    status.animation_label.as_str()
                                })
                                .color(theme::TOKENS.text_muted),
                            );
                            if !status.has_animation {
                                components::empty_state(ui, icons::PLAY, "No animation loaded.");
                            } else {
                                let mut playing = status.animation_playing;
                                if ui.checkbox(&mut playing, "Play").changed() {
                                    action = Some(SidePanelAction::SetAnimationPlaying(playing));
                                }
                                let mut looping = status.animation_looping;
                                if ui.checkbox(&mut looping, "Loop").changed() {
                                    action = Some(SidePanelAction::SetAnimationLooping(looping));
                                }
                                let mut time = status.animation_time;
                                let duration = status.animation_duration.max(0.0);
                                let slider = egui::Slider::new(&mut time, 0.0..=duration)
                                    .show_value(true)
                                    .text("Time");
                                if ui.add(slider).changed() {
                                    action = Some(SidePanelAction::SeekAnimation(time));
                                }
                            }
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::Expression) {
                        components::section(ui, "Expression", icons::SMILEY, |ui| {
                            if !status.has_face {
                                components::empty_state(ui, icons::SMILEY, "No face loaded.");
                            }
                            ui.horizontal_wrapped(|ui| {
                                for expr in Expression::ALL {
                                    let selected = status.current_expression == expr;
                                    let resp = ui.add_enabled(
                                        status.has_face,
                                        egui::SelectableLabel::new(selected, expr.label()),
                                    );
                                    if resp.clicked() {
                                        action = Some(SidePanelAction::SetExpression(expr));
                                    }
                                }
                            });
                        });
                        ui.add_space(theme::space::S2);
                    }

                    if layout.has_section(LeftSection::Skinning) {
                        components::section(ui, "Skinning + Bones", icons::SPARKLE, |ui| {
                            ui.label(
                                RichText::new(if status.is_skinned {
                                    "Skinned mesh"
                                } else {
                                    "Static mesh"
                                })
                                .color(theme::TOKENS.text_muted),
                            );
                            let mut debug_pose = status.debug_pose;
                            let pose_response = ui.add_enabled(
                                status.is_skinned && status.has_skeleton && !status.has_animation,
                                egui::Checkbox::new(&mut debug_pose, "Debug pose"),
                            );
                            if pose_response.changed() {
                                action = Some(SidePanelAction::SetDebugPose(debug_pose));
                            }
                            ui.add_space(theme::space::S2);
                            ui.label(
                                RichText::new(if status.skeleton_label.is_empty() {
                                    "No skeleton"
                                } else {
                                    status.skeleton_label.as_str()
                                })
                                .color(theme::TOKENS.text_muted),
                            );
                            let mut show_skeleton = status.show_skeleton;
                            let response = ui.add_enabled(
                                status.has_skeleton,
                                egui::Checkbox::new(&mut show_skeleton, "Show skeleton"),
                            );
                            if response.changed() {
                                action = Some(SidePanelAction::SetShowSkeleton(show_skeleton));
                            }
                            for warning in status.skeleton_warnings.iter().take(3) {
                                ui.colored_label(theme::TOKENS.warning, warning);
                            }
                        });
                    }

                    if status.show_diagnostics && layout.has_section(LeftSection::Diagnostics) {
                        ui.add_space(theme::space::S2);
                        components::section(ui, "Diagnostics", icons::SLIDERS, |ui| {
                            diagnostics_row(
                                ui,
                                "FPS",
                                &format!(
                                    "{:.1} avg / {:.1} now",
                                    status.diagnostics.average_fps, status.diagnostics.current_fps
                                ),
                            );
                            diagnostics_row(
                                ui,
                                "Frame",
                                &format!(
                                    "{:.2} ms last / {:.2} ms p95",
                                    status.diagnostics.last_frame_ms,
                                    status.diagnostics.p95_frame_ms
                                ),
                            );
                            diagnostics_row(
                                ui,
                                "Passes",
                                &format!(
                                    "egui {:.2}, tess {:.2}, pose {:.2}",
                                    status.diagnostics.egui_ms,
                                    status.diagnostics.tessellate_ms,
                                    status.diagnostics.pose_ms
                                ),
                            );
                            diagnostics_row(
                                ui,
                                "Render",
                                &format!(
                                    "build {:.2}, submit {:.2}",
                                    status.diagnostics.scene_build_ms,
                                    status.diagnostics.render_submit_ms
                                ),
                            );
                            diagnostics_row(
                                ui,
                                "GPU",
                                &match status.diagnostics.gpu_ms {
                                    Some(ms) => format!("{ms:.2} ms"),
                                    None => "unavailable".to_string(),
                                },
                            );
                            diagnostics_row(
                                ui,
                                "Scene",
                                &format!(
                                    "{} inst, {} samples",
                                    status.diagnostics.instance_count,
                                    status.diagnostics.sample_count
                                ),
                            );
                            diagnostics_row(
                                ui,
                                "Mode",
                                if status.avatar_mode {
                                    if status.is_skinned {
                                        "avatar / skinned"
                                    } else {
                                        "avatar / static"
                                    }
                                } else {
                                    "static"
                                },
                            );
                            diagnostics_row(
                                ui,
                                "State",
                                &format!(
                                    "{} skeleton, {} animation",
                                    if status.show_skeleton { "show" } else { "hide" },
                                    if status.animation_playing {
                                        "play"
                                    } else {
                                        "pause"
                                    }
                                ),
                            );
                        });
                    }

                    if let Some(err) = &status.last_error {
                        ui.add_space(theme::space::S2);
                        components::section(ui, "Attention", icons::WARNING, |ui| {
                            ui.colored_label(theme::TOKENS.error, err);
                        });
                    }

                    ui.add_space(theme::space::S2);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("Phase 13 - UI/UX polish")
                                .small()
                                .color(theme::TOKENS.text_subtle),
                        );
                    });
                    ui.add_space(theme::space::S2);
                });
        });

    action
}

pub fn draw_mode_bar(ctx: &Context, current_mode: EditorMode) -> Option<SidePanelAction> {
    let mut action = None;
    egui::TopBottomPanel::top("avatar_studio.mode_bar")
        .resizable(false)
        .exact_height(MODE_BAR_HEIGHT)
        .frame(egui::Frame::none().fill(theme::TOKENS.bg))
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                for mode in EditorMode::ALL {
                    let label = if mode.implemented() {
                        mode.label().to_string()
                    } else {
                        format!("{} {}", mode.label(), icons::WARNING)
                    };
                    let response = components::tab(ui, mode.icon(), &label, current_mode == mode);
                    let response = response.on_hover_text("Mode changes are not undoable");
                    if response.clicked() {
                        action = Some(SidePanelAction::SetEditorMode(mode));
                    }
                }
            });
        });
    action
}

fn category_icon(category: AssetCategory) -> &'static str {
    match category {
        AssetCategory::Body | AssetCategory::Head => icons::USER,
        AssetCategory::Hair | AssetCategory::Material => icons::PALETTE,
        AssetCategory::Top | AssetCategory::Bottom => icons::SHIRT,
        AssetCategory::Shoes
        | AssetCategory::Hat
        | AssetCategory::Glasses
        | AssetCategory::Accessory => icons::SNEAKER,
        AssetCategory::Animation | AssetCategory::Pose => icons::SLIDERS,
        AssetCategory::Background => icons::IMAGE,
    }
}

fn thumbnail_uri(thumbnail: Option<&str>) -> Option<String> {
    let thumb = thumbnail?;
    let path = Path::new("assets").join("processed").join(thumb);
    let abs = std::env::current_dir().ok()?.join(path);
    if !abs.exists() {
        return None;
    }
    Some(format!(
        "file:///{}",
        abs.display().to_string().replace('\\', "/")
    ))
}

fn diagnostics_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .small()
                .color(theme::TOKENS.text_subtle),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).small().color(theme::TOKENS.text_muted));
        });
    });
}

/// Stage 20 inspector right-side panel. Mirrors the left panel's egui
/// idiom and returns a single `SidePanelAction` per frame.
pub fn draw_inspector_panel(ctx: &Context, status: &SidePanelStatus) -> Option<SidePanelAction> {
    if !status.inspector_visible {
        return None;
    }
    let mut action: Option<SidePanelAction> = None;
    egui::SidePanel::right("avatar_studio.inspector_panel")
        .resizable(false)
        .exact_width(INSPECTOR_PANEL_WIDTH)
        .frame(egui::Frame::none().fill(theme::TOKENS.bg))
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("inspector-panel-root")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(theme::space::S2);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Inspector")
                                .heading()
                                .color(theme::TOKENS.text),
                        );
                        ui.label(RichText::new(icons::EYE).color(theme::TOKENS.accent));
                    });
                    ui.add_space(theme::space::S1);
                    ui.horizontal_wrapped(|ui| {
                        for tool in EditorTool::ALL {
                            if components::tab(ui, "", tool.label(), status.active_tool == tool)
                                .clicked()
                            {
                                action = Some(SidePanelAction::SetActiveTool(tool));
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Axis: {}", status.axis_constraint.label()))
                                .small()
                                .color(theme::TOKENS.text_subtle),
                        );
                        for axis in [
                            AxisConstraint::None,
                            AxisConstraint::X,
                            AxisConstraint::Y,
                            AxisConstraint::Z,
                        ] {
                            if components::tab(ui, "", axis.label(), status.axis_constraint == axis)
                                .clicked()
                            {
                                action = Some(SidePanelAction::SetAxisConstraint(axis));
                            }
                        }
                    });
                    ui.add_space(theme::space::S2);

                    components::section(ui, "Outliner", icons::SLIDERS, |ui| {
                        let mut filter = status.inspector.filter.clone();
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut filter)
                                .hint_text("Filter by name or id"),
                        );
                        if response.changed() && filter != status.inspector.filter {
                            action = Some(SidePanelAction::SetInspectorFilter(filter.clone()));
                        }
                        ui.add_space(theme::space::S1);

                        if status.inspector.objects.is_empty() {
                            components::empty_state(
                                ui,
                                icons::IMAGE,
                                "No objects match this filter.",
                            );
                        } else {
                            components::subheader(
                                ui,
                                &format!("{} objects", status.inspector.objects.len()),
                            );
                            ui.add_space(theme::space::S1);
                            egui::ScrollArea::vertical()
                                .id_salt("inspector-outliner")
                                .max_height(220.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for row in &status.inspector.objects {
                                        let active = status.inspector.active.as_deref()
                                            == Some(row.id.as_str());
                                        let label = format!(
                                            "{}{}  [{}]",
                                            "  ".repeat(row.depth as usize),
                                            row.name,
                                            crate::inspector::kind_label(row.kind),
                                        );
                                        if components::asset_row(
                                            ui,
                                            None,
                                            icon_for(row.kind),
                                            &label,
                                            active,
                                        )
                                        .clicked()
                                        {
                                            action =
                                                Some(SidePanelAction::SelectObject(row.id.clone()));
                                        }
                                    }
                                });
                            ui.add_space(theme::space::S1);
                            ui.horizontal(|ui| {
                                if status.inspector.active.is_some()
                                    && components::secondary_button(ui, icons::X, "Clear selection")
                                        .clicked()
                                {
                                    action = Some(SidePanelAction::DeselectAll);
                                }
                            });
                        }
                    });
                    ui.add_space(theme::space::S2);

                    components::section(ui, "Details", icons::USER_CIRCLE, |ui| {
                        match status.inspector.detail.as_ref() {
                            None => {
                                components::empty_state(ui, icons::EYE, "Nothing selected.");
                            }
                            Some(detail) => {
                                if let Some(a) = draw_inspector_detail(
                                    ui,
                                    detail,
                                    status.active_tool,
                                    status.axis_constraint,
                                ) {
                                    action = Some(a);
                                }
                            }
                        }
                    });
                    ui.add_space(theme::space::S2);
                });
        });
    action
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

fn draw_validation_summary(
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
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .small()
                .color(theme::TOKENS.text_subtle),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).small().color(theme::TOKENS.text));
        });
    });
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
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .small()
                .color(theme::TOKENS.text_subtle),
        );
        let mut response = ui.label("");
        for (index, axis_label) in ["X", "Y", "Z"].into_iter().enumerate() {
            let enabled = !locked && axis_channel_enabled(axis, index);
            ui.label(
                RichText::new(axis_label)
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
            let drag = egui::DragValue::new(&mut value[index])
                .speed(0.01)
                .range(-100.0..=100.0)
                .fixed_decimals(3);
            let drag_response = ui.add_enabled(enabled, drag);
            response |= drag_response;
        }
        response
    })
    .inner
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

fn draw_clip_gallery_section(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::section(ui, "Clips", icons::SLIDERS, |ui| {
        // "New clip" form.
        let name_id = egui::Id::new("clip_create_name_input");
        let fps_id = egui::Id::new("clip_create_fps");
        let frames_id = egui::Id::new("clip_create_frames");
        let loop_id = egui::Id::new("clip_create_loop");
        let mut new_name: String = ui.memory(|m| m.data.get_temp(name_id).unwrap_or_default());
        let mut new_fps: u32 = ui.memory(|m| m.data.get_temp(fps_id).unwrap_or(30u32));
        let mut new_frames: u32 = ui.memory(|m| m.data.get_temp(frames_id).unwrap_or(60u32));
        let mut new_loop: bool = ui.memory(|m| m.data.get_temp(loop_id).unwrap_or(true));

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut new_name)
                    .hint_text("Clip name…")
                    .desired_width(90.0),
            );
            ui.add(
                egui::DragValue::new(&mut new_fps)
                    .range(1..=120)
                    .suffix(" fps"),
            );
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut new_frames)
                    .range(1..=3600)
                    .suffix(" fr"),
            );
            ui.checkbox(&mut new_loop, "Loop");
            let can_create = !new_name.trim().is_empty();
            if ui
                .add_enabled(can_create, egui::Button::new("Create"))
                .clicked()
            {
                *action = Some(SidePanelAction::CreateClip {
                    name: new_name.trim().to_string(),
                    fps: new_fps,
                    duration_frames: new_frames,
                    looping: new_loop,
                });
                new_name.clear();
            }
        });

        ui.memory_mut(|m| m.data.insert_temp(name_id, new_name));
        ui.memory_mut(|m| m.data.insert_temp(fps_id, new_fps));
        ui.memory_mut(|m| m.data.insert_temp(frames_id, new_frames));
        ui.memory_mut(|m| m.data.insert_temp(loop_id, new_loop));

        ui.add_space(theme::space::S1);

        if status.clip_gallery.is_empty() {
            components::empty_state(
                ui,
                icons::SLIDERS,
                "No clips yet. Fill in the form above and press Create.",
            );
        } else {
            egui::ScrollArea::vertical()
                .id_salt("clip-gallery")
                .max_height(160.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for row in &status.clip_gallery {
                        ui.horizontal(|ui| {
                            if components::asset_row(
                                ui,
                                None,
                                icons::SLIDERS,
                                &row.name,
                                row.active,
                            )
                            .clicked()
                            {
                                *action = Some(SidePanelAction::ApplyClip(row.id.clone()));
                            }
                            ui.label(
                                RichText::new(format!("{}fps {}fr", row.fps, row.duration_frames))
                                    .small()
                                    .color(theme::TOKENS.text_subtle),
                            );
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(icons::TRASH)
                                            .small()
                                            .color(theme::TOKENS.text_subtle),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                *action = Some(SidePanelAction::DeleteClip(row.id.clone()));
                            }
                        });
                    }
                });
        }
    });
}

fn draw_clip_timeline_section(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::section(ui, "Timeline", icons::SLIDERS, |ui| {
        let Some(active_clip) = status
            .clip_gallery
            .iter()
            .find(|r| Some(r.id.as_str()) == status.active_clip_id.as_deref())
        else {
            components::empty_state(
                ui,
                icons::SLIDERS,
                "No clip active. Apply a clip from the gallery above.",
            );
            return;
        };

        // Frame scrubber.
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Frame")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
            let mut frame = status.current_frame;
            if ui
                .add(
                    egui::DragValue::new(&mut frame)
                        .range(0..=active_clip.duration_frames)
                        .speed(1.0),
                )
                .changed()
            {
                *action = Some(SidePanelAction::SeekToFrame(frame));
            }
            ui.label(
                RichText::new(format!(
                    "/ {} fr  {}fps",
                    active_clip.duration_frames, status.animation_fps
                ))
                .small()
                .color(theme::TOKENS.text_subtle),
            );
        });
        ui.add_space(theme::space::S1);

        if status.timeline_tracks.is_empty() {
            ui.label(
                RichText::new("No keyframes yet. Select a bone and press '+' to insert one.")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
        } else {
            egui::ScrollArea::vertical()
                .id_salt("clip-timeline")
                .max_height(200.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for track in &status.timeline_tracks {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(&track.display_name)
                                    .small()
                                    .color(theme::TOKENS.text),
                            );
                            for &f in &track.keyframe_frames {
                                let chip = ui.small_button(format!("f:{f}"));
                                if chip.clicked() {
                                    *action = Some(SidePanelAction::SeekToFrame(f));
                                }
                                chip.context_menu(|ui| {
                                    if ui.button("Delete").clicked() {
                                        *action = Some(SidePanelAction::DeleteKeyframe {
                                            clip_id: status
                                                .active_clip_id
                                                .clone()
                                                .unwrap_or_default(),
                                            bone_id: track.bone_id.clone(),
                                            frame: f,
                                        });
                                        ui.close_menu();
                                    }
                                });
                            }
                            // "+" inserts keyframe for this bone at current frame.
                            if ui.small_button("+").clicked() {
                                *action = Some(SidePanelAction::InsertKeyframe {
                                    bone_id: track.bone_id.clone(),
                                });
                            }
                        });
                    }
                });
        }
    });
}

fn draw_mesh_edit_section(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::section(ui, "Mesh Edit", icons::CUBE, |ui| {
        // ── Manual sculpting (primary) ───────────────────────────────────────
        if status.mesh_edit_vertex_count == 0 {
            ui.label(
                RichText::new("Load a model to sculpt its mesh.")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
        } else {
            ui.label(
                RichText::new(format!("{} vertices", status.mesh_edit_vertex_count))
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
            match status.mesh_edit_selected {
                Some(idx) => {
                    ui.label(RichText::new(format!("Selected: vertex #{idx}")).small());
                }
                None => {
                    ui.label(
                        RichText::new("Click a vertex dot to select it.")
                            .small()
                            .color(theme::TOKENS.text_subtle),
                    );
                }
            }

            // Proportional brush: drag a region together (face fatter/thinner).
            ui.add_space(theme::space::S1);
            ui.label(
                RichText::new("Brush radius (0 = single vertex)")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
            let mut frac = status.mesh_edit_brush_frac;
            if ui
                .add(egui::Slider::new(&mut frac, 0.0..=0.6).fixed_decimals(2))
                .changed()
            {
                *action = Some(SidePanelAction::SetMeshBrushRadius(frac));
            }
            ui.add_space(theme::space::S1);
            ui.label(
                RichText::new(if status.mesh_edit_brush_frac > 0.0 {
                    "Drag a vertex — the surrounding region follows (push out = fatter). Ctrl+Z to undo."
                } else {
                    "Drag a vertex to reshape. Raise the brush to sculpt regions. Ctrl+Z to undo."
                })
                .small()
                .color(theme::TOKENS.text_subtle),
            );
        }

        // ── AI generation (secondary, collapsed — REPLACES the model) ─────────
        ui.add_space(theme::space::S2);
        egui::CollapsingHeader::new(
            RichText::new("  AI generate (experimental — replaces model)")
                .small()
                .color(theme::TOKENS.text_subtle),
        )
        .id_salt("mesh-ai-gen")
        .show(ui, |ui| {
            if !status.mesh_gen_character.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "Detected: {} ({} parts)",
                        status.mesh_gen_character, status.mesh_gen_part_count
                    ))
                    .small()
                    .color(theme::TOKENS.text_subtle),
                );
            }
            ui.add_enabled_ui(!status.mesh_gen_loading, |ui| {
                if ui
                    .button(if status.mesh_gen_loading {
                        "Generating…"
                    } else {
                        "Generate low-poly proxy"
                    })
                    .clicked()
                {
                    *action = Some(SidePanelAction::GenerateMeshFromModel(None));
                }
                let mut refine = status.mesh_gen_refine_text.clone();
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut refine)
                        .hint_text("refine: e.g. make the tail longer")
                        .desired_width(f32::INFINITY),
                );
                if resp.changed() {
                    *action = Some(SidePanelAction::SetMeshGenRefineText(refine.clone()));
                }
                if ui
                    .add_enabled(!refine.trim().is_empty(), egui::Button::new("Refine"))
                    .clicked()
                {
                    *action = Some(SidePanelAction::GenerateMeshFromModel(Some(refine)));
                }
            });
        });
    });
}

fn draw_ai_chat_section(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::section(ui, "AI Assistant", icons::SPARKLE, |ui| {
        // ── Provider + Model settings (collapsible) ──────────────────────────
        egui::CollapsingHeader::new(
            RichText::new(format!("  {}", status.ai_provider_label))
                .small()
                .color(theme::TOKENS.text_subtle),
        )
        .id_salt("ai-settings")
        .show(ui, |ui| {
            // Provider selector
            ui.label(
                RichText::new("Provider")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
            for (label, key) in &[
                ("Anthropic (Claude)", "anthropic"),
                ("OpenAI (GPT-4o)", "openai"),
            ] {
                let selected = status.ai_provider_label == *label;
                if ui
                    .selectable_label(selected, RichText::new(*label).small())
                    .clicked()
                    && !selected
                {
                    *action = Some(SidePanelAction::AiSetProvider((*key).to_string()));
                }
            }

            ui.add_space(theme::space::S1);

            // API key (session-only, not saved to disk)
            ui.label(
                RichText::new("API key (not saved)")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
            let key_id = egui::Id::new("ai_api_key");
            let mut key: String = ui.memory(|m| m.data.get_temp(key_id).unwrap_or_default());
            let resp = ui.add(
                egui::TextEdit::singleline(&mut key)
                    .password(true)
                    .hint_text("sk-…")
                    .desired_width(f32::INFINITY),
            );
            if resp.changed() {
                *action = Some(SidePanelAction::AiSetApiKey(key.clone()));
            }
            ui.memory_mut(|m| m.data.insert_temp(key_id, key));

            // Model override
            ui.add_space(theme::space::S1);
            ui.label(
                RichText::new("Model (leave blank for default)")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
            let mut model = status.ai_model.clone();
            let resp = ui.add(
                egui::TextEdit::singleline(&mut model)
                    .hint_text("e.g. claude-opus-4-7")
                    .desired_width(f32::INFINITY),
            );
            if resp.changed() {
                *action = Some(SidePanelAction::AiSetModel(model));
            }
        });

        ui.add_space(theme::space::S1);

        // ── Message history ───────────────────────────────────────────────────
        let history_height = if status.ai_messages.is_empty() {
            40.0
        } else {
            160.0
        };
        egui::ScrollArea::vertical()
            .id_salt("ai-chat-history")
            .max_height(history_height)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if status.ai_messages.is_empty() {
                    ui.label(
                        RichText::new("Ask the AI anything about your avatar…")
                            .small()
                            .italics()
                            .color(theme::TOKENS.text_subtle),
                    );
                }
                for (role, content) in &status.ai_messages {
                    let (prefix, color) = if role == "user" {
                        ("You", theme::TOKENS.accent)
                    } else {
                        ("AI", theme::TOKENS.text)
                    };
                    ui.add_space(theme::space::S1);
                    ui.label(RichText::new(prefix).small().strong().color(color));
                    ui.label(RichText::new(content).small().color(theme::TOKENS.text));
                }
            });

        // ── Error display ─────────────────────────────────────────────────────
        if let Some(err) = &status.ai_last_error {
            ui.add_space(theme::space::S1);
            ui.label(
                RichText::new(format!("Error: {err}"))
                    .small()
                    .color(theme::TOKENS.error),
            );
        }

        if let Some(err) = &status.ai_proposal_parse_error {
            ui.add_space(theme::space::S1);
            ui.label(
                RichText::new(format!("Proposal parse error: {err}"))
                    .small()
                    .color(theme::TOKENS.error),
            );
        }

        if status.ai_has_proposal {
            ui.add_space(theme::space::S1);
            ui.separator();
            ui.add_space(theme::space::S1);
            ui.label(
                RichText::new("Command proposal")
                    .small()
                    .strong()
                    .color(theme::TOKENS.text),
            );
            if !status.ai_proposal_summary.is_empty() {
                ui.label(
                    RichText::new(&status.ai_proposal_summary)
                        .small()
                        .color(theme::TOKENS.text_subtle),
                );
            }
            ui.horizontal_wrapped(|ui| {
                let (validity_label, validity_color) = if status.ai_proposal_valid {
                    ("Dry-run OK", theme::TOKENS.success)
                } else {
                    ("Needs fixes", theme::TOKENS.error)
                };
                ui.label(RichText::new(validity_label).small().color(validity_color));
                if status.ai_proposal_requires_approval {
                    ui.label(
                        RichText::new("Approval required")
                            .small()
                            .color(theme::TOKENS.warning),
                    );
                }
                if let Some(confidence) = status.ai_proposal_confidence {
                    ui.label(
                        RichText::new(format!("Confidence {:.0}%", confidence * 100.0))
                            .small()
                            .color(theme::TOKENS.text_subtle),
                    );
                }
            });

            for row in &status.ai_proposal_commands {
                ui.add_space(theme::space::S1);
                ui.label(
                    RichText::new(format!("{} {}", icons::SPARKLE, row.command_name))
                        .small()
                        .color(theme::TOKENS.text),
                );
                if !row.comment.is_empty() {
                    ui.label(
                        RichText::new(&row.comment)
                            .small()
                            .color(theme::TOKENS.text_subtle),
                    );
                }
            }

            if !status.ai_proposal_changes.is_empty() {
                ui.add_space(theme::space::S1);
                ui.label(
                    RichText::new("Predicted changes")
                        .small()
                        .strong()
                        .color(theme::TOKENS.text),
                );
                for change in status.ai_proposal_changes.iter().take(8) {
                    ui.label(
                        RichText::new(change)
                            .small()
                            .color(theme::TOKENS.text_subtle),
                    );
                }
            }

            if !status.ai_proposal_warnings.is_empty() {
                ui.add_space(theme::space::S1);
                ui.label(
                    RichText::new("Warnings")
                        .small()
                        .strong()
                        .color(theme::TOKENS.warning),
                );
                for warning in &status.ai_proposal_warnings {
                    ui.label(RichText::new(warning).small().color(theme::TOKENS.warning));
                }
            }

            if !status.ai_proposal_errors.is_empty() {
                ui.add_space(theme::space::S1);
                ui.label(
                    RichText::new("Errors")
                        .small()
                        .strong()
                        .color(theme::TOKENS.error),
                );
                for error in &status.ai_proposal_errors {
                    ui.label(RichText::new(error).small().color(theme::TOKENS.error));
                }
            }

            ui.add_space(theme::space::S1);
            ui.horizontal_wrapped(|ui| {
                if components::secondary_button(ui, icons::ARROW_CLOCKWISE, "Dry-run").clicked() {
                    *action = Some(SidePanelAction::AiDryRunProposal);
                }
                if ui
                    .add_enabled(
                        status.ai_proposal_valid && !status.ai_loading,
                        egui::Button::new(RichText::new(format!("{} Apply", icons::PLAY)).small()),
                    )
                    .clicked()
                {
                    *action = Some(SidePanelAction::AiApplyProposal);
                }
                if components::secondary_button(ui, icons::FLOPPY_DISK, "Save as script").clicked()
                {
                    *action = Some(SidePanelAction::AiSaveProposalAsScript);
                }
                if components::secondary_button(ui, icons::X, "Reject").clicked() {
                    *action = Some(SidePanelAction::AiRejectProposal);
                }
            });
        }

        ui.add_space(theme::space::S1);

        // ── Input + send ──────────────────────────────────────────────────────
        let input_id = egui::Id::new("ai_chat_input");
        let mut input: String = ui.memory(|m| m.data.get_temp(input_id).unwrap_or_default());

        let resp = ui.add(
            egui::TextEdit::multiline(&mut input)
                .hint_text("Type a message…")
                .desired_width(f32::INFINITY)
                .desired_rows(2),
        );
        ui.memory_mut(|m| m.data.insert_temp(input_id, input.clone()));

        let can_send = !input.trim().is_empty() && !status.ai_loading;
        let send_label = if status.ai_loading {
            "Thinking…"
        } else {
            "Send"
        };

        ui.horizontal(|ui| {
            if components::primary_button(ui, icons::PLAY, send_label).clicked() && can_send {
                *action = Some(SidePanelAction::AiSendMessage(input.trim().to_string()));
                ui.memory_mut(|m| m.data.insert_temp(input_id, String::new()));
            }
            if components::secondary_button(ui, icons::TRASH, "Clear").clicked() {
                *action = Some(SidePanelAction::AiClearChat);
            }
        });

        // Send on Ctrl+Enter (when the text field is focused).
        if resp.has_focus()
            && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter))
            && can_send
        {
            *action = Some(SidePanelAction::AiSendMessage(input.trim().to_string()));
            ui.memory_mut(|m| m.data.insert_temp(input_id, String::new()));
        }
    });
}

fn draw_project_panel_section(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::section(ui, "Project", icons::FOLDER_OPEN, |ui| {
        // Current project display.
        if status.current_project_path.is_empty() {
            ui.label(
                RichText::new("No project open.")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
        } else {
            let short = std::path::Path::new(&status.current_project_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&status.current_project_path);
            ui.label(
                RichText::new(short)
                    .small()
                    .strong()
                    .color(theme::TOKENS.text),
            );
        }

        ui.add_space(theme::space::S1);

        // New / Open / Save / Save As row.
        ui.horizontal(|ui| {
            if components::secondary_button(ui, icons::SPARKLE, "New").clicked() {
                *action = Some(SidePanelAction::NewProject);
            }
            if components::secondary_button(ui, icons::FOLDER_OPEN, "Open…").clicked() {
                // Dispatch with empty path — the app resolves via a file dialog.
                *action = Some(SidePanelAction::OpenProject(String::new()));
            }
        });
        ui.horizontal(|ui| {
            if components::secondary_button(ui, icons::FLOPPY_DISK, "Save").clicked() {
                *action = Some(SidePanelAction::SaveProject);
            }
            if components::secondary_button(ui, icons::FLOPPY_DISK, "Save As…").clicked() {
                *action = Some(SidePanelAction::SaveProjectAs(String::new()));
            }
        });

        // Recent projects list.
        if !status.recent_projects.is_empty() {
            ui.add_space(theme::space::S1);
            ui.label(
                RichText::new("Recent")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
            egui::ScrollArea::vertical()
                .id_salt("recent-projects")
                .max_height(80.0)
                .show(ui, |ui| {
                    for path in &status.recent_projects {
                        let short = std::path::Path::new(path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(path.as_str());
                        let resp = ui.selectable_label(false, RichText::new(short).small());
                        if resp.clicked() {
                            *action = Some(SidePanelAction::OpenProject(path.clone()));
                        }
                    }
                });
        }
    });
}

fn draw_script_panel_section(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::section(ui, "Script", icons::SLIDERS, |ui| {
        // Script file path input + Load button.
        let path_id = egui::Id::new("script_path_input");
        let mut path: String = ui.memory(|m| m.data.get_temp(path_id).unwrap_or_default());
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut path)
                    .hint_text("path/to/script.json")
                    .desired_width(130.0),
            );
            if components::secondary_button(ui, icons::FOLDER_OPEN, "Load").clicked() {
                *action = Some(SidePanelAction::LoadScript(path.clone()));
            }
        });
        ui.memory_mut(|m| m.data.insert_temp(path_id, path));

        if !status.script_name.is_empty() {
            ui.add_space(theme::space::S1);
            ui.label(
                RichText::new(format!(
                    "{} ({} steps)",
                    status.script_name, status.script_step_count
                ))
                .small()
                .color(theme::TOKENS.text),
            );
            ui.horizontal(|ui| {
                if components::secondary_button(ui, icons::EYE, "Dry-Run").clicked() {
                    *action = Some(SidePanelAction::DryRunScript);
                }
                if components::primary_button(ui, icons::PLAY, "Execute").clicked() {
                    *action = Some(SidePanelAction::ExecuteScript);
                }
            });
        } else {
            ui.label(
                RichText::new("No script loaded. Enter a path and press Load.")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
        }

        ui.add_space(theme::space::S1);
        if components::secondary_button(ui, icons::FILE_ARROW_DOWN, "Export History").clicked() {
            *action = Some(SidePanelAction::ExportHistoryAsScript);
        }

        if !status.script_run_results.is_empty() {
            ui.add_space(theme::space::S1);
            let label = if status.script_last_dry_run {
                "Dry-Run Results"
            } else {
                "Run Results"
            };
            ui.label(
                RichText::new(format!("{label}: {}", status.script_run_summary))
                    .small()
                    .strong()
                    .color(if status.script_run_summary.contains("FAILED") {
                        theme::TOKENS.error
                    } else {
                        theme::TOKENS.success
                    }),
            );
            egui::ScrollArea::vertical()
                .id_salt("script-results")
                .max_height(140.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for row in &status.script_run_results {
                        ui.horizontal(|ui| {
                            let icon = if row.success {
                                icons::SPARKLE
                            } else {
                                icons::WARNING
                            };
                            let color = if row.success {
                                theme::TOKENS.success
                            } else {
                                theme::TOKENS.error
                            };
                            ui.label(RichText::new(icon).small().color(color));
                            ui.label(
                                RichText::new(format!(
                                    "{}. {}",
                                    row.step_index + 1,
                                    row.command_name
                                ))
                                .small()
                                .color(theme::TOKENS.text),
                            );
                            if !row.note.is_empty() {
                                ui.label(
                                    RichText::new(&row.note)
                                        .small()
                                        .color(theme::TOKENS.text_subtle),
                                );
                            }
                        });
                    }
                });
        }
    });
}

fn draw_asset_search_section(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::section(ui, "Search Assets", icons::IMAGE, |ui| {
        let mut query = status.asset_search_query.clone();
        let resp = ui.add(
            egui::TextEdit::singleline(&mut query)
                .hint_text("Search by name, tag, id…")
                .desired_width(f32::INFINITY),
        );
        if resp.changed() {
            *action = Some(SidePanelAction::SetAssetSearchQuery(query.clone()));
        }

        let mut compat = status.asset_search_compatible_only;
        if ui
            .checkbox(&mut compat, "Compatible with current avatar")
            .changed()
        {
            *action = Some(SidePanelAction::SetAssetSearchCompatibleOnly(compat));
        }

        if status.asset_search_query.is_empty() && status.asset_search_results.is_empty() {
            ui.label(
                RichText::new("Type above to search all assets.")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
            return;
        }

        ui.add_space(theme::space::S1);
        if status.asset_search_results.is_empty() {
            components::empty_state(ui, icons::IMAGE, "No matching assets.");
        } else {
            egui::ScrollArea::vertical()
                .id_salt("asset-search-results")
                .max_height(180.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for row in &status.asset_search_results {
                        ui.horizontal(|ui| {
                            if components::asset_row(
                                ui,
                                None,
                                icons::IMAGE,
                                &row.display_name,
                                false,
                            )
                            .clicked()
                            {
                                *action = Some(SidePanelAction::LoadAsset(row.id.clone()));
                            }
                            if !row.top_reason.is_empty() {
                                ui.label(
                                    RichText::new(&row.top_reason)
                                        .small()
                                        .color(theme::TOKENS.text_subtle),
                                );
                            }
                        });
                    }
                });
        }
    });
}

fn draw_expression_gallery_section(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::section(ui, "Expressions", icons::SMILEY, |ui| {
        if status.expression_gallery.is_empty() {
            components::empty_state(ui, icons::SMILEY, "No expression presets available.");
        } else {
            for row in &status.expression_gallery {
                if ui
                    .add(egui::SelectableLabel::new(row.active, &row.label))
                    .clicked()
                {
                    *action = Some(SidePanelAction::ApplyExpressionPreset(row.id.clone()));
                }
            }
        }
        ui.add_space(theme::space::S1);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Blend Weight")
                    .small()
                    .color(theme::TOKENS.text_subtle),
            );
        });
        let mut weight = status.expression_blend_weight;
        let slider = egui::Slider::new(&mut weight, 0.0..=1.0)
            .show_value(true)
            .fixed_decimals(2);
        if ui.add(slider).changed() {
            *action = Some(SidePanelAction::SetBlendWeight(weight));
        }
    });
}

fn draw_pose_gallery_section(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::section(ui, "Poses", icons::USER, |ui| {
        // Toolbar: save name input + Save button + Reset button.
        let name_id = egui::Id::new("pose_save_name_input");
        let mut save_name: String = ui.memory(|m| m.data.get_temp(name_id).unwrap_or_default());
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut save_name)
                    .hint_text("Pose name…")
                    .desired_width(110.0),
            );
            let can_save = !save_name.trim().is_empty();
            if ui
                .add_enabled(can_save, egui::Button::new("Save"))
                .clicked()
            {
                *action = Some(SidePanelAction::SavePose {
                    name: save_name.trim().to_string(),
                });
                save_name.clear();
            }
            if components::secondary_button(ui, icons::ARROW_COUNTER_CLOCKWISE, "Reset").clicked() {
                *action = Some(SidePanelAction::ResetPose);
            }
        });
        ui.memory_mut(|m| m.data.insert_temp(name_id, save_name));

        ui.add_space(theme::space::S1);

        if status.pose_gallery.is_empty() {
            components::empty_state(
                ui,
                icons::USER,
                "No poses saved. Adjust bone transforms then press Save.",
            );
        } else {
            egui::ScrollArea::vertical()
                .id_salt("pose-gallery")
                .max_height(200.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for row in &status.pose_gallery {
                        ui.horizontal(|ui| {
                            if components::asset_row(ui, None, icons::USER, &row.name, row.active)
                                .clicked()
                            {
                                *action = Some(SidePanelAction::ApplyPose(row.id.clone()));
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(icons::TRASH)
                                            .small()
                                            .color(theme::TOKENS.text_subtle),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                *action = Some(SidePanelAction::DeletePose(row.id.clone()));
                            }
                        });
                    }
                });
        }
    });
}
