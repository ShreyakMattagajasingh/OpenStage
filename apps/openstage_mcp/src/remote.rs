//! The backend of the standalone MCP server: pure tools run in this process,
//! state tools go to the running app through the control channel, starting the
//! app first when needed.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use ai_tools::{find_tool, run_pure, HttpClient, ToolBackend, ToolConfig, ToolKind, ToolOutput};
use control::{
    candidate_user_data_dirs, folder_with_discovery, AppLauncher, ClientError, ControlClient,
    LaunchError, ProcessSpawner, Spawn,
};
use serde_json::{json, Value};

pub struct RemoteOptions {
    /// Explicit user-data folder (`--user-data`).
    pub user_data: Option<PathBuf>,
    /// The app executable to start when it is not running.
    pub app_path: Option<PathBuf>,
    /// Never start the app.
    pub no_launch: bool,
    pub startup_timeout: Duration,
    /// How long one call may wait for the app's answer.
    pub call_timeout: Duration,
}

pub struct RemoteBackend {
    base_cfg: ToolConfig,
    http: HttpClient,
    candidates: Vec<PathBuf>,
    launcher: AppLauncher,
    call_timeout: Duration,
    cached: Mutex<Option<ControlClient>>,
}

impl RemoteBackend {
    pub fn new(opts: RemoteOptions, base_cfg: impl FnOnce(PathBuf) -> ToolConfig) -> Self {
        let candidates =
            candidate_user_data_dirs(opts.user_data.as_deref(), opts.app_path.as_deref());
        let launch_dir = candidates
            .first()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("user_data"));
        let spawner: Option<Box<dyn Spawn>> = if opts.no_launch {
            None
        } else {
            opts.app_path.clone().map(|app_path| {
                Box::new(ProcessSpawner {
                    app_path,
                    user_data: launch_dir.clone(),
                    args: vec![],
                }) as Box<dyn Spawn>
            })
        };
        let mut launcher = AppLauncher::new(launch_dir.clone(), spawner);
        launcher.startup_timeout = opts.startup_timeout;
        let cfg = base_cfg(launch_dir);
        let http = HttpClient::new(cfg.http.clone());
        Self {
            base_cfg: cfg,
            http,
            candidates,
            launcher,
            call_timeout: opts.call_timeout,
            cached: Mutex::new(None),
        }
    }

    /// The user-data folder pure tools should use: where a running app
    /// published its discovery file, otherwise the launch folder.
    fn user_data_now(&self) -> PathBuf {
        folder_with_discovery(&self.candidates).unwrap_or_else(|| self.base_cfg.user_data.clone())
    }

    fn pure_cfg(&self) -> ToolConfig {
        let mut cfg = self.base_cfg.clone();
        cfg.user_data = self.user_data_now();
        cfg
    }

    fn find_running(&self) -> Option<ControlClient> {
        for dir in &self.candidates {
            if let Ok(mut c) = ControlClient::from_discovery(dir) {
                if c.hello().is_ok() {
                    c.call_timeout = self.call_timeout;
                    return Some(c);
                }
            }
        }
        None
    }

    fn client(&self) -> Result<ControlClient, LaunchError> {
        let mut cached = self.cached.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(c) = cached.as_ref() {
            if c.hello().is_ok() {
                return Ok(c.clone());
            }
            *cached = None;
        }
        let mut c = match self.find_running() {
            Some(c) => c,
            None => self.launcher.ensure_running()?,
        };
        c.call_timeout = self.call_timeout;
        *cached = Some(c.clone());
        Ok(c)
    }

    fn call_state(&self, name: &str, args: Value) -> ToolOutput {
        let client = match self.client() {
            Ok(c) => c,
            Err(e) => return ToolOutput::error(format!("OpenStage is not available: {e}")),
        };
        match client.call_tool(name, args.clone()) {
            Ok(out) => out,
            Err(e) if e.is_unreachable() => {
                // The app went away between calls: drop the cache and retry once.
                *self.cached.lock().unwrap_or_else(|p| p.into_inner()) = None;
                match self.client().map(|c| c.call_tool(name, args)) {
                    Ok(Ok(out)) => out,
                    Ok(Err(e)) => ToolOutput::error(describe(&e)),
                    Err(e) => ToolOutput::error(format!("OpenStage is not available: {e}")),
                }
            }
            Err(e) => ToolOutput::error(describe(&e)),
        }
    }
}

fn describe(e: &ClientError) -> String {
    match e {
        ClientError::Remote { code, message } if code == "timeout" => format!(
            "OpenStage did not answer in time: {message}. The window may be busy or minimised; try again."
        ),
        other => format!("OpenStage control channel error: {other}"),
    }
}

impl ToolBackend for RemoteBackend {
    fn call_tool(&self, name: &str, arguments: Value) -> ToolOutput {
        match find_tool(name).map(|t| t.kind) {
            None => ToolOutput::error(format!("Unknown tool: {name}")),
            Some(ToolKind::State) => self.call_state(name, arguments),
            Some(ToolKind::Pure) => {
                let cfg = self.pure_cfg();
                match run_pure(&cfg, &self.http, name, arguments) {
                    None => ToolOutput::error(format!("Unknown tool: {name}")),
                    Some(outcome) => match outcome.load.clone() {
                        None => outcome.output,
                        Some(req) => {
                            let loaded = self
                                .call_state("load_model", json!({"library_id": req.library_id}));
                            outcome.merge_load(loaded)
                        }
                    },
                }
            }
        }
    }
}
