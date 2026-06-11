use std::collections::BTreeSet;

use scene::{SceneGraph, SceneId, SceneObjectKind};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkeletonTreeNode {
    pub id: String,
    pub name: String,
    pub depth: u8,
    pub has_children: bool,
    pub collapsed: bool,
    pub is_attachment: bool,
}

pub fn build_skeleton_tree(
    graph: &SceneGraph,
    collapsed: &BTreeSet<String>,
) -> Vec<SkeletonTreeNode> {
    let Some(skeleton) = graph.list_skeletons().into_iter().next() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for child in graph.list_children(&skeleton.id) {
        if matches!(
            child.kind,
            SceneObjectKind::Bone | SceneObjectKind::AttachmentPoint
        ) {
            push_node(graph, child.id.clone(), 0, collapsed, &mut out);
        }
    }
    out
}

fn push_node(
    graph: &SceneGraph,
    id: SceneId,
    depth: u8,
    collapsed: &BTreeSet<String>,
    out: &mut Vec<SkeletonTreeNode>,
) {
    let Some(object) = graph.get_object(&id) else {
        return;
    };
    let children: Vec<_> = graph
        .list_children(&id)
        .into_iter()
        .filter(|child| {
            matches!(
                child.kind,
                SceneObjectKind::Bone | SceneObjectKind::AttachmentPoint
            )
        })
        .collect();
    let row_id = object.id.as_str().to_string();
    let row = SkeletonTreeNode {
        id: row_id.clone(),
        name: object
            .metadata
            .get("display_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&object.name)
            .to_string(),
        depth,
        has_children: !children.is_empty(),
        collapsed: collapsed.contains(&row_id),
        is_attachment: object.kind == SceneObjectKind::AttachmentPoint,
    };
    out.push(row);
    if collapsed.contains(&row_id) {
        return;
    }
    for child in children {
        push_node(
            graph,
            child.id.clone(),
            depth.saturating_add(1),
            collapsed,
            out,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scene::{SceneObject, SceneObjectKind};

    fn object(id: &str, name: &str, kind: SceneObjectKind, parent: Option<&str>) -> SceneObject {
        let mut object = SceneObject::new(id, name, kind).unwrap();
        if let Some(parent) = parent {
            object.parent = Some(SceneId::new(parent).unwrap());
        }
        object
    }

    #[test]
    fn build_tree_tracks_depth() {
        let mut graph = SceneGraph::new();
        graph
            .insert(object(
                "skeleton_avatar_001",
                "Skeleton",
                SceneObjectKind::Skeleton,
                None,
            ))
            .unwrap();
        graph
            .insert(object(
                "bone_root",
                "root",
                SceneObjectKind::Bone,
                Some("skeleton_avatar_001"),
            ))
            .unwrap();
        graph
            .insert(object(
                "bone_head",
                "head",
                SceneObjectKind::Bone,
                Some("bone_root"),
            ))
            .unwrap();

        let rows = build_skeleton_tree(&graph, &BTreeSet::new());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].depth, 0);
        assert_eq!(rows[1].depth, 1);
    }

    #[test]
    fn build_tree_skips_collapsed_subtrees() {
        let mut graph = SceneGraph::new();
        graph
            .insert(object(
                "skeleton_avatar_001",
                "Skeleton",
                SceneObjectKind::Skeleton,
                None,
            ))
            .unwrap();
        graph
            .insert(object(
                "bone_root",
                "root",
                SceneObjectKind::Bone,
                Some("skeleton_avatar_001"),
            ))
            .unwrap();
        graph
            .insert(object(
                "bone_head",
                "head",
                SceneObjectKind::Bone,
                Some("bone_root"),
            ))
            .unwrap();
        let collapsed = BTreeSet::from(["bone_root".to_string()]);

        let rows = build_skeleton_tree(&graph, &collapsed);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].collapsed);
    }
}
