//! Reusable UI components for the Avatar Studio panels.
//!
//! Every control here uses the sizes in [`crate::theme::size`] so rows,
//! buttons and fields line up across panels.

use egui::{
    collapsing_header::CollapsingState, Align, Align2, Color32, FontId, Frame, Id, Layout, Margin,
    Response, RichText, Rounding, Sense, Stroke, Vec2, WidgetText,
};

use crate::theme::{radius, size, space, text, TOKENS};

/// Text for an icon + label button. An empty icon gives just the label.
fn icon_label(icon: &str, label: &str) -> String {
    match (icon.is_empty(), label.is_empty()) {
        (true, _) => label.to_string(),
        (false, true) => icon.to_string(),
        (false, false) => format!("{icon}  {label}"),
    }
}

/// A fixed (non-collapsible) panel section: a header row and its content.
pub fn section<R>(
    ui: &mut egui::Ui,
    title: &str,
    icon: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    section_frame()
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_height(size::CONTROL - 4.0);
                section_title(ui, icon, title);
            });
            ui.add_space(space::S1);
            content(ui)
        })
        .inner
}

fn section_frame() -> Frame {
    Frame::none()
        .fill(TOKENS.panel)
        .stroke(Stroke::new(1.0, TOKENS.divider))
        .rounding(radius::LG)
        .inner_margin(Margin::symmetric(space::S3, space::S2))
}

fn section_title(ui: &mut egui::Ui, icon: &str, title: &str) {
    if !icon.is_empty() {
        ui.label(
            RichText::new(icon)
                .size(text::SECTION + 2.0)
                .color(TOKENS.text_subtle),
        );
    }
    ui.label(
        RichText::new(title)
            .size(text::SECTION + 1.0)
            .strong()
            .color(TOKENS.text),
    );
}

/// A collapsible panel section. The whole header row toggles it; `badge`
/// is a short muted note on the right (a count, a state). The open state is
/// remembered per `id_salt`.
pub fn collapsible_section<R>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    title: &str,
    icon: &str,
    badge: Option<&str>,
    default_open: bool,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    let id = Id::new(("collapsible-section", id_salt));
    let mut state = CollapsingState::load_with_default_open(ui.ctx(), id, default_open);
    section_frame()
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let width = ui.available_width();
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(width, size::CONTROL - 4.0), Sense::click());
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                state.toggle(ui);
            }
            let painter = ui.painter();
            let open = state.is_open();
            let caret = if open {
                crate::icons::CARET_DOWN
            } else {
                crate::icons::CARET_RIGHT
            };
            let mut x = rect.left();
            painter.text(
                egui::pos2(x, rect.center().y),
                Align2::LEFT_CENTER,
                caret,
                FontId::proportional(11.0),
                TOKENS.text_subtle,
            );
            x += 16.0;
            if !icon.is_empty() {
                painter.text(
                    egui::pos2(x, rect.center().y),
                    Align2::LEFT_CENTER,
                    icon,
                    FontId::proportional(text::SECTION + 2.0),
                    TOKENS.text_subtle,
                );
                x += 20.0;
            }
            let title_color = if response.hovered() {
                TOKENS.accent_active
            } else {
                TOKENS.text
            };
            let title_rect = painter.text(
                egui::pos2(x, rect.center().y),
                Align2::LEFT_CENTER,
                title,
                FontId::proportional(text::SECTION + 1.0),
                title_color,
            );
            if let Some(badge) = badge {
                // Cut a long badge (a file name) so it never runs into the title.
                let room = rect.right() - title_rect.right() - 12.0;
                if room > 16.0 {
                    let galley = truncate_galley(ui, badge, text::SMALL, TOKENS.text_subtle, room);
                    ui.painter().galley(
                        egui::pos2(
                            rect.right() - galley.size().x,
                            rect.center().y - galley.size().y / 2.0,
                        ),
                        galley,
                        TOKENS.text_subtle,
                    );
                }
            }
            state
                .show_body_unindented(ui, |ui| {
                    ui.add_space(space::S1);
                    content(ui)
                })
                .map(|inner| inner.inner)
        })
        .inner
}

pub fn subheader(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .size(text::SMALL)
            .strong()
            .color(TOKENS.text_muted),
    );
}

/// Placeholder ("hint") text for text fields, in the muted text colour.
pub fn placeholder(text: impl Into<String>) -> RichText {
    RichText::new(text.into()).color(TOKENS.text_subtle)
}

/// Small, muted, wrapping help text.
pub fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add(
        egui::Label::new(
            RichText::new(text.into())
                .size(text::SMALL)
                .color(TOKENS.text_subtle),
        )
        .wrap(),
    );
}

/// Bright filled button for the main action of a group.
pub fn primary_button(ui: &mut egui::Ui, icon: &str, label: &str) -> Response {
    let enabled = ui.is_enabled();
    let color = if enabled {
        TOKENS.text_on_accent
    } else {
        TOKENS.text_subtle
    };
    let fill = if enabled {
        TOKENS.accent
    } else {
        TOKENS.surface
    };
    ui.add(
        egui::Button::new(RichText::new(icon_label(icon, label)).color(color))
            .fill(fill)
            .wrap_mode(egui::TextWrapMode::Truncate)
            .min_size(Vec2::new(0.0, size::CONTROL)),
    )
}

/// Primary button that spans the available width.
pub fn primary_button_wide(ui: &mut egui::Ui, icon: &str, label: &str) -> Response {
    wide_filled(ui, icon, label, size::CONTROL)
}

/// The one big call to action of a card ("Continue with ChatGPT").
pub fn cta_button(ui: &mut egui::Ui, icon: &str, label: &str) -> Response {
    wide_filled(ui, icon, label, size::CONTROL + 6.0)
}

fn wide_filled(ui: &mut egui::Ui, icon: &str, label: &str, height: f32) -> Response {
    let enabled = ui.is_enabled();
    let color = if enabled {
        TOKENS.text_on_accent
    } else {
        TOKENS.text_subtle
    };
    ui.add(
        egui::Button::new(RichText::new(icon_label(icon, label)).color(color))
            .fill(if enabled {
                TOKENS.accent
            } else {
                TOKENS.surface
            })
            .wrap_mode(egui::TextWrapMode::Truncate)
            .min_size(Vec2::new(ui.available_width(), height)),
    )
}

/// Standard bordered button.
pub fn secondary_button(ui: &mut egui::Ui, icon: &str, label: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(icon_label(icon, label)))
            .fill(TOKENS.surface)
            .wrap_mode(egui::TextWrapMode::Truncate)
            .min_size(Vec2::new(0.0, size::CONTROL)),
    )
}

/// Secondary button that spans the available width.
pub fn secondary_button_wide(ui: &mut egui::Ui, icon: &str, label: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(icon_label(icon, label)))
            .fill(TOKENS.surface)
            .wrap_mode(egui::TextWrapMode::Truncate)
            .min_size(Vec2::new(ui.available_width(), size::CONTROL)),
    )
}

/// Frameless button: text only, a fill on hover. For toolbars.
pub fn ghost_button(ui: &mut egui::Ui, icon: &str, label: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(icon_label(icon, label)))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .wrap_mode(egui::TextWrapMode::Truncate)
            .min_size(Vec2::new(0.0, size::CONTROL)),
    )
}

/// Square icon-only button with a tooltip. Transparent until hovered.
pub fn icon_button(ui: &mut egui::Ui, icon: &str, tooltip: &str) -> Response {
    icon_button_sized(ui, icon, tooltip, size::ICON_BUTTON, false)
}

/// Icon button drawn as "on" (filled) when `active`.
pub fn icon_toggle(ui: &mut egui::Ui, icon: &str, tooltip: &str, active: bool) -> Response {
    icon_button_sized(ui, icon, tooltip, size::ICON_BUTTON, active)
}

fn icon_button_sized(
    ui: &mut egui::Ui,
    icon: &str,
    tooltip: &str,
    side: f32,
    active: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    let enabled = ui.is_enabled();
    let fill = if active {
        TOKENS.selection
    } else if enabled && response.hovered() {
        TOKENS.surface_hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, radius::MD, fill);
    let color = if !enabled {
        TOKENS.text_subtle.gamma_multiply(0.6)
    } else if active || response.hovered() {
        TOKENS.text
    } else {
        TOKENS.text_muted
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        FontId::proportional(15.0),
        color,
    );
    if enabled {
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tooltip)
    } else {
        response.on_disabled_hover_text(tooltip)
    }
}

/// One option of a tab strip / segmented control. Auto-sized.
pub fn tab(ui: &mut egui::Ui, icon: &str, label: &str, selected: bool) -> Response {
    tab_sized(ui, icon, label, selected, 0.0)
}

/// [`tab`] with a minimum width (use for equal-width segments).
pub fn tab_sized(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    selected: bool,
    min_width: f32,
) -> Response {
    let text = icon_label(icon, label);
    let galley = WidgetText::from(RichText::new(&text).size(text::BUTTON)).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    let width = (galley.size().x + 16.0).max(min_width);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, size::CONTROL), Sense::click());
    let hovered = response.hovered() && ui.is_enabled();
    let fill = if selected {
        TOKENS.selection
    } else if hovered {
        TOKENS.surface_hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, radius::MD, fill);
    if selected {
        ui.painter()
            .rect_stroke(rect, radius::MD, Stroke::new(1.0, TOKENS.border));
    }
    let color = if selected || hovered {
        TOKENS.text
    } else {
        TOKENS.text_muted
    };
    ui.painter().galley(
        egui::pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Background for a strip of [`tab`]s.
pub fn tab_strip<R>(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui) -> R) -> R {
    Frame::none()
        .fill(TOKENS.bg)
        .stroke(Stroke::new(1.0, TOKENS.divider))
        .rounding(radius::LG)
        .inner_margin(Margin::same(2.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(content).inner
        })
        .inner
}

/// A small rounded label ("moved", "Dry-run OK").
pub fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> Response {
    Frame::none()
        .fill(color.gamma_multiply(0.16))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(6.0, 1.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(text::SMALL).color(color));
        })
        .response
}

/// A filled, rounded box for grouped content (account card, proposal).
pub fn card<R>(
    ui: &mut egui::Ui,
    fill: Color32,
    stroke: Color32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    Frame::none()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .rounding(radius::LG)
        .inner_margin(Margin::same(space::S3 - 2.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui)
        })
        .inner
}

pub fn swatch(ui: &mut egui::Ui, color: Color32, selected: bool) -> Response {
    let size = Vec2::splat(20.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hover = ui.ctx().animate_bool(response.id, response.hovered());
    let stroke = if selected {
        Stroke::new(2.0, TOKENS.accent)
    } else {
        Stroke::new(1.0 + hover, TOKENS.border)
    };
    ui.painter()
        .rect_filled(rect, radius::SM, color.gamma_multiply(1.0 + hover * 0.08));
    ui.painter().rect_stroke(rect, radius::SM, stroke);
    response
}

pub fn asset_row(
    ui: &mut egui::Ui,
    thumb_uri: Option<&str>,
    icon: &str,
    label: &str,
    selected: bool,
) -> Response {
    list_row(
        ui,
        Id::new(("asset-row", label)),
        thumb_uri,
        icon,
        label,
        None,
        selected,
    )
}

pub fn gallery_row(
    ui: &mut egui::Ui,
    thumb_uri: Option<&str>,
    name: &str,
    timestamp_label: &str,
) -> Response {
    list_row(
        ui,
        Id::new(("gallery-row", name, timestamp_label)),
        thumb_uri,
        crate::icons::IMAGE,
        name,
        Some(timestamp_label),
        false,
    )
}

fn row_background(ui: &egui::Ui, rect: egui::Rect, response: &Response, selected: bool) {
    let hovered = response.hovered() && ui.is_enabled();
    let fill = if selected {
        TOKENS.selection
    } else if hovered {
        TOKENS.surface
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, radius::MD, fill);
    if selected {
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.min.x, rect.min.y + 5.0),
            egui::pos2(rect.min.x + 2.5, rect.max.y - 5.0),
        );
        ui.painter().rect_filled(bar, radius::SM, TOKENS.accent);
    }
}

fn list_row(
    ui: &mut egui::Ui,
    id: Id,
    thumb_uri: Option<&str>,
    fallback_icon: &str,
    title: &str,
    subtitle: Option<&str>,
    selected: bool,
) -> Response {
    let width = ui.available_width();
    let row_height = if subtitle.is_some() { 40.0 } else { size::ROW };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, row_height), Sense::click());
    let _hover = ui.ctx().animate_bool(id, response.hovered() || selected);
    row_background(ui, rect, &response, selected);

    let thumb_side = row_height - 8.0;
    let thumb_rect = egui::Rect::from_min_size(
        egui::pos2(rect.min.x + 8.0, rect.center().y - thumb_side / 2.0),
        Vec2::splat(thumb_side),
    );
    if let Some(uri) = thumb_uri {
        egui::Image::from_uri(uri)
            .rounding(radius::SM)
            .maintain_aspect_ratio(true)
            .paint_at(ui, thumb_rect);
    } else {
        ui.painter().rect_filled(thumb_rect, radius::MD, TOKENS.bg);
        ui.painter().text(
            thumb_rect.center(),
            Align2::CENTER_CENTER,
            fallback_icon,
            FontId::proportional(14.0),
            TOKENS.text_subtle,
        );
    }
    let text_x = thumb_rect.right() + 10.0;
    let text_width = (rect.right() - text_x - 6.0).max(10.0);
    let title_galley = truncate_galley(ui, title, text::BODY, TOKENS.text, text_width);
    match subtitle {
        Some(sub) => {
            ui.painter().galley(
                egui::pos2(text_x, rect.center().y - title_galley.size().y + 1.0),
                title_galley,
                TOKENS.text,
            );
            ui.painter().text(
                egui::pos2(text_x, rect.center().y + 2.0),
                Align2::LEFT_TOP,
                sub,
                FontId::proportional(text::SMALL),
                TOKENS.text_subtle,
            );
        }
        None => {
            ui.painter().galley(
                egui::pos2(text_x, rect.center().y - title_galley.size().y / 2.0),
                title_galley,
                TOKENS.text,
            );
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Lay out `text` on one line, cut with an ellipsis to fit `max_width`.
fn truncate_galley(
    ui: &egui::Ui,
    text: &str,
    size: f32,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_string(),
        FontId::proportional(size),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width);
    ui.fonts(|f| f.layout_job(job))
}

/// A selectable list row: icon, title, an optional coloured tag on the
/// right. For buttons on the row, use [`row_with_actions`].
pub fn item_row(
    ui: &mut egui::Ui,
    icon: &str,
    title: &str,
    tag: Option<(&str, Color32)>,
    selected: bool,
) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, size::ROW), Sense::click());
    paint_item_row(ui, rect, &response, icon, title, tag, selected, 0.0);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[allow(clippy::too_many_arguments)]
fn paint_item_row(
    ui: &egui::Ui,
    rect: egui::Rect,
    response: &Response,
    icon: &str,
    title: &str,
    tag: Option<(&str, Color32)>,
    selected: bool,
    trailing_width: f32,
) {
    row_background(ui, rect, response, selected);
    let enabled = ui.is_enabled();
    let text_color = if enabled {
        TOKENS.text
    } else {
        TOKENS.text_subtle
    };
    let mut x = rect.left() + 10.0;
    if !icon.is_empty() {
        ui.painter().text(
            egui::pos2(x, rect.center().y),
            Align2::LEFT_CENTER,
            icon,
            FontId::proportional(14.0),
            if selected {
                TOKENS.text
            } else {
                TOKENS.text_subtle
            },
        );
        x += 22.0;
    }
    let mut right = rect.right() - 8.0 - trailing_width;
    if let Some((tag, color)) = tag {
        let galley =
            ui.painter()
                .layout_no_wrap(tag.to_string(), FontId::proportional(text::SMALL), color);
        let tag_rect = egui::Rect::from_min_size(
            egui::pos2(
                right - galley.size().x - 12.0,
                rect.center().y - galley.size().y / 2.0 - 2.0,
            ),
            galley.size() + Vec2::new(12.0, 4.0),
        );
        ui.painter()
            .rect_filled(tag_rect, Rounding::same(8.0), color.gamma_multiply(0.16));
        ui.painter()
            .galley(tag_rect.min + Vec2::new(6.0, 2.0), galley, color);
        right = tag_rect.left() - 6.0;
    }
    let galley = truncate_galley(ui, title, text::BODY, text_color, (right - x).max(10.0));
    ui.painter().galley(
        egui::pos2(x, rect.center().y - galley.size().y / 2.0),
        galley,
        text_color,
    );
}

/// An [`item_row`] with icon buttons on its right edge. `actions` draws the
/// buttons right-to-left; the row's own response is returned with them.
pub fn row_with_actions<R>(
    ui: &mut egui::Ui,
    icon: &str,
    title: &str,
    tag: Option<(&str, Color32)>,
    selected: bool,
    action_count: usize,
    actions: impl FnOnce(&mut egui::Ui) -> R,
) -> (Response, R) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, size::ROW), Sense::click());
    let trailing = action_count as f32 * (size::ICON_BUTTON + 2.0);
    paint_item_row(ui, rect, &response, icon, title, tag, selected, trailing);
    let actions_rect = egui::Rect::from_min_max(
        egui::pos2(rect.right() - trailing - 4.0, rect.top()),
        egui::pos2(rect.right() - 2.0, rect.bottom()),
    );
    let inner = ui
        .allocate_new_ui(
            egui::UiBuilder::new()
                .max_rect(actions_rect)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                actions(ui)
            },
        )
        .inner;
    (response, inner)
}

pub fn empty_state(ui: &mut egui::Ui, icon: &str, text: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(space::S2);
        ui.label(RichText::new(icon).size(20.0).color(TOKENS.text_subtle));
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .size(text::SMALL)
                    .color(TOKENS.text_subtle),
            )
            .wrap(),
        );
        ui.add_space(space::S2);
    });
}

/// A label + three axis-tinted number fields on one row, sized to fill the
/// width. `enabled[i]` greys out one axis. Returns the union response.
pub fn vec3_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut [f32; 3],
    speed: f64,
    decimals: usize,
    range: std::ops::RangeInclusive<f32>,
    enabled: [bool; 3],
) -> Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        // Narrow padding and minimum so three fields fit a narrow panel.
        ui.spacing_mut().button_padding.x = 4.0;
        ui.spacing_mut().interact_size.x = 30.0;
        let (label_rect, mut response) =
            ui.allocate_exact_size(Vec2::new(size::LABEL_COLUMN, size::CONTROL), Sense::hover());
        ui.painter().text(
            egui::pos2(label_rect.left(), label_rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(text::SMALL + 1.0),
            TOKENS.text_muted,
        );
        // Each field is preceded by one item spacing (4 pt); floor so the
        // row never overflows (an overflowing row would widen the panel).
        let field_width = ((ui.available_width() - 3.0 * 4.0) / 3.0).floor().max(36.0);
        let tints = [TOKENS.axis_x, TOKENS.axis_y, TOKENS.axis_z];
        for (index, v) in value.iter_mut().enumerate() {
            let drag = egui::DragValue::new(v)
                .speed(speed)
                .range(range.clone())
                .fixed_decimals(decimals);
            let r = ui.add_enabled_ui(enabled[index], |ui| {
                ui.add_sized(Vec2::new(field_width, size::CONTROL), drag)
            });
            let field = r.inner;
            // Thin axis tint on the left edge of each field.
            let bar = egui::Rect::from_min_max(
                egui::pos2(field.rect.left() + 1.0, field.rect.top() + 5.0),
                egui::pos2(field.rect.left() + 3.0, field.rect.bottom() - 5.0),
            );
            let tint = if enabled[index] {
                tints[index]
            } else {
                tints[index].gamma_multiply(0.35)
            };
            ui.painter().rect_filled(bar, 1.0, tint);
            response |= field;
        }
        response
    })
    .inner
}

/// A label + one control, aligned with [`vec3_row`]s.
pub fn labeled_row<R>(
    ui: &mut egui::Ui,
    label: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    labeled_row_with_height(ui, label, size::CONTROL, content)
}

/// [`labeled_row`] for content taller than one control (a tab strip).
pub fn labeled_row_with_height<R>(
    ui: &mut egui::Ui,
    label: &str,
    height: f32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (label_rect, _) =
            ui.allocate_exact_size(Vec2::new(size::LABEL_COLUMN, height), Sense::hover());
        ui.painter().text(
            egui::pos2(label_rect.left(), label_rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(text::SMALL + 1.0),
            TOKENS.text_muted,
        );
        content(ui)
    })
    .inner
}

/// A read-only "label ........ value" row.
pub fn field_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(label)
                .size(text::SMALL + 1.0)
                .color(TOKENS.text_subtle),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(value)
                        .size(text::SMALL + 1.0)
                        .color(TOKENS.text),
                )
                .truncate(),
            );
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mut f: impl FnMut(&mut egui::Ui)) {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        crate::theme::apply(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| f(ui));
        });
    }

    #[test]
    fn section_compiles() {
        run(|ui| {
            section(ui, "Test", crate::icons::CUBE, |ui| {
                ui.label("inside");
            });
        });
    }

    #[test]
    fn collapsible_section_runs_open_and_closed() {
        run(|ui| {
            let open = collapsible_section(ui, "a", "Open", crate::icons::CUBE, None, true, |ui| {
                ui.label("inside");
                1
            });
            // First frame of an open section may still be animating, but a
            // default-open section runs its body.
            assert_eq!(open, Some(1));
            let closed = collapsible_section(
                ui,
                "b",
                "Closed",
                crate::icons::CUBE,
                Some("3"),
                false,
                |_| 2,
            );
            assert_eq!(closed, None);
        });
    }

    #[test]
    fn rows_and_buttons_render() {
        run(|ui| {
            let _ = item_row(
                ui,
                crate::icons::CUBE,
                "blades_0",
                Some(("moved", TOKENS.warning)),
                true,
            );
            let _ = row_with_actions(ui, crate::icons::FILM, "Flying", None, false, 2, |ui| {
                let _ = icon_button(ui, crate::icons::TRASH, "Delete");
                let _ = icon_button(ui, crate::icons::PLAY, "Play");
            });
            let mut v = [0.0, 1.0, 2.0];
            let _ = vec3_row(ui, "Centre", &mut v, 0.01, 2, -10.0..=10.0, [true; 3]);
            let _ = tab(ui, crate::icons::CUBE, "Mesh Edit", true);
            let _ = primary_button_wide(ui, crate::icons::SPARKLE, "Continue with ChatGPT");
        });
    }
}
