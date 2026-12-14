//! The interface the application implements so AI tools can read and change
//! its state. Every method runs on the application's UI thread (the control
//! server queues calls and the app drains them once per frame), so
//! implementations may touch egui/wgpu state directly and need not be `Send`.
//!
//! Return values are `serde_json::Value` where the application owns the shape
//! (command catalogue, model info); the documented keys are what the bundled
//! tool descriptions promise to the model, so keep them.

use serde::Deserialize;
use serde_json::Value;

/// A tool failure the model can read and react to (bad id, nothing loaded,
/// command rejected). It becomes a tool result with `isError: true`.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct ToolError(pub String);

impl ToolError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl From<String> for ToolError {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for ToolError {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

pub type HostResult<T> = Result<T, ToolError>;

/// One camera for `render_views`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum ViewSpec {
    /// `front` (+Z), `back`, `side` (+X), `left`, `right`, `top`, `bottom`,
    /// `three_quarter`, plus the overlays `regions` and `parts` (colour-coded
    /// candidate regions / current parts; the host skips an overlay that does
    /// not apply to the loaded model).
    Named(String),
    /// Orbit angles around the model's bounds centre. Yaw 0 looks from +Z,
    /// positive yaw turns towards +X; positive pitch looks down.
    Custom {
        #[serde(default)]
        label: Option<String>,
        #[serde(rename = "yaw_degrees", default)]
        yaw_degrees: f32,
        #[serde(rename = "pitch_degrees", default)]
        pitch_degrees: f32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderRequest {
    /// Never empty (the dispatcher fills in the defaults).
    pub views: Vec<ViewSpec>,
    /// Square edge in pixels, already clamped to 128..=1024.
    pub size: u32,
}

/// One rendered picture. `png` is a complete PNG file.
#[derive(Debug, Clone)]
pub struct RenderedView {
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ListCommandsRequest {
    /// Case-insensitive substring of the command name, e.g. `"part."`.
    pub filter: Option<String>,
    pub include_schemas: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunCommandsRequest {
    /// Opaque command objects, `{"name": "...", "payload": {...}}`, in the
    /// shape `list_commands` documents.
    pub commands: Vec<Value>,
    /// Validate and report only; change nothing.
    pub dry_run: bool,
    /// Short description for the undo history.
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoadModelRequest {
    /// Id from `list_library` / `download_model` (built-in or user library).
    pub library_id: Option<String>,
    /// Absolute path to a local `.glb` / `.gltf`.
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ListLibraryRequest {
    pub query: Option<String>,
    /// Asset category such as `body`, `hat` ...
    pub category: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayClipRequest {
    pub clip_id: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExportRequest {
    /// Bare file name (no directory). The host writes it into its exports
    /// folder and must refuse names containing separators or `..`.
    pub file_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SaveProjectRequest {
    /// Bare file name; same rules as [`ExportRequest::file_name`].
    pub file_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UndoRequest {
    /// 1..=20.
    pub steps: u32,
}

/// What the application provides to the AI tools.
///
/// Expected return shapes (keys the tool descriptions rely on):
///
/// * `get_scene_info`: `{loaded: bool, model: {name, source, id?}, bounds:
///   {min:[x,y,z], max:[x,y,z], center, size}, up_axis, vertex_count,
///   triangle_count, animations:[{id,name,duration_seconds,playing}],
///   selected_part?, project?:{path,dirty}}`.
/// * `list_parts`: `{parts:[{name, index, center:[x,y,z], size:[x,y,z],
///   triangle_count, material?}]}`.
/// * `list_commands`: `{commands:[{name, description, payload_schema?,
///   undoable}], notes?}`; the command shapes are owned by the app.
/// * `run_commands`: `{applied: bool, dry_run: bool, steps:[{index, name, ok,
///   error?}], undo_label?, error?}`; an error in any step means nothing was
///   applied (all or nothing, one undo step).
/// * `load_model`: `{loaded: true, name, source, summary...}`.
/// * `list_library`: `{items:[{id, name, category, source:"builtin"|"user",
///   license?, author?, tags}]}`.
/// * `play_clip` / `stop_clip` / `undo`: a small status object.
/// * `export_glb` / `save_project`: `{path}` (absolute path written).
pub trait ToolHost {
    fn get_scene_info(&mut self) -> HostResult<Value>;
    fn list_parts(&mut self) -> HostResult<Value>;
    fn render_views(&mut self, req: &RenderRequest) -> HostResult<Vec<RenderedView>>;
    fn list_commands(&mut self, req: &ListCommandsRequest) -> HostResult<Value>;
    fn run_commands(&mut self, req: &RunCommandsRequest) -> HostResult<Value>;
    fn load_model(&mut self, req: &LoadModelRequest) -> HostResult<Value>;
    fn list_library(&mut self, req: &ListLibraryRequest) -> HostResult<Value>;
    fn play_clip(&mut self, req: &PlayClipRequest) -> HostResult<Value>;
    fn stop_clip(&mut self) -> HostResult<Value>;
    fn export_glb(&mut self, req: &ExportRequest) -> HostResult<Value>;
    fn save_project(&mut self, req: &SaveProjectRequest) -> HostResult<Value>;
    fn undo(&mut self, req: &UndoRequest) -> HostResult<Value>;
}
