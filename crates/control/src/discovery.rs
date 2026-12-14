//! The discovery file: how the MCP server finds the running app.
//!
//! `<user_data>/control.json` holds the loopback port and the random token of
//! the current launch. It is written atomically, readable only by the current
//! user (mode 0600 on Unix; on Windows inheritance is removed and only the
//! current user is granted access with `icacls`), and removed when the server
//! stops.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DISCOVERY_FILE: &str = "control.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DiscoveryInfo {
    pub v: u32,
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub app: String,
    pub version: String,
    pub started_unix: u64,
}

pub fn discovery_path(user_data: &Path) -> PathBuf {
    user_data.join(DISCOVERY_FILE)
}

pub fn read_discovery(user_data: &Path) -> io::Result<DiscoveryInfo> {
    let text = std::fs::read_to_string(discovery_path(user_data))?;
    serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Write the file atomically with owner-only permissions.
pub fn write_discovery(user_data: &Path, info: &DiscoveryInfo) -> io::Result<PathBuf> {
    std::fs::create_dir_all(user_data)?;
    let final_path = discovery_path(user_data);
    let tmp = user_data.join(format!("{DISCOVERY_FILE}.{}.tmp", info.pid));
    write_private(
        &tmp,
        &serde_json::to_vec_pretty(info).map_err(io::Error::other)?,
    )?;
    restrict_to_current_user(&tmp);
    if std::fs::rename(&tmp, &final_path).is_err() {
        // Windows cannot rename over an open/existing file in some cases.
        let _ = std::fs::remove_file(&final_path);
        std::fs::rename(&tmp, &final_path)?;
    }
    Ok(final_path)
}

/// Remove the file only when it still belongs to `token` (so a newer launch's
/// file is never deleted by an old process).
pub fn remove_discovery_if_ours(user_data: &Path, token: &str) {
    if let Ok(cur) = read_discovery(user_data) {
        if cur.token == token {
            let _ = std::fs::remove_file(discovery_path(user_data));
        }
    }
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(data)
}

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    std::fs::write(path, data)
}

#[cfg(windows)]
fn restrict_to_current_user(path: &Path) {
    // Best effort: drop inherited ACEs and grant only the current user.
    if let Ok(user) = std::env::var("USERNAME") {
        let _ = std::process::Command::new("icacls")
            .arg(path)
            .args(["/inheritance:r", "/grant:r"])
            .arg(format!("{user}:F"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(not(windows))]
fn restrict_to_current_user(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "control_disc_{name}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn info(token: &str) -> DiscoveryInfo {
        DiscoveryInfo {
            v: 1,
            pid: 4242,
            port: 5555,
            token: token.into(),
            app: "openstage".into(),
            version: "0.1.0".into(),
            started_unix: 1,
        }
    }

    #[test]
    fn write_read_remove_round_trip() {
        let d = tmp("rt");
        write_discovery(&d, &info("aaa")).unwrap();
        assert_eq!(read_discovery(&d).unwrap(), info("aaa"));
        // Overwrite works (second launch).
        write_discovery(&d, &info("bbb")).unwrap();
        assert_eq!(read_discovery(&d).unwrap().token, "bbb");
        // Old process must not delete the new file.
        remove_discovery_if_ours(&d, "aaa");
        assert!(discovery_path(&d).exists());
        remove_discovery_if_ours(&d, "bbb");
        assert!(!discovery_path(&d).exists());
        // No temp files left behind.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(d);
    }

    #[cfg(unix)]
    #[test]
    fn file_is_owner_only_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp("perm");
        let p = write_discovery(&d, &info("t")).unwrap();
        let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn garbage_file_is_an_error() {
        let d = tmp("bad");
        std::fs::write(discovery_path(&d), "nope").unwrap();
        assert!(read_discovery(&d).is_err());
        let _ = std::fs::remove_dir_all(d);
    }
}
