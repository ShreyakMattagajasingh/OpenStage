//! Font installation for the desktop UI.
//!
//! Text is Inter; icons are Phosphor. Phosphor's glyphs live in the Unicode
//! private-use area (U+E000..U+F8FF), and so do 745 of Inter's own glyphs
//! (and some of egui's bundled emoji/icon fonts). egui picks the first font
//! in a family that has a glyph, so the bundled Inter has its private-use
//! cmap entries removed and Phosphor sits directly after it, ahead of egui's
//! fallback fonts. Phosphor cannot go first: it maps a-z for ligatures.

use egui::{FontData, FontDefinitions, FontFamily};

// Static Regular cut from rsms/inter v4.1 (extras/ttf/Inter-Regular.ttf),
// with the private-use-area codepoints dropped from its cmap so they don't
// shadow Phosphor's icons. ~410 KB vs ~880 KB for the variable file.
const INTER: &[u8] = include_bytes!("../fonts/Inter-Regular.ttf");

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(definitions());
}

/// Inter for text, then Phosphor for icons, then egui's defaults.
pub fn definitions() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("inter".into(), FontData::from_static(INTER));
    fonts.font_data.insert(
        "phosphor".into(),
        egui_phosphor::Variant::Regular.font_data(),
    );
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.retain(|name| name != "inter" && name != "phosphor");
    proportional.insert(0, "inter".into());
    proportional.insert(1, "phosphor".into());
    // Icons inside monospace text (rare) still resolve to Phosphor.
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .push("phosphor".into());
    fonts
}

#[cfg(test)]
mod tests {
    use super::*;
    use ab_glyph::Font;

    const ICONS: &[&str] = &[
        crate::icons::ARROW_CLOCKWISE,
        crate::icons::ARROW_COUNTER_CLOCKWISE,
        crate::icons::CUBE,
        crate::icons::EYE,
        crate::icons::FILE_ARROW_DOWN,
        crate::icons::FLOPPY_DISK,
        crate::icons::FOLDER_OPEN,
        crate::icons::IMAGE,
        crate::icons::PALETTE,
        crate::icons::PAUSE,
        crate::icons::PLAY,
        crate::icons::SLIDERS,
        crate::icons::SMILEY,
        crate::icons::SNEAKER,
        crate::icons::SPARKLE,
        crate::icons::TRASH,
        crate::icons::USER,
        crate::icons::USER_CIRCLE,
        crate::icons::WARNING,
        crate::icons::X,
        crate::icons::SHIRT,
        crate::icons::CARET_DOWN,
        crate::icons::CARET_RIGHT,
        crate::icons::PAPER_PLANE,
        crate::icons::SIDEBAR,
        crate::icons::EXPORT,
        crate::icons::FILM,
        crate::icons::DOTS,
        crate::icons::SIGN_OUT,
        crate::icons::CHECK,
        crate::icons::FILE,
        crate::icons::CODE,
        crate::icons::MOUSE,
        crate::icons::BROOM,
    ];

    #[test]
    fn phosphor_directly_follows_inter() {
        let fonts = definitions();
        let family = &fonts.families[&FontFamily::Proportional];
        assert_eq!(family[0], "inter");
        assert_eq!(family[1], "phosphor");
    }

    #[test]
    fn inter_does_not_shadow_any_icon() {
        let inter = ab_glyph::FontRef::try_from_slice(INTER).expect("inter parses");
        for icon in ICONS {
            let ch = icon.chars().next().expect("icon has a char");
            assert_eq!(
                inter.glyph_id(ch).0,
                0,
                "Inter maps U+{:04X}, which would hide the Phosphor icon",
                ch as u32
            );
        }
    }

    #[test]
    fn inter_still_covers_text() {
        let inter = ab_glyph::FontRef::try_from_slice(INTER).expect("inter parses");
        for ch in "OpenStage Avatar 0123456789 ×°…—".chars() {
            assert_ne!(inter.glyph_id(ch).0, 0, "Inter lost {ch:?}");
        }
    }
}
