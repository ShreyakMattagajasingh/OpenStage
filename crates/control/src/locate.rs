//! Where is the user-data folder? The app and the MCP server must agree on it
//! because the discovery file lives there. The app resolves it with
//! `engine_core::paths`; this mirrors the same rules without depending on the
//! UI stack.

use std::path::{Path, PathBuf};

use crate::discovery::discovery_path;

pub const USER_DATA_ENV: &str = "AVATAR_STUDIO_USER_DATA";
pub const PORTABLE_ENV: &str = "AVATAR_STUDIO_PORTABLE";
pub const PORTABLE_MARKER: &str = "avatar_studio.portable";
pub const USER_DATA_DIR_NAME: &str = "AvatarStudio";

/// Candidate user-data folders, most likely first, without duplicates:
/// explicit override, the environment variable, then the layout implied by the
/// app executable (portable, workspace `target/<profile>`, installed).
pub fn candidate_user_data_dirs(explicit: Option<&Path>, app_exe: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    if let Some(p) = explicit {
        push(p.to_path_buf());
    }
    if let Ok(p) = std::env::var(USER_DATA_ENV) {
        if !p.is_empty() {
            push(PathBuf::from(p));
        }
    }
    let exe_dir = app_exe.and_then(Path::parent);
    let portable_env = matches!(
        std::env::var(PORTABLE_ENV).as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE")
    );
    if let Some(dir) = exe_dir {
        if portable_env || dir.join(PORTABLE_MARKER).exists() {
            push(dir.join("user_data"));
        }
        // <root>/target/<profile>/app -> <root>/user_data
        if dir
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == "target")
        {
            if let Some(root) = dir.parent().and_then(Path::parent) {
                push(root.join("user_data"));
            }
        }
        push(dir.join("user_data"));
    }
    if let Some(local) = dirs::data_local_dir() {
        push(local.join(USER_DATA_DIR_NAME));
    }
    out
}

/// The folder to use when the app has to be started: the first candidate.
pub fn launch_user_data_dir(explicit: Option<&Path>, app_exe: Option<&Path>) -> PathBuf {
    candidate_user_data_dirs(explicit, app_exe)
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from("user_data"))
}

/// The first candidate that has a discovery file.
pub fn folder_with_discovery(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates
        .iter()
        .find(|d| discovery_path(d).is_file())
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_comes_first_and_duplicates_collapse() {
        let c =
            candidate_user_data_dirs(Some(Path::new("X:/ud")), Some(Path::new("X:/ud/app.exe")));
        assert_eq!(c[0], PathBuf::from("X:/ud"));
        let n = c
            .iter()
            .filter(|p| p.as_path() == Path::new("X:/ud"))
            .count();
        assert_eq!(n, 1);
    }

    #[test]
    fn workspace_layout_points_at_the_workspace_user_data() {
        let exe = PathBuf::from("W:/proj/target/debug/avatar_desktop.exe");
        let c = candidate_user_data_dirs(None, Some(&exe));
        assert!(c.contains(&PathBuf::from("W:/proj/user_data")), "{c:?}");
    }

    #[test]
    fn finds_the_folder_that_has_a_discovery_file() {
        let a = std::env::temp_dir().join(format!("control_loc_a_{}", std::process::id()));
        let b = std::env::temp_dir().join(format!("control_loc_b_{}", std::process::id()));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(discovery_path(&b), "{}").unwrap();
        assert_eq!(
            folder_with_discovery(&[a.clone(), b.clone()]),
            Some(b.clone())
        );
        let _ = std::fs::remove_dir_all(a);
        let _ = std::fs::remove_dir_all(b);
    }
}
