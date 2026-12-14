//! `openstage_mcp`: MCP server over stdio for OpenStage.
//!
//! stdout carries only MCP messages; all diagnostics go to stderr.

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ai_tools::ToolConfig;
use clap::Parser;
use openstage_mcp::{McpServer, RemoteBackend, RemoteOptions};

#[derive(Parser, Debug)]
#[command(
    name = "openstage_mcp",
    version,
    about = "MCP server (stdio) for the OpenStage 3D editor"
)]
struct Args {
    /// Path of the OpenStage app to start when it is not running
    /// (default: $OPENSTAGE_APP, else avatar_desktop next to this executable).
    #[arg(long)]
    app: Option<PathBuf>,

    /// User-data folder shared with the app (holds control.json and the model
    /// library). Default: $AVATAR_STUDIO_USER_DATA, else the folder the app picks.
    #[arg(long)]
    user_data: Option<PathBuf>,

    /// Never start the app; state tools fail when it is not running.
    #[arg(long)]
    no_launch: bool,

    /// Seconds to wait for a freshly started app to publish its control port.
    #[arg(long, default_value_t = 60)]
    startup_timeout_secs: u64,

    /// Seconds to wait for the app to answer one tool call.
    #[arg(long, default_value_t = 120)]
    call_timeout_secs: u64,
}

fn default_app() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = if cfg!(windows) {
        "avatar_desktop.exe"
    } else {
        "avatar_desktop"
    };
    let p = dir.join(name);
    Some(p)
}

fn main() {
    let args = Args::parse();
    let app_path = args
        .app
        .clone()
        .or_else(|| std::env::var_os("OPENSTAGE_APP").map(PathBuf::from))
        .or_else(default_app);
    let opts = RemoteOptions {
        user_data: args.user_data.clone(),
        app_path,
        no_launch: args.no_launch,
        startup_timeout: Duration::from_secs(args.startup_timeout_secs),
        call_timeout: Duration::from_secs(args.call_timeout_secs),
    };
    let backend = RemoteBackend::new(opts, ToolConfig::from_env);
    let server = McpServer::new(Arc::new(backend), "openstage", env!("CARGO_PKG_VERSION"));
    eprintln!(
        "openstage_mcp {} ready (MCP {}; legacy {})",
        env!("CARGO_PKG_VERSION"),
        openstage_mcp::MODERN_VERSION,
        openstage_mcp::LEGACY_VERSIONS.join(", ")
    );
    let stdin = io::stdin();
    let result = server.serve(BufReader::new(stdin.lock()), io::stdout());
    if let Err(e) = result {
        eprintln!("openstage_mcp: input error: {e}");
        std::process::exit(1);
    }
}
