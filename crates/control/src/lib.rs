//! Lets an external process (the MCP server) drive the running OpenStage app.
//!
//! * [`ControlServer`] (in the app): loopback-only TCP on `127.0.0.1:<random>`,
//!   a random per-launch token, a discovery file `<user_data>/control.json`
//!   (owner-only, removed on exit). Calls are queued; the app drains them on
//!   its UI thread once per frame with [`ControlServer::drain`].
//! * [`ControlClient`] (in the MCP server): connect, authenticate, call a state
//!   tool, get an `ai_tools::ToolOutput`.
//! * [`AppLauncher`]: find the running app or start it and wait for the
//!   discovery file.

pub mod client;
pub mod discovery;
pub mod launcher;
pub mod locate;
pub mod protocol;
pub mod server;

pub use client::{ClientError, ControlClient, Hello};
pub use discovery::{
    discovery_path, read_discovery, write_discovery, DiscoveryInfo, DISCOVERY_FILE,
};
pub use launcher::{AppLauncher, AppProcess, LaunchError, ProcessSpawner, Spawn, CONTROL_ENV};
pub use locate::{candidate_user_data_dirs, folder_with_discovery, launch_user_data_dir};
pub use server::{ControlConfig, ControlServer};
