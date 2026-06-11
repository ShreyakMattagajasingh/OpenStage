//! Inspector data model. The desktop app builds an [`InspectorStatus`]
//! every frame from the live `scene::SceneGraph` + `scene::SceneSelection`
//! and the UI renders it via [`super::layout::draw_inspector_panel`].
//!
//! Keeping the data model in this crate (instead of `scene`) keeps egui-side
//! ergonomics (string IDs for serde-friendly UI actions, depth pre-computed
//! for outliner indent) out of the otherwise rendering-free scene crate.

use avatar::Slot;
use scene::{SceneGraph, SceneObject, SceneObjectKind, SceneSelection};
use serde::{Deserialize, Serialize};

/// Snapshot of the inspector contents the side-panel renders each frame.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorStatus {
    pub objects: Vec<InspectorObjectRow>,
    pub active: Option<String>,
    pub selected_count: usize,
    pub detail: Option<InspectorDetail>,
    pub filter: String,
}

/// One row in the outliner list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectorObjectRow {
    pub id: String,
    pub name: String,
    pub kind: SceneObjectKind,
    pub parent: Option<String>,
    pub depth: u8,
    pub visible: bool,
    pub locked: bool,
}

/// Per-`SceneObjectKind` detail block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum InspectorDetail {
    Avatar(InspectorAvatar),
    MeshInstance(InspectorMesh),
    Skeleton(InspectorSkeleton),
    Bone(InspectorBone),
    Material(InspectorMaterial),
    AnimationClip(InspectorClip),
    BlendshapeSet(InspectorBlendshapeSet),
    Camera(InspectorBasic),
    Light(InspectorBasic),
    Other(InspectorBasic),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorAvatar {
    pub id: String,
    pub name: String,
    pub body: Option<String>,
    pub slot_count: usize,
    pub current_clip: Option<String>,
    pub skeleton: Option<String>,
    pub expression: Option<String>,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub locked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorMesh {
    pub id: String,
    pub name: String,
    pub asset_id: Option<String>,
    pub parent: Option<String>,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub visible: bool,
    pub locked: bool,
    pub skinned: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorSkeleton {
    pub id: String,
    pub name: String,
    pub bone_count: usize,
    pub root_bone: Option<String>,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub locked: bool,
    pub attachment_points: Vec<InspectorAttachmentPoint>,
    pub available_bones: Vec<InspectorBoneChoice>,
    pub validation: Option<scene::SkeletonValidationReport>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorBone {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub locked: bool,
    pub display_name: Option<String>,
    pub translation_locked: bool,
    pub rotation_locked: bool,
    pub scale_locked: bool,
    pub mirror_bone: Option<String>,
    pub available_mirror_bones: Vec<InspectorBoneChoice>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectorBoneChoice {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectorAttachmentPoint {
    pub id: String,
    pub name: String,
    pub bone_id: String,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub compatible_slots: Vec<Slot>,
}

impl Default for InspectorAttachmentPoint {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            bone_id: String::new(),
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            compatible_slots: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorMaterial {
    pub id: String,
    pub name: String,
    pub base_color: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorClip {
    pub id: String,
    pub name: String,
    pub fps: Option<f32>,
    pub duration_frames: Option<u32>,
    pub looping: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorBlendshapeSet {
    pub id: String,
    pub current_preset: String,
    pub blend_weight: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorBasic {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub visible: bool,
    pub locked: bool,
}

/// Build the per-frame inspector state from a scene graph + selection +
/// the current filter string. `filter` matches the object id or name
/// case-insensitively; an empty filter shows every object.
pub fn build_inspector_status(
    graph: &SceneGraph,
    selection: &SceneSelection,
    filter: &str,
) -> InspectorStatus {
    let objects = build_object_rows(graph, filter);
    let active = selection
        .active_object
        .as_ref()
        .map(|id| id.as_str().to_string());
    let selected_count = selection.selected_objects.len();
    let detail = active
        .as_ref()
        .and_then(|id| graph.get_object(&id.as_str().try_into().ok()?))
        .map(|obj| build_detail(graph, obj));
    InspectorStatus {
        objects,
        active,
        selected_count,
        detail,
        filter: filter.to_string(),
    }
}

fn build_object_rows(graph: &SceneGraph, filter: &str) -> Vec<InspectorObjectRow> {
    let mut rows = Vec::new();
    let filter_lc = filter.trim().to_lowercase();
    for obj in graph.list_objects() {
        if !filter_lc.is_empty() {
            let id_match = obj.id.as_str().to_lowercase().contains(&filter_lc);
            let name_match = obj.name.to_lowercase().contains(&filter_lc);
            if !id_match && !name_match {
                continue;
            }
        }
        let depth = compute_depth(graph, obj);
        rows.push(InspectorObjectRow {
            id: obj.id.as_str().to_string(),
            name: obj.name.clone(),
            kind: obj.kind,
            parent: obj.parent.as_ref().map(|p| p.as_str().to_string()),
            depth,
            visible: obj.visible,
            locked: obj.locked,
        });
    }
    rows
}

fn compute_depth(graph: &SceneGraph, obj: &SceneObject) -> u8 {
    let mut depth: u8 = 0;
    let mut cursor = obj.parent.clone();
    while let Some(parent_id) = cursor {
        depth = depth.saturating_add(1);
        cursor = graph.get_object(&parent_id).and_then(|p| p.parent.clone());
        if depth >= 16 {
            break;
        }
    }
    depth
}

fn build_detail(graph: &SceneGraph, obj: &SceneObject) -> InspectorDetail {
    match obj.kind {
        SceneObjectKind::Avatar => InspectorDetail::Avatar(InspectorAvatar {
            id: obj.id.as_str().to_string(),
            name: obj.name.clone(),
            body: obj.asset_id.clone(),
            slot_count: graph.list_children(&obj.id).len(),
            current_clip: obj
                .metadata
                .get("current_clip")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            skeleton: obj
                .metadata
                .get("skeleton")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            expression: obj
                .metadata
                .get("expression")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            translation: obj.transform.translation,
            rotation: obj.transform.rotation,
            scale: obj.transform.scale,
            locked: obj.locked,
        }),
        SceneObjectKind::MeshInstance | SceneObjectKind::SkinnedMeshInstance => {
            InspectorDetail::MeshInstance(InspectorMesh {
                id: obj.id.as_str().to_string(),
                name: obj.name.clone(),
                asset_id: obj.asset_id.clone(),
                parent: obj.parent.as_ref().map(|p| p.as_str().to_string()),
                translation: obj.transform.translation,
                rotation: obj.transform.rotation,
                scale: obj.transform.scale,
                visible: obj.visible,
                locked: obj.locked,
                skinned: matches!(obj.kind, SceneObjectKind::SkinnedMeshInstance),
            })
        }
        SceneObjectKind::Skeleton => {
            let descendants = graph.list_descendants(&obj.id);
            let bones: Vec<&SceneObject> = descendants
                .iter()
                .filter_map(|id| graph.get_object(id))
                .filter(|c| matches!(c.kind, SceneObjectKind::Bone))
                .collect();
            let attachment_points: Vec<&SceneObject> = descendants
                .iter()
                .filter_map(|id| graph.get_object(id))
                .filter(|c| matches!(c.kind, SceneObjectKind::AttachmentPoint))
                .collect();
            let available_bones = bone_choices(&bones);
            let root_bone = bones
                .iter()
                .find(|b| b.parent.as_ref() == Some(&obj.id))
                .map(|b| b.id.as_str().to_string());
            InspectorDetail::Skeleton(InspectorSkeleton {
                id: obj.id.as_str().to_string(),
                name: obj.name.clone(),
                bone_count: bones.len(),
                root_bone,
                translation: obj.transform.translation,
                rotation: obj.transform.rotation,
                scale: obj.transform.scale,
                locked: obj.locked,
                attachment_points: attachment_points
                    .into_iter()
                    .map(|attachment| build_attachment_point(graph, attachment))
                    .collect(),
                available_bones,
                validation: graph.validate_skeleton(&obj.id).ok(),
            })
        }
        SceneObjectKind::Bone => InspectorDetail::Bone(InspectorBone {
            id: obj.id.as_str().to_string(),
            name: obj.name.clone(),
            parent: obj.parent.as_ref().map(|p| p.as_str().to_string()),
            translation: obj.transform.translation,
            rotation: obj.transform.rotation,
            scale: obj.transform.scale,
            locked: obj.locked,
            display_name: obj
                .metadata
                .get("display_name")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            translation_locked: obj
                .metadata
                .get("translation_locked")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            rotation_locked: obj
                .metadata
                .get("rotation_locked")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            scale_locked: obj
                .metadata
                .get("scale_locked")
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            mirror_bone: obj
                .metadata
                .get("mirror_bone")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            available_mirror_bones: bone_choices(
                &graph
                    .list_bones()
                    .into_iter()
                    .filter(|bone| bone.id != obj.id)
                    .collect::<Vec<_>>(),
            ),
        }),
        SceneObjectKind::Material => InspectorDetail::Material(InspectorMaterial {
            id: obj.id.as_str().to_string(),
            name: obj.name.clone(),
            base_color: obj
                .metadata
                .get("base_color")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    if arr.len() == 3 {
                        let r = arr[0].as_f64()? as f32;
                        let g = arr[1].as_f64()? as f32;
                        let b = arr[2].as_f64()? as f32;
                        Some([r, g, b])
                    } else {
                        None
                    }
                }),
        }),
        SceneObjectKind::AnimationClip => InspectorDetail::AnimationClip(InspectorClip {
            id: obj.id.as_str().to_string(),
            name: obj.name.clone(),
            fps: obj
                .metadata
                .get("fps")
                .and_then(|v| v.as_f64())
                .map(|v| v as f32),
            duration_frames: obj
                .metadata
                .get("duration_frames")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32),
            looping: obj.metadata.get("looping").and_then(|v| v.as_bool()),
        }),
        SceneObjectKind::BlendshapeSet => InspectorDetail::BlendshapeSet(InspectorBlendshapeSet {
            id: obj.id.as_str().to_string(),
            current_preset: obj
                .metadata
                .get("expression")
                .and_then(|v| v.as_str())
                .unwrap_or("neutral")
                .to_string(),
            blend_weight: obj
                .metadata
                .get("blend_weight")
                .and_then(|v| v.as_f64())
                .map(|v| v as f32)
                .unwrap_or(1.0),
        }),
        SceneObjectKind::Camera => InspectorDetail::Camera(basic(obj, "camera")),
        SceneObjectKind::Light => InspectorDetail::Light(basic(obj, "light")),
        _ => InspectorDetail::Other(basic(obj, kind_label(obj.kind))),
    }
}

fn basic(obj: &SceneObject, kind: &str) -> InspectorBasic {
    InspectorBasic {
        id: obj.id.as_str().to_string(),
        name: obj.name.clone(),
        kind: kind.to_string(),
        translation: obj.transform.translation,
        rotation: obj.transform.rotation,
        scale: obj.transform.scale,
        visible: obj.visible,
        locked: obj.locked,
    }
}

fn bone_choices(bones: &[&SceneObject]) -> Vec<InspectorBoneChoice> {
    bones
        .iter()
        .map(|bone| InspectorBoneChoice {
            id: bone.id.as_str().to_string(),
            label: bone
                .metadata
                .get("display_name")
                .and_then(|value| value.as_str())
                .unwrap_or(&bone.name)
                .to_string(),
        })
        .collect()
}

fn build_attachment_point(_graph: &SceneGraph, object: &SceneObject) -> InspectorAttachmentPoint {
    let compatible_slots = object
        .metadata
        .get("compatible_slots")
        .and_then(|value| serde_json::from_value::<Vec<Slot>>(value.clone()).ok())
        .unwrap_or_default();
    InspectorAttachmentPoint {
        id: object.id.as_str().to_string(),
        name: object.name.clone(),
        bone_id: object
            .parent
            .as_ref()
            .map(|id| id.as_str().to_string())
            .unwrap_or_default(),
        translation: object.transform.translation,
        rotation: object.transform.rotation,
        scale: object.transform.scale,
        compatible_slots,
    }
}

/// Human label for a `SceneObjectKind` shown in the outliner / detail panel.
pub fn kind_label(kind: SceneObjectKind) -> &'static str {
    match kind {
        SceneObjectKind::Avatar => "avatar",
        SceneObjectKind::MeshInstance => "mesh",
        SceneObjectKind::SkinnedMeshInstance => "skinned mesh",
        SceneObjectKind::Skeleton => "skeleton",
        SceneObjectKind::Bone => "bone",
        SceneObjectKind::Material => "material",
        SceneObjectKind::AnimationClip => "clip",
        SceneObjectKind::Camera => "camera",
        SceneObjectKind::Light => "light",
        SceneObjectKind::Accessory => "accessory",
        SceneObjectKind::AttachmentPoint => "attachment",
        SceneObjectKind::Empty => "empty",
        SceneObjectKind::Constraint => "constraint",
        SceneObjectKind::Pose => "pose",
        SceneObjectKind::BlendshapeSet => "blendshapes",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scene::{SceneId, SceneObject, SceneObjectKind};

    fn obj(id: &str, name: &str, kind: SceneObjectKind, parent: Option<&str>) -> SceneObject {
        let mut o = SceneObject::new(id, name, kind).unwrap();
        if let Some(p) = parent {
            o.parent = Some(SceneId::new(p).unwrap());
        }
        o
    }

    #[test]
    fn outliner_rows_indent_by_depth() {
        let mut graph = SceneGraph::new();
        graph
            .insert(obj("avatar_001", "Avatar", SceneObjectKind::Avatar, None))
            .unwrap();
        graph
            .insert(obj(
                "skeleton_avatar_001",
                "Skeleton",
                SceneObjectKind::Skeleton,
                Some("avatar_001"),
            ))
            .unwrap();
        graph
            .insert(obj(
                "bone_root",
                "Root Bone",
                SceneObjectKind::Bone,
                Some("skeleton_avatar_001"),
            ))
            .unwrap();
        let status = build_inspector_status(&graph, &SceneSelection::default(), "");
        let depths: std::collections::HashMap<_, _> = status
            .objects
            .iter()
            .map(|r| (r.id.clone(), r.depth))
            .collect();
        assert_eq!(depths["avatar_001"], 0);
        assert_eq!(depths["skeleton_avatar_001"], 1);
        assert_eq!(depths["bone_root"], 2);
    }

    #[test]
    fn filter_matches_case_insensitive() {
        let mut graph = SceneGraph::new();
        graph
            .insert(obj(
                "avatar_001",
                "Phase 4 Rig",
                SceneObjectKind::Avatar,
                None,
            ))
            .unwrap();
        graph
            .insert(obj(
                "camera_main",
                "Main Camera",
                SceneObjectKind::Camera,
                None,
            ))
            .unwrap();
        let status = build_inspector_status(&graph, &SceneSelection::default(), "PHASE");
        assert_eq!(status.objects.len(), 1);
        assert_eq!(status.objects[0].id, "avatar_001");
    }

    #[test]
    fn empty_filter_lists_everything() {
        let mut graph = SceneGraph::new();
        graph
            .insert(obj("avatar_001", "Avatar", SceneObjectKind::Avatar, None))
            .unwrap();
        graph
            .insert(obj("camera_main", "Camera", SceneObjectKind::Camera, None))
            .unwrap();
        let status = build_inspector_status(&graph, &SceneSelection::default(), "");
        assert_eq!(status.objects.len(), 2);
    }

    #[test]
    fn active_selection_drives_detail() {
        let mut graph = SceneGraph::new();
        graph
            .insert(obj(
                "avatar_001",
                "Phase 4 Rig",
                SceneObjectKind::Avatar,
                None,
            ))
            .unwrap();
        let mut sel = SceneSelection::default();
        sel.set_objects([SceneId::new("avatar_001").unwrap()]);
        let status = build_inspector_status(&graph, &sel, "");
        assert_eq!(status.active.as_deref(), Some("avatar_001"));
        assert_eq!(status.selected_count, 1);
        assert!(matches!(status.detail, Some(InspectorDetail::Avatar(_))));
    }

    #[test]
    fn bone_detail_picks_up_metadata() {
        let mut graph = SceneGraph::new();
        let mut bone = obj("bone_head", "head", SceneObjectKind::Bone, None);
        bone.metadata
            .insert("display_name".into(), serde_json::json!("Head Bone"));
        bone.metadata
            .insert("translation_locked".into(), serde_json::json!(true));
        bone.metadata
            .insert("mirror_bone".into(), serde_json::json!("bone_head_r"));
        graph.insert(bone).unwrap();
        graph
            .insert(obj("bone_head_r", "head_r", SceneObjectKind::Bone, None))
            .unwrap();
        let mut sel = SceneSelection::default();
        sel.set_objects([SceneId::new("bone_head").unwrap()]);
        let status = build_inspector_status(&graph, &sel, "");
        match status.detail.expect("detail") {
            InspectorDetail::Bone(bone) => {
                assert_eq!(bone.display_name.as_deref(), Some("Head Bone"));
                assert!(bone.translation_locked);
                assert_eq!(bone.mirror_bone.as_deref(), Some("bone_head_r"));
                assert_eq!(bone.available_mirror_bones.len(), 1);
            }
            other => panic!("expected bone detail, got {other:?}"),
        }
    }
}
