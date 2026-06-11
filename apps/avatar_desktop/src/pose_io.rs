//! Pose save/load helpers for Stage 24.
//!
//! Poses are stored as JSON in `user_data/poses/<id>.json`, mirroring the
//! `user_data/characters/` pattern. Each file contains a single `SavedPose`.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Per-bone override stored inside a `SavedPose`.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BoneOverrideEntry {
    pub translation: Option<[f32; 3]>,
    pub rotation: Option<[f32; 4]>,
    pub scale: Option<[f32; 3]>,
}

/// A named snapshot of bone transform overrides.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedPose {
    /// Stable slug used as the on-disk filename stem.
    pub id: String,
    pub name: String,
    /// ISO 8601 creation timestamp.
    pub created_at: String,
    /// Map from bone scene-id (e.g. `"bone_head"`) to override values.
    /// Only bones with at least one non-default component are included.
    #[serde(default)]
    pub bone_overrides: HashMap<String, BoneOverrideEntry>,
}

/// Load all `*.json` files from `poses_dir` as `SavedPose` records.
/// Missing directory or unparseable files are silently skipped.
/// Returned list is sorted by `name`.
pub fn load_poses(poses_dir: &Path) -> Vec<SavedPose> {
    let mut poses = Vec::new();
    let Ok(entries) = std::fs::read_dir(poses_dir) else {
        return poses;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(pose) = serde_json::from_str::<SavedPose>(&text) else {
            continue;
        };
        poses.push(pose);
    }
    poses.sort_by(|a, b| a.name.cmp(&b.name));
    poses
}

/// Serialize `pose` and write it to `<poses_dir>/<pose.id>.json`.
/// Creates the directory if it doesn't exist.
pub fn save_pose(poses_dir: &Path, pose: &SavedPose) -> Result<()> {
    std::fs::create_dir_all(poses_dir)
        .with_context(|| format!("create poses dir {}", poses_dir.display()))?;
    let path = poses_dir.join(format!("{}.json", pose.id));
    let text = serde_json::to_string_pretty(pose).context("serialize pose")?;
    std::fs::write(&path, text).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// Delete `<poses_dir>/<id>.json`. Returns an error if the file is missing.
pub fn delete_pose(poses_dir: &Path, id: &str) -> Result<()> {
    let path = poses_dir.join(format!("{id}.json"));
    std::fs::remove_file(&path).with_context(|| format!("delete {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_pose_round_trips_json() {
        let mut overrides = HashMap::new();
        overrides.insert(
            "bone_head".to_string(),
            BoneOverrideEntry {
                translation: Some([0.1, 0.2, 0.3]),
                rotation: Some([0.0, 0.0, 0.0, 1.0]),
                scale: None,
            },
        );
        let pose = SavedPose {
            id: "pose_001".to_string(),
            name: "Wave".to_string(),
            created_at: "2026-05-18T00:00:00Z".to_string(),
            bone_overrides: overrides,
        };
        let json = serde_json::to_string_pretty(&pose).unwrap();
        let parsed: SavedPose = serde_json::from_str(&json).unwrap();
        assert_eq!(pose, parsed);
        assert!(json.contains("\"boneOverrides\""));
        assert!(json.contains("bone_head"));
    }
}
