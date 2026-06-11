//! Authored-clip save/load helpers for Stage 25.
//!
//! Authored clips are stored as JSON under `user_data/clips/<id>.json`,
//! mirroring the `user_data/poses/` pattern from Stage 24.
//! They are distinct from GLB-loaded `AnimationClip`s: authored clips are
//! created by the user in the editor and can be saved, deleted, and played
//! back after conversion via `to_animation_clip`.

use std::collections::HashMap;
use std::path::Path;

use animation::{
    AnimationChannel, AnimationClip, BoneIndex, Interpolation, Keyframe, TransformTrack,
};
use anyhow::{Context, Result};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

/// One bone's keyframe data inside a `SavedClip`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClipKeyframe {
    pub frame: u32,
    pub translation: Option<[f32; 3]>,
    pub rotation: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,
}

/// One bone track inside a `SavedClip`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClipTrack {
    /// Scene bone id, e.g. `"bone_head"`.
    pub bone_id: String,
    pub keyframes: Vec<ClipKeyframe>,
}

/// A user-authored animation clip stored on disk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedClip {
    pub id: String,
    pub name: String,
    pub fps: u32,
    pub duration_frames: u32,
    pub looping: bool,
    #[serde(default)]
    pub tracks: Vec<ClipTrack>,
}

/// Load all `*.json` files from `clips_dir` as `SavedClip` records.
/// Missing directory or unparseable files are silently skipped.
/// Returned list is sorted by `name`.
pub fn load_clips(clips_dir: &Path) -> Vec<SavedClip> {
    let mut clips = Vec::new();
    let Ok(entries) = std::fs::read_dir(clips_dir) else {
        return clips;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(clip) = serde_json::from_str::<SavedClip>(&text) else {
            continue;
        };
        clips.push(clip);
    }
    clips.sort_by(|a, b| a.name.cmp(&b.name));
    clips
}

/// Serialize `clip` and write it to `<clips_dir>/<clip.id>.json`.
/// Creates the directory if it doesn't exist.
pub fn save_clip(clips_dir: &Path, clip: &SavedClip) -> Result<()> {
    std::fs::create_dir_all(clips_dir)
        .with_context(|| format!("create clips dir {}", clips_dir.display()))?;
    let path = clips_dir.join(format!("{}.json", clip.id));
    let text = serde_json::to_string_pretty(clip).context("serialize clip")?;
    std::fs::write(&path, text).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// Delete `<clips_dir>/<id>.json`.
pub fn delete_clip(clips_dir: &Path, id: &str) -> Result<()> {
    let path = clips_dir.join(format!("{id}.json"));
    std::fs::remove_file(&path).with_context(|| format!("delete {}", path.display()))?;
    Ok(())
}

/// Convert a `SavedClip` to a runtime `AnimationClip` suitable for playback.
///
/// `bone_index_map` maps scene bone-ids (e.g. `"bone_head"`) to their
/// positional index in the loaded `Skeleton`. Built by the caller (app.rs)
/// using `bone_scene_id(&bone.name)` → index.
///
/// Keyframe frames are converted to seconds via `frame / fps`. All tracks
/// use `Interpolation::Linear`. Bones not present in the map are silently
/// skipped.
pub fn to_animation_clip(
    clip: &SavedClip,
    bone_index_map: &HashMap<String, usize>,
) -> AnimationClip {
    let fps = clip.fps.max(1) as f32;
    let duration = clip.duration_frames as f32 / fps;
    let mut channels: Vec<AnimationChannel> = Vec::new();

    for track in &clip.tracks {
        let Some(&bone_idx) = bone_index_map.get(&track.bone_id) else {
            continue;
        };
        let bone = BoneIndex(bone_idx);

        let trans_keys: Vec<Keyframe<Vec3>> = track
            .keyframes
            .iter()
            .filter_map(|kf| {
                kf.translation.map(|t| Keyframe {
                    time: kf.frame as f32 / fps,
                    value: Vec3::from(t),
                })
            })
            .collect();

        let rot_keys: Vec<Keyframe<Quat>> = track
            .keyframes
            .iter()
            .filter_map(|kf| {
                kf.rotation.map(|r| Keyframe {
                    time: kf.frame as f32 / fps,
                    value: Quat::from_array(r),
                })
            })
            .collect();

        let scale_keys: Vec<Keyframe<Vec3>> = track
            .keyframes
            .iter()
            .filter_map(|kf| {
                kf.scale.map(|s| Keyframe {
                    time: kf.frame as f32 / fps,
                    value: Vec3::from(s),
                })
            })
            .collect();

        let translation = (!trans_keys.is_empty()).then_some(TransformTrack {
            bone,
            interpolation: Interpolation::Linear,
            keys: trans_keys,
        });
        let rotation = (!rot_keys.is_empty()).then_some(TransformTrack {
            bone,
            interpolation: Interpolation::Linear,
            keys: rot_keys,
        });
        let scale = (!scale_keys.is_empty()).then_some(TransformTrack {
            bone,
            interpolation: Interpolation::Linear,
            keys: scale_keys,
        });

        if translation.is_some() || rotation.is_some() || scale.is_some() {
            channels.push(AnimationChannel {
                bone,
                translation,
                rotation,
                scale,
            });
        }
    }

    AnimationClip {
        name: clip.name.clone(),
        duration,
        channels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_clip_round_trips_json() {
        let clip = SavedClip {
            id: "clip_wave_123".to_string(),
            name: "Wave".to_string(),
            fps: 30,
            duration_frames: 60,
            looping: true,
            tracks: vec![ClipTrack {
                bone_id: "bone_head".to_string(),
                keyframes: vec![
                    ClipKeyframe {
                        frame: 0,
                        rotation: Some([0.0, 0.0, 0.0, 1.0]),
                        translation: None,
                        scale: None,
                    },
                    ClipKeyframe {
                        frame: 30,
                        rotation: Some([0.0, 0.1, 0.0, 0.995]),
                        translation: None,
                        scale: None,
                    },
                ],
            }],
        };
        let json = serde_json::to_string_pretty(&clip).unwrap();
        let parsed: SavedClip = serde_json::from_str(&json).unwrap();
        assert_eq!(clip, parsed);
        assert!(json.contains("\"fps\""));
        assert!(json.contains("bone_head"));
    }
}
