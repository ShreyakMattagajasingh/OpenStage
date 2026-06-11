//! Timeline widget data helpers for Stage 25 Animation mode.
//!
//! The timeline shows a per-bone track list for the active authored clip:
//! each row names a bone and lists which frames have keyframes. The ui crate
//! stays independent of `clip_io` types by accepting `TimelineInput` slices.

/// One bone track provided by the caller for display in the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineInput {
    /// Scene bone id, e.g. `"bone_head"`.
    pub bone_id: String,
    /// Human-friendly name (display name from rig metadata if set, otherwise bone_id).
    pub display_name: String,
    /// Sorted list of frame numbers that have keyframes on this track.
    pub frames: Vec<u32>,
}

/// One rendered track row in the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineTrack {
    pub bone_id: String,
    pub display_name: String,
    /// Frame numbers sorted ascending.
    pub keyframe_frames: Vec<u32>,
}

/// Build a sorted list of `TimelineTrack`s from `TimelineInput` slices.
///
/// Only bones that have at least one keyframe are included.
/// Tracks are sorted by `display_name` (case-insensitive).
pub fn build_timeline(inputs: &[TimelineInput]) -> Vec<TimelineTrack> {
    let mut tracks: Vec<TimelineTrack> = inputs
        .iter()
        .filter(|i| !i.frames.is_empty())
        .map(|i| {
            let mut frames = i.frames.clone();
            frames.sort_unstable();
            TimelineTrack {
                bone_id: i.bone_id.clone(),
                display_name: i.display_name.clone(),
                keyframe_frames: frames,
            }
        })
        .collect();
    tracks.sort_by_key(|t| t.display_name.to_lowercase());
    tracks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_tracks_sorted_by_bone_name() {
        let inputs = vec![
            TimelineInput {
                bone_id: "bone_upperarm_r".into(),
                display_name: "Upper Arm R".into(),
                frames: vec![0, 15, 30],
            },
            TimelineInput {
                bone_id: "bone_head".into(),
                display_name: "Head".into(),
                frames: vec![0, 30],
            },
            // Empty track should be excluded.
            TimelineInput {
                bone_id: "bone_foot_l".into(),
                display_name: "Foot L".into(),
                frames: vec![],
            },
        ];
        let tracks = build_timeline(&inputs);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].display_name, "Head");
        assert_eq!(tracks[1].display_name, "Upper Arm R");
        assert_eq!(tracks[0].keyframe_frames, vec![0, 30]);
    }
}
