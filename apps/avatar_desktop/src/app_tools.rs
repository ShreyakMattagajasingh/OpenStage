//! The AI tools on the app: [`ai_tools::ToolHost`] for `App`, the control
//! server that lets the MCP server reach it, and the user model library.
//!
//! Every method here runs on the UI thread: the control server queues calls
//! and `App::drain_control` runs them once per frame; the in-app assistant's
//! state calls arrive the same way. Both go through the same code, so Claude
//! Code, Codex and the in-app assistant see the same tools and the same
//! results.
//!
//! Child module of `app`, so it works on `App`'s private state.

use std::hash::{Hash, Hasher};

use ai_tools::{
    ExportRequest, HostResult, ListCommandsRequest, ListLibraryRequest, LoadModelRequest,
    PlayClipRequest, RenderRequest, RenderedView, RunCommandsRequest, SaveProjectRequest,
    ToolError, UndoRequest, ViewSpec,
};
use commands::{CommandName, CommandScript, ScriptStep};
use serde_json::{json, Value};

use super::ai::{auto_applicable, forbidden_for_ai};
use super::*;
use crate::ai_command;

/// Who is calling the tools (shown in the notice that accompanies edits).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolCaller {
    /// The in-app assistant.
    #[default]
    Assistant,
    /// An MCP client (Claude Code, Codex, ...) through the control server.
    External,
}

/// How often the user library folder is checked for new models.
const LIBRARY_POLL: Duration = Duration::from_millis(1500);

fn v3(a: [f32; 3]) -> Value {
    json!([a[0], a[1], a[2]])
}

/// `(label, yaw°, pitch°)` of a named camera. The labels say where the
/// camera is in model axes.
pub(super) fn named_view(name: &str) -> Option<(&'static str, f32, f32)> {
    Some(match name {
        "front" => (
            "front: camera on the +Z side at model height, looking toward -Z (+X is to the image's right)",
            0.0,
            3.0,
        ),
        "back" => (
            "back: camera on the -Z side at model height, looking toward +Z (+X is to the image's left)",
            180.0,
            3.0,
        ),
        "side" | "right" => (
            "side: camera on the +X side at model height, looking toward -X (+Z is to the image's left)",
            90.0,
            3.0,
        ),
        "left" => (
            "left: camera on the -X side at model height, looking toward +X (+Z is to the image's right)",
            -90.0,
            3.0,
        ),
        "top" => (
            "top: camera straight above, looking down -Y (+X to the right, +Z toward the image bottom)",
            0.0,
            89.0,
        ),
        "bottom" => (
            "bottom: camera straight below, looking up +Y (+X to the right)",
            0.0,
            -89.0,
        ),
        "three_quarter" => (
            "three_quarter: camera on the +X +Z side, above, looking at the model",
            45.0,
            30.0,
        ),
        _ => return None,
    })
}

impl App {
    // ── Library and catalog ───────────────────────────────────────────────────

    /// The folders models are loaded from: built-in assets and the user
    /// library under the user-data folder.
    pub(super) fn asset_roots(&self) -> assets::AssetRoots {
        assets::AssetRoots::new(self.paths.assets_processed(), &self.paths.user_data)
    }

    /// Absolute path of a catalog entry's model file (built-in or library).
    pub(super) fn asset_model_path(&self, meta: &AssetMeta) -> Option<PathBuf> {
        assets::resolve_model_path(&self.asset_roots(), meta)
    }

    /// Put everything under both roots into the catalog (models downloaded
    /// by the MCP server while the app runs included) and refresh the lists.
    pub(super) fn rescan_catalog(&mut self) {
        let roots = self.asset_roots();
        if let Some(catalog) = self.catalog.as_mut() {
            match catalog.ingest_roots(&roots) {
                Ok(n) => debug!(ingested = n, "asset catalog refreshed"),
                Err(e) => warn!(error = %e, "catalog upsert failed"),
            }
        }
        self.library_stamp = self.library_fingerprint();
        self.refresh_current_assets();
        self.refresh_my_library();
    }

    /// The user library as the Library panel shows it ("My library").
    pub(super) fn refresh_my_library(&mut self) {
        let mut rows = assets::scan_library_dir(&assets::library_root(&self.paths.user_data));
        rows.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        });
        self.my_library = rows;
    }

    /// A cheap fingerprint of the library's sidecar files (names, sizes,
    /// times), to notice models added by another process.
    fn library_fingerprint(&self) -> u64 {
        let dir = assets::library_root(&self.paths.user_data).join("metadata");
        let mut entries: Vec<(String, u64, u128)> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                Some((
                    e.file_name().to_string_lossy().into_owned(),
                    meta.len(),
                    modified,
                ))
            })
            .collect();
        entries.sort();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        entries.hash(&mut hasher);
        hasher.finish()
    }

    /// Every frame: rescan when the library folder changed on disk.
    pub(super) fn poll_library(&mut self) {
        if self.library_checked.elapsed() < LIBRARY_POLL {
            return;
        }
        self.library_checked = Instant::now();
        if self.library_fingerprint() != self.library_stamp {
            self.rescan_catalog();
        }
    }

    // ── Control server ────────────────────────────────────────────────────────

    /// Start the control server (once the editor is up). `OPENSTAGE_CONTROL=0`
    /// turns it off.
    pub(super) fn start_control_server(&mut self) {
        if self.control.is_some() || std::env::var("OPENSTAGE_CONTROL").as_deref() == Ok("0") {
            return;
        }
        let mut cfg = control::ControlConfig::new(
            &self.paths.user_data,
            "openstage",
            env!("CARGO_PKG_VERSION"),
        );
        let ctx = self.egui_ctx.clone();
        cfg.wake = Some(Arc::new(move || ctx.request_repaint()));
        match control::ControlServer::start(cfg) {
            Ok(server) => {
                info!(port = server.port(), "AI tool control server started");
                self.control = Some(server);
            }
            Err(e) => {
                warn!(error = %e, "control server could not start; MCP clients cannot reach the app")
            }
        }
    }

    /// Run the tool calls MCP clients queued (at most a few per frame).
    pub(super) fn drain_control(&mut self) -> bool {
        let Some(server) = self.control.take() else {
            return false;
        };
        self.tool_caller = ToolCaller::External;
        let ran = server.drain(self, 4);
        self.tool_caller = ToolCaller::Assistant;
        self.control = Some(server);
        ran > 0
    }

    // ── Helpers for the tools ─────────────────────────────────────────────────

    fn loaded_model_name(&self) -> String {
        match &self.model_source {
            ModelSource::Placeholder => String::new(),
            ModelSource::Generated => "AI-generated mesh".into(),
            _ => self.ai_loaded_asset_name(),
        }
    }

    fn triangle_count_of(&self, range: &std::ops::Range<usize>) -> usize {
        self.editable_mesh
            .indices
            .chunks_exact(3)
            .filter(|t| range.contains(&(t[0] as usize)))
            .count()
    }

    fn view_camera(&self, yaw: f32, pitch: f32) -> Result<OrbitCamera, ToolError> {
        self.framing_camera(
            1.0,
            yaw.to_radians(),
            pitch.to_radians(),
            parts::TIGHT_FRAMING_MARGIN,
        )
        .ok_or_else(|| ToolError::new("No model is loaded. Use load_model first."))
    }

    fn render_png(&mut self, size: u32, camera: &OrbitCamera) -> Result<Vec<u8>, ToolError> {
        let shot = self
            .capture_with_camera(size, camera, false, None)
            .map_err(|e| ToolError::new(format!("Rendering failed: {e}")))?;
        super::ai::encode_png(shot.width, shot.height, shot.pixels)
            .map_err(|e| ToolError::new(format!("PNG encoding failed: {e}")))
    }

    /// A file name that is not taken yet in `dir`: `name.ext`, `name_2.ext`...
    fn unique_file(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        if !path.exists() {
            return path;
        }
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) => (s.to_string(), format!(".{e}")),
            None => (name.to_string(), String::new()),
        };
        (2..)
            .map(|n| dir.join(format!("{stem}_{n}{ext}")))
            .find(|p| !p.exists())
            .expect("an unused name exists")
    }

    /// Note an applied batch in the assistant panel, with an Undo button.
    fn note_applied(&mut self, label: &str, edits: usize, history_before: usize) {
        let history_now = self
            .command_router
            .as_ref()
            .map(|r| r.command_history().len())
            .unwrap_or(0);
        // Consecutive batches (one turn) share one notice and one Undo.
        let continues = self.ai_notice_undo_len == Some(history_before) && self.ai_notice_steps > 0;
        if continues {
            self.ai_notice_steps += 1;
            self.ai_notice_labels.push(label.to_string());
        } else {
            self.ai_notice_steps = 1;
            self.ai_notice_labels = vec![label.to_string()];
        }
        self.ai_notice_undo_len = Some(history_now);
        let who = match self.tool_caller {
            ToolCaller::Assistant => "Applied",
            ToolCaller::External => "Applied by an outside AI client",
        };
        let steps = if self.ai_notice_steps == 1 {
            if edits == 1 {
                "1 edit".to_string()
            } else {
                format!("{edits} edits, one undo step")
            }
        } else {
            format!("{} undo steps", self.ai_notice_steps)
        };
        self.ai_notice = Some(format!(
            "{who}: {} ({steps}).",
            self.ai_notice_labels.join("; ")
        ));
    }

    /// Undo the edits listed in the notice (all of them, newest first).
    pub(super) fn undo_ai_notice(&mut self) {
        let steps = self.ai_notice_steps.max(1);
        for _ in 0..steps {
            let command = self.command(CommandSource::Ui, CommandPayload::HistoryUndo);
            if self.execute_command(command).is_err() {
                break;
            }
        }
        self.ai_notice = None;
        self.ai_notice_undo_len = None;
        self.ai_notice_steps = 0;
        self.ai_notice_labels.clear();
    }

    /// Rules the assistant's commands must pass, in-app and over MCP.
    fn check_ai_command(name: CommandName) -> Result<(), String> {
        if forbidden_for_ai(name) {
            return Err(format!(
                "{} is not available to the AI; place parts with part.place",
                name.as_str()
            ));
        }
        if !auto_applicable(name) {
            return Err(format!(
                "{} can't be run by the AI because it needs the user's approval; ask the user to do it in the editor",
                name.as_str()
            ));
        }
        Ok(())
    }
}

impl ai_tools::ToolHost for App {
    fn get_scene_info(&mut self) -> HostResult<Value> {
        let loaded = self.model_source != ModelSource::Placeholder;
        let (source, id) = match &self.model_source {
            ModelSource::Placeholder => ("none", None),
            ModelSource::Generated => ("generated", None),
            ModelSource::File(path) => ("file", Some(path.to_string_lossy().into_owned())),
            ModelSource::Asset(id) => {
                let user = self
                    .catalog
                    .as_ref()
                    .and_then(|c| c.find(id).ok().flatten())
                    .is_some_and(|m| assets::is_library_model(&m));
                (if user { "library" } else { "builtin" }, Some(id.clone()))
            }
        };
        let playing = self.part_playback.as_ref().map(|p| p.clip_id.clone());
        let mut animations: Vec<Value> = self
            .part_clips
            .iter()
            .map(|c| {
                json!({
                    "id": c.id, "name": c.name, "kind": "part_clip",
                    "duration_seconds": c.duration_seconds, "looping": c.looping,
                    "playing": playing.as_deref() == Some(c.id.as_str()),
                })
            })
            .collect();
        animations.extend(
            self.saved_clips.iter().map(
                |c| json!({"id": c.id, "name": c.name, "kind": "saved_clip", "playing": false}),
            ),
        );
        let mut out = json!({
            "loaded": loaded,
            "model": { "name": self.loaded_model_name(), "source": source, "id": id },
            "up_axis": "+Y",
            "vertex_count": self.editable_mesh.positions.len(),
            "triangle_count": self.editable_mesh.indices.len() / 3,
            "part_count": self.part_infos().len(),
            "segmented": self.editable_mesh.rig.is_segmented(),
            "animations": animations,
            "selected_part": self.selected_part,
            "mode": self.current_mode,
        });
        if let Some((lo, hi)) = self.model_bounds() {
            out["bounds"] = json!({
                "min": v3(lo.to_array()), "max": v3(hi.to_array()),
                "center": v3(((lo + hi) * 0.5).to_array()), "size": v3((hi - lo).to_array()),
            });
        }
        if let Some(path) = &self.current_project_path {
            out["project"] = json!({ "path": path.to_string_lossy() });
        }
        Ok(out)
    }

    fn list_parts(&mut self) -> HostResult<Value> {
        if self.model_source == ModelSource::Placeholder {
            return Err(ToolError::new("No model is loaded. Use load_model first."));
        }
        let mut rows = Vec::new();
        for (index, info) in self.part_infos().into_iter().enumerate() {
            let triangles = self
                .mesh_parts
                .iter()
                .find(|p| p.name == info.name)
                .map(|p| self.triangle_count_of(&p.vertex_range));
            rows.push(json!({
                "name": info.name, "index": index,
                "center": v3(info.center.to_array()), "size": v3(info.size.to_array()),
                "vertex_count": info.vertex_count, "triangle_count": triangles,
                "pivot": v3(info.pivot.to_array()), "parent": info.parent,
                "segment": info.segment, "movable": info.movable,
                "moved": !info.placement.is_identity()
                    || (!info.segment && self.part_moved(&info.name)),
            }));
        }
        let mut out = json!({
            "units": "model units, +Y up, model space",
            "parts": rows,
            "note": "'segment': true marks parts carved out with part.segment. 'parent' is the part a part rides on; 'pivot' is where it rotates.",
        });
        let splittable = !self.mesh_parts.is_empty()
            && !self.mesh_parts.iter().any(|p| p.skinned)
            && !self.editable_mesh.rig.is_segmented();
        if splittable {
            // What the colours and shape say about where to cut (candidate
            // regions the selectors of part.segment can name).
            out["segmentation_analysis"] = json!(self.segmentation_analysis().prompt_text());
            out["segmentation_hint"] = json!(
                "To animate a piece of a one-mesh model, split it with part.segment (see list_commands for the schema); use render_views with 'regions' to see the candidate regions."
            );
        }
        Ok(out)
    }

    fn render_views(&mut self, req: &RenderRequest) -> HostResult<Vec<RenderedView>> {
        if self.model_source == ModelSource::Placeholder || self.editable_mesh.positions.is_empty()
        {
            return Err(ToolError::new("No model is loaded. Use load_model first."));
        }
        let mut out = Vec::new();
        for view in &req.views {
            match view {
                ViewSpec::Named(name) if name == "regions" || name == "parts" => {
                    // Overlays apply to some models only; skip the others.
                    for v in self.overlay_views(name == "regions", name == "parts", req.size, false)
                    {
                        let (width, height) = (req.size, req.size);
                        out.push(RenderedView {
                            label: v.label,
                            width,
                            height,
                            png: v.png,
                        });
                    }
                }
                ViewSpec::Named(name) => {
                    let (label, yaw, pitch) = named_view(name)
                        .ok_or_else(|| ToolError::new(format!("Unknown view {name:?}")))?;
                    let camera = self.view_camera(yaw, pitch)?;
                    let png = self.render_png(req.size, &camera)?;
                    out.push(RenderedView {
                        label: label.into(),
                        width: req.size,
                        height: req.size,
                        png,
                    });
                }
                ViewSpec::Custom {
                    label,
                    yaw_degrees,
                    pitch_degrees,
                } => {
                    let camera = self.view_camera(*yaw_degrees, *pitch_degrees)?;
                    let png = self.render_png(req.size, &camera)?;
                    out.push(RenderedView {
                        label: label.clone().unwrap_or_else(|| {
                            format!("yaw {yaw_degrees} deg, pitch {pitch_degrees} deg")
                        }),
                        width: req.size,
                        height: req.size,
                        png,
                    });
                }
            }
        }
        if out.is_empty() {
            return Err(ToolError::new(
                "Nothing to show: the overlay views ('regions', 'parts') only exist for a \
                 static model whose colours can be split or that has been split already.",
            ));
        }
        Ok(out)
    }

    fn list_commands(&mut self, req: &ListCommandsRequest) -> HostResult<Value> {
        let filter = req.filter.as_deref().map(str::to_lowercase);
        let mut commands = Vec::new();
        for doc in ai_contract::command_docs() {
            let Ok(name) = serde_json::from_value::<CommandName>(Value::String(doc.name.into()))
            else {
                continue;
            };
            if Self::check_ai_command(name).is_err() {
                continue; // not available to the AI
            }
            if let Some(f) = &filter {
                if !doc.name.to_lowercase().contains(f) {
                    continue;
                }
            }
            let mut entry = json!({
                "name": doc.name,
                "category": doc.category,
                "description": doc.description,
                "undoable": true,
                "payload_example": serde_json::from_str::<Value>(doc.payload_example).unwrap_or(Value::Null),
            });
            if req.include_schemas {
                if let Some(schema) = doc.payload_schema {
                    entry["payload_schema"] = schema;
                }
                if let Some(notes) = doc.notes {
                    entry["notes"] = json!(notes);
                }
                if let Some(guide) = doc.guide {
                    entry["guide"] = json!(guide);
                }
            }
            commands.push(entry);
        }
        Ok(json!({
            "commands": commands,
            "notes": "Pass commands to run_commands as {\"name\": <name>, \"payload\": <object shaped like payload_example/payload_schema>}. Payload keys are camelCase. Positions are model space, +Y up. A run_commands batch is applied all or nothing as one undo step; run it with dry_run=true first. Commands not listed here (project, history, equipping, mesh generation, part.reset) are not available to the AI.",
        }))
    }

    fn run_commands(&mut self, req: &RunCommandsRequest) -> HostResult<Value> {
        // 1. Parse and check every step before running anything.
        let mut steps: Vec<ScriptStep> = Vec::new();
        let mut problems: Vec<Value> = Vec::new();
        for (index, value) in req.commands.iter().enumerate() {
            match ai_command::parse_step(value) {
                Err(e) => problems.push(json!({"index": index, "ok": false, "error": e})),
                Ok(step) => {
                    if let Err(e) = Self::check_ai_command(step.name) {
                        problems.push(json!({
                            "index": index, "name": step.name.as_str(), "ok": false, "error": e
                        }));
                    }
                    steps.push(step);
                }
            }
        }
        let fail = |problems: Vec<Value>, dry_run: bool| -> HostResult<Value> {
            let text = serde_json::to_string_pretty(&json!({
                "applied": false, "dry_run": dry_run, "steps": problems,
                "error": "Nothing was applied: fix the failing steps and run the whole list again.",
            }))
            .unwrap_or_default();
            Err(ToolError::new(text))
        };
        if !problems.is_empty() {
            return fail(problems, req.dry_run);
        }

        // 2. Dry run: validity and predicted changes of every step.
        let label = req
            .label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if steps.len() == 1 {
                    steps[0].name.as_str().to_string()
                } else {
                    format!("{} commands", steps.len())
                }
            });
        let script = CommandScript {
            script_version: 1,
            name: label.clone(),
            description: String::new(),
            stop_on_error: true,
            commands: steps.clone(),
        };
        let Some(router) = self.command_router.as_ref() else {
            return Err(ToolError::new("The editor is not ready."));
        };
        let report = router.dry_run_batch(self, &script);
        let step_json: Vec<Value> = steps
            .iter()
            .enumerate()
            .map(|(index, step)| match report.reports.get(index) {
                Some(r) => {
                    let errors: Vec<String> = r
                        .diagnostics
                        .iter()
                        .filter(|d| {
                            matches!(
                                d.severity,
                                commands::ValidationSeverity::Error
                                    | commands::ValidationSeverity::Fatal
                            )
                        })
                        .map(|d| d.message.clone())
                        .collect();
                    let warnings: Vec<String> = r
                        .diagnostics
                        .iter()
                        .filter(|d| {
                            matches!(
                                d.severity,
                                commands::ValidationSeverity::Info
                                    | commands::ValidationSeverity::Warning
                            )
                        })
                        .map(|d| d.message.clone())
                        .collect();
                    let mut v = json!({
                        "index": index, "name": step.name.as_str(), "ok": r.valid,
                        "predicted_changes": r.predicted_changes.iter().map(|c| serde_json::to_value(c).unwrap_or(Value::Null)).collect::<Vec<_>>(),
                    });
                    if !errors.is_empty() {
                        v["error"] = json!(errors.join("; "));
                    }
                    if !warnings.is_empty() {
                        v["warnings"] = json!(warnings);
                    }
                    v
                }
                None => json!({
                    "index": index, "name": step.name.as_str(), "ok": false,
                    "error": "not checked: an earlier step failed",
                }),
            })
            .collect();
        if req.dry_run {
            return Ok(json!({
                "applied": false, "dry_run": true, "valid": report.valid,
                "steps": step_json,
                "next": if report.valid { "Run again with dry_run=false to apply." } else { "Fix the failing steps first." },
            }));
        }
        if !report.valid {
            return fail(step_json, false);
        }

        // 3. Apply: all or nothing, one undo step.
        let history_before = self
            .command_router
            .as_ref()
            .map(|r| r.command_history().len())
            .unwrap_or(0);
        let envelopes: Vec<CommandEnvelope> = steps
            .iter()
            .map(|s| self.command(CommandSource::AiPrompt, s.payload.clone()))
            .collect();
        let count = envelopes.len();
        let undo_label = format!("AI: {label}");
        let mut router = self.command_router.take().unwrap_or_default();
        let outcome = router.execute_group(self, &undo_label, envelopes);
        self.command_router = Some(router);
        self.refresh_history_status();
        self.sync_scene_graph();
        match outcome {
            Ok(_) => {
                self.panel_status.last_error = None;
                self.note_applied(&label, count, history_before);
                self.toast_success(format!("Applied AI edit: {label} ({count} command(s))"), 3);
                let steps_ok: Vec<Value> = steps
                    .iter()
                    .enumerate()
                    .map(|(i, s)| json!({"index": i, "name": s.name.as_str(), "ok": true}))
                    .collect();
                Ok(json!({
                    "applied": true, "dry_run": false, "steps": steps_ok,
                    "undo_label": undo_label, "undo_steps": 1,
                    "parts": self.part_infos().iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
                    "part_clips": self.part_clips.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
                }))
            }
            Err((index, err)) => {
                let name = steps
                    .get(index)
                    .map(|s| s.name.as_str())
                    .unwrap_or("?")
                    .to_string();
                let message = format!(
                    "Couldn't apply step {} ({name}): {err}. Nothing changed.",
                    index + 1
                );
                self.panel_status.last_error = Some(message.clone());
                let problems = vec![
                    json!({"index": index, "name": name, "ok": false, "error": err.to_string()}),
                ];
                fail(problems, false)
            }
        }
    }

    fn load_model(&mut self, req: &LoadModelRequest) -> HostResult<Value> {
        self.panel_status.last_error = None;
        if let Some(id) = &req.library_id {
            // The MCP server may have added models since the last scan.
            self.rescan_catalog();
            let meta = self
                .catalog
                .as_ref()
                .and_then(|c| c.find(id).ok().flatten())
                .ok_or_else(|| {
                    ToolError::new(format!(
                        "No model with id {id:?}. Use list_library (or search_models and download_model)."
                    ))
                })?;
            if self.asset_model_path(&meta).is_none_or(|p| !p.is_file()) {
                return Err(ToolError::new(format!(
                    "The file of {id:?} is missing from the library."
                )));
            }
            let command = self.command_for_asset(id.clone()).map_err(ToolError::new)?;
            self.execute_command(command)
                .map_err(|e| ToolError::new(format!("Could not load {id}: {e}")))?;
            if self.model_source != ModelSource::Asset(id.clone()) {
                let why = self.panel_status.last_error.clone().unwrap_or_default();
                return Err(ToolError::new(format!("Could not load {id}. {why}")));
            }
        } else if let Some(path) = &req.path {
            let path = PathBuf::from(path);
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_lowercase)
                .unwrap_or_default();
            if !path.is_file() || !matches!(ext.as_str(), "glb" | "gltf") {
                return Err(ToolError::new(format!(
                    "{} is not a .glb or .gltf file.",
                    path.display()
                )));
            }
            self.load_custom_glb(&path);
            if let Some(error) = self.panel_status.last_error.clone() {
                return Err(ToolError::new(error));
            }
        } else {
            return Err(ToolError::new("Give library_id or path."));
        }
        self.sync_ai_chat();
        let mut out = self.get_scene_info()?;
        out["loaded"] = json!(true);
        out["name"] = out["model"]["name"].clone();
        out["source"] = out["model"]["source"].clone();
        out["summary"] = json!(format!(
            "{} parts, {} triangles. Use list_parts and render_views to look at it.",
            out["part_count"], out["triangle_count"]
        ));
        Ok(out)
    }

    fn list_library(&mut self, req: &ListLibraryRequest) -> HostResult<Value> {
        self.rescan_catalog();
        let records = assets::scan_library_records(&assets::library_root(&self.paths.user_data));
        let query = req.query.as_deref().map(str::to_lowercase);
        let category = req.category.as_deref().map(str::to_lowercase);
        let all = self
            .catalog
            .as_ref()
            .and_then(|c| c.all().ok())
            .unwrap_or_default();
        let mut items = Vec::new();
        for meta in all {
            if let Some(c) = &category {
                if meta.category.as_sql_str() != c {
                    continue;
                }
            }
            if let Some(q) = &query {
                let hay = format!(
                    "{} {} {}",
                    meta.id.to_lowercase(),
                    meta.display_name.to_lowercase(),
                    meta.tags.join(" ").to_lowercase()
                );
                if !hay.contains(q) {
                    continue;
                }
            }
            let user = assets::is_library_model(&meta);
            let source = records
                .iter()
                .find(|r| r.meta.id == meta.id)
                .and_then(|r| r.source.clone());
            items.push(json!({
                "id": meta.id, "name": meta.display_name,
                "category": meta.category.as_sql_str(),
                "source": if user { "user" } else { "builtin" },
                "license": source.as_ref().and_then(|s| s.license.clone()),
                "author": source.as_ref().and_then(|s| s.author.clone()),
                "source_url": source.as_ref().and_then(|s| s.url.clone()),
                "tags": meta.tags,
            }));
            if items.len() >= req.limit {
                break;
            }
        }
        Ok(json!({ "count": items.len(), "items": items }))
    }

    fn play_clip(&mut self, req: &PlayClipRequest) -> HostResult<Value> {
        if let Some(clip) = self.part_clip(&req.clip_id) {
            let (duration, looping) = (clip.duration_seconds, clip.looping);
            self.play_part_clip(&req.clip_id);
            return Ok(json!({
                "playing": req.clip_id, "kind": "part_clip",
                "duration_seconds": duration, "looping": looping,
            }));
        }
        if self.saved_clips.iter().any(|c| c.id == req.clip_id) {
            self.handle_side_panel_action(SidePanelAction::ApplyClip(req.clip_id.clone()));
            return Ok(json!({ "playing": req.clip_id, "kind": "saved_clip" }));
        }
        let known: Vec<String> = self
            .part_clips
            .iter()
            .map(|c| c.id.clone())
            .chain(self.saved_clips.iter().map(|c| c.id.clone()))
            .collect();
        Err(ToolError::new(format!(
            "No clip {:?}. Clips: [{}]",
            req.clip_id,
            known.join(", ")
        )))
    }

    fn stop_clip(&mut self) -> HostResult<Value> {
        let was = self.part_playback.as_ref().map(|p| p.clip_id.clone());
        self.stop_part_clip();
        Ok(json!({ "stopped": was.is_some(), "was_playing": was }))
    }

    fn export_glb(&mut self, req: &ExportRequest) -> HostResult<Value> {
        let mut name = req
            .file_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "model.glb".into());
        if !name.to_lowercase().ends_with(".glb") {
            if name.contains('.') {
                return Err(ToolError::new("file_name must end in .glb"));
            }
            name.push_str(".glb");
        }
        let dir = self.paths.exports_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| ToolError::new(format!("Cannot create the exports folder: {e}")))?;
        // Never overwrite an earlier export.
        let destination = Self::unique_file(&dir, &name);
        self.export_model_glb(&destination)
            .map_err(|e| ToolError::new(format!("Export failed: {e}")))?;
        let path = destination.canonicalize().unwrap_or(destination);
        self.panel_status.last_export_label = Some(format!("Exported {}", path.display()));
        Ok(json!({
            "path": path.to_string_lossy().trim_start_matches(r"\\?\"),
            "file_name": path.file_name().map(|n| n.to_string_lossy().into_owned()),
            "bytes": std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
        }))
    }

    fn save_project(&mut self, req: &SaveProjectRequest) -> HostResult<Value> {
        let mut name = req
            .file_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "project.openstage.json".into());
        if !name.to_lowercase().ends_with(".json") {
            name.push_str(".openstage.json");
        }
        let dir = self.paths.projects_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| ToolError::new(format!("Cannot create the projects folder: {e}")))?;
        let destination = Self::unique_file(&dir, &name);
        let command = self.command(
            CommandSource::AiPrompt,
            CommandPayload::ProjectSaveAs(commands::ProjectSaveAsPayload {
                path: destination.to_string_lossy().into_owned(),
            }),
        );
        self.execute_command(command)
            .map_err(|e| ToolError::new(format!("Saving failed: {e}")))?;
        let path = destination.canonicalize().unwrap_or(destination);
        Ok(json!({ "path": path.to_string_lossy().trim_start_matches(r"\\?\") }))
    }

    fn undo(&mut self, req: &UndoRequest) -> HostResult<Value> {
        let mut undone = 0;
        for _ in 0..req.steps {
            let command = self.command(CommandSource::AiPrompt, CommandPayload::HistoryUndo);
            if self.execute_command(command).is_err() {
                break;
            }
            undone += 1;
        }
        // The notice's Undo button no longer applies.
        self.ai_notice = None;
        self.ai_notice_undo_len = None;
        self.ai_notice_steps = 0;
        self.ai_notice_labels.clear();
        if undone == 0 {
            return Err(ToolError::new("Nothing to undo."));
        }
        Ok(json!({
            "undone": undone,
            "can_undo_more": self.panel_status.can_undo,
            "part_clips": self.part_clips.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
        }))
    }
}
