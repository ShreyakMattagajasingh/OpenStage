//! Clip Gallery data helpers for Stage 25 Animation mode.

/// A single row in the Clip Gallery left-panel section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipGalleryRow {
    pub id: String,
    pub name: String,
    pub fps: u32,
    pub duration_frames: u32,
    pub active: bool,
}

/// Build a sorted list of `ClipGalleryRow`s from flat id/name/fps/frames tuples.
///
/// Rows are returned sorted by `name` (case-insensitive); the sort is stable
/// so ties preserve input order.
pub fn build_clip_gallery(
    clips: &[(impl AsRef<str>, impl AsRef<str>, u32, u32)],
    active_id: Option<&str>,
) -> Vec<ClipGalleryRow> {
    let mut rows: Vec<ClipGalleryRow> = clips
        .iter()
        .map(|(id, name, fps, frames)| {
            let id = id.as_ref().to_string();
            let name = name.as_ref().to_string();
            let active = active_id.is_some_and(|a| a == id);
            ClipGalleryRow {
                id,
                name,
                fps: *fps,
                duration_frames: *frames,
                active,
            }
        })
        .collect();
    rows.sort_by_key(|r| r.name.to_lowercase());
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_gallery_rows_sorted_by_name() {
        let clips = vec![
            (
                "clip_c".to_string(),
                "Zombie Walk".to_string(),
                30u32,
                120u32,
            ),
            ("clip_a".to_string(), "Idle".to_string(), 24u32, 60u32),
            ("clip_b".to_string(), "Wave".to_string(), 30u32, 90u32),
        ];
        let rows = build_clip_gallery(&clips, None);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].name, "Idle");
        assert_eq!(rows[1].name, "Wave");
        assert_eq!(rows[2].name, "Zombie Walk");
        assert!(rows.iter().all(|r| !r.active));
        assert_eq!(rows[0].fps, 24);
    }

    #[test]
    fn clip_gallery_active_highlighted() {
        let clips = vec![
            ("clip_wave".to_string(), "Wave".to_string(), 30u32, 60u32),
            ("clip_idle".to_string(), "Idle".to_string(), 24u32, 120u32),
        ];
        let rows = build_clip_gallery(&clips, Some("clip_wave"));
        let wave = rows.iter().find(|r| r.id == "clip_wave").unwrap();
        let idle = rows.iter().find(|r| r.id == "clip_idle").unwrap();
        assert!(wave.active);
        assert!(!idle.active);
    }
}
