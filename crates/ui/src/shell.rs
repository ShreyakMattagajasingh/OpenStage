//! The editor screen: top bar, left panel, right panel (assistant +
//! inspector), status bar, and the free space left for the 3D viewport.
//!
//! ```text
//! ┌ top bar: brand │ modes (+ More) ··· Open │ Undo Redo │ Project Save Export │ Assistant ┐
//! ├ left panel ┬──────── 3D viewport ────────┬ right panel ───────────────────┤
//! │ mode       │                             │ [Assistant] [Inspector]   ✕   │
//! │ sections   │                             │ account / chat / composer     │
//! ├────────────┴─────────────────────────────┴───────────────────────────────┤
//! └ status bar: project · model · last error ··················· last export ┘
//! ```

use assets::AssetMeta;
use egui::{Align, Align2, Context, FontId, Frame, Id, Layout, Margin, RichText, Stroke};

use crate::layout::{EditorCategory, SidePanelAction, SidePanelStatus};
use crate::theme::{radius, size, space, text, TOKENS};
use crate::{components, icons, mode_layout, EditorMode, LeftSection};

/// What one editor frame produced.
#[derive(Debug, Clone)]
pub struct EditorFrame {
    /// The action the user triggered this frame, if any.
    pub action: Option<SidePanelAction>,
    /// The space left between the panels, in logical points. The app draws
    /// the 3D scene here.
    pub viewport: egui::Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RightTab {
    Assistant,
    Inspector,
}

/// Right-panel state kept in egui memory.
#[derive(Debug, Clone, Copy)]
struct ShellState {
    right_open: bool,
    tab: RightTab,
    last_mode: Option<EditorMode>,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            right_open: true,
            tab: RightTab::Assistant,
            last_mode: None,
        }
    }
}

impl ShellState {
    fn id() -> Id {
        Id::new("avatar_studio.shell_state")
    }

    fn load(ctx: &Context) -> Self {
        ctx.data(|d| d.get_temp(Self::id())).unwrap_or_default()
    }

    fn store(self, ctx: &Context) {
        ctx.data_mut(|d| d.insert_temp(Self::id(), self));
    }

    /// Entering a mode brings up the panel it is about: the assistant for
    /// AI mode, the inspector for the transform/rig modes.
    fn enter_mode(&mut self, mode: EditorMode, inspector_available: bool) {
        if self.last_mode == Some(mode) {
            return;
        }
        self.last_mode = Some(mode);
        if mode_layout(mode).has_section(LeftSection::AiChat) {
            self.right_open = true;
            self.tab = RightTab::Assistant;
        } else if inspector_available
            && matches!(
                mode,
                EditorMode::Object | EditorMode::Rig | EditorMode::Pose
            )
        {
            self.right_open = true;
            self.tab = RightTab::Inspector;
        }
    }
}

/// True when the right panel shows the assistant (also before the first
/// frame, when it opens by default).
pub fn assistant_visible(ctx: &Context) -> bool {
    let shell = ShellState::load(ctx);
    shell.right_open && shell.tab == RightTab::Assistant
}

/// Draw the whole editor chrome. Call once per frame; draw the 3D scene in
/// the returned [`EditorFrame::viewport`].
pub fn draw_editor(
    ctx: &Context,
    selected: &mut EditorCategory,
    mode: EditorMode,
    status: &SidePanelStatus,
    assets: &[AssetMeta],
) -> EditorFrame {
    let mut shell = ShellState::load(ctx);
    shell.enter_mode(mode, status.inspector_visible);
    if !status.inspector_visible {
        shell.tab = RightTab::Assistant;
    }

    let top = draw_top_bar(ctx, mode, status, &mut shell);
    let bottom = draw_status_bar(ctx, status);
    let left = crate::left_panel::draw_side_panel(ctx, selected, mode, status, assets);
    let right = if shell.right_open {
        draw_right_panel(ctx, status, &mut shell)
    } else {
        None
    };
    shell.store(ctx);

    let viewport = ctx.available_rect();
    draw_viewport_overlay(ctx, viewport, mode, status);
    EditorFrame {
        action: right.or(left).or(top).or(bottom),
        viewport,
    }
}

// ── Top bar ──────────────────────────────────────────────────────────────

fn draw_top_bar(
    ctx: &Context,
    mode: EditorMode,
    status: &SidePanelStatus,
    shell: &mut ShellState,
) -> Option<SidePanelAction> {
    let mut action = None;
    egui::TopBottomPanel::top("avatar_studio.mode_bar")
        .resizable(false)
        .exact_height(size::TOP_BAR)
        .frame(
            Frame::none()
                .fill(TOKENS.panel)
                .inner_margin(Margin::symmetric(space::S3, 0.0)),
        )
        .show(ctx, |ui| {
            let width = ui.available_width();
            // Below these widths the bar drops the wordmark, then the
            // button labels (icons + tooltips stay).
            let show_brand = width >= 1140.0;
            let show_labels = width >= 1000.0;
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                brand(ui, show_brand);
                divider(ui);
                if let Some(a) = mode_switcher(ui, mode) {
                    action = Some(a);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if let Some(a) = right_actions(ui, mode, status, shell, show_labels) {
                        action = Some(a);
                    }
                });
            });
        });
    action
}

fn brand(ui: &mut egui::Ui, show_text: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, radius::LG, TOKENS.accent);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icons::SPARKLE,
        FontId::proportional(16.0),
        TOKENS.text_on_accent,
    );
    if show_text {
        ui.label(
            RichText::new("Avatar Studio")
                .size(text::BODY + 1.0)
                .strong()
                .color(TOKENS.text),
        );
    }
}

fn divider(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, 22.0), egui::Sense::hover());
    ui.painter().vline(
        rect.center().x,
        rect.y_range(),
        Stroke::new(1.0, TOKENS.divider),
    );
}

fn mode_switcher(ui: &mut egui::Ui, mode: EditorMode) -> Option<SidePanelAction> {
    let mut action = None;
    components::tab_strip(ui, |ui| {
        for m in EditorMode::PRIMARY {
            if components::tab(ui, m.icon(), m.label(), mode == m)
                .on_hover_text(m.description())
                .clicked()
                && m != mode
            {
                action = Some(SidePanelAction::SetEditorMode(m));
            }
        }
        // The other modes live in a menu so the bar never overflows.
        let more_selected = !mode.is_primary();
        let label = if more_selected {
            format!("{}  {}  {}", mode.icon(), mode.label(), icons::CARET_DOWN)
        } else {
            format!("More  {}", icons::CARET_DOWN)
        };
        let button = egui::Button::new(RichText::new(label).color(if more_selected {
            TOKENS.text
        } else {
            TOKENS.text_muted
        }))
        .fill(if more_selected {
            TOKENS.selection
        } else {
            egui::Color32::TRANSPARENT
        })
        .stroke(if more_selected {
            Stroke::new(1.0, TOKENS.border)
        } else {
            Stroke::NONE
        })
        .min_size(egui::vec2(0.0, size::CONTROL));
        egui::menu::menu_custom_button(ui, button, |ui| {
            ui.set_width(280.0);
            menu_heading(ui, "More modes");
            for m in EditorMode::ALL.into_iter().filter(|m| !m.is_primary()) {
                if menu_item(ui, m.icon(), m.label(), Some(m.description()), m == mode).clicked() {
                    if m != mode {
                        action = Some(SidePanelAction::SetEditorMode(m));
                    }
                    ui.close_menu();
                }
            }
        })
        .response
        .on_hover_text(
            "More modes: Customize, Object, Rig, Pose, Expression, Material, Asset, Export",
        );
    });
    action
}

fn menu_heading(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .size(text::SMALL)
            .color(TOKENS.text_subtle),
    );
}

/// A full-width menu entry: icon, label, optional description underneath.
fn menu_item(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    description: Option<&str>,
    selected: bool,
) -> egui::Response {
    let text = match description {
        Some(desc) => {
            let mut job = egui::text::LayoutJob::default();
            job.append(
                &format!("{icon}  {label}\n"),
                0.0,
                egui::TextFormat::simple(FontId::proportional(text::BODY), TOKENS.text),
            );
            job.append(
                desc,
                22.0,
                egui::TextFormat::simple(FontId::proportional(text::SMALL), TOKENS.text_subtle),
            );
            egui::WidgetText::LayoutJob(job)
        }
        None => egui::WidgetText::from(format!("{icon}  {label}")),
    };
    ui.add(
        egui::Button::new(text)
            .selected(selected)
            .frame(false)
            .wrap_mode(egui::TextWrapMode::Wrap)
            .min_size(egui::vec2(ui.available_width(), size::CONTROL)),
    )
}

fn right_actions(
    ui: &mut egui::Ui,
    mode: EditorMode,
    status: &SidePanelStatus,
    shell: &mut ShellState,
    show_labels: bool,
) -> Option<SidePanelAction> {
    let mut action = None;
    let label = |text: &'static str| if show_labels { text } else { "" };

    // Right panel toggle (widgets are added right-to-left). The panel's
    // own tabs switch between the assistant and the inspector.
    let assistant_on = shell.right_open && shell.tab == RightTab::Assistant;
    let ai_mode = mode_layout(mode).has_section(LeftSection::AiChat);
    let assistant = components::tab(ui, icons::SPARKLE, "Assistant", assistant_on).on_hover_text(
        if assistant_on && !ai_mode {
            "Hide the AI assistant"
        } else {
            "Ask the AI assistant to fix or animate the model"
        },
    );
    if assistant.clicked() {
        if assistant_on && !ai_mode {
            shell.right_open = false;
        } else {
            shell.right_open = true;
            shell.tab = RightTab::Assistant;
        }
    }
    divider(ui);

    // Export menu.
    let export_button = egui::Button::new(format!(
        "{}{}  {}",
        icons::EXPORT,
        if show_labels { "  Export" } else { "" },
        icons::CARET_DOWN
    ))
    .fill(TOKENS.surface)
    .min_size(egui::vec2(0.0, size::CONTROL));
    egui::menu::menu_custom_button(ui, export_button, |ui| {
        ui.set_width(260.0);
        if menu_item(
            ui,
            icons::CUBE,
            "Model (GLB)…",
            Some("With your edits and part animations"),
            false,
        )
        .clicked()
        {
            action = Some(SidePanelAction::ExportGlb);
            ui.close_menu();
        }
        if menu_item(ui, icons::IMAGE, "Image (PNG)", None, false).clicked() {
            action = Some(SidePanelAction::ExportPng);
            ui.close_menu();
        }
        if menu_item(ui, icons::FILM, "Turntable (GIF)", None, false).clicked() {
            action = Some(SidePanelAction::ExportGif);
            ui.close_menu();
        }
        ui.separator();
        if menu_item(
            ui,
            icons::SLIDERS,
            "Export settings…",
            None,
            mode == EditorMode::Export,
        )
        .clicked()
        {
            action = Some(SidePanelAction::SetEditorMode(EditorMode::Export));
            ui.close_menu();
        }
    })
    .response
    .on_hover_text("Export the model (GLB), an image or a GIF");

    // Save project.
    let save_tip = if status.current_project_path.is_empty() {
        "Save the project (.openstage.json)".to_string()
    } else {
        format!("Save the project to {}", status.current_project_path)
    };
    if components::secondary_button(ui, icons::FLOPPY_DISK, label("Save"))
        .on_hover_text(save_tip)
        .clicked()
    {
        action = Some(SidePanelAction::SaveProject);
    }

    // Project menu.
    let project_button = egui::Button::new(icons::LIST)
        .fill(egui::Color32::TRANSPARENT)
        .stroke(Stroke::NONE)
        .min_size(egui::vec2(size::ICON_BUTTON, size::CONTROL));
    egui::menu::menu_custom_button(ui, project_button, |ui| {
        ui.set_width(220.0);
        menu_heading(ui, "Project");
        if menu_item(ui, icons::FILE, "New project", None, false).clicked() {
            action = Some(SidePanelAction::NewProject);
            ui.close_menu();
        }
        if menu_item(ui, icons::FOLDER_OPEN, "Open project…", None, false).clicked() {
            action = Some(SidePanelAction::OpenProject(String::new()));
            ui.close_menu();
        }
        if menu_item(ui, icons::FLOPPY_DISK, "Save", None, false).clicked() {
            action = Some(SidePanelAction::SaveProject);
            ui.close_menu();
        }
        if menu_item(ui, icons::FLOPPY_DISK, "Save as…", None, false).clicked() {
            action = Some(SidePanelAction::SaveProjectAs(String::new()));
            ui.close_menu();
        }
        if !status.recent_projects.is_empty() {
            ui.separator();
            menu_heading(ui, "Recent");
            for path in status.recent_projects.iter().take(6) {
                let name = std::path::Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path.as_str());
                if menu_item(ui, icons::FILE, name, None, false)
                    .on_hover_text(path)
                    .clicked()
                {
                    action = Some(SidePanelAction::OpenProject(path.clone()));
                    ui.close_menu();
                }
            }
        }
        ui.separator();
        if menu_item(ui, icons::CODE, "Export history as script", None, false).clicked() {
            action = Some(SidePanelAction::ExportHistoryAsScript);
            ui.close_menu();
        }
    })
    .response
    .on_hover_text("Project: new, open, save as, recent");
    divider(ui);

    // History.
    if ui
        .add_enabled_ui(status.can_redo, |ui| {
            components::icon_button(ui, icons::ARROW_CLOCKWISE, "Redo (Ctrl+Y)")
        })
        .inner
        .clicked()
    {
        action = Some(SidePanelAction::Redo);
    }
    if ui
        .add_enabled_ui(status.can_undo, |ui| {
            components::icon_button(ui, icons::ARROW_COUNTER_CLOCKWISE, "Undo (Ctrl+Z)")
        })
        .inner
        .clicked()
    {
        action = Some(SidePanelAction::Undo);
    }
    divider(ui);

    if components::secondary_button(ui, icons::FOLDER_OPEN, label("Open GLB"))
        .on_hover_text("Load a .glb model from disk (built-in models: Character › Library)")
        .clicked()
    {
        action = Some(SidePanelAction::LoadCustomGlb);
    }
    action
}

// ── Right panel ──────────────────────────────────────────────────────────

fn draw_right_panel(
    ctx: &Context,
    status: &SidePanelStatus,
    shell: &mut ShellState,
) -> Option<SidePanelAction> {
    let mut action = None;
    egui::SidePanel::right("avatar_studio.inspector_panel")
        .resizable(true)
        .default_width(size::RIGHT_PANEL_DEFAULT)
        .width_range(size::RIGHT_PANEL_MIN..=size::RIGHT_PANEL_MAX)
        .frame(Frame::none().fill(TOKENS.bg).inner_margin(Margin {
            left: space::S2,
            right: space::S2,
            top: space::S2,
            bottom: 0.0,
        }))
        .show(ctx, |ui| {
            egui::TopBottomPanel::top("right_panel.tabs")
                .frame(Frame::none())
                .show_separator_line(false)
                .show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        components::tab_strip(ui, |ui| {
                            if components::tab(
                                ui,
                                icons::SPARKLE,
                                "Assistant",
                                shell.tab == RightTab::Assistant,
                            )
                            .clicked()
                            {
                                shell.tab = RightTab::Assistant;
                            }
                            if status.inspector_visible
                                && components::tab(
                                    ui,
                                    icons::CURSOR,
                                    "Inspector",
                                    shell.tab == RightTab::Inspector,
                                )
                                .clicked()
                            {
                                shell.tab = RightTab::Inspector;
                            }
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if components::icon_button(ui, icons::X, "Hide panel").clicked() {
                                shell.right_open = false;
                            }
                        });
                    });
                });
            match shell.tab {
                RightTab::Assistant => {
                    crate::assistant::draw_assistant(ui, status, &mut action);
                }
                RightTab::Inspector => {
                    egui::ScrollArea::vertical()
                        .id_salt("inspector-panel-root")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add_space(space::S2);
                            crate::layout::draw_inspector_contents(ui, status, &mut action);
                            ui.add_space(space::S3);
                        });
                }
            }
        });
    action
}

// ── Status bar ───────────────────────────────────────────────────────────

fn draw_status_bar(ctx: &Context, status: &SidePanelStatus) -> Option<SidePanelAction> {
    egui::TopBottomPanel::bottom("avatar_studio.status_bar")
        .resizable(false)
        .exact_height(size::STATUS_BAR)
        .frame(
            Frame::none()
                .fill(TOKENS.panel)
                .inner_margin(Margin::symmetric(space::S3, 0.0)),
        )
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let small = |s: String, color| RichText::new(s).size(text::SMALL).color(color);
                let project = if status.current_project_path.is_empty() {
                    "Unsaved project".to_string()
                } else {
                    std::path::Path::new(&status.current_project_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&status.current_project_path)
                        .to_string()
                };
                ui.label(small(
                    format!("{}  {project}", icons::FILE),
                    TOKENS.text_muted,
                ))
                .on_hover_text(if status.current_project_path.is_empty() {
                    "Not saved yet"
                } else {
                    status.current_project_path.as_str()
                });
                ui.label(small("·".into(), TOKENS.text_subtle));
                let model = if status.current_mesh_label.is_empty() {
                    "cube (placeholder)"
                } else {
                    status.current_mesh_label.as_str()
                };
                ui.label(small(
                    format!("{}  {model}", icons::CUBE),
                    TOKENS.text_muted,
                ));
                if status.part_clip_playing {
                    ui.label(small("·".into(), TOKENS.text_subtle));
                    ui.label(small(format!("{}  playing", icons::PLAY), TOKENS.success));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if status.show_diagnostics {
                        ui.label(small(
                            format!("{:.0} fps", status.diagnostics.average_fps),
                            TOKENS.text_subtle,
                        ));
                    }
                    let recent = status
                        .last_export_label
                        .as_deref()
                        .or(status.last_save_label.as_deref());
                    if let Some(label) = recent {
                        ui.add(
                            egui::Label::new(small(label.to_string(), TOKENS.text_subtle))
                                .truncate(),
                        )
                        .on_hover_text(label);
                    }
                    if let Some(err) = &status.last_error {
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add_space(space::S2);
                            ui.add(
                                egui::Label::new(small(
                                    format!("{}  {err}", icons::WARNING),
                                    TOKENS.error,
                                ))
                                .truncate(),
                            )
                            .on_hover_text(err);
                        });
                    }
                });
            });
        });
    None
}

// ── Viewport overlay ─────────────────────────────────────────────────────

/// Small hints painted over the 3D viewport (they take no input).
fn draw_viewport_overlay(
    ctx: &Context,
    viewport: egui::Rect,
    mode: EditorMode,
    status: &SidePanelStatus,
) {
    if viewport.width() < 200.0 || viewport.height() < 120.0 {
        return;
    }
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Background,
        Id::new("avatar_studio.viewport_overlay"),
    ));
    let pill = |pos: egui::Pos2, anchor: Align2, text: String, color: egui::Color32| {
        let galley = painter.layout_no_wrap(text, FontId::proportional(text::SMALL + 0.5), color);
        let size = galley.size() + egui::vec2(16.0, 8.0);
        let rect = anchor.anchor_size(pos, size);
        painter.rect_filled(rect, radius::LG, egui::Color32::from_black_alpha(140));
        painter.galley(rect.min + egui::vec2(8.0, 4.0), galley, color);
    };

    let hint = match mode {
        EditorMode::MeshEdit if status.mesh_edit_vertex_count > 0 => {
            "Click a vertex dot to select it, drag to sculpt  ·  Right-drag pan  ·  Scroll zoom"
        }
        _ => "Drag to orbit  ·  Right-drag to pan  ·  Scroll to zoom  ·  F to frame",
    };
    pill(
        viewport.left_bottom() + egui::vec2(10.0, -10.0),
        Align2::LEFT_BOTTOM,
        format!("{}  {hint}", icons::MOUSE),
        TOKENS.text_muted,
    );

    let mut y = viewport.top() + 10.0;
    if let Some(clip) = status.part_clips.iter().find(|c| c.playing) {
        pill(
            egui::pos2(viewport.left() + 10.0, y),
            Align2::LEFT_TOP,
            format!("{}  Playing: {}", icons::PLAY, clip.name),
            TOKENS.success,
        );
        y += 30.0;
    }
    if let Some(part) = &status.selected_part {
        pill(
            egui::pos2(viewport.left() + 10.0, y),
            Align2::LEFT_TOP,
            format!("{}  Selected part: {part}", icons::CUBE),
            TOKENS.text,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: f32, height: f32, mode: EditorMode, status: &SidePanelStatus) -> EditorFrame {
        let ctx = Context::default();
        crate::fonts::install(&ctx);
        crate::theme::apply(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            ..Default::default()
        };
        let mut selected = EditorCategory::Character;
        let mut out = None;
        // Two passes: fonts and panel sizes settle on the second.
        for _ in 0..2 {
            let _ = ctx.run(input.clone(), |ctx| {
                out = Some(draw_editor(ctx, &mut selected, mode, status, &[]));
            });
        }
        out.expect("ran")
    }

    fn status() -> SidePanelStatus {
        SidePanelStatus {
            inspector_visible: true,
            chatgpt_available: true,
            ..Default::default()
        }
    }

    #[test]
    fn viewport_leaves_room_for_the_scene_at_small_sizes() {
        for (w, h) in [
            (1100.0, 700.0),
            (1152.0, 612.0),
            (1480.0, 780.0),
            (1920.0, 1080.0),
        ] {
            for mode in EditorMode::ALL {
                let out = frame(w, h, mode, &status());
                assert!(
                    out.viewport.width() >= w * 0.4,
                    "{mode:?} at {w}x{h}: viewport only {:?}",
                    out.viewport
                );
                assert!(out.viewport.height() >= h - size::TOP_BAR - size::STATUS_BAR - 2.0);
            }
        }
    }

    #[test]
    fn panels_do_not_creep_wider_over_frames() {
        // Wide content (the part editor) must not push the resizable left
        // panel a little wider every frame.
        let mut status = status();
        status.parts = vec![crate::layout::PartRow {
            name: "blades_0".into(),
            center: [0.0, 0.35, -0.69],
            size: [11.49, 0.35, 0.71],
            rotation_degrees: [90.0, 0.0, 0.0],
            scale: 1.0,
            moved: true,
            movable: true,
            parent: None,
            depth: 0,
            pivot: [0.0, 0.35, -0.69],
            segment: false,
            vertex_count: 336,
        }];
        status.selected_part = Some("blades_0".into());
        let ctx = Context::default();
        crate::fonts::install(&ctx);
        crate::theme::apply(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1152.0, 612.0),
            )),
            ..Default::default()
        };
        status.part_clips = vec![crate::layout::PartClipRow {
            id: "clip_1".into(),
            name: "Flying".into(),
            duration_seconds: 2.0,
            looping: true,
            track_count: 1,
            playing: true,
        }];
        status.part_clip_playing = true;
        status.current_mesh_label = "Helicopter".into();
        status.mesh_edit_vertex_count = 1494;
        status.show_diagnostics = true;
        for mode in EditorMode::ALL {
            // Open every section, including the ones collapsed by default.
            for &section in mode_layout(mode).left_sections {
                let id = Id::new(("collapsible-section", (mode, section)));
                let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                    &ctx, id, true,
                );
                state.set_open(true);
                state.store(&ctx);
            }
            let mut selected = EditorCategory::Character;
            let mut edges = Vec::new();
            for _ in 0..8 {
                let _ = ctx.run(input.clone(), |ctx| {
                    let frame = draw_editor(ctx, &mut selected, mode, &status, &[]);
                    edges.push((frame.viewport.left(), frame.viewport.right()));
                });
            }
            let (left, right) = edges[7];
            assert_eq!(edges[2], edges[7], "{mode:?}: panels moved: {edges:?}");
            assert!(
                left <= size::LEFT_PANEL_DEFAULT + 1.0,
                "{mode:?}: left panel grew to {left}"
            );
            assert!(
                right >= 1152.0 - size::RIGHT_PANEL_DEFAULT - 1.0,
                "{mode:?}: right panel grew to {}",
                1152.0 - right
            );
        }
    }

    #[test]
    fn ai_mode_opens_the_assistant() {
        let ctx = Context::default();
        let mut shell = ShellState {
            right_open: false,
            tab: RightTab::Inspector,
            last_mode: Some(EditorMode::Character),
        };
        shell.enter_mode(EditorMode::Ai, true);
        assert!(shell.right_open);
        assert_eq!(shell.tab, RightTab::Assistant);
        shell.store(&ctx);
        assert_eq!(ShellState::load(&ctx).tab, RightTab::Assistant);
    }

    #[test]
    fn rig_mode_shows_the_inspector() {
        let mut shell = ShellState::default();
        shell.enter_mode(EditorMode::Rig, true);
        assert!(shell.right_open);
        assert_eq!(shell.tab, RightTab::Inspector);
    }
}
