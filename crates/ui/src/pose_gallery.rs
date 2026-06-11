//! Pose Gallery data helpers for Stage 24 Pose mode.
//!
//! The gallery is a sorted list of named poses with an indicator for whichever
//! pose is currently applied. The UI crate owns the row model; actual disk I/O
//! lives in `apps/avatar_desktop/src/pose_io.rs`.

/// A single row in the Pose Gallery left-panel section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoseGalleryRow {
    /// Stable slug used as the on-disk filename stem (e.g. `"pose_wave"`).
    pub id: String,
    /// Human-readable pose name.
    pub name: String,
    /// True when this is the currently applied pose.
    pub active: bool,
}

/// Build a sorted list of `PoseGalleryRow`s from flat id/name pairs.
///
/// `poses` is `(id, name)` slices — the caller (app.rs) converts its
/// `Vec<SavedPose>` to this cheaply. Rows are returned sorted by `name`
/// (case-insensitive); the sort is stable so ties preserve input order.
pub fn build_pose_gallery(
    poses: &[(impl AsRef<str>, impl AsRef<str>)],
    active_pose_id: Option<&str>,
) -> Vec<PoseGalleryRow> {
    let mut rows: Vec<PoseGalleryRow> = poses
        .iter()
        .map(|(id, name)| {
            let id = id.as_ref().to_string();
            let name = name.as_ref().to_string();
            let active = active_pose_id.is_some_and(|a| a == id);
            PoseGalleryRow { id, name, active }
        })
        .collect();
    rows.sort_by_key(|a| a.name.to_lowercase());
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pose_gallery_rows_sorted_by_name() {
        let poses = vec![
            ("pose_c".to_string(), "Zebra Pose".to_string()),
            ("pose_a".to_string(), "Alpha Pose".to_string()),
            ("pose_b".to_string(), "Mango Pose".to_string()),
        ];
        let rows = build_pose_gallery(&poses, None);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].name, "Alpha Pose");
        assert_eq!(rows[1].name, "Mango Pose");
        assert_eq!(rows[2].name, "Zebra Pose");
        assert!(rows.iter().all(|r| !r.active));
    }

    #[test]
    fn pose_gallery_active_highlighted() {
        let poses = vec![
            ("pose_wave".to_string(), "Wave".to_string()),
            ("pose_idle".to_string(), "Idle".to_string()),
        ];
        let rows = build_pose_gallery(&poses, Some("pose_wave"));
        let wave = rows.iter().find(|r| r.id == "pose_wave").unwrap();
        let idle = rows.iter().find(|r| r.id == "pose_idle").unwrap();
        assert!(wave.active);
        assert!(!idle.active);
    }
}
