//! Crisp monochrome theme tokens for Avatar Studio.
//!
//! High-contrast near-black + neutral greys with a bright near-white accent —
//! a clean, geometric, monochrome look. No coloured chrome: colour is reserved
//! for the 3D content and the few semantic states (success/warning/error).

use egui::{style::WidgetVisuals, Color32, Margin, Rounding, Stroke, TextStyle, Vec2, Visuals};

#[derive(Debug, Clone, Copy)]
pub struct Tokens {
    pub bg: Color32,
    pub panel: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub surface_active: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_subtle: Color32,
    pub text_on_accent: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_active: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub error: Color32,
    /// Neutral highlight behind selected rows / tabs.
    pub selection: Color32,
    /// Axis tints for X / Y / Z value fields.
    pub axis_x: Color32,
    pub axis_y: Color32,
    pub axis_z: Color32,
}

pub mod space {
    pub const S1: f32 = 4.0;
    pub const S2: f32 = 8.0;
    pub const S3: f32 = 12.0;
    pub const S4: f32 = 16.0;
    pub const S5: f32 = 24.0;
}

pub mod radius {
    pub const SM: f32 = 3.0;
    pub const MD: f32 = 5.0;
    pub const LG: f32 = 8.0;
    /// Chat bubbles and cards.
    pub const XL: f32 = 10.0;
}

/// Fixed chrome sizes (logical points). Every control in the side panels is
/// `CONTROL` tall and every list row `ROW` tall, so rows line up.
pub mod size {
    pub const TOP_BAR: f32 = 44.0;
    pub const STATUS_BAR: f32 = 24.0;
    pub const CONTROL: f32 = 26.0;
    pub const ROW: f32 = 30.0;
    pub const ICON_BUTTON: f32 = 26.0;
    /// Width of the label column in property grids ("Centre", "Scale").
    pub const LABEL_COLUMN: f32 = 58.0;

    pub const LEFT_PANEL_DEFAULT: f32 = 272.0;
    pub const LEFT_PANEL_MIN: f32 = 236.0;
    pub const LEFT_PANEL_MAX: f32 = 420.0;
    pub const RIGHT_PANEL_DEFAULT: f32 = 320.0;
    pub const RIGHT_PANEL_MIN: f32 = 280.0;
    pub const RIGHT_PANEL_MAX: f32 = 560.0;
}

/// Text sizes (logical points).
pub mod text {
    pub const SMALL: f32 = 11.0;
    pub const BODY: f32 = 13.0;
    pub const BUTTON: f32 = 13.0;
    pub const MONO: f32 = 12.0;
    pub const HEADING: f32 = 15.0;
    /// Section titles in the side panels.
    pub const SECTION: f32 = 12.0;
}

pub const TOKENS: Tokens = Tokens {
    // Near-black canvas with cool neutral greys — crisp, monochrome.
    bg: Color32::from_rgb(0x0b, 0x0b, 0x0d),
    panel: Color32::from_rgb(0x13, 0x13, 0x16),
    surface: Color32::from_rgb(0x1b, 0x1b, 0x1f),
    surface_hover: Color32::from_rgb(0x26, 0x26, 0x2b),
    surface_active: Color32::from_rgb(0x33, 0x33, 0x3a),
    border: Color32::from_rgb(0x3c, 0x3c, 0x45),
    divider: Color32::from_rgb(0x22, 0x22, 0x27),
    // Bright, high-contrast text.
    text: Color32::from_rgb(0xf3, 0xf4, 0xf6),
    text_muted: Color32::from_rgb(0xb6, 0xb8, 0xc0),
    text_subtle: Color32::from_rgb(0x82, 0x84, 0x8d),
    text_on_accent: Color32::from_rgb(0x0b, 0x0b, 0x0d),
    // Monochrome accent: a bright near-white for highlights/selection.
    accent: Color32::from_rgb(0xe7, 0xe9, 0xee),
    accent_hover: Color32::from_rgb(0xf3, 0xf4, 0xf6),
    accent_active: Color32::from_rgb(0xff, 0xff, 0xff),
    // Semantic states keep just enough colour to read at a glance.
    success: Color32::from_rgb(0x7e, 0xd4, 0x9a),
    warning: Color32::from_rgb(0xe6, 0xc4, 0x6a),
    error: Color32::from_rgb(0xe8, 0x7d, 0x88),
    selection: Color32::from_rgb(0x2c, 0x2c, 0x33),
    axis_x: Color32::from_rgb(0xe0, 0x6c, 0x75),
    axis_y: Color32::from_rgb(0x8c, 0xc8, 0x7a),
    axis_z: Color32::from_rgb(0x6f, 0xa8, 0xe8),
};

pub fn apply(ctx: &egui::Context) {
    let t = &TOKENS;
    let mut visuals = Visuals::dark();
    visuals.override_text_color = Some(t.text);
    visuals.panel_fill = t.bg;
    visuals.window_fill = t.panel;
    visuals.faint_bg_color = t.panel;
    visuals.extreme_bg_color = t.bg;
    visuals.code_bg_color = t.panel;
    visuals.hyperlink_color = t.accent;
    visuals.selection.bg_fill = Color32::from_rgb(0x3a, 0x3d, 0x46);
    visuals.selection.stroke = Stroke::new(1.0, t.accent);
    // Crisp 1px window/panel borders.
    visuals.window_stroke = Stroke::new(1.0, t.border);
    visuals.widgets.noninteractive = WidgetVisuals {
        bg_fill: t.panel,
        weak_bg_fill: t.panel,
        bg_stroke: Stroke::new(1.0, t.divider),
        rounding: Rounding::same(radius::MD),
        fg_stroke: Stroke::new(1.0, t.text_muted),
        expansion: 0.0,
    };
    visuals.widgets.inactive = WidgetVisuals {
        bg_fill: t.surface,
        weak_bg_fill: t.surface,
        // A faint border gives every control a crisp, defined edge.
        bg_stroke: Stroke::new(1.0, t.divider),
        rounding: Rounding::same(radius::MD),
        fg_stroke: Stroke::new(1.0, t.text),
        expansion: 0.0,
    };
    visuals.widgets.hovered = WidgetVisuals {
        bg_fill: t.surface_hover,
        weak_bg_fill: t.surface_hover,
        bg_stroke: Stroke::new(1.0, t.border),
        rounding: Rounding::same(radius::MD),
        fg_stroke: Stroke::new(1.5, t.text),
        expansion: 0.0,
    };
    visuals.widgets.active = WidgetVisuals {
        bg_fill: t.surface_active,
        weak_bg_fill: t.surface_active,
        bg_stroke: Stroke::new(1.0, t.accent),
        rounding: Rounding::same(radius::MD),
        fg_stroke: Stroke::new(2.0, t.text),
        expansion: 0.0,
    };
    visuals.widgets.open = visuals.widgets.active;
    visuals.menu_rounding = Rounding::same(radius::LG);
    visuals.window_rounding = Rounding::same(radius::LG);
    visuals.window_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 6.0),
        blur: 18.0,
        spread: 0.0,
        color: Color32::from_black_alpha(110),
    };
    visuals.popup_shadow = visuals.window_shadow;
    visuals.striped = false;
    visuals.slider_trailing_fill = true;
    visuals.collapsing_header_frame = false;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(space::S2, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 4.0);
    style.spacing.interact_size = Vec2::new(40.0, size::CONTROL);
    style.spacing.icon_width = 15.0;
    style.spacing.icon_width_inner = 9.0;
    style.spacing.indent = 14.0;
    style.spacing.slider_width = 150.0;
    style.spacing.combo_width = 120.0;
    style.spacing.text_edit_width = 200.0;
    style.spacing.menu_margin = Margin::same(space::S1 + 2.0);
    style.spacing.window_margin = Margin::same(space::S3);
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.interaction.tooltip_delay = 0.3;
    // Snappier transitions read as "crisp".
    style.animation_time = 0.09;
    let font = |size: f32| egui::FontId::new(size, egui::FontFamily::Proportional);
    style
        .text_styles
        .insert(TextStyle::Small, font(text::SMALL));
    style.text_styles.insert(TextStyle::Body, font(text::BODY));
    style
        .text_styles
        .insert(TextStyle::Button, font(text::BUTTON));
    style
        .text_styles
        .insert(TextStyle::Heading, font(text::HEADING));
    style.text_styles.insert(
        TextStyle::Monospace,
        egui::FontId::new(text::MONO, egui::FontFamily::Monospace),
    );
    ctx.set_style(style);
}

#[cfg(test)]
fn relative_luminance(c: Color32) -> f32 {
    (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_crisp_monochrome() {
        // High-contrast: bright text, near-black canvas, bright accent.
        assert!(
            relative_luminance(TOKENS.text) >= 0.85,
            "text must be bright"
        );
        assert!(
            relative_luminance(TOKENS.bg) <= 0.08,
            "bg must be near-black"
        );
        assert!(
            relative_luminance(TOKENS.accent) >= 0.8,
            "accent must be bright"
        );
        // Monochrome: the accent has almost no colour spread (it's a neutral).
        let max = TOKENS
            .accent
            .r()
            .max(TOKENS.accent.g())
            .max(TOKENS.accent.b());
        let min = TOKENS
            .accent
            .r()
            .min(TOKENS.accent.g())
            .min(TOKENS.accent.b());
        assert!(max - min <= 24, "accent should be near-neutral grey/white");
    }

    #[test]
    fn apply_preserves_dark_mode() {
        let ctx = egui::Context::default();
        apply(&ctx);
        assert!(ctx.style().visuals.dark_mode);
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn spacing_is_monotonic() {
        assert!(space::S1 < space::S2);
        assert!(space::S2 < space::S3);
        assert!(space::S3 < space::S4);
        assert!(space::S4 < space::S5);
    }
}
