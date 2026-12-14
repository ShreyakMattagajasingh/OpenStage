use serde::{Deserialize, Serialize};

use crate::icons;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EditorMode {
    #[default]
    Character,
    Customize,
    Object,
    MeshEdit,
    Rig,
    Pose,
    Animation,
    Expression,
    Material,
    Asset,
    Export,
    Ai,
}

impl EditorMode {
    pub const ALL: [Self; 12] = [
        Self::Character,
        Self::Customize,
        Self::Object,
        Self::MeshEdit,
        Self::Rig,
        Self::Pose,
        Self::Animation,
        Self::Expression,
        Self::Material,
        Self::Asset,
        Self::Export,
        Self::Ai,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Character => "Character",
            Self::Customize => "Customize",
            Self::Object => "Object",
            Self::MeshEdit => "Mesh Edit",
            Self::Rig => "Rig",
            Self::Pose => "Pose",
            Self::Animation => "Animation",
            Self::Expression => "Expression",
            Self::Material => "Material",
            Self::Asset => "Asset",
            Self::Export => "Export",
            Self::Ai => "AI",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Character => icons::USER_CIRCLE,
            Self::Customize => icons::SLIDERS,
            Self::Object => icons::ARROWS_OUT_CARDINAL,
            Self::MeshEdit => icons::POLYGON,
            Self::Rig => icons::BONE,
            Self::Pose => icons::PERSON_SIMPLE_RUN,
            Self::Animation => icons::FILM,
            Self::Expression => icons::SMILEY,
            Self::Material => icons::PALETTE,
            Self::Asset => icons::IMAGE,
            Self::Export => icons::FILE_ARROW_DOWN,
            Self::Ai => icons::SPARKLE,
        }
    }

    pub fn implemented(self) -> bool {
        matches!(
            self,
            Self::Character
                | Self::Customize
                | Self::Object
                | Self::MeshEdit
                | Self::Rig
                | Self::Pose
                | Self::Animation
                | Self::Expression
                | Self::Material
                | Self::Asset
                | Self::Export
                | Self::Ai
        )
    }

    /// Modes shown as tabs in the top bar. The rest sit in its "More" menu,
    /// so the bar fits at every window width.
    pub const PRIMARY: [Self; 4] = [Self::Character, Self::MeshEdit, Self::Animation, Self::Ai];

    pub fn is_primary(self) -> bool {
        Self::PRIMARY.contains(&self)
    }

    /// One-line description, shown as the mode tab's tooltip.
    pub fn description(self) -> &'static str {
        match self {
            Self::Character => "Pick a body and parts, place parts, save characters",
            Self::Customize => "Equipped items, colours and expression",
            Self::Object => "Transform objects and parts of the model",
            Self::MeshEdit => "Sculpt vertices and place the model's parts",
            Self::Rig => "Inspect the skeleton and attachment points",
            Self::Pose => "Save and apply bone poses",
            Self::Animation => "Play part animations and author bone clips",
            Self::Expression => "Face expression presets",
            Self::Material => "Slot colours and materials",
            Self::Asset => "Search and load assets",
            Self::Export => "Export PNG, GIF and GLB",
            Self::Ai => "Ask the assistant to fix or animate the model",
        }
    }

    /// Stage a mode is slated to arrive in, when it is not yet implemented.
    /// All current modes are implemented, so this is `None` for every variant;
    /// kept for the "coming soon" empty-state path used by future modes.
    pub fn coming_soon_stage(self) -> Option<u32> {
        debug_assert!(
            self.implemented(),
            "every mode is currently implemented; update coming_soon_stage when adding one"
        );
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LeftSection {
    Categories,
    AssetList,
    Equipped,
    Gallery,
    Model,
    Export,
    Animation,
    Expression,
    Skinning,
    Diagnostics,
    SkeletonTree,
    PoseGallery,
    ClipGallery,
    ClipTimeline,
    ExpressionGallery,
    AssetSearch,
    ScriptPanel,
    ProjectPanel,
    AiChat,
    MeshEditPanel,
    /// Rigid parts of the loaded model: select, place, reset.
    Parts,
    /// Part animation clips (play / stop / delete).
    PartClips,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeLayout {
    pub left_sections: &'static [LeftSection],
    pub show_inspector: bool,
    pub show_timeline: bool,
    pub show_mode_bar: bool,
}

impl ModeLayout {
    pub fn has_section(self, section: LeftSection) -> bool {
        self.left_sections.contains(&section)
    }
}

// Sections are drawn in list order. `AiChat` is not a left-panel section any
// more (the assistant is the right-hand panel, available in every mode); in a
// mode's list it means "open the assistant when entering this mode".

const CHARACTER_SECTIONS: &[LeftSection] = &[
    LeftSection::Categories,
    LeftSection::AssetList,
    LeftSection::Model,
    LeftSection::Parts,
    LeftSection::PartClips,
    LeftSection::Equipped,
    LeftSection::Animation,
    LeftSection::Expression,
    LeftSection::Gallery,
    LeftSection::Export,
    LeftSection::Skinning,
    LeftSection::Diagnostics,
];

const CUSTOMIZE_SECTIONS: &[LeftSection] = &[
    LeftSection::Equipped,
    LeftSection::Expression,
    LeftSection::Categories,
    LeftSection::AssetList,
    LeftSection::Skinning,
    LeftSection::Animation,
    LeftSection::Model,
    LeftSection::Gallery,
    LeftSection::Export,
    LeftSection::Diagnostics,
];

const OBJECT_SECTIONS: &[LeftSection] = &[
    LeftSection::Model,
    LeftSection::Parts,
    LeftSection::PartClips,
    LeftSection::Equipped,
    LeftSection::Skinning,
    LeftSection::Diagnostics,
];

const MESH_EDIT_SECTIONS: &[LeftSection] = &[
    LeftSection::MeshEditPanel,
    LeftSection::Parts,
    LeftSection::PartClips,
    LeftSection::Model,
    LeftSection::ProjectPanel,
    LeftSection::Export,
    LeftSection::Diagnostics,
];

const RIG_SECTIONS: &[LeftSection] = &[
    LeftSection::SkeletonTree,
    LeftSection::Model,
    LeftSection::Diagnostics,
];

const POSE_SECTIONS: &[LeftSection] = &[
    LeftSection::PoseGallery,
    LeftSection::SkeletonTree,
    LeftSection::Model,
    LeftSection::Diagnostics,
];

const ANIMATION_SECTIONS: &[LeftSection] = &[
    LeftSection::PartClips,
    LeftSection::ClipGallery,
    LeftSection::ClipTimeline,
    LeftSection::Animation,
    LeftSection::Model,
    LeftSection::Diagnostics,
];

const EXPRESSION_MODE_SECTIONS: &[LeftSection] = &[
    LeftSection::ExpressionGallery,
    LeftSection::Model,
    LeftSection::Diagnostics,
];

const MATERIAL_SECTIONS: &[LeftSection] = &[
    LeftSection::Equipped,
    LeftSection::Expression,
    LeftSection::Skinning,
    LeftSection::Diagnostics,
];

const ASSET_SECTIONS: &[LeftSection] = &[
    LeftSection::AssetSearch,
    LeftSection::Categories,
    LeftSection::AssetList,
    LeftSection::Model,
    LeftSection::Diagnostics,
];

const AI_SECTIONS: &[LeftSection] = &[
    LeftSection::AiChat,
    LeftSection::Parts,
    LeftSection::PartClips,
    LeftSection::ProjectPanel,
    LeftSection::Export,
    LeftSection::ScriptPanel,
    LeftSection::Model,
    LeftSection::Diagnostics,
];

const EXPORT_SECTIONS: &[LeftSection] = &[
    LeftSection::Export,
    LeftSection::Model,
    LeftSection::Diagnostics,
];

pub fn mode_layout(mode: EditorMode) -> ModeLayout {
    let left_sections = match mode {
        EditorMode::Character => CHARACTER_SECTIONS,
        EditorMode::Customize => CUSTOMIZE_SECTIONS,
        EditorMode::Object => OBJECT_SECTIONS,
        EditorMode::MeshEdit => MESH_EDIT_SECTIONS,
        EditorMode::Rig => RIG_SECTIONS,
        EditorMode::Material => MATERIAL_SECTIONS,
        EditorMode::Asset => ASSET_SECTIONS,
        EditorMode::Export => EXPORT_SECTIONS,
        EditorMode::Pose => POSE_SECTIONS,
        EditorMode::Animation => ANIMATION_SECTIONS,
        EditorMode::Expression => EXPRESSION_MODE_SECTIONS,
        EditorMode::Ai => AI_SECTIONS,
    };
    ModeLayout {
        left_sections,
        show_inspector: true,
        show_timeline: false,
        show_mode_bar: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_modes_cover_every_variant() {
        assert_eq!(EditorMode::ALL.len(), 12);
        assert_eq!(EditorMode::default(), EditorMode::Character);
        assert!(EditorMode::ALL.contains(&EditorMode::Ai));
        assert!(EditorMode::ALL.contains(&EditorMode::MeshEdit));
    }

    #[test]
    fn labels_are_unique() {
        let mut labels: Vec<_> = EditorMode::ALL.iter().map(|mode| mode.label()).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), EditorMode::ALL.len());
    }

    #[test]
    fn ai_and_mesh_edit_show_parts_and_export() {
        for mode in [EditorMode::Ai, EditorMode::MeshEdit] {
            let layout = mode_layout(mode);
            assert!(layout.has_section(LeftSection::Parts), "{mode:?}");
            assert!(layout.has_section(LeftSection::Export), "{mode:?}");
        }
    }

    #[test]
    fn part_clips_are_reachable_where_parts_are() {
        for mode in EditorMode::ALL {
            let layout = mode_layout(mode);
            if layout.has_section(LeftSection::Parts) {
                assert!(layout.has_section(LeftSection::PartClips), "{mode:?}");
            }
        }
        assert!(mode_layout(EditorMode::Character).has_section(LeftSection::Parts));
        assert!(mode_layout(EditorMode::Animation).has_section(LeftSection::PartClips));
    }

    #[test]
    fn primary_modes_are_few_and_include_ai() {
        assert!(EditorMode::PRIMARY.len() <= 5);
        assert!(EditorMode::Ai.is_primary());
        assert!(EditorMode::Character.is_primary());
        assert!(!EditorMode::Rig.is_primary());
        for mode in EditorMode::ALL {
            assert!(!mode.description().is_empty());
        }
    }

    #[test]
    fn implemented_modes_have_sections() {
        for mode in EditorMode::ALL {
            if mode.implemented() {
                assert!(
                    !mode_layout(mode).left_sections.is_empty(),
                    "{:?} should have at least one section",
                    mode
                );
            }
        }
    }
}
