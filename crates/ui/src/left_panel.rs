//! The left panel: the sections the current mode lists in
//! [`crate::modes::mode_layout`], drawn in that order as collapsible cards.

use std::path::Path;

use assets::{AssetCategory, AssetMeta};
use avatar::{Expression, Slot};
use egui::{Color32, Context, Margin, RichText, Stroke};

use crate::layout::{draw_validation_summary, EditorCategory, SidePanelAction, SidePanelStatus};
use crate::theme::{radius, size, space, text, TOKENS};
use crate::{components, icons, mode_layout, EditorMode, LeftSection, ModeLayout};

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
        .resizable(true)
        .default_width(size::LEFT_PANEL_DEFAULT)
        .width_range(size::LEFT_PANEL_MIN..=size::LEFT_PANEL_MAX)
        .frame(egui::Frame::none().fill(TOKENS.bg).inner_margin(Margin {
            left: space::S2,
            right: space::S2,
            top: space::S3,
            bottom: 0.0,
        }))
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("side-panel-root")
                .auto_shrink([false, false])
                .show(ui, |ui| {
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
                        ui.add_space(space::S2);
                    }
                    for &section in layout.left_sections {
                        let ctx = SectionCtx {
                            mode: current_mode,
                            layout: &layout,
                            status,
                        };
                        if draw_section(ui, section, &ctx, selected, assets, &mut action) {
                            ui.add_space(space::S2);
                        }
                    }
                    ui.add_space(space::S3);
                });
        });

    action
}

struct SectionCtx<'a> {
    mode: EditorMode,
    layout: &'a ModeLayout,
    status: &'a SidePanelStatus,
}

impl SectionCtx<'_> {
    /// Collapse state is remembered per mode + section.
    fn id(&self, section: LeftSection) -> (EditorMode, LeftSection) {
        (self.mode, section)
    }
}

/// Draws one section; false when the section has nothing to show here.
fn draw_section(
    ui: &mut egui::Ui,
    section: LeftSection,
    cx: &SectionCtx<'_>,
    selected: &mut EditorCategory,
    assets: &[AssetMeta],
    action: &mut Option<SidePanelAction>,
) -> bool {
    let status = cx.status;
    let id = cx.id(section);
    match section {
        LeftSection::Categories => {
            let badge = assets.len().to_string();
            components::collapsible_section(
                ui,
                id,
                "Library",
                icons::STACK,
                Some(&badge),
                true,
                |ui| {
                    category_grid(ui, selected);
                    ui.add_space(space::S2);
                    asset_list(ui, status, assets, action);
                    my_library_group(ui, status, action);
                },
            );
        }
        LeftSection::AssetList => {
            // Shown inside "Library" when the mode also has categories.
            if cx.layout.has_section(LeftSection::Categories) {
                return false;
            }
            let badge = assets.len().to_string();
            components::collapsible_section(
                ui,
                id,
                selected.label(),
                selected.icon(),
                Some(&badge),
                true,
                |ui| {
                    asset_list(ui, status, assets, action);
                    my_library_group(ui, status, action);
                },
            );
        }
        // The assistant is the right-hand panel in every mode.
        LeftSection::AiChat => return false,
        LeftSection::Equipped => {
            let badge = status.equipped_rows.len().to_string();
            components::collapsible_section(
                ui,
                id,
                "Equipped",
                icons::USER,
                status.avatar_mode.then_some(badge.as_str()),
                status.avatar_mode,
                |ui| draw_equipped(ui, status, action),
            );
        }
        LeftSection::Gallery => {
            let badge = status.gallery_rows.len().to_string();
            components::collapsible_section(
                ui,
                id,
                "Saved characters",
                icons::IMAGE,
                Some(&badge),
                false,
                |ui| draw_gallery(ui, status, action),
            );
        }
        LeftSection::Model => {
            let badge = if !status.avatar_mode {
                "static"
            } else if status.is_skinned {
                "skinned"
            } else {
                "avatar"
            };
            components::collapsible_section(
                ui,
                id,
                "Model",
                icons::CUBE,
                Some(badge),
                true,
                |ui| draw_model(ui, status, action),
            );
        }
        LeftSection::MeshEditPanel => {
            let badge = format!("{} vertices", status.mesh_edit_vertex_count);
            components::collapsible_section(
                ui,
                id,
                "Sculpt",
                icons::POLYGON,
                (status.mesh_edit_vertex_count > 0).then_some(badge.as_str()),
                true,
                |ui| draw_mesh_edit(ui, status, action),
            );
        }
        LeftSection::Parts => {
            let moved = status.parts.iter().filter(|p| p.moved).count();
            let badge = match (status.parts.len(), moved) {
                (0, _) => String::new(),
                (n, 0) => format!("{n}"),
                (n, m) => format!("{m} of {n} moved"),
            };
            components::collapsible_section(
                ui,
                id,
                "Parts",
                icons::CUBE,
                (!badge.is_empty()).then_some(badge.as_str()),
                true,
                |ui| draw_parts(ui, status, action),
            );
        }
        LeftSection::PartClips => {
            let badge = status.part_clips.len().to_string();
            components::collapsible_section(
                ui,
                id,
                "Part animations",
                icons::FILM,
                Some(&badge),
                true,
                |ui| draw_part_clips(ui, status, action),
            );
        }
        LeftSection::ProjectPanel => {
            let badge = if status.current_project_path.is_empty() {
                "unsaved".to_string()
            } else {
                file_name(&status.current_project_path).to_string()
            };
            components::collapsible_section(
                ui,
                id,
                "Project",
                icons::FOLDER_OPEN,
                Some(&badge),
                cx.mode == EditorMode::Ai,
                |ui| draw_project(ui, status, action),
            );
        }
        LeftSection::ScriptPanel => {
            components::collapsible_section(
                ui,
                id,
                "Script",
                icons::CODE,
                (!status.script_name.is_empty()).then_some(status.script_name.as_str()),
                false,
                |ui| draw_script(ui, status, action),
            );
        }
        LeftSection::AssetSearch => {
            components::collapsible_section(
                ui,
                id,
                "Search assets",
                icons::MAGNIFYING_GLASS,
                None,
                true,
                |ui| draw_asset_search(ui, status, action),
            );
        }
        LeftSection::ExpressionGallery => {
            components::collapsible_section(
                ui,
                id,
                "Expressions",
                icons::SMILEY,
                None,
                true,
                |ui| draw_expression_gallery(ui, status, action),
            );
        }
        LeftSection::ClipGallery => {
            let badge = status.clip_gallery.len().to_string();
            components::collapsible_section(
                ui,
                id,
                "Bone clips",
                icons::FILM,
                Some(&badge),
                status.has_skeleton || !status.clip_gallery.is_empty(),
                |ui| draw_clip_gallery(ui, status, action),
            );
        }
        LeftSection::ClipTimeline => {
            components::collapsible_section(
                ui,
                id,
                "Timeline",
                icons::SLIDERS,
                None,
                status.active_clip_id.is_some(),
                |ui| draw_clip_timeline(ui, status, action),
            );
        }
        LeftSection::PoseGallery => {
            let badge = status.pose_gallery.len().to_string();
            components::collapsible_section(
                ui,
                id,
                "Poses",
                icons::PERSON_SIMPLE_RUN,
                Some(&badge),
                true,
                |ui| draw_pose_gallery(ui, status, action),
            );
        }
        LeftSection::SkeletonTree => {
            components::collapsible_section(ui, id, "Skeleton", icons::BONE, None, true, |ui| {
                draw_skeleton_tree(ui, status, action)
            });
        }
        LeftSection::Export => {
            components::collapsible_section(
                ui,
                id,
                "Export",
                icons::EXPORT,
                None,
                cx.mode == EditorMode::Export,
                |ui| draw_export(ui, status, action),
            );
        }
        LeftSection::Animation => {
            components::collapsible_section(
                ui,
                id,
                "Model animation",
                icons::PLAY,
                None,
                status.has_animation,
                |ui| draw_model_animation(ui, status, action),
            );
        }
        LeftSection::Expression => {
            components::collapsible_section(
                ui,
                id,
                "Expression",
                icons::SMILEY,
                None,
                status.has_face,
                |ui| draw_expression(ui, status, action),
            );
        }
        LeftSection::Skinning => {
            components::collapsible_section(
                ui,
                id,
                "Skeleton & skinning",
                icons::BONE,
                None,
                false,
                |ui| draw_skinning(ui, status, action),
            );
        }
        LeftSection::Diagnostics => {
            if !status.show_diagnostics {
                return false;
            }
            components::collapsible_section(
                ui,
                id,
                "Diagnostics",
                icons::SLIDERS,
                Some("F3"),
                true,
                |ui| draw_diagnostics(ui, status),
            );
        }
    }
    true
}

// ── Library ──────────────────────────────────────────────────────────────

/// Category chips; they wrap onto as many rows as the width needs.
fn category_grid(ui: &mut egui::Ui, selected: &mut EditorCategory) {
    egui::Frame::none()
        .fill(TOKENS.bg)
        .stroke(Stroke::new(1.0, TOKENS.divider))
        .rounding(radius::LG)
        .inner_margin(Margin::same(2.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
            ui.horizontal_wrapped(|ui| {
                for cat in EditorCategory::ALL {
                    if components::tab(ui, "", cat.label(), *selected == cat).clicked() {
                        *selected = cat;
                    }
                }
            });
        });
}

fn asset_list(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    assets: &[AssetMeta],
    action: &mut Option<SidePanelAction>,
) {
    if assets.is_empty() {
        components::empty_state(ui, icons::IMAGE, "No assets in this category yet.");
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("assets-list")
        .max_height(6.0 * (size::ROW + 2.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for asset in assets {
                let thumb_uri = thumbnail_uri(asset.thumbnail.as_deref());
                let loaded = status.current_mesh_label == asset.display_name
                    || status
                        .equipped_rows
                        .iter()
                        .any(|row| row.display_name == asset.display_name);
                if components::asset_row(
                    ui,
                    thumb_uri.as_deref(),
                    category_icon(asset.category),
                    &asset.display_name,
                    loaded,
                )
                .on_hover_text(format!("Load {}", asset.display_name))
                .clicked()
                {
                    *action = Some(SidePanelAction::LoadAsset(asset.id.clone()));
                }
            }
        });
}

/// "My library": models downloaded or imported by the user (or by an AI
/// client over MCP). Shown under the categories whenever there are any.
fn my_library_group(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    if status.my_library.is_empty() {
        return;
    }
    ui.add_space(space::S2);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icons::FOLDER_OPEN).color(TOKENS.accent));
        ui.label(
            RichText::new("My library")
                .strong()
                .size(text::SMALL + 1.0)
                .color(TOKENS.text),
        );
        components::pill(ui, &status.my_library.len().to_string(), TOKENS.text_muted);
    });
    egui::ScrollArea::vertical()
        .id_salt("my-library-list")
        .max_height(4.0 * (size::ROW + 2.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for asset in &status.my_library {
                let loaded = status.current_mesh_label == asset.display_name;
                if components::asset_row(
                    ui,
                    thumbnail_uri(asset.thumbnail.as_deref()).as_deref(),
                    category_icon(asset.category),
                    &asset.display_name,
                    loaded,
                )
                .on_hover_text(format!("Load {} (from your library)", asset.display_name))
                .clicked()
                {
                    *action = Some(SidePanelAction::LoadAsset(asset.id.clone()));
                }
            }
        });
}

fn draw_equipped(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    if !status.avatar_mode {
        components::empty_state(ui, icons::USER_CIRCLE, "Load a body to start equipping.");
        return;
    }
    if status.equipped_rows.is_empty() {
        components::empty_state(ui, icons::USER, "Nothing equipped.");
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("equipped-list")
        .max_height(5.0 * (size::CONTROL + 4.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for row in &status.equipped_rows {
                ui.horizontal(|ui| {
                    ui.set_height(size::CONTROL);
                    ui.add_sized(
                        egui::vec2(size::LABEL_COLUMN, size::CONTROL),
                        egui::Label::new(
                            RichText::new(row.slot.label())
                                .size(text::SMALL + 1.0)
                                .color(TOKENS.text_muted),
                        ),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let unequip_enabled = row.slot != Slot::Body;
                        if ui
                            .add_enabled_ui(unequip_enabled, |ui| {
                                components::icon_button(ui, icons::X, "Unequip slot")
                            })
                            .inner
                            .clicked()
                        {
                            *action = Some(SidePanelAction::UnequipSlot(row.slot));
                        }
                        let color = Color32::from_rgb(
                            (row.color_srgb[0] * 255.0) as u8,
                            (row.color_srgb[1] * 255.0) as u8,
                            (row.color_srgb[2] * 255.0) as u8,
                        );
                        if row.supports_color {
                            let mut srgb = row.color_srgb;
                            if ui.color_edit_button_rgb(&mut srgb).changed() {
                                *action = Some(SidePanelAction::SetSlotColor(row.slot, srgb));
                            }
                        } else {
                            components::swatch(ui, color, false).on_hover_text("Color locked");
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&row.display_name).color(TOKENS.text),
                                )
                                .truncate(),
                            );
                        });
                    });
                });
            }
        });
}

fn draw_gallery(ui: &mut egui::Ui, status: &SidePanelStatus, action: &mut Option<SidePanelAction>) {
    ui.columns(2, |cols| {
        if cols[0]
            .add_enabled_ui(status.can_save_character, |ui| {
                components::primary_button_wide(ui, icons::FLOPPY_DISK, "Save")
            })
            .inner
            .clicked()
        {
            *action = Some(SidePanelAction::SaveCharacter);
        }
        if components::secondary_button_wide(&mut cols[1], icons::ARROW_CLOCKWISE, "Refresh")
            .clicked()
        {
            *action = Some(SidePanelAction::RefreshGallery);
        }
    });
    if let Some(label) = &status.last_save_label {
        components::hint(ui, label);
    }
    if status.gallery_rows.is_empty() {
        components::empty_state(ui, icons::IMAGE, "No saved characters yet.");
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("gallery-list")
        .max_height(132.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for row in &status.gallery_rows {
                if components::gallery_row(ui, row.thumb_uri.as_deref(), &row.name, &row.updated_at)
                    .clicked()
                {
                    *action = Some(SidePanelAction::LoadCharacter(row.id.clone()));
                }
            }
        });
}

// ── Model, parts, part animations ────────────────────────────────────────

fn draw_model(ui: &mut egui::Ui, status: &SidePanelStatus, action: &mut Option<SidePanelAction>) {
    let name = if status.current_mesh_label.is_empty() {
        "cube (placeholder)"
    } else {
        status.current_mesh_label.as_str()
    };
    ui.horizontal(|ui| {
        ui.set_height(size::CONTROL);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if components::icon_button(
                ui,
                icons::ARROW_COUNTER_CLOCKWISE,
                "Reset: replace the model with the placeholder cube",
            )
            .clicked()
            {
                *action = Some(SidePanelAction::ResetToCube);
            }
            if components::icon_button(ui, icons::FOLDER_OPEN, "Open a .glb model from disk")
                .clicked()
            {
                *action = Some(SidePanelAction::LoadCustomGlb);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(name)
                            .size(text::BODY + 1.0)
                            .color(TOKENS.text),
                    )
                    .truncate(),
                );
            });
        });
    });
}

/// Parts of the loaded model: select one, place it by hand, reset it.
fn draw_parts(ui: &mut egui::Ui, status: &SidePanelStatus, action: &mut Option<SidePanelAction>) {
    if status.parts.is_empty() {
        components::empty_state(ui, icons::CUBE, "Load a GLB model to see its parts.");
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("parts-list")
        .max_height(6.0 * (size::ROW + 1.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for part in &status.parts {
                let selected = status.selected_part.as_deref() == Some(part.name.as_str());
                let tag = if part.moved {
                    Some(("moved", TOKENS.warning))
                } else if part.segment {
                    Some(("split", TOKENS.text_subtle))
                } else {
                    None
                };
                // The tree: children are indented under the part they ride on.
                let indent = 12.0 * part.depth.min(6) as f32;
                let response = ui
                    .horizontal(|ui| {
                        ui.add_space(indent);
                        ui.add_enabled_ui(part.movable, |ui| {
                            let icon = if part.depth > 0 {
                                icons::ARROW_ELBOW_DOWN_RIGHT
                            } else {
                                icons::CUBE
                            };
                            components::item_row(ui, icon, &part.name, tag, selected)
                        })
                        .inner
                    })
                    .inner;
                let response = if part.movable {
                    response.on_hover_text(if selected {
                        "Click to deselect"
                    } else {
                        "Select to move, rotate or scale"
                    })
                } else {
                    response.on_disabled_hover_text("Skinned parts follow the skeleton")
                };
                if response.clicked() {
                    *action = Some(SidePanelAction::SelectPart(if selected {
                        None
                    } else {
                        Some(part.name.clone())
                    }));
                }
            }
        });

    if let Some(part) = status
        .selected_part
        .as_ref()
        .and_then(|name| status.parts.iter().find(|p| p.name == *name))
    {
        ui.add_space(space::S2);
        components::card(ui, TOKENS.bg, TOKENS.divider, |ui| {
            if part.segment {
                draw_segment_header(ui, part);
            } else {
                draw_part_editor(ui, part, action);
            }
            ui.add_space(space::S1);
            draw_pivot_editor(ui, part, action);
        });
    } else {
        components::hint(
            ui,
            "Select a part to edit it; its vertices light up in the viewport.",
        );
    }
    if status.parts.iter().any(|p| p.moved) {
        ui.add_space(space::S1);
        if components::secondary_button_wide(ui, icons::ARROW_COUNTER_CLOCKWISE, "Reset all parts")
            .on_hover_text("Put every part back where the file has it")
            .clicked()
        {
            *action = Some(SidePanelAction::ResetPart(None));
        }
    }
}

/// A segmented part: name, parent, size (it moves only through clips).
fn draw_segment_header(ui: &mut egui::Ui, part: &crate::layout::PartRow) {
    ui.add(
        egui::Label::new(
            RichText::new(&part.name)
                .size(text::BODY)
                .strong()
                .color(TOKENS.text),
        )
        .truncate(),
    );
    ui.label(
        RichText::new(format!(
            "rides on {} · {} vertices · {:.2} × {:.2} × {:.2}",
            part.parent.as_deref().unwrap_or("nothing"),
            part.vertex_count,
            part.size[0],
            part.size[1],
            part.size[2]
        ))
        .size(text::SMALL)
        .color(TOKENS.text_subtle),
    );
}

/// The point the part rotates about (its hinge), editable; segmented parts
/// can also be merged back.
fn draw_pivot_editor(
    ui: &mut egui::Ui,
    part: &crate::layout::PartRow,
    action: &mut Option<SidePanelAction>,
) {
    let id = egui::Id::new(("part-pivot", part.name.as_str()));
    // (draft, value the draft started from)
    let mut draft: ([f32; 3], [f32; 3]) = ui
        .memory(|m| m.data.get_temp(id))
        .unwrap_or((part.pivot, part.pivot));
    if draft.1 != part.pivot {
        draft = (part.pivot, part.pivot);
    }
    components::vec3_row(
        ui,
        "Pivot",
        &mut draft.0,
        0.005,
        2,
        -10_000.0..=10_000.0,
        [true; 3],
    );
    let changed = draft.0 != part.pivot;
    ui.columns(2, |cols| {
        if cols[0]
            .add_enabled_ui(changed, |ui| {
                components::primary_button_wide(ui, "", "Set pivot")
            })
            .inner
            .on_hover_text("The point this part rotates about (a hinge or joint)")
            .clicked()
        {
            *action = Some(SidePanelAction::SetPartPivot {
                part: part.name.clone(),
                pivot: draft.0,
            });
        }
        if part.segment
            && cols[1]
                .add(egui::Button::new("Merge back").min_size(egui::vec2(0.0, size::CONTROL)))
                .on_hover_text("Fold this part (and parts riding on it) back into its source")
                .clicked()
        {
            *action = Some(SidePanelAction::MergePart(part.name.clone()));
        }
    });
    ui.memory_mut(|m| m.data.insert_temp(id, draft));
}

fn draw_part_editor(
    ui: &mut egui::Ui,
    part: &crate::layout::PartRow,
    action: &mut Option<SidePanelAction>,
) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!(
                    "{:.2} × {:.2} × {:.2}",
                    part.size[0], part.size[1], part.size[2]
                ))
                .size(text::SMALL)
                .color(TOKENS.text_subtle),
            )
            .on_hover_text("Size (model units)");
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(&part.name)
                            .size(text::BODY)
                            .strong()
                            .color(TOKENS.text),
                    )
                    .truncate(),
                );
            });
        });
    });
    ui.add_space(space::S1);
    // Edits are kept in egui memory until "Apply", so dragging a value
    // doesn't flood the undo stack.
    let id = egui::Id::new(("part-edit", part.name.as_str()));
    type Draft = ([f32; 3], [f32; 3], f32, [f32; 3], [f32; 3], f32);
    let current: Draft = (
        part.center,
        part.rotation_degrees,
        part.scale,
        part.center,
        part.rotation_degrees,
        part.scale,
    );
    let mut draft: Draft = ui.memory(|m| m.data.get_temp(id)).unwrap_or(current);
    // The part changed underneath (undo, AI, reset): start over.
    if (draft.3, draft.4, draft.5) != (current.3, current.4, current.5) {
        draft = current;
    }
    components::vec3_row(
        ui,
        "Centre",
        &mut draft.0,
        0.01,
        2,
        -10_000.0..=10_000.0,
        [true; 3],
    );
    components::vec3_row(
        ui,
        "Rotate °",
        &mut draft.1,
        1.0,
        1,
        -10_000.0..=10_000.0,
        [true; 3],
    );
    components::labeled_row(ui, "Scale", |ui| {
        let width = ui.available_width();
        ui.add_sized(
            egui::vec2(width, size::CONTROL),
            egui::DragValue::new(&mut draft.2)
                .speed(0.01)
                .range(0.01..=100.0)
                .fixed_decimals(3),
        );
    });
    let changed =
        draft.0 != part.center || draft.1 != part.rotation_degrees || draft.2 != part.scale;
    ui.add_space(space::S1);
    ui.columns(3, |cols| {
        if cols[0]
            .add_enabled_ui(changed, |ui| {
                components::primary_button_wide(ui, "", "Apply")
            })
            .inner
            .clicked()
        {
            *action = Some(SidePanelAction::PlacePart {
                part: part.name.clone(),
                center: (draft.0 != part.center).then_some(draft.0),
                rotation_degrees: (draft.1 != part.rotation_degrees).then_some(draft.1),
                scale: (draft.2 != part.scale).then_some(draft.2),
            });
        }
        if cols[1]
            .add_enabled_ui(changed, |ui| {
                components::secondary_button_wide(ui, "", "Revert")
            })
            .inner
            .on_hover_text("Discard the values you typed")
            .clicked()
        {
            draft = current;
        }
        if cols[2]
            .add_enabled_ui(part.moved, |ui| {
                components::secondary_button_wide(ui, "", "Reset")
            })
            .inner
            .on_hover_text("Put this part back where the file has it")
            .clicked()
        {
            *action = Some(SidePanelAction::ResetPart(Some(part.name.clone())));
        }
    });
    ui.memory_mut(|m| m.data.insert_temp(id, draft));
}

/// Part animation clips with play / stop / delete.
fn draw_part_clips(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    if status.part_clips.is_empty() {
        components::empty_state(
            ui,
            icons::FILM,
            "No part animations yet. Ask the assistant, e.g. \"make it fly\".",
        );
        return;
    }
    ui.spacing_mut().item_spacing.y = 1.0;
    for clip in &status.part_clips {
        let tag = if clip.playing {
            "playing".to_string()
        } else {
            format!(
                "{:.1}s{}",
                clip.duration_seconds,
                if clip.looping { " · loop" } else { "" }
            )
        };
        let tag_color = if clip.playing {
            TOKENS.success
        } else {
            TOKENS.text_subtle
        };
        let (row, _) = components::row_with_actions(
            ui,
            icons::FILM,
            &clip.name,
            Some((&tag, tag_color)),
            clip.playing,
            2,
            |ui| {
                if components::icon_button(ui, icons::TRASH, "Delete clip").clicked() {
                    *action = Some(SidePanelAction::DeletePartClip(clip.id.clone()));
                }
                if clip.playing {
                    if components::icon_button(ui, icons::STOP, "Stop").clicked() {
                        *action = Some(SidePanelAction::StopPartClip);
                    }
                } else if components::icon_button(ui, icons::PLAY, "Play").clicked() {
                    *action = Some(SidePanelAction::PlayPartClip(clip.id.clone()));
                }
            },
        );
        if row
            .on_hover_text(if clip.playing {
                "Click to stop"
            } else {
                "Click to play"
            })
            .clicked()
        {
            *action = Some(if clip.playing {
                SidePanelAction::StopPartClip
            } else {
                SidePanelAction::PlayPartClip(clip.id.clone())
            });
        }
    }
    if status.part_clip_playing {
        ui.add_space(space::S1);
        components::hint(ui, "Stop the animation to edit vertices.");
    }
}

// ── Mesh edit ────────────────────────────────────────────────────────────

fn draw_mesh_edit(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    if status.mesh_edit_vertex_count == 0 {
        components::hint(ui, "Load a model to sculpt its mesh.");
    } else {
        match status.mesh_edit_selected {
            Some(idx) => {
                ui.label(RichText::new(format!("Selected: vertex #{idx}")).color(TOKENS.text));
            }
            None => components::hint(ui, "Click a vertex dot in the viewport to select it."),
        }
        ui.add_space(space::S1);
        components::labeled_row(ui, "Brush", |ui| {
            ui.spacing_mut().slider_width = (ui.available_width() - 64.0).max(60.0);
            let mut frac = status.mesh_edit_brush_frac;
            if ui
                .add(egui::Slider::new(&mut frac, 0.0..=0.6).fixed_decimals(2))
                .on_hover_text("Brush radius (0 = single vertex)")
                .changed()
            {
                *action = Some(SidePanelAction::SetMeshBrushRadius(frac));
            }
        });
        components::hint(
            ui,
            if status.mesh_edit_brush_frac > 0.0 {
                "Drag a vertex: the surrounding region follows (push out = fatter). Ctrl+Z to undo."
            } else {
                "Drag a vertex to reshape. Raise the brush to sculpt regions. Ctrl+Z to undo."
            },
        );
    }

    // AI generation (secondary, collapsed; it REPLACES the model).
    ui.add_space(space::S1);
    egui::CollapsingHeader::new(
        RichText::new("AI generate (replaces model)")
            .size(text::SMALL + 1.0)
            .color(TOKENS.text_muted),
    )
    .id_salt("mesh-ai-gen")
    .show(ui, |ui| {
        if !status.mesh_gen_character.is_empty() {
            components::hint(
                ui,
                format!(
                    "Detected: {} ({} parts)",
                    status.mesh_gen_character, status.mesh_gen_part_count
                ),
            );
        }
        ui.add_enabled_ui(!status.mesh_gen_loading, |ui| {
            if components::secondary_button_wide(
                ui,
                icons::MAGIC_WAND,
                if status.mesh_gen_loading {
                    "Generating…"
                } else {
                    "Generate low-poly proxy"
                },
            )
            .clicked()
            {
                *action = Some(SidePanelAction::GenerateMeshFromModel(None));
            }
            let mut refine = status.mesh_gen_refine_text.clone();
            let resp = ui.add(
                egui::TextEdit::singleline(&mut refine)
                    .hint_text(components::placeholder("refine: e.g. make the tail longer"))
                    .desired_width(f32::INFINITY)
                    .margin(egui::vec2(8.0, 5.0)),
            );
            if resp.changed() {
                *action = Some(SidePanelAction::SetMeshGenRefineText(refine.clone()));
            }
            if ui
                .add_enabled_ui(!refine.trim().is_empty(), |ui| {
                    components::secondary_button(ui, "", "Refine")
                })
                .inner
                .clicked()
            {
                *action = Some(SidePanelAction::GenerateMeshFromModel(Some(refine)));
            }
        });
    });
}

// ── Project, script, export ──────────────────────────────────────────────

fn file_name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
}

fn draw_project(ui: &mut egui::Ui, status: &SidePanelStatus, action: &mut Option<SidePanelAction>) {
    if status.current_project_path.is_empty() {
        components::hint(ui, "Not saved yet. Save writes an .openstage.json project.");
    } else {
        let folder = Path::new(&status.current_project_path)
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("");
        ui.add(
            egui::Label::new(
                RichText::new(format!("Saved in folder \"{folder}\""))
                    .size(text::SMALL)
                    .color(TOKENS.text_subtle),
            )
            .truncate(),
        )
        .on_hover_text(&status.current_project_path);
    }
    ui.add_space(space::S1);
    ui.columns(2, |cols| {
        if components::primary_button_wide(&mut cols[0], icons::FLOPPY_DISK, "Save").clicked() {
            *action = Some(SidePanelAction::SaveProject);
        }
        if components::secondary_button_wide(&mut cols[1], icons::FLOPPY_DISK, "Save As…").clicked()
        {
            *action = Some(SidePanelAction::SaveProjectAs(String::new()));
        }
    });
    ui.columns(2, |cols| {
        if components::secondary_button_wide(&mut cols[0], icons::FILE, "New").clicked() {
            *action = Some(SidePanelAction::NewProject);
        }
        if components::secondary_button_wide(&mut cols[1], icons::FOLDER_OPEN, "Open…").clicked()
        {
            // Dispatch with empty path — the app resolves via a file dialog.
            *action = Some(SidePanelAction::OpenProject(String::new()));
        }
    });

    if !status.recent_projects.is_empty() {
        ui.add_space(space::S1);
        components::subheader(ui, "Recent");
        egui::ScrollArea::vertical()
            .id_salt("recent-projects")
            .max_height(3.0 * (size::ROW + 1.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for path in &status.recent_projects {
                    if components::item_row(ui, icons::FILE, file_name(path), None, false)
                        .on_hover_text(path)
                        .clicked()
                    {
                        *action = Some(SidePanelAction::OpenProject(path.clone()));
                    }
                }
            });
    }
}

fn draw_script(ui: &mut egui::Ui, status: &SidePanelStatus, action: &mut Option<SidePanelAction>) {
    let path_id = egui::Id::new("script_path_input");
    let mut path: String = ui.memory(|m| m.data.get_temp(path_id).unwrap_or_default());
    // Button first (right-to-left) so the path field takes what is left.
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), size::CONTROL),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            if components::secondary_button(ui, icons::FOLDER_OPEN, "Load").clicked() {
                *action = Some(SidePanelAction::LoadScript(path.clone()));
            }
            ui.add(
                egui::TextEdit::singleline(&mut path)
                    .hint_text(components::placeholder("path/to/script.json"))
                    .desired_width(f32::INFINITY)
                    .margin(egui::vec2(8.0, 5.0)),
            );
        },
    );
    ui.memory_mut(|m| m.data.insert_temp(path_id, path));

    if !status.script_name.is_empty() {
        ui.add_space(space::S1);
        ui.label(
            RichText::new(format!(
                "{} ({} steps)",
                status.script_name, status.script_step_count
            ))
            .color(TOKENS.text),
        );
        ui.columns(2, |cols| {
            if components::secondary_button_wide(&mut cols[0], icons::EYE, "Dry-run").clicked() {
                *action = Some(SidePanelAction::DryRunScript);
            }
            if components::primary_button_wide(&mut cols[1], icons::PLAY, "Execute").clicked() {
                *action = Some(SidePanelAction::ExecuteScript);
            }
        });
    } else {
        components::hint(ui, "No script loaded. Enter a path and press Load.");
    }

    ui.add_space(space::S1);
    if components::secondary_button_wide(ui, icons::FILE_ARROW_DOWN, "Export history as script")
        .clicked()
    {
        *action = Some(SidePanelAction::ExportHistoryAsScript);
    }

    if !status.script_run_results.is_empty() {
        ui.add_space(space::S1);
        let label = if status.script_last_dry_run {
            "Dry-run results"
        } else {
            "Run results"
        };
        ui.label(
            RichText::new(format!("{label}: {}", status.script_run_summary))
                .size(text::SMALL + 1.0)
                .color(if status.script_run_summary.contains("FAILED") {
                    TOKENS.error
                } else {
                    TOKENS.success
                }),
        );
        egui::ScrollArea::vertical()
            .id_salt("script-results")
            .max_height(140.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for row in &status.script_run_results {
                    ui.horizontal_wrapped(|ui| {
                        let (icon, color) = if row.success {
                            (icons::CHECK, TOKENS.success)
                        } else {
                            (icons::WARNING, TOKENS.error)
                        };
                        ui.label(RichText::new(icon).color(color));
                        ui.label(
                            RichText::new(format!("{}. {}", row.step_index + 1, row.command_name))
                                .size(text::SMALL + 1.0)
                                .color(TOKENS.text),
                        );
                        if !row.note.is_empty() {
                            ui.label(
                                RichText::new(&row.note)
                                    .size(text::SMALL)
                                    .color(TOKENS.text_subtle),
                            );
                        }
                    });
                }
            });
    }
}

fn draw_export(ui: &mut egui::Ui, status: &SidePanelStatus, action: &mut Option<SidePanelAction>) {
    components::labeled_row(ui, "PNG size", |ui| {
        let mut size_px = status.export_size.max(512);
        egui::ComboBox::from_id_salt("png-size")
            .width(ui.available_width() - 4.0)
            .selected_text(format!("{size_px} px"))
            .show_ui(ui, |ui| {
                for candidate in [512, 1024, 2048] {
                    if ui
                        .selectable_value(&mut size_px, candidate, format!("{candidate} px"))
                        .changed()
                    {
                        *action = Some(SidePanelAction::SetExportSize(candidate));
                    }
                }
            });
    });
    components::labeled_row(ui, "View", |ui| {
        let mut portrait = status.export_portrait;
        egui::ComboBox::from_id_salt("png-view")
            .width(ui.available_width() - 4.0)
            .selected_text(if portrait { "Portrait" } else { "Full body" })
            .show_ui(ui, |ui| {
                if ui
                    .selectable_value(&mut portrait, false, "Full body")
                    .changed()
                {
                    *action = Some(SidePanelAction::SetExportPortrait(false));
                }
                if ui
                    .selectable_value(&mut portrait, true, "Portrait")
                    .changed()
                {
                    *action = Some(SidePanelAction::SetExportPortrait(true));
                }
            });
    });
    let mut transparent = status.export_transparent;
    if ui
        .checkbox(&mut transparent, "Transparent background")
        .changed()
    {
        *action = Some(SidePanelAction::SetExportTransparent(transparent));
    }
    ui.add_space(space::S1);
    if components::primary_button_wide(ui, icons::CUBE, "Export model (GLB)…")
        .on_hover_text("Write the model, with your edits and part animations, to a .glb")
        .clicked()
    {
        *action = Some(SidePanelAction::ExportGlb);
    }
    ui.columns(2, |cols| {
        if components::secondary_button_wide(&mut cols[0], icons::IMAGE, "PNG").clicked() {
            *action = Some(SidePanelAction::ExportPng);
        }
        if components::secondary_button_wide(&mut cols[1], icons::FILM, "GIF").clicked() {
            *action = Some(SidePanelAction::ExportGif);
        }
    });
    if let Some(label) = &status.last_export_label {
        components::hint(ui, label);
    }
}

// ── Avatar sections ──────────────────────────────────────────────────────

fn draw_model_animation(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    if !status.has_animation {
        components::empty_state(ui, icons::PLAY, "This model has no animation.");
        return;
    }
    if !status.animation_label.is_empty() {
        ui.label(RichText::new(&status.animation_label).color(TOKENS.text));
    }
    ui.horizontal(|ui| {
        let mut playing = status.animation_playing;
        if ui.checkbox(&mut playing, "Play").changed() {
            *action = Some(SidePanelAction::SetAnimationPlaying(playing));
        }
        let mut looping = status.animation_looping;
        if ui.checkbox(&mut looping, "Loop").changed() {
            *action = Some(SidePanelAction::SetAnimationLooping(looping));
        }
    });
    components::labeled_row(ui, "Time", |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 64.0).max(60.0);
        let mut time = status.animation_time;
        let duration = status.animation_duration.max(0.0);
        if ui
            .add(egui::Slider::new(&mut time, 0.0..=duration).show_value(true))
            .changed()
        {
            *action = Some(SidePanelAction::SeekAnimation(time));
        }
    });
}

fn draw_expression(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    if !status.has_face {
        components::hint(ui, "This model has no face to animate.");
    }
    ui.add_enabled_ui(status.has_face, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
            for expr in Expression::ALL {
                let selected = status.current_expression == expr;
                if components::tab(ui, "", expr.label(), selected).clicked() {
                    *action = Some(SidePanelAction::SetExpression(expr));
                }
            }
        });
    });
}

fn draw_skinning(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::field_row(
        ui,
        "Mesh",
        if status.is_skinned {
            "Skinned"
        } else {
            "Static"
        },
    );
    components::field_row(
        ui,
        "Skeleton",
        if status.skeleton_label.is_empty() {
            "None"
        } else {
            status.skeleton_label.as_str()
        },
    );
    let mut debug_pose = status.debug_pose;
    if ui
        .add_enabled(
            status.is_skinned && status.has_skeleton && !status.has_animation,
            egui::Checkbox::new(&mut debug_pose, "Debug pose"),
        )
        .changed()
    {
        *action = Some(SidePanelAction::SetDebugPose(debug_pose));
    }
    let mut show_skeleton = status.show_skeleton;
    if ui
        .add_enabled(
            status.has_skeleton,
            egui::Checkbox::new(&mut show_skeleton, "Show skeleton"),
        )
        .changed()
    {
        *action = Some(SidePanelAction::SetShowSkeleton(show_skeleton));
    }
    for warning in status.skeleton_warnings.iter().take(3) {
        ui.label(
            RichText::new(warning)
                .size(text::SMALL)
                .color(TOKENS.warning),
        );
    }
}

fn draw_diagnostics(ui: &mut egui::Ui, status: &SidePanelStatus) {
    let d = &status.diagnostics;
    components::field_row(
        ui,
        "FPS",
        &format!("{:.1} avg / {:.1} now", d.average_fps, d.current_fps),
    );
    components::field_row(
        ui,
        "Frame",
        &format!(
            "{:.2} ms last / {:.2} ms p95",
            d.last_frame_ms, d.p95_frame_ms
        ),
    );
    components::field_row(
        ui,
        "Passes",
        &format!(
            "egui {:.2}, tess {:.2}, pose {:.2}",
            d.egui_ms, d.tessellate_ms, d.pose_ms
        ),
    );
    components::field_row(
        ui,
        "Render",
        &format!(
            "build {:.2}, submit {:.2}",
            d.scene_build_ms, d.render_submit_ms
        ),
    );
    components::field_row(
        ui,
        "GPU",
        &match d.gpu_ms {
            Some(ms) => format!("{ms:.2} ms"),
            None => "unavailable".to_string(),
        },
    );
    components::field_row(
        ui,
        "Scene",
        &format!("{} inst, {} samples", d.instance_count, d.sample_count),
    );
    components::field_row(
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
    components::field_row(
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
}

// ── Rig / pose / clips / expressions / asset search ──────────────────────

fn draw_skeleton_tree(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    draw_validation_summary(ui, status.skeleton_validation.as_ref());
    ui.add_space(space::S1);
    if status.skeleton_tree.is_empty() {
        components::empty_state(ui, icons::BONE, "Load a rigged avatar to inspect bones.");
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("skeleton-tree")
        .max_height(260.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for node in &status.skeleton_tree {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.add_space(node.depth as f32 * 10.0);
                    if node.has_children {
                        let caret = if node.collapsed {
                            icons::CARET_RIGHT
                        } else {
                            icons::CARET_DOWN
                        };
                        if components::icon_button(ui, caret, "Expand / collapse").clicked() {
                            *action = Some(SidePanelAction::ToggleBoneCollapsed(node.id.clone()));
                        }
                    } else {
                        ui.add_space(size::ICON_BUTTON);
                    }
                    let icon = if node.is_attachment {
                        icons::SPARKLE
                    } else {
                        icons::BONE
                    };
                    if components::item_row(
                        ui,
                        icon,
                        &node.name,
                        None,
                        status.inspector.active.as_deref() == Some(node.id.as_str()),
                    )
                    .clicked()
                    {
                        *action = Some(SidePanelAction::SelectObject(node.id.clone()));
                    }
                });
            }
        });
}

fn draw_clip_gallery(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    // "New clip" form.
    let name_id = egui::Id::new("clip_create_name_input");
    let fps_id = egui::Id::new("clip_create_fps");
    let frames_id = egui::Id::new("clip_create_frames");
    let loop_id = egui::Id::new("clip_create_loop");
    let mut new_name: String = ui.memory(|m| m.data.get_temp(name_id).unwrap_or_default());
    let mut new_fps: u32 = ui.memory(|m| m.data.get_temp(fps_id).unwrap_or(30u32));
    let mut new_frames: u32 = ui.memory(|m| m.data.get_temp(frames_id).unwrap_or(60u32));
    let mut new_loop: bool = ui.memory(|m| m.data.get_temp(loop_id).unwrap_or(true));

    ui.add(
        egui::TextEdit::singleline(&mut new_name)
            .hint_text(components::placeholder("New clip name…"))
            .desired_width(f32::INFINITY)
            .margin(egui::vec2(8.0, 5.0)),
    );
    ui.horizontal(|ui| {
        ui.add(
            egui::DragValue::new(&mut new_fps)
                .range(1..=120)
                .suffix(" fps"),
        );
        ui.add(
            egui::DragValue::new(&mut new_frames)
                .range(1..=3600)
                .suffix(" frames"),
        );
        ui.checkbox(&mut new_loop, "Loop");
    });
    let can_create = !new_name.trim().is_empty();
    if ui
        .add_enabled_ui(can_create, |ui| {
            components::secondary_button_wide(ui, icons::PLUS, "Create clip")
        })
        .inner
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

    ui.memory_mut(|m| m.data.insert_temp(name_id, new_name));
    ui.memory_mut(|m| m.data.insert_temp(fps_id, new_fps));
    ui.memory_mut(|m| m.data.insert_temp(frames_id, new_frames));
    ui.memory_mut(|m| m.data.insert_temp(loop_id, new_loop));

    ui.add_space(space::S1);

    if status.clip_gallery.is_empty() {
        components::hint(
            ui,
            "No bone clips yet (rigged models). Name one above and press Create.",
        );
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("clip-gallery")
        .max_height(160.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for row in &status.clip_gallery {
                let tag = format!("{}fps {}fr", row.fps, row.duration_frames);
                let (resp, _) = components::row_with_actions(
                    ui,
                    icons::FILM,
                    &row.name,
                    Some((&tag, TOKENS.text_subtle)),
                    row.active,
                    1,
                    |ui| {
                        if components::icon_button(ui, icons::TRASH, "Delete clip").clicked() {
                            *action = Some(SidePanelAction::DeleteClip(row.id.clone()));
                        }
                    },
                );
                if resp.clicked() {
                    *action = Some(SidePanelAction::ApplyClip(row.id.clone()));
                }
            }
        });
}

fn draw_clip_timeline(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    let Some(active_clip) = status
        .clip_gallery
        .iter()
        .find(|r| Some(r.id.as_str()) == status.active_clip_id.as_deref())
    else {
        components::hint(ui, "No bone clip active. Pick one under Bone clips.");
        return;
    };

    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Frame")
                .size(text::SMALL + 1.0)
                .color(TOKENS.text_muted),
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
            .size(text::SMALL)
            .color(TOKENS.text_subtle),
        );
    });
    ui.add_space(space::S1);

    if status.timeline_tracks.is_empty() {
        components::hint(
            ui,
            "No keyframes yet. Select a bone and press '+' to insert one.",
        );
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("clip-timeline")
        .max_height(200.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for track in &status.timeline_tracks {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(&track.display_name)
                            .size(text::SMALL + 1.0)
                            .color(TOKENS.text),
                    );
                    for &f in &track.keyframe_frames {
                        let chip = ui.small_button(format!("f:{f}"));
                        if chip.clicked() {
                            *action = Some(SidePanelAction::SeekToFrame(f));
                        }
                        chip.context_menu(|ui| {
                            if ui.button("Delete").clicked() {
                                *action = Some(SidePanelAction::DeleteKeyframe {
                                    clip_id: status.active_clip_id.clone().unwrap_or_default(),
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

fn draw_asset_search(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    let mut query = status.asset_search_query.clone();
    let resp = ui.add(
        egui::TextEdit::singleline(&mut query)
            .hint_text(components::placeholder(format!(
                "{}  Search by name, tag, id…",
                icons::MAGNIFYING_GLASS
            )))
            .desired_width(f32::INFINITY)
            .margin(egui::vec2(8.0, 5.0)),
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
        components::hint(ui, "Type above to search all assets.");
        return;
    }

    ui.add_space(space::S1);
    if status.asset_search_results.is_empty() {
        components::empty_state(ui, icons::IMAGE, "No matching assets.");
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("asset-search-results")
        .max_height(200.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for row in &status.asset_search_results {
                let tag = (!row.top_reason.is_empty())
                    .then_some((row.top_reason.as_str(), TOKENS.text_subtle));
                if components::item_row(ui, icons::IMAGE, &row.display_name, tag, false).clicked() {
                    *action = Some(SidePanelAction::LoadAsset(row.id.clone()));
                }
            }
        });
}

fn draw_expression_gallery(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    if status.expression_gallery.is_empty() {
        components::empty_state(ui, icons::SMILEY, "No expression presets available.");
    } else {
        ui.spacing_mut().item_spacing.y = 1.0;
        for row in &status.expression_gallery {
            if components::item_row(ui, icons::SMILEY, &row.label, None, row.active).clicked() {
                *action = Some(SidePanelAction::ApplyExpressionPreset(row.id.clone()));
            }
        }
    }
    ui.add_space(space::S1);
    components::labeled_row(ui, "Blend", |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 64.0).max(60.0);
        let mut weight = status.expression_blend_weight;
        if ui
            .add(
                egui::Slider::new(&mut weight, 0.0..=1.0)
                    .show_value(true)
                    .fixed_decimals(2),
            )
            .changed()
        {
            *action = Some(SidePanelAction::SetBlendWeight(weight));
        }
    });
}

fn draw_pose_gallery(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    let name_id = egui::Id::new("pose_save_name_input");
    let mut save_name: String = ui.memory(|m| m.data.get_temp(name_id).unwrap_or_default());
    // Buttons first (right-to-left) so the name field takes what is left.
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), size::CONTROL),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            if components::icon_button(ui, icons::ARROW_COUNTER_CLOCKWISE, "Reset pose").clicked() {
                *action = Some(SidePanelAction::ResetPose);
            }
            let can_save = !save_name.trim().is_empty();
            if ui
                .add_enabled_ui(can_save, |ui| {
                    components::secondary_button(ui, icons::FLOPPY_DISK, "Save")
                })
                .inner
                .clicked()
            {
                *action = Some(SidePanelAction::SavePose {
                    name: save_name.trim().to_string(),
                });
                save_name.clear();
            }
            ui.add(
                egui::TextEdit::singleline(&mut save_name)
                    .hint_text(components::placeholder("Pose name…"))
                    .desired_width(f32::INFINITY)
                    .margin(egui::vec2(8.0, 5.0)),
            );
        },
    );
    ui.memory_mut(|m| m.data.insert_temp(name_id, save_name));

    ui.add_space(space::S1);

    if status.pose_gallery.is_empty() {
        components::hint(
            ui,
            "No poses saved. Adjust bone transforms, then name the pose and press Save.",
        );
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("pose-gallery")
        .max_height(200.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for row in &status.pose_gallery {
                let (resp, _) = components::row_with_actions(
                    ui,
                    icons::PERSON_SIMPLE_RUN,
                    &row.name,
                    None,
                    row.active,
                    1,
                    |ui| {
                        if components::icon_button(ui, icons::TRASH, "Delete pose").clicked() {
                            *action = Some(SidePanelAction::DeletePose(row.id.clone()));
                        }
                    },
                );
                if resp.clicked() {
                    *action = Some(SidePanelAction::ApplyPose(row.id.clone()));
                }
            }
        });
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
        AssetCategory::Animation | AssetCategory::Pose => icons::FILM,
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
