//! Running tools: the pure ones (network and library, no app state) and the
//! state ones (through a [`ToolHost`]), plus the [`ToolBackend`] trait the
//! front ends (MCP server, in-app assistant) talk to.

use std::sync::Mutex;

use assets::AssetCategory;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::ToolConfig;
use crate::defs::{all_tools, find_tool, ToolDef, ToolKind};
use crate::download::{ImportError, ImportHints, ImportedModel, Importer};
use crate::host::*;
use crate::net::HttpClient;
use crate::result::ToolOutput;
use crate::sources::{self, SourceSel};

/// What a front end calls. Implementations must be callable from several
/// threads (the MCP server runs each `tools/call` on its own thread).
pub trait ToolBackend: Send + Sync {
    fn tools(&self) -> Vec<ToolDef> {
        all_tools().to_vec()
    }
    /// Never panics on bad input: unknown tools and bad arguments come back as
    /// `is_error` outputs. (Protocol layers check [`find_tool`] first when
    /// they need to distinguish an unknown tool.)
    fn call_tool(&self, name: &str, arguments: Value) -> ToolOutput;
}

/// Result of a pure tool; `load` asks the caller to follow up with
/// `load_model` (only the caller knows how to reach the app).
#[derive(Debug, Clone)]
pub struct PureOutcome {
    pub output: ToolOutput,
    pub load: Option<LoadModelRequest>,
}

impl PureOutcome {
    fn done(output: ToolOutput) -> Self {
        Self { output, load: None }
    }

    /// Fold the result of the follow-up `load_model` into this outcome.
    pub fn merge_load(mut self, loaded: ToolOutput) -> ToolOutput {
        let mut out = std::mem::take(&mut self.output);
        if loaded.is_error {
            out = out.with_text(format!(
                "The model was imported but could not be opened in the editor: {}",
                loaded.text_content()
            ));
        } else {
            out = out.with_text(format!("Opened in the editor: {}", loaded.text_content()));
            if let (Some(Value::Object(m)), Some(l)) = (out.structured.as_mut(), loaded.structured)
            {
                m.insert("loaded".into(), l);
            }
        }
        out
    }
}

/// Parse arguments into `T`, treating `null` as `{}`.
pub fn parse_args<T: DeserializeOwned>(tool: &str, args: Value) -> Result<T, ToolOutput> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(args)
        .map_err(|e| ToolOutput::error(format!("Invalid arguments for {tool}: {e}")))
}

// ---------------------------------------------------------------- pure --

#[derive(Deserialize)]
struct SearchArgs {
    #[serde(default)]
    query: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize, Default)]
struct DownloadArgs {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    license_url: Option<String>,
    #[serde(default)]
    load: bool,
}

#[derive(Deserialize)]
struct ImportArgs {
    path: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    load: bool,
}

fn parse_category(c: &Option<String>) -> Result<Option<AssetCategory>, ToolOutput> {
    match c.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) => AssetCategory::from_sql_str(&s.to_ascii_lowercase())
            .map(Some)
            .ok_or_else(|| {
                ToolOutput::error(format!(
                    "Unknown category {s:?}. Valid: {}",
                    crate::defs::CATEGORIES.join(", ")
                ))
            }),
    }
}

/// Run a pure tool. `None` when `name` is not a pure tool.
pub fn run_pure(
    cfg: &ToolConfig,
    http: &HttpClient,
    name: &str,
    args: Value,
) -> Option<PureOutcome> {
    match name {
        "search_models" => Some(PureOutcome::done(search_models(cfg, http, args))),
        "download_model" => Some(download_model(cfg, http, args)),
        "import_model" => Some(import_model(cfg, http, args)),
        _ => None,
    }
}

fn search_models(cfg: &ToolConfig, http: &HttpClient, args: Value) -> ToolOutput {
    let a: SearchArgs = match parse_args("search_models", args) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let Some(sel) = SourceSel::parse(a.source.as_deref().unwrap_or("all")) else {
        return ToolOutput::error("Unknown source. Use \"all\", \"khronos\" or \"polypizza\".");
    };
    let out = sources::search(cfg, http, &a.query, sel, a.limit.unwrap_or(10));
    if out.hits.is_empty() && !out.notes.is_empty() && sel != SourceSel::All {
        // A single failing source is a tool error, not an empty result.
        return ToolOutput::error(out.notes.join(" | "));
    }
    let mut text_hint = format!("{} model(s) found.", out.hits.len());
    if !out.notes.is_empty() {
        text_hint.push_str(" Notes: ");
        text_hint.push_str(&out.notes.join(" | "));
    }
    if out.hits.iter().any(|h| h.source == "khronos") {
        text_hint.push_str(
            " Khronos models carry per-model licenses; download_model reports the exact license and author.",
        );
    }
    ToolOutput::json(json!({
        "query": a.query,
        "count": out.hits.len(),
        "hits": out.hits,
        "notes": out.notes,
        "next": "download_model {\"source\": <hit.source>, \"id\": <hit.id>}",
    }))
    .with_text(text_hint)
}

fn imported_json(m: &ImportedModel) -> Value {
    let src = m.record.source.clone().unwrap_or_default();
    json!({
        "library_id": m.id,
        "display_name": m.display_name,
        "file": m.main_file.to_string_lossy(),
        "format": m.format,
        "already_in_library": m.already_present,
        "summary": m.summary,
        "license": src.license,
        "license_url": src.license_url,
        "author": src.author,
        "attribution": src.attribution,
        "source_url": src.url,
        "page_url": src.page_url,
        "sha256": src.sha256,
        "bytes": src.bytes,
    })
}

fn import_result(res: Result<ImportedModel, ImportError>, load: bool) -> PureOutcome {
    match res {
        Err(e) => PureOutcome::done(ToolOutput::error(format!("Import failed: {e}"))),
        Ok(m) => {
            let src = m.record.source.clone().unwrap_or_default();
            let mut note = format!(
                "Imported \"{}\" as library id {} ({} triangles).",
                m.display_name, m.id, m.summary.triangles
            );
            match (&src.license, &src.author) {
                (Some(l), Some(a)) => note.push_str(&format!(" License: {l}. Author: {a}.")),
                (Some(l), None) => note.push_str(&format!(" License: {l}. Author unknown.")),
                (None, Some(a)) => note.push_str(&format!(
                    " Author: {a}. License not stated; check before sharing."
                )),
                (None, None) => note
                    .push_str(" License and author are unknown; check the source before sharing."),
            }
            if m.already_present {
                note.push_str(" It was already in the library.");
            }
            let out = ToolOutput::json(imported_json(&m)).with_text(note);
            PureOutcome {
                output: out,
                load: load.then(|| LoadModelRequest {
                    library_id: Some(m.id.clone()),
                    path: None,
                }),
            }
        }
    }
}

fn download_model(cfg: &ToolConfig, http: &HttpClient, args: Value) -> PureOutcome {
    let a: DownloadArgs = match parse_args("download_model", args) {
        Ok(a) => a,
        Err(e) => return PureOutcome::done(e),
    };
    let category = match parse_category(&a.category) {
        Ok(c) => c,
        Err(e) => return PureOutcome::done(e),
    };
    let (url, mut hints) = match (&a.url, &a.source, &a.id) {
        (Some(url), None, None) => (url.clone(), ImportHints::default()),
        (None, Some(source), Some(id)) => match sources::resolve(cfg, http, source, id) {
            Ok(r) => (r.url, r.hints),
            Err(e) => return PureOutcome::done(ToolOutput::error(e)),
        },
        _ => {
            return PureOutcome::done(ToolOutput::error(
                "Give either `url`, or both `source` and `id` from search_models.",
            ))
        }
    };
    // Explicit arguments win over what the library said.
    if a.name.is_some() {
        hints.name = a.name;
    }
    if a.author.is_some() {
        hints.author = a.author;
    }
    if a.license.is_some() {
        hints.license = a.license;
    }
    if a.license_url.is_some() {
        hints.license_url = a.license_url;
    }
    hints.category = category;
    import_result(
        Importer::new(cfg, http).download_and_import(&url, hints),
        a.load,
    )
}

fn import_model(cfg: &ToolConfig, http: &HttpClient, args: Value) -> PureOutcome {
    let a: ImportArgs = match parse_args("import_model", args) {
        Ok(a) => a,
        Err(e) => return PureOutcome::done(e),
    };
    let category = match parse_category(&a.category) {
        Ok(c) => c,
        Err(e) => return PureOutcome::done(e),
    };
    let hints = ImportHints {
        name: a.name,
        category,
        author: a.author,
        license: a.license,
        source_kind: "file".into(),
        ..ImportHints::default()
    };
    import_result(
        Importer::new(cfg, http).import_local_file(std::path::Path::new(&a.path), hints),
        a.load,
    )
}

// --------------------------------------------------------------- state --

fn val_to_output(v: Value) -> ToolOutput {
    if v.is_object() {
        ToolOutput::json(v)
    } else {
        ToolOutput::json(json!({ "result": v }))
    }
}

fn host_out(r: HostResult<Value>) -> ToolOutput {
    match r {
        Ok(v) => val_to_output(v),
        Err(e) => ToolOutput::error(e.0),
    }
}

#[derive(Deserialize, Default)]
struct RenderArgs {
    #[serde(default)]
    views: Vec<ViewSpec>,
    #[serde(default)]
    size: Option<u32>,
}
#[derive(Deserialize)]
struct ListCommandsArgs {
    #[serde(default)]
    filter: Option<String>,
    #[serde(default = "yes")]
    include_schemas: bool,
}
fn yes() -> bool {
    true
}
#[derive(Deserialize)]
struct RunArgs {
    commands: Vec<Value>,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    label: Option<String>,
}
#[derive(Deserialize, Default)]
struct LoadArgs {
    #[serde(default)]
    library_id: Option<String>,
    #[serde(default)]
    path: Option<String>,
}
#[derive(Deserialize, Default)]
struct ListLibArgs {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}
#[derive(Deserialize)]
struct ClipArgs {
    clip_id: String,
}
#[derive(Deserialize, Default)]
struct FileArgs {
    #[serde(default)]
    file_name: Option<String>,
}
#[derive(Deserialize, Default)]
struct UndoArgs {
    #[serde(default)]
    steps: Option<u32>,
}

macro_rules! args_or_return {
    ($tool:expr, $args:expr) => {
        match parse_args($tool, $args) {
            Ok(a) => a,
            Err(e) => return Some(e),
        }
    };
}

/// The overlay views (`regions`, `parts`) come back only when they apply to the
/// loaded model.
pub const DEFAULT_VIEWS: &[&str] = &["front", "side", "top", "three_quarter", "regions", "parts"];

/// Run a state tool against `host`. `None` when `name` is not a state tool.
pub fn run_state(host: &mut dyn ToolHost, name: &str, args: Value) -> Option<ToolOutput> {
    Some(match name {
        "get_scene_info" => host_out(host.get_scene_info()),
        "list_parts" => host_out(host.list_parts()),
        "render_views" => {
            let a: RenderArgs = args_or_return!(name, args);
            let views: Vec<ViewSpec> = if a.views.is_empty() {
                DEFAULT_VIEWS
                    .iter()
                    .map(|v| ViewSpec::Named((*v).into()))
                    .collect()
            } else {
                a.views
            };
            if views.len() > 8 {
                return Some(ToolOutput::error("At most 8 views per call."));
            }
            for v in &views {
                if let ViewSpec::Named(n) = v {
                    if !crate::defs::VIEW_NAMES.contains(&n.as_str()) {
                        return Some(ToolOutput::error(format!(
                            "Unknown view {n:?}. Valid: {}",
                            crate::defs::VIEW_NAMES.join(", ")
                        )));
                    }
                }
            }
            let req = RenderRequest {
                views,
                size: a.size.unwrap_or(512).clamp(128, 1024),
            };
            match host.render_views(&req) {
                Err(e) => ToolOutput::error(e.0),
                Ok(rendered) => render_output(&req, rendered),
            }
        }
        "list_commands" => {
            let a: ListCommandsArgs = args_or_return!(name, args);
            host_out(host.list_commands(&ListCommandsRequest {
                filter: a.filter,
                include_schemas: a.include_schemas,
            }))
        }
        "run_commands" => {
            let a: RunArgs = args_or_return!(name, args);
            if a.commands.is_empty() {
                return Some(ToolOutput::error("`commands` must not be empty."));
            }
            if a.commands.len() > 100 {
                return Some(ToolOutput::error("At most 100 commands per call."));
            }
            host_out(host.run_commands(&RunCommandsRequest {
                commands: a.commands,
                dry_run: a.dry_run,
                label: a.label,
            }))
        }
        "load_model" => {
            let a: LoadArgs = args_or_return!(name, args);
            if a.library_id.is_none() == a.path.is_none() {
                return Some(ToolOutput::error(
                    "Give exactly one of `library_id` or `path`.",
                ));
            }
            host_out(host.load_model(&LoadModelRequest {
                library_id: a.library_id,
                path: a.path,
            }))
        }
        "list_library" => {
            let a: ListLibArgs = args_or_return!(name, args);
            host_out(host.list_library(&ListLibraryRequest {
                query: a.query,
                category: a.category,
                limit: a.limit.unwrap_or(50).clamp(1, 200),
            }))
        }
        "play_clip" => {
            let a: ClipArgs = args_or_return!(name, args);
            host_out(host.play_clip(&PlayClipRequest { clip_id: a.clip_id }))
        }
        "stop_clip" => host_out(host.stop_clip()),
        "export_glb" => {
            let a: FileArgs = args_or_return!(name, args);
            if let Some(e) = bad_file_name(&a.file_name) {
                return Some(e);
            }
            host_out(host.export_glb(&ExportRequest {
                file_name: a.file_name,
            }))
        }
        "save_project" => {
            let a: FileArgs = args_or_return!(name, args);
            if let Some(e) = bad_file_name(&a.file_name) {
                return Some(e);
            }
            host_out(host.save_project(&SaveProjectRequest {
                file_name: a.file_name,
            }))
        }
        "undo" => {
            let a: UndoArgs = args_or_return!(name, args);
            host_out(host.undo(&UndoRequest {
                steps: a.steps.unwrap_or(1).clamp(1, 20),
            }))
        }
        _ => return None,
    })
}

fn bad_file_name(n: &Option<String>) -> Option<ToolOutput> {
    let n = n.as_deref()?;
    if crate::safe_name::is_safe_segment(n) {
        None
    } else {
        Some(ToolOutput::error(
            "file_name must be a bare file name without folders or special characters.",
        ))
    }
}

fn render_output(req: &RenderRequest, rendered: Vec<RenderedView>) -> ToolOutput {
    let summary = json!({
        "size": req.size,
        "views": rendered.iter().map(|v| json!({
            "label": v.label, "width": v.width, "height": v.height, "png_bytes": v.png.len()
        })).collect::<Vec<_>>(),
    });
    let mut out = ToolOutput::json(summary);
    for v in &rendered {
        out = out.with_text(format!("{} view ({}x{})", v.label, v.width, v.height));
        out = out.image_png(&v.png);
    }
    out
}

/// Run any known tool: pure ones locally, state ones on `host`; a pure tool
/// that asked for `load` gets its follow-up `load_model` through `host`.
pub fn call_with_host(
    cfg: &ToolConfig,
    http: &HttpClient,
    host: &mut dyn ToolHost,
    name: &str,
    args: Value,
) -> ToolOutput {
    match find_tool(name).map(|t| t.kind) {
        None => ToolOutput::error(format!("Unknown tool: {name}")),
        Some(ToolKind::State) => run_state(host, name, args)
            .unwrap_or_else(|| ToolOutput::error(format!("Unknown tool: {name}"))),
        Some(ToolKind::Pure) => match run_pure(cfg, http, name, args) {
            None => ToolOutput::error(format!("Unknown tool: {name}")),
            Some(outcome) => match outcome.load.clone() {
                None => outcome.output,
                Some(req) => {
                    let loaded =
                        run_state(host, "load_model", json!({"library_id": req.library_id}))
                            .unwrap_or_else(|| ToolOutput::error("load_model unavailable"));
                    outcome.merge_load(loaded)
                }
            },
        },
    }
}

/// A [`ToolBackend`] that owns a [`ToolHost`] behind a mutex. Used in tests and
/// by in-process front ends that already run on the thread owning the host.
pub struct HostBackend<H: ToolHost + Send> {
    cfg: ToolConfig,
    http: HttpClient,
    host: Mutex<H>,
}

impl<H: ToolHost + Send> HostBackend<H> {
    pub fn new(cfg: ToolConfig, host: H) -> Self {
        let http = HttpClient::new(cfg.http.clone());
        Self {
            cfg,
            http,
            host: Mutex::new(host),
        }
    }

    pub fn with_host<R>(&self, f: impl FnOnce(&mut H) -> R) -> R {
        let mut g = self.host.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut g)
    }
}

impl<H: ToolHost + Send> ToolBackend for HostBackend<H> {
    fn call_tool(&self, name: &str, arguments: Value) -> ToolOutput {
        match find_tool(name).map(|t| t.kind) {
            Some(ToolKind::Pure) => match run_pure(&self.cfg, &self.http, name, arguments) {
                None => ToolOutput::error(format!("Unknown tool: {name}")),
                Some(o) => match o.load.clone() {
                    None => o.output,
                    Some(req) => {
                        let loaded = self.with_host(|h| {
                            run_state(h, "load_model", json!({"library_id": req.library_id}))
                        });
                        o.merge_load(loaded.unwrap_or_else(|| ToolOutput::error("load failed")))
                    }
                },
            },
            Some(ToolKind::State) => self
                .with_host(|h| run_state(h, name, arguments))
                .unwrap_or_else(|| ToolOutput::error(format!("Unknown tool: {name}"))),
            None => ToolOutput::error(format!("Unknown tool: {name}")),
        }
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;

    /// Records calls and returns canned data.
    #[derive(Default)]
    pub struct FakeHost {
        pub calls: Vec<String>,
        pub fail_commands: bool,
    }

    impl ToolHost for FakeHost {
        fn get_scene_info(&mut self) -> HostResult<Value> {
            self.calls.push("get_scene_info".into());
            Ok(json!({"loaded": true, "model": {"name": "Helicopter"}, "triangle_count": 1200}))
        }
        fn list_parts(&mut self) -> HostResult<Value> {
            self.calls.push("list_parts".into());
            Ok(json!({"parts": [{"name": "rotor", "index": 0}]}))
        }
        fn render_views(&mut self, req: &RenderRequest) -> HostResult<Vec<RenderedView>> {
            self.calls
                .push(format!("render_views:{}:{}", req.views.len(), req.size));
            Ok(req
                .views
                .iter()
                .enumerate()
                .map(|(i, v)| RenderedView {
                    label: match v {
                        ViewSpec::Named(n) => n.clone(),
                        ViewSpec::Custom { label, .. } => {
                            label.clone().unwrap_or_else(|| "custom".into())
                        }
                    },
                    width: req.size,
                    height: req.size,
                    png: vec![0x89, b'P', b'N', b'G', i as u8],
                })
                .collect())
        }
        fn list_commands(&mut self, req: &ListCommandsRequest) -> HostResult<Value> {
            self.calls.push(format!(
                "list_commands:{:?}:{}",
                req.filter, req.include_schemas
            ));
            Ok(json!({"commands": [{"name": "part.place"}]}))
        }
        fn run_commands(&mut self, req: &RunCommandsRequest) -> HostResult<Value> {
            self.calls.push(format!(
                "run_commands:{}:{}",
                req.commands.len(),
                req.dry_run
            ));
            if self.fail_commands {
                return Err(ToolError::new("step 0: unknown part \"wing\""));
            }
            Ok(json!({"applied": !req.dry_run, "dry_run": req.dry_run}))
        }
        fn load_model(&mut self, req: &LoadModelRequest) -> HostResult<Value> {
            self.calls
                .push(format!("load_model:{:?}:{:?}", req.library_id, req.path));
            Ok(json!({"loaded": true, "name": "Loaded"}))
        }
        fn list_library(&mut self, req: &ListLibraryRequest) -> HostResult<Value> {
            self.calls.push(format!("list_library:{}", req.limit));
            Ok(json!({"items": []}))
        }
        fn play_clip(&mut self, req: &PlayClipRequest) -> HostResult<Value> {
            self.calls.push(format!("play_clip:{}", req.clip_id));
            Ok(json!({"playing": req.clip_id}))
        }
        fn stop_clip(&mut self) -> HostResult<Value> {
            self.calls.push("stop_clip".into());
            Ok(json!({"playing": null}))
        }
        fn export_glb(&mut self, req: &ExportRequest) -> HostResult<Value> {
            self.calls.push(format!("export_glb:{:?}", req.file_name));
            Ok(json!({"path": "C:/x/exports/a.glb"}))
        }
        fn save_project(&mut self, req: &SaveProjectRequest) -> HostResult<Value> {
            self.calls.push(format!("save_project:{:?}", req.file_name));
            Ok(json!({"path": "C:/x/projects/a.json"}))
        }
        fn undo(&mut self, req: &UndoRequest) -> HostResult<Value> {
            self.calls.push(format!("undo:{}", req.steps));
            Ok(json!({"undone": req.steps}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeHost;
    use super::*;
    use crate::gltf_check::fixtures::glb;
    use crate::net::testserver::{Resp, TestServer};
    use crate::net::HttpLimits;

    fn backend() -> (HostBackend<FakeHost>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "ai_tools_dispatch_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut cfg = ToolConfig::new(&dir);
        cfg.http = HttpLimits {
            allow_private_network: true,
            ..HttpLimits::default()
        };
        (HostBackend::new(cfg, FakeHost::default()), dir)
    }

    #[test]
    fn every_state_tool_dispatches_to_the_host() {
        let (b, dir) = backend();
        let calls = [
            ("get_scene_info", json!({})),
            ("list_parts", json!(null)),
            ("render_views", json!({})),
            ("list_commands", json!({"filter": "part."})),
            (
                "run_commands",
                json!({"commands": [{"name": "part.place"}], "dry_run": true}),
            ),
            ("load_model", json!({"library_id": "body_helicopter_001"})),
            ("list_library", json!({})),
            ("play_clip", json!({"clip_id": "c1"})),
            ("stop_clip", json!({})),
            ("export_glb", json!({"file_name": "h.glb"})),
            ("save_project", json!({})),
            ("undo", json!({"steps": 2})),
        ];
        for (name, args) in calls {
            let out = b.call_tool(name, args);
            assert!(!out.is_error, "{name}: {}", out.text_content());
        }
        let calls = b.with_host(|h| h.calls.clone());
        assert_eq!(calls.len(), 12);
        assert!(calls.contains(&"render_views:6:512".to_string()));
        assert!(calls.contains(&"list_commands:Some(\"part.\"):true".to_string()));
        assert!(calls.contains(&"undo:2".to_string()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn render_views_yields_labelled_images() {
        let (b, dir) = backend();
        let out = b.call_tool(
            "render_views",
            json!({"views": ["front", {"label": "up", "pitch_degrees": 80}], "size": 5000}),
        );
        assert!(!out.is_error, "{}", out.text_content());
        assert_eq!(out.images().count(), 2);
        let text = out.text_content();
        assert!(text.contains("front view (1024x1024)"), "{text}");
        assert!(text.contains("up view"));
        let o = out.to_openai_output();
        assert_eq!(
            o.as_array()
                .unwrap()
                .iter()
                .filter(|p| p["type"] == "input_image")
                .count(),
            2
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bad_arguments_are_tool_errors_not_panics() {
        let (b, dir) = backend();
        for (name, args) in [
            ("run_commands", json!({})),
            ("run_commands", json!({"commands": []})),
            ("play_clip", json!({"clip_id": 5})),
            ("load_model", json!({})),
            ("load_model", json!({"library_id": "a", "path": "b"})),
            ("render_views", json!({"views": ["sideways"]})),
            ("export_glb", json!({"file_name": "../../evil.glb"})),
            ("save_project", json!({"file_name": "a/b.json"})),
            ("search_models", json!({"source": "mars"})),
            ("download_model", json!({})),
            (
                "download_model",
                json!({"url": "https://x/y.glb", "id": "a"}),
            ),
            (
                "download_model",
                json!({"url": "https://x/y.glb", "category": "dragon"}),
            ),
            ("import_model", json!({})),
            ("nonexistent_tool", json!({})),
        ] {
            let out = b.call_tool(name, args.clone());
            assert!(out.is_error, "{name} {args}");
        }
        assert!(
            b.with_host(|h| h.calls.is_empty()),
            "host must not be touched"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn host_errors_become_error_results() {
        let (b, dir) = backend();
        b.with_host(|h| h.fail_commands = true);
        let out = b.call_tool("run_commands", json!({"commands": [{"name": "x"}]}));
        assert!(out.is_error);
        assert!(out.text_content().contains("unknown part"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn download_with_load_opens_the_model_through_the_host() {
        let (b, dir) = backend();
        let srv = TestServer::start();
        srv.route("/duck.glb", Resp::ok(glb()));
        let out = b.call_tool(
            "download_model",
            json!({"url": srv.url("/duck.glb"), "author": "Ada", "license": "CC0 1.0", "load": true}),
        );
        assert!(!out.is_error, "{}", out.text_content());
        let s = out.structured.as_ref().unwrap();
        let id = s["library_id"].as_str().unwrap().to_string();
        assert!(id.starts_with("lib_duck_"));
        assert_eq!(s["license"], "CC0 1.0");
        assert_eq!(s["author"], "Ada");
        assert_eq!(s["loaded"]["loaded"], true);
        let calls = b.with_host(|h| h.calls.clone());
        assert_eq!(calls, vec![format!("load_model:Some(\"{id}\"):None")]);
        assert!(out.text_content().contains("License: CC0 1.0"));

        // Without load the host is not touched.
        let before = b.with_host(|h| h.calls.len());
        let out = b.call_tool("download_model", json!({"url": srv.url("/duck.glb")}));
        assert!(!out.is_error);
        assert_eq!(b.with_host(|h| h.calls.len()), before);
        assert!(out.text_content().contains("already in the library"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn search_models_reports_notes_and_next_step() {
        let (b, dir) = backend();
        let mut cfg = b.cfg.clone();
        let srv = TestServer::start();
        srv.route(
            "/Models/model-index.json",
            Resp::ok(
                r#"[{"label":"Duck","name":"Duck","tags":["core"],"variants":{"glTF-Binary":"Duck.glb"}}]"#,
            ),
        );
        cfg.khronos_base = srv.url("/Models");
        let http = HttpClient::new(cfg.http.clone());
        let out = run_pure(&cfg, &http, "search_models", json!({"query": "duck"}))
            .unwrap()
            .output;
        let s = out.structured.unwrap();
        assert_eq!(s["count"], 1);
        assert_eq!(s["hits"][0]["id"], "Duck");
        assert!(s["notes"][0]
            .as_str()
            .unwrap()
            .contains("POLY_PIZZA_API_KEY"));
        // Explicit single-source failure is an error.
        let bad = run_pure(
            &cfg,
            &http,
            "search_models",
            json!({"query": "x", "source": "polypizza"}),
        )
        .unwrap();
        assert!(bad.output.is_error);
        let _ = std::fs::remove_dir_all(dir);
    }
}
