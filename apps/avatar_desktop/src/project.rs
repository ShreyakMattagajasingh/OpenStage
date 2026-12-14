//! Stage 30: Project file format — `.openstage.json`.
//!
//! `ProjectFileV1` is the canonical on-disk document. It captures the full
//! editor session state: avatar equipment, expressions, poses, clips, skeleton
//! metadata, object overrides, export settings, and asset references.
//!
//! Unknown fields are preserved through a `#[serde(flatten)]` map so that
//! project files written by a newer version of the tool survive a round-trip
//! through an older version without data loss.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

// ── Project data types ─────────────────────────────────────────────────────────

/// Root project document (schema version 1).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFileV1 {
    pub project_version: u32,
    pub project_name: String,
    pub created_at: String,
    pub modified_at: String,

    #[serde(default)]
    pub editor_mode: String,
    #[serde(default)]
    pub selection: Vec<String>,

    pub avatar: ProjectAvatarState,

    /// The model on screen. Absent in older files and for the placeholder cube.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ProjectModel>,

    /// Sculpted vertex positions. Absent when the model is unedited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_edit: Option<ProjectMeshEdit>,

    /// Rigid-part motion clips (spin a rotor, fly forward…).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub part_clips: Vec<animation::PartClip>,

    /// Segmented parts, pivots and skin weights (`part.segment`,
    /// `part.set_pivot`). Absent when the model's parts are as loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_rig: Option<ProjectPartRig>,

    #[serde(default)]
    pub skeleton: ProjectSkeletonState,

    /// Authored poses embedded directly (not by reference).
    #[serde(default)]
    pub poses: Vec<ProjectPose>,

    /// Authored animation clips embedded directly.
    #[serde(default)]
    pub clips: Vec<ProjectClip>,

    /// Per-object visibility / lock / transform overrides.
    #[serde(default)]
    pub object_overrides: Vec<ProjectObjectOverride>,

    #[serde(default)]
    pub export: ProjectExportSettings,

    /// The assistant's conversation about this project's model (text only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ai_chat: Vec<ProjectChatMessage>,

    /// Free-text AI / script notes attached to the project.
    #[serde(default)]
    pub notes: Vec<String>,

    /// Stable catalog asset IDs referenced by this project.
    #[serde(default)]
    pub asset_references: Vec<String>,

    /// Captures any unknown keys written by a newer tool version.
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// One message of the saved conversation: `role` is `user` or `assistant`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectChatMessage {
    pub role: String,
    pub text: String,
}

impl ProjectFileV1 {
    pub fn new(name: impl Into<String>) -> Self {
        let now = now_iso8601();
        Self {
            project_version: 1,
            project_name: name.into(),
            created_at: now.clone(),
            modified_at: now,
            editor_mode: "character".to_string(),
            selection: Vec::new(),
            avatar: ProjectAvatarState::default(),
            model: None,
            mesh_edit: None,
            part_clips: Vec::new(),
            ai_chat: Vec::new(),
            part_rig: None,
            skeleton: ProjectSkeletonState::default(),
            poses: Vec::new(),
            clips: Vec::new(),
            object_overrides: Vec::new(),
            export: ProjectExportSettings::default(),
            notes: Vec::new(),
            asset_references: Vec::new(),
            extra: HashMap::new(),
        }
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAvatarState {
    #[serde(default)]
    pub character_name: String,
    #[serde(default = "default_expression")]
    pub expression_preset: String,
    #[serde(default = "default_blend_weight")]
    pub expression_blend_weight: f32,
    #[serde(default)]
    pub active_pose_id: Option<String>,
    #[serde(default)]
    pub active_clip_id: Option<String>,
    #[serde(default)]
    pub slots: Vec<ProjectEquippedSlot>,
}

/// Where the loaded model came from, so it can be loaded again.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectModel {
    /// A catalog asset.
    Asset { asset_id: String },
    /// A GLB the user picked. Relative paths are relative to the project file.
    File { path: String },
    /// An AI-generated mesh with no source file; its vertices are in `meshEdit`.
    Generated { indices: Vec<u32>, label: String },
}

/// Edited vertex positions, in the model loader's vertex order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMeshEdit {
    pub positions: Vec<[f32; 3]>,
    /// Edited normals (parts rotated with `part.place`), parallel to
    /// `positions`. Absent when the file's normals still apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normals: Option<Vec<[f32; 3]>>,
    /// How placed parts sit relative to the file (rotation + scale), for the
    /// Parts panel.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub part_placements: BTreeMap<String, crate::mesh_edit::PartPlacement>,
}

/// The model's part rig as saved: segments, pivots, and the influences of
/// every vertex whose skin differs from "its own mesh part, fully".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPartRig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<animation::SegmentPart>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mesh_pivots: BTreeMap<String, [f32; 3]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mesh_parents: BTreeMap<String, String>,
    /// Vertex count of the model the weights belong to.
    pub vertex_count: usize,
    /// `[vertex, joints, weights]` for the vertices that differ from the
    /// default; `joints[0]` is the vertex's dominant part (palette slot).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skin: Vec<ProjectVertexSkin>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct ProjectVertexSkin {
    pub v: u32,
    pub j: [u16; 4],
    pub w: [f32; 4],
}

impl ProjectPartRig {
    /// Save `rig` for a model whose default labels are `defaults`.
    pub fn from_rig(rig: &animation::PartRig, defaults: &[u16]) -> Self {
        let skin = if rig.skin.len() == defaults.len() {
            rig.skin
                .iter()
                .zip(defaults)
                .enumerate()
                .filter(|(_, (s, d))| **s != animation::VertexSkin::hard(**d))
                .map(|(v, (s, _))| ProjectVertexSkin {
                    v: v as u32,
                    j: s.joints,
                    w: s.weights,
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            segments: rig.segments.clone(),
            mesh_pivots: rig.mesh_pivots.clone(),
            mesh_parents: rig.mesh_parents.clone(),
            vertex_count: defaults.len(),
            skin,
        }
    }

    /// Rebuild the rig for a model whose default labels are `defaults`;
    /// `None` when the vertex count no longer matches.
    pub fn to_rig(&self, defaults: &[u16]) -> Option<animation::PartRig> {
        if self.vertex_count != defaults.len()
            || self.skin.iter().any(|s| s.v as usize >= defaults.len())
        {
            return None;
        }
        let mut rig = animation::PartRig {
            segments: self.segments.clone(),
            mesh_pivots: self.mesh_pivots.clone(),
            mesh_parents: self.mesh_parents.clone(),
            ..Default::default()
        };
        if !self.segments.is_empty() {
            let mut skin: Vec<animation::VertexSkin> = defaults
                .iter()
                .map(|&d| animation::VertexSkin::hard(d))
                .collect();
            for s in &self.skin {
                skin[s.v as usize] = animation::VertexSkin {
                    joints: s.j,
                    weights: s.w,
                };
            }
            rig.labels = skin.iter().map(|s| s.joints[0]).collect();
            rig.skin = skin;
        }
        Some(rig)
    }
}

fn default_expression() -> String {
    "neutral".to_string()
}

fn default_blend_weight() -> f32 {
    1.0
}

/// One equipped slot stored in the project.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEquippedSlot {
    /// Snake-case slot name (e.g. `"body"`, `"hair"`).
    pub slot: String,
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint_srgb: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSkeletonState {
    #[serde(default)]
    pub bone_metadata: Vec<ProjectBoneMetadata>,
    #[serde(default)]
    pub attachment_points: Vec<ProjectAttachmentPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBoneMetadata {
    pub bone_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub translation_locked: bool,
    #[serde(default)]
    pub rotation_locked: bool,
    #[serde(default)]
    pub scale_locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror_bone_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAttachmentPoint {
    pub id: String,
    pub bone_id: String,
    pub name: String,
    pub local_translation: [f32; 3],
    pub local_rotation: [f32; 4],
    pub local_scale: [f32; 3],
    /// Snake-case slot names this attachment point accepts.
    #[serde(default)]
    pub compatible_slots: Vec<String>,
}

/// Stored pose (bone transform overrides keyed by bone scene-id).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPose {
    pub id: String,
    pub name: String,
    pub created_at: String,
    #[serde(default)]
    pub bone_overrides: HashMap<String, ProjectBoneOverride>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBoneOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<[f32; 3]>,
}

/// Stored animation clip.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectClip {
    pub id: String,
    pub name: String,
    pub fps: u32,
    pub duration_frames: u32,
    pub looping: bool,
    #[serde(default)]
    pub tracks: Vec<ProjectClipTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectClipTrack {
    pub bone_id: String,
    pub keyframes: Vec<ProjectKeyframe>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectKeyframe {
    pub frame: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectObjectOverride {
    pub object_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectExportSettings {
    pub export_size: u32,
    pub export_transparent: bool,
}

impl Default for ProjectExportSettings {
    fn default() -> Self {
        Self {
            export_size: 1024,
            export_transparent: true,
        }
    }
}

// ── Validation ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectValidationReport {
    pub valid: bool,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub asset_count: usize,
    pub missing_asset_ids: Vec<String>,
}

/// Validate a project against a set of known catalog asset IDs.
///
/// Missing asset references produce **warnings** (partial load is still
/// allowed). Empty object IDs produce **errors** (format violation).
pub fn validate_project(
    project: &ProjectFileV1,
    known_asset_ids: &[String],
) -> ProjectValidationReport {
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let mut missing_asset_ids = Vec::new();

    // Check slot asset references.
    for slot in &project.avatar.slots {
        if !known_asset_ids.contains(&slot.asset_id) {
            missing_asset_ids.push(slot.asset_id.clone());
            warnings.push(format!(
                "asset '{}' not found in catalog (slot: {})",
                slot.asset_id, slot.slot
            ));
        }
    }

    // Check asset_references list.
    for asset_id in &project.asset_references {
        if !known_asset_ids.contains(asset_id) && !missing_asset_ids.contains(asset_id) {
            missing_asset_ids.push(asset_id.clone());
            warnings.push(format!(
                "referenced asset '{}' not found in catalog",
                asset_id
            ));
        }
    }

    // Object overrides must have non-empty IDs.
    for obj in &project.object_overrides {
        if obj.object_id.trim().is_empty() {
            errors.push("object override has empty object_id".to_string());
        }
    }

    // Attachment points must have non-empty IDs.
    for ap in &project.skeleton.attachment_points {
        if ap.id.trim().is_empty() {
            errors.push("attachment point has empty id".to_string());
        }
        if ap.bone_id.trim().is_empty() {
            errors.push(format!("attachment point '{}' has empty bone_id", ap.id));
        }
    }

    // Pose IDs must be non-empty.
    for pose in &project.poses {
        if pose.id.trim().is_empty() {
            errors.push("pose has empty id".to_string());
        }
    }

    // Clip IDs must be non-empty.
    for clip in &project.clips {
        if clip.id.trim().is_empty() {
            errors.push("clip has empty id".to_string());
        }
    }

    ProjectValidationReport {
        valid: errors.is_empty(),
        warnings,
        errors,
        asset_count: project.asset_references.len(),
        missing_asset_ids,
    }
}

// ── Helpers ────────────────────────────────────────────────────────────────────

pub fn now_iso8601() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Minimal ISO 8601 UTC: "YYYY-MM-DDTHH:MM:SSZ"
    let s = secs;
    let min = s / 60;
    let hr = min / 60;
    let day_total = hr / 24;
    let sec_of_min = s % 60;
    let min_of_hr = min % 60;
    let hr_of_day = hr % 24;
    // Days since 1970-01-01; use a simple Gregorian approximation.
    let (year, month, day) = days_to_ymd(day_total);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hr_of_day, min_of_hr, sec_of_min
    )
}

fn days_to_ymd(mut days: u64) -> (u64, u64, u64) {
    let mut y = 1970u64;
    loop {
        let leap = (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
        let in_year = if leap { 366 } else { 365 };
        if days < in_year {
            break;
        }
        days -= in_year;
        y += 1;
    }
    let leap = (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
    let month_days: [u64; 12] = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut m = 1u64;
    for md in month_days {
        if days < md {
            break;
        }
        days -= md;
        m += 1;
    }
    (y, m, days + 1)
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_project() -> ProjectFileV1 {
        let mut p = ProjectFileV1::new("Test Project");
        p.editor_mode = "character".to_string();
        p.selection = vec!["avatar_001".to_string()];
        p.avatar = ProjectAvatarState {
            character_name: "Hero".to_string(),
            expression_preset: "happy".to_string(),
            expression_blend_weight: 0.8,
            active_pose_id: Some("pose_001".to_string()),
            active_clip_id: None,
            slots: vec![
                ProjectEquippedSlot {
                    slot: "body".to_string(),
                    asset_id: "body_phase4_rig_001".to_string(),
                    tint_srgb: None,
                },
                ProjectEquippedSlot {
                    slot: "hair".to_string(),
                    asset_id: "hair_short_001".to_string(),
                    tint_srgb: Some([0.2, 0.1, 0.05]),
                },
            ],
        };
        p.skeleton = ProjectSkeletonState {
            bone_metadata: vec![ProjectBoneMetadata {
                bone_id: "bone_head".to_string(),
                display_name: Some("Head".to_string()),
                translation_locked: false,
                rotation_locked: false,
                scale_locked: true,
                mirror_bone_id: None,
            }],
            attachment_points: vec![ProjectAttachmentPoint {
                id: "attach_hat_001".to_string(),
                bone_id: "bone_head".to_string(),
                name: "Hat Attach".to_string(),
                local_translation: [0.0, 0.1, 0.0],
                local_rotation: [0.0, 0.0, 0.0, 1.0],
                local_scale: [1.0, 1.0, 1.0],
                compatible_slots: vec!["hat".to_string()],
            }],
        };
        p.poses = vec![ProjectPose {
            id: "pose_001".to_string(),
            name: "Wave".to_string(),
            created_at: "2026-05-18T00:00:00Z".to_string(),
            bone_overrides: {
                let mut m = HashMap::new();
                m.insert(
                    "bone_right_arm".to_string(),
                    ProjectBoneOverride {
                        translation: None,
                        rotation: Some([0.0, 0.0, 0.3, 0.954]),
                        scale: None,
                    },
                );
                m
            },
        }];
        p.export = ProjectExportSettings {
            export_size: 2048,
            export_transparent: false,
        };
        p.asset_references = vec![
            "body_phase4_rig_001".to_string(),
            "hair_short_001".to_string(),
        ];
        p
    }

    #[test]
    fn project_file_round_trips_json() {
        let original = sample_project();
        let json = original.to_json().expect("serialize");
        let loaded = ProjectFileV1::from_json(&json).expect("deserialize");
        assert_eq!(original, loaded);
        assert!(json.contains("\"projectVersion\": 1"));
        assert!(json.contains("\"projectName\": \"Test Project\""));
        assert!(json.contains("\"expressionPreset\": \"happy\""));
        assert!(json.contains("body_phase4_rig_001"));
    }

    #[test]
    fn model_and_mesh_edit_round_trip_json() {
        for model in [
            ProjectModel::Asset {
                asset_id: "body_duck_001".to_string(),
            },
            ProjectModel::File {
                path: "models/duck.glb".to_string(),
            },
            ProjectModel::Generated {
                indices: vec![0, 1, 2],
                label: "Duck".to_string(),
            },
        ] {
            let mut original = sample_project();
            original.model = Some(model);
            original.mesh_edit = Some(ProjectMeshEdit {
                positions: vec![[0.1, -2.5, 3.25]],
                normals: Some(vec![[0.0, 0.70710677, -0.70710677]]),
                part_placements: BTreeMap::from([(
                    "blades_0".to_string(),
                    crate::mesh_edit::PartPlacement {
                        rotation: [0.70710677, 0.0, 0.0, 0.70710677],
                        scale: 1.0,
                    },
                )]),
            });
            original.part_clips = vec![serde_json::from_value(serde_json::json!({
                "id": "part_clip_flying", "name": "Flying", "durationSeconds": 2.0, "looping": true,
                "tracks": [ { "kind": "spin", "part": "blades_0", "axis": [0, 1, 0],
                              "revolutionsPerSecond": 5.0 } ]
            }))
            .unwrap()];
            let loaded = ProjectFileV1::from_json(&original.to_json().unwrap()).unwrap();
            assert_eq!(original, loaded);
        }
    }

    #[test]
    fn older_project_without_model_still_loads() {
        let json = r#"{"projectVersion":1,"projectName":"Old","createdAt":"","modifiedAt":"","avatar":{}}"#;
        let loaded = ProjectFileV1::from_json(json).unwrap();
        assert!(loaded.model.is_none());
        assert!(loaded.mesh_edit.is_none());
        assert!(loaded.part_clips.is_empty());
    }

    #[test]
    fn missing_asset_references_surfaces_warnings() {
        let project = sample_project();
        let known = vec!["body_phase4_rig_001".to_string()];
        let report = validate_project(&project, &known);
        // hair_short_001 is not in known → warning
        assert!(report.valid, "missing assets are warnings, not errors");
        assert!(
            report.warnings.iter().any(|w| w.contains("hair_short_001")),
            "expected warning for hair_short_001"
        );
        assert!(report
            .missing_asset_ids
            .contains(&"hair_short_001".to_string()));
    }

    #[test]
    fn schema_forward_compatible_load_ignores_unknown_fields() {
        let json = r#"{
            "projectVersion": 1,
            "projectName": "Future Project",
            "createdAt": "2030-01-01T00:00:00Z",
            "modifiedAt": "2030-01-01T00:00:00Z",
            "avatar": {},
            "unknownFeatureX": {"enabled": true, "factor": 42},
            "anotherFutureField": "hello"
        }"#;
        let loaded = ProjectFileV1::from_json(json).expect("should load without error");
        assert_eq!(loaded.project_name, "Future Project");
        assert_eq!(loaded.project_version, 1);
        // Extra fields are captured in `extra`.
        assert!(loaded.extra.contains_key("unknownFeatureX"));
        assert!(loaded.extra.contains_key("anotherFutureField"));
    }

    #[test]
    fn validation_catches_invalid_object_id() {
        let mut project = ProjectFileV1::new("Bad Project");
        project.object_overrides.push(ProjectObjectOverride {
            object_id: "   ".to_string(), // whitespace-only → invalid
            visible: Some(false),
            locked: None,
            translation: None,
            rotation: None,
            scale: None,
        });
        project
            .skeleton
            .attachment_points
            .push(ProjectAttachmentPoint {
                id: "".to_string(), // empty → invalid
                bone_id: "bone_head".to_string(),
                name: "Bad AP".to_string(),
                local_translation: [0.0; 3],
                local_rotation: [0.0, 0.0, 0.0, 1.0],
                local_scale: [1.0; 3],
                compatible_slots: vec![],
            });
        let report = validate_project(&project, &[]);
        assert!(!report.valid, "errors should make project invalid");
        assert!(report.errors.iter().any(|e| e.contains("object_id")));
        assert!(report.errors.iter().any(|e| e.contains("id")));
    }

    #[test]
    fn empty_project_is_valid() {
        let project = ProjectFileV1::new("Empty");
        let report = validate_project(&project, &[]);
        assert!(report.valid);
        assert!(report.warnings.is_empty());
        assert!(report.errors.is_empty());
    }
}
