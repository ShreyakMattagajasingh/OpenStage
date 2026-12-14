//! Find the running app, or start it and wait for its discovery file.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::client::ControlClient;
use crate::discovery::{discovery_path, read_discovery};

/// Environment variable the launcher sets for the app: when present and not
/// `0`, the app must start its control server.
pub const CONTROL_ENV: &str = "OPENSTAGE_CONTROL";
/// Environment variable naming the user-data folder (same as the app's own).
pub const USER_DATA_ENV: &str = "AVATAR_STUDIO_USER_DATA";

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("the OpenStage app was not found at {0}. Build it (cargo build -p avatar_desktop) or pass its path with --app / OPENSTAGE_APP")]
    AppNotFound(String),
    #[error("could not start {path}: {message}")]
    Spawn { path: String, message: String },
    #[error("OpenStage exited during startup ({0}) before it published {1}")]
    ExitedEarly(String, String),
    #[error("OpenStage was started{pid} but did not publish {file} within {secs} s. Check that the app window opened (a GPU or driver problem can stop it) and that this build starts the control server; you can also start the app yourself and retry")]
    Timeout {
        pid: String,
        file: String,
        secs: u64,
    },
    #[error("OpenStage is not running and automatic start is disabled (--no-launch)")]
    LaunchDisabled,
}

/// A started app process, as far as the launcher cares.
pub trait AppProcess: Send {
    fn id(&self) -> Option<u32>;
    /// `Some(description)` once the process has exited.
    fn exited(&mut self) -> Option<String>;
}

struct ChildProcess(std::process::Child);

impl AppProcess for ChildProcess {
    fn id(&self) -> Option<u32> {
        Some(self.0.id())
    }
    fn exited(&mut self) -> Option<String> {
        match self.0.try_wait() {
            Ok(Some(status)) => Some(status.to_string()),
            _ => None,
        }
    }
}

/// How to start the app (replaceable in tests).
pub trait Spawn: Send + Sync {
    fn spawn(&self) -> Result<Box<dyn AppProcess>, LaunchError>;
}

/// Starts a real executable, detached, with null stdio so nothing it prints
/// can reach the MCP stdout stream.
pub struct ProcessSpawner {
    pub app_path: PathBuf,
    pub user_data: PathBuf,
    pub args: Vec<OsString>,
}

impl Spawn for ProcessSpawner {
    fn spawn(&self) -> Result<Box<dyn AppProcess>, LaunchError> {
        if !self.app_path.is_file() {
            return Err(LaunchError::AppNotFound(
                self.app_path.display().to_string(),
            ));
        }
        let mut cmd = std::process::Command::new(&self.app_path);
        cmd.args(&self.args)
            .env(USER_DATA_ENV, &self.user_data)
            .env(CONTROL_ENV, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Some(dir) = self.app_path.parent() {
            // Relative asset lookups (workspace mode) work from the workspace
            // root: <root>/target/<profile>/app.exe.
            let root = dir.parent().and_then(Path::parent);
            let in_target = dir
                .parent()
                .and_then(|p| p.file_name())
                .is_some_and(|n| n == "target");
            if in_target {
                if let Some(root) = root {
                    cmd.current_dir(root);
                }
            } else {
                cmd.current_dir(dir);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
            cmd.creation_flags(0x0000_0008 | 0x0000_0200);
        }
        let child = cmd.spawn().map_err(|e| LaunchError::Spawn {
            path: self.app_path.display().to_string(),
            message: e.to_string(),
        })?;
        Ok(Box::new(ChildProcess(child)))
    }
}

pub struct AppLauncher {
    pub user_data: PathBuf,
    pub spawner: Option<Box<dyn Spawn>>,
    pub startup_timeout: Duration,
    pub poll_interval: Duration,
}

impl AppLauncher {
    pub fn new(user_data: impl Into<PathBuf>, spawner: Option<Box<dyn Spawn>>) -> Self {
        Self {
            user_data: user_data.into(),
            spawner,
            startup_timeout: Duration::from_secs(90),
            poll_interval: Duration::from_millis(200),
        }
    }

    /// A client for an already running app, or `None` (missing or stale file).
    pub fn find_running(&self) -> Option<ControlClient> {
        let info = read_discovery(&self.user_data).ok()?;
        let c = ControlClient::from_info(&info);
        c.hello().ok().map(|_| c)
    }

    /// Return a working client: the running app, or a freshly started one.
    pub fn ensure_running(&self) -> Result<ControlClient, LaunchError> {
        if let Some(c) = self.find_running() {
            return Ok(c);
        }
        let Some(spawner) = &self.spawner else {
            return Err(LaunchError::LaunchDisabled);
        };
        // A leftover file from a crashed run must not be mistaken for the new
        // launch: remove it, then wait for a file that answers.
        let stale = discovery_path(&self.user_data);
        if stale.exists() {
            let _ = std::fs::remove_file(&stale);
        }
        let mut proc = spawner.spawn()?;
        let start = Instant::now();
        let file = stale.display().to_string();
        loop {
            if let Some(c) = self.find_running() {
                return Ok(c);
            }
            if let Some(status) = proc.exited() {
                // The app may have handed off to another instance that
                // already owns the control server.
                if let Some(c) = self.find_running() {
                    return Ok(c);
                }
                return Err(LaunchError::ExitedEarly(status, file));
            }
            if start.elapsed() >= self.startup_timeout {
                return Err(LaunchError::Timeout {
                    pid: proc.id().map(|p| format!(" (pid {p})")).unwrap_or_default(),
                    file,
                    secs: self.startup_timeout.as_secs(),
                });
            }
            std::thread::sleep(self.poll_interval);
        }
    }
}
