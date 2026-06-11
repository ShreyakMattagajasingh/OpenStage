//! Asset metadata schema v2. One `AssetMeta` per asset; lives on disk as a JSON
//! sidecar under `assets/processed/metadata/<id>.json` and is mirrored into the
//! SQLite catalog by `database::Catalog`.
//!
//! Schema v1 sidecars load cleanly into v2 — all new fields have `serde(default)`.

use serde::{Deserialize, Serialize};

/// Visual dimensions shared across all asset categories.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AssetVisualMeta {
    // ── Shared ────────────────────────────────────────────────────────────────
    pub silhouette: Option<String>,
    pub style: Option<String>,
    pub coverage: Option<String>,
    pub bulk: Option<String>,

    // ── Hair-specific ─────────────────────────────────────────────────────────
    pub length: Option<String>,
    pub volume: Option<String>,
    pub bangs: Option<bool>,
    pub covers_forehead: Option<bool>,

    // ── Clothing-specific ─────────────────────────────────────────────────────
    pub fit: Option<String>,
    pub sleeve_length: Option<String>,
    pub hem_length: Option<String>,
    pub neckline: Option<String>,
    pub layer: Option<String>,

    // ── Accessory-specific ────────────────────────────────────────────────────
    pub mount_type: Option<String>,
    pub occupies_head_region: Option<bool>,
    pub occupies_face_region: Option<bool>,
}

/// Declares that this asset requires (or works with) a specific attachment point.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AttachmentRule {
    pub attachment_point_id: String,
    pub required: bool,
    pub note: Option<String>,
}

/// Describes one user-facing color customization slot on this asset.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ColorSlotMeta {
    pub slot_name: String,
    pub default_color: Option<[f32; 3]>,
    pub label: Option<String>,
}

/// Per-asset metadata. Fields new in v2 all carry `serde(default)` so that
/// existing v1 JSON sidecars continue to deserialise without changes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AssetMeta {
    // ── v1 fields (unchanged) ─────────────────────────────────────────────────
    /// Stable identifier, unique across the catalog. e.g. `"body_duck_001"`.
    pub id: String,
    /// Human-readable name shown in the UI.
    pub display_name: String,
    pub category: AssetCategory,
    /// Path to the asset file, relative to `assets/processed/`.
    pub model: String,
    #[serde(default)]
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub supports_color: bool,
    #[serde(default)]
    pub default_color: Option<[f32; 3]>,
    #[serde(default)]
    pub compatible_body_types: Vec<String>,
    #[serde(default)]
    pub compatible_skeleton: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Schema version. 1 = original; 2 = this release.
    #[serde(default = "default_schema_version")]
    pub version: u32,

    // ── v2 fields ─────────────────────────────────────────────────────────────
    /// Machine-readable semantic tags for agent/script queries.
    #[serde(default)]
    pub semantic_tags: Vec<String>,
    /// Alternative names / phrases an agent might use (e.g. "hoodie" for a top).
    #[serde(default)]
    pub prompt_synonyms: Vec<String>,
    /// Visual style descriptors (e.g. "casual", "formal", "fantasy").
    #[serde(default)]
    pub style_tags: Vec<String>,
    /// Slot ids this asset is compatible with (mirrors `Slot::label()` values).
    #[serde(default)]
    pub compatible_slots: Vec<String>,
    /// Ids of assets that conflict with this one (can't be worn together).
    #[serde(default)]
    pub conflicts_with: Vec<String>,
    /// Attachment point rules (optional — only filled for accessories/hats).
    #[serde(default)]
    pub attachment_rules: Vec<AttachmentRule>,
    /// Color channel metadata (optional — only filled when `supports_color`).
    #[serde(default)]
    pub color_slots: Vec<ColorSlotMeta>,
    /// Free-form hints for generative agents ("works well with straight hair").
    #[serde(default)]
    pub generation_hints: Vec<String>,
    /// Visual dimension metadata. Optional; category-specific fields validated on import.
    #[serde(default)]
    pub visual: Option<AssetVisualMeta>,
}

fn default_schema_version() -> u32 {
    1
}

impl Default for AssetMeta {
    fn default() -> Self {
        Self {
            id: String::new(),
            display_name: String::new(),
            category: AssetCategory::Body,
            model: String::new(),
            thumbnail: None,
            supports_color: false,
            default_color: None,
            compatible_body_types: Vec::new(),
            compatible_skeleton: None,
            tags: Vec::new(),
            version: 1,
            semantic_tags: Vec::new(),
            prompt_synonyms: Vec::new(),
            style_tags: Vec::new(),
            compatible_slots: Vec::new(),
            conflicts_with: Vec::new(),
            attachment_rules: Vec::new(),
            color_slots: Vec::new(),
            generation_hints: Vec::new(),
            visual: None,
        }
    }
}

/// Validate that category-specific visual fields are not set for the wrong category.
/// Returns `Err` with a human-readable message if any mismatch is found.
pub fn validate_visual_for_category(
    category: AssetCategory,
    visual: &AssetVisualMeta,
) -> Result<(), String> {
    let is_hair = matches!(category, AssetCategory::Hair);
    let is_clothing = matches!(
        category,
        AssetCategory::Top | AssetCategory::Bottom | AssetCategory::Shoes
    );
    let is_accessory = matches!(
        category,
        AssetCategory::Hat | AssetCategory::Glasses | AssetCategory::Accessory
    );

    // Hair-only fields must not appear on non-hair assets.
    if !is_hair {
        if visual.length.is_some() {
            return Err(format!(
                "visual.length is hair-only; not valid for {:?}",
                category
            ));
        }
        if visual.volume.is_some() {
            return Err(format!(
                "visual.volume is hair-only; not valid for {:?}",
                category
            ));
        }
        if visual.bangs.is_some() {
            return Err(format!(
                "visual.bangs is hair-only; not valid for {:?}",
                category
            ));
        }
        if visual.covers_forehead.is_some() {
            return Err(format!(
                "visual.coversForehead is hair-only; not valid for {:?}",
                category
            ));
        }
    }

    // Clothing-only fields must not appear on non-clothing assets.
    if !is_clothing {
        if visual.fit.is_some() {
            return Err(format!(
                "visual.fit is clothing-only; not valid for {:?}",
                category
            ));
        }
        if visual.sleeve_length.is_some() {
            return Err(format!(
                "visual.sleeveLength is clothing-only; not valid for {:?}",
                category
            ));
        }
        if visual.hem_length.is_some() {
            return Err(format!(
                "visual.hemLength is clothing-only; not valid for {:?}",
                category
            ));
        }
        if visual.neckline.is_some() {
            return Err(format!(
                "visual.neckline is clothing-only; not valid for {:?}",
                category
            ));
        }
        if visual.layer.is_some() {
            return Err(format!(
                "visual.layer is clothing-only; not valid for {:?}",
                category
            ));
        }
    }

    // Accessory-only fields must not appear on non-accessory assets.
    if !is_accessory {
        if visual.mount_type.is_some() {
            return Err(format!(
                "visual.mountType is accessory-only; not valid for {:?}",
                category
            ));
        }
        if visual.occupies_head_region.is_some() {
            return Err(format!(
                "visual.occupiesHeadRegion is accessory-only; not valid for {:?}",
                category
            ));
        }
        if visual.occupies_face_region.is_some() {
            return Err(format!(
                "visual.occupiesFaceRegion is accessory-only; not valid for {:?}",
                category
            ));
        }
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AssetCategory {
    Body,
    Head,
    Hair,
    Top,
    Bottom,
    Shoes,
    Hat,
    Glasses,
    Accessory,
    Animation,
    Pose,
    Background,
    Material,
}

impl AssetCategory {
    /// String form used in SQLite (snake_case, matches `serde(rename_all)`).
    pub fn as_sql_str(self) -> &'static str {
        match self {
            Self::Body => "body",
            Self::Head => "head",
            Self::Hair => "hair",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Shoes => "shoes",
            Self::Hat => "hat",
            Self::Glasses => "glasses",
            Self::Accessory => "accessory",
            Self::Animation => "animation",
            Self::Pose => "pose",
            Self::Background => "background",
            Self::Material => "material",
        }
    }

    pub fn from_sql_str(s: &str) -> Option<Self> {
        Some(match s {
            "body" => Self::Body,
            "head" => Self::Head,
            "hair" => Self::Hair,
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            "shoes" => Self::Shoes,
            "hat" => Self::Hat,
            "glasses" => Self::Glasses,
            "accessory" => Self::Accessory,
            "animation" => Self::Animation,
            "pose" => Self::Pose,
            "background" => Self::Background,
            "material" => Self::Material,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_sidecar_loads_into_v2_with_defaults() {
        let v1_json = r#"{
            "id": "top_old_001",
            "displayName": "Old Top",
            "category": "top",
            "model": "avatars/tops/top_old_001.glb",
            "version": 1
        }"#;
        let meta: AssetMeta = serde_json::from_str(v1_json).expect("v1 parses");
        assert_eq!(meta.id, "top_old_001");
        assert_eq!(meta.version, 1);
        // All v2 fields default to empty.
        assert!(meta.semantic_tags.is_empty());
        assert!(meta.prompt_synonyms.is_empty());
        assert!(meta.style_tags.is_empty());
        assert!(meta.visual.is_none());
        assert!(meta.generation_hints.is_empty());
    }

    #[test]
    fn invalid_visual_category_rejected() {
        // Setting a hair-only field on a Top asset must fail.
        let visual = AssetVisualMeta {
            length: Some("long".into()),
            ..Default::default()
        };
        let result = validate_visual_for_category(AssetCategory::Top, &visual);
        assert!(result.is_err(), "hair-only field on top should be rejected");

        // Setting a clothing-only field on a Hat must fail.
        let visual2 = AssetVisualMeta {
            sleeve_length: Some("short".into()),
            ..Default::default()
        };
        let result2 = validate_visual_for_category(AssetCategory::Hat, &visual2);
        assert!(
            result2.is_err(),
            "clothing-only field on hat should be rejected"
        );

        // Valid: hair asset with hair fields.
        let visual3 = AssetVisualMeta {
            length: Some("long".into()),
            volume: Some("high".into()),
            style: Some("wavy".into()),
            ..Default::default()
        };
        assert!(validate_visual_for_category(AssetCategory::Hair, &visual3).is_ok());
    }
}
