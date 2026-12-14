//! winit `ApplicationHandler` for Avatar Studio.
//!
//! Two render modes:
//!   * **Avatar mode** (a body asset is equipped) â€” multiple slots stack on
//!     the same skeleton; one shared `SkinningPalette` drives every
//!     wearable's GPU skinning.
//!   * **Static mode** (no body) â€” one non-rigged mesh + material, used for
//!     the placeholder cube and ad-hoc GLB loads via the file picker.
//!
//! Each redraw:
//!   1. Drain winit events into egui (already done in `on_window_event`).
//!   2. Run an egui frame and tessellate.
//!   3. Build the per-frame `Vec<SceneInstance>` (slot iteration in avatar
//!      mode, single-instance in static mode).
//!   4. `renderer.render(|fc| scene.draw + debug_lines + egui paint)`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use animation::{AnimationClip, AnimationPlayer, Pose, Skeleton, SkinningPalette};
use assets::{search_assets, AssetMeta, AssetQuery, Catalog};
use avatar::{new_character_id, Avatar, AvatarSave, CharacterStore, Expression, Slot};
use commands::{
    AnimationCreateClipPayload, AnimationDeleteClipPayload, AnimationDeleteKeyframePayload,
    AnimationInsertKeyframePayload, AnimationSetActiveClipPayload, AvatarEquipAssetPayload,
    CommandEnvelope, CommandError, CommandPayload, CommandRouter, CommandRuntime, CommandSource,
    DryRunBatchReport, ExpressionApplyPresetPayload, ExpressionSetBlendWeightPayload,
    HistoryExportOptions, MaterialSetColorPayload, MaterialTarget, MeshGeneratePayload,
    MeshMoveVertexPayload, MeshMoveVerticesPayload, MeshSculptRegionPayload, PoseApplyPayload,
    PoseResetPayload, PredictedChange, SelectionSetPayload, ValidationResult,
};
use egui_notify::{Anchor, Toast, ToastLevel, Toasts};
use engine_core::{resolve_paths, Config, FrameClock, FrameSample, FrameStats, ResolvedPaths};
use export::{
    png::{self, ExportView, PngExportOptions},
    video::{self, GifExportOptions},
};
use glam::{Mat3, Mat4, Quat, Vec3};
use image::DynamicImage;
use renderer::camera::ORBIT_SENS;
use renderer::mesh::Vertex;
use renderer::{
    load_glb, Aabb, DebugLineRenderer, Light, LoadedGlb, Material, Mesh, OrbitCamera, Renderer,
    SceneInstance, SceneRenderer, Texture,
};
use scene::{SceneGraph, SceneId, SceneObject, SceneObjectKind, SceneSelection};
use serde_json::json;
use tracing::{debug, error, info, warn};
use ui::{
    asset_categories_for, AiProposalCommandRow, EditorCategory, EditorMode, EquippedSlotRow,
    SavedCharacterRow, SidePanelAction, SidePanelStatus,
};

use crate::ai_chat::{self, AiChat};

#[path = "app_ai.rs"]
mod ai;
#[path = "app_parts.rs"]
mod parts;
use crate::ai_contract::{self, LiveContext};
use crate::ai_proposal::{self, AiCommandProposal, AiResponseKind, ParsedAiResponse};
use crate::clip_io::{self, SavedClip};
use crate::face_textures;
use crate::pose_io::{self, BoneOverrideEntry, SavedPose};
use crate::project::{
    self as project_format, ProjectAvatarState, ProjectBoneMetadata, ProjectClip, ProjectClipTrack,
    ProjectEquippedSlot, ProjectExportSettings, ProjectFileV1, ProjectKeyframe, ProjectMeshEdit,
    ProjectModel, ProjectObjectOverride, ProjectPose, ProjectSkeletonState,
};
use parts::PartPlayback;
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalPosition,
    event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{KeyCode, ModifiersState, PhysicalKey},
    window::{Window, WindowId},
};

#[derive(Default, Debug)]
struct MouseState {
    lmb: bool,
    rmb: bool,
    last_pos: Option<PhysicalPosition<f64>>,
}

impl MouseState {
    fn on_button(&mut self, button: MouseButton, state: ElementState) {
        let pressed = matches!(state, ElementState::Pressed);
        match button {
            MouseButton::Left => self.lmb = pressed,
            MouseButton::Right => self.rmb = pressed,
            _ => {}
        }
        if !pressed {
            // Stop dragging on release; next press will resample last_pos.
            self.last_pos = None;
        }
    }
}

const TARGET_HEIGHT_M: f32 = 1.6;

/// Stage 36 — cursor must be within this many viewport pixels of a vertex's
/// screen projection to pick it in Mesh Edit mode.
const MESH_EDIT_PICK_RADIUS_PX: f32 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupMode {
    Interactive,
    AgentCapture,
    AgentPerf,
    AgentGif,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupOptions {
    pub mode: StartupMode,
    pub perf_frames: usize,
    pub show_perf: bool,
    pub vsync: bool,
    /// Freeze animation + use stable output filenames so QA captures are
    /// reproducible. Wired in Phase 16.
    pub deterministic: bool,
    /// Stage 28: path to a `.openstage-script.json` to execute on startup.
    pub script_path: Option<String>,
    /// Stage 28: when true, dry-run the script instead of executing it.
    pub script_dry_run: bool,
    /// Stage 28: write the script run report to this path and exit.
    pub script_report_path: Option<String>,
    /// Stage 30: open this project file on startup.
    pub project_path: Option<String>,
    /// Stage 30: validate this project file and exit (no window shown).
    pub project_validate_path: Option<String>,
    /// After the startup script: export the model (with part clips) here.
    pub export_glb_path: Option<String>,
    /// After the startup script: write PNG renders of the model here (the
    /// AI's viewpoints at rest, plus frames of a playing part clip).
    pub capture_views_dir: Option<String>,
}

impl Default for StartupOptions {
    fn default() -> Self {
        Self {
            mode: StartupMode::Interactive,
            perf_frames: 300,
            show_perf: false,
            vsync: true,
            deterministic: false,
            script_path: None,
            script_dry_run: false,
            script_report_path: None,
            project_path: None,
            project_validate_path: None,
            export_glb_path: None,
            capture_views_dir: None,
        }
    }
}

/// Compute a model matrix that:
///  - centers the mesh on the XZ axes,
///  - places the bottom of the bbox at y = 0 (standing on ground),
///  - uniformly scales so the longest axis is â‰¤ `TARGET_HEIGHT_M`.
fn fit_to_avatar_height(bbox: Aabb) -> Mat4 {
    let longest = bbox.longest_axis().max(1e-6);
    let scale = TARGET_HEIGHT_M / longest;
    let center = bbox.center();
    let translate = glam::Vec3::new(-center.x, -bbox.min.y, -center.z);
    Mat4::from_scale(glam::Vec3::splat(scale)) * Mat4::from_translation(translate)
}

/// Write an sRGB tint into a Material's linear `base_color`.
fn apply_tint_to_material(material: &mut Material, srgb: [f32; 3]) {
    material.base_color = renderer::color::srgb_to_linear([srgb[0], srgb[1], srgb[2], 1.0]);
}

/// Default visible tint for each wearable slot when the asset metadata
/// doesn't override via `default_color`. Interpreted as sRGB (the user-facing
/// convention); converted to linear before reaching the GPU.
fn default_slot_tint(slot: Slot) -> [f32; 4] {
    match slot {
        Slot::Top => [0.15, 0.55, 0.85, 1.0],       // ocean blue
        Slot::Bottom => [0.25, 0.25, 0.30, 1.0],    // dark grey
        Slot::Shoes => [0.10, 0.10, 0.10, 1.0],     // near-black
        Slot::Hair => [0.18, 0.10, 0.05, 1.0],      // dark brown
        Slot::Hat => [0.85, 0.20, 0.20, 1.0],       // red
        Slot::Glasses => [0.10, 0.10, 0.10, 1.0],   // near-black
        Slot::Accessory => [0.85, 0.70, 0.10, 1.0], // gold
        Slot::Head | Slot::Body => [1.0, 1.0, 1.0, 1.0],
    }
}

fn project_dialog() -> rfd::FileDialog {
    rfd::FileDialog::new()
        .add_filter("OpenStage project", &["json"])
        .set_title("OpenStage project")
}

fn timestamp_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default()
}

fn slot_stable_name(slot: Slot) -> &'static str {
    match slot {
        Slot::Body => "body",
        Slot::Head => "head",
        Slot::Hair => "hair",
        Slot::Top => "top",
        Slot::Bottom => "bottom",
        Slot::Shoes => "shoes",
        Slot::Hat => "hat",
        Slot::Glasses => "glasses",
        Slot::Accessory => "accessory",
    }
}

fn stable_token(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

fn slot_mesh_id(slot: Slot) -> String {
    format!("mesh_{}_001", slot_stable_name(slot))
}

fn slot_material_id(slot: Slot) -> String {
    format!("mat_{}_primary", slot_stable_name(slot))
}

fn bone_scene_id(name: &str) -> String {
    format!("bone_{}", stable_token(name))
}

fn clip_scene_id(name: &str, index: usize) -> String {
    let token = stable_token(name);
    if token.is_empty() {
        format!("clip_{index:03}")
    } else {
        format!("clip_{token}")
    }
}

/// One equipped slot's GPU resources. Lives in `App.equipped_slots`.
struct EquippedRuntime {
    /// Kept for future save/load (Phase 10) and debugging traces.
    #[allow(dead_code)]
    asset_id: String,
    display_name: String,
    mesh: Mesh,
    material: Material,
    is_skinned: bool,
    /// User-facing sRGB tint. Source of truth for the UI; mirrored to
    /// `material.base_color` (in linear space) on every change.
    tint_srgb: [f32; 3],
    /// True when the user is allowed to recolor this slot. Body is always
    /// recolorable regardless of metadata.
    supports_color: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnimationSnapshot {
    clip_name: Option<String>,
    time: f32,
    playing: bool,
    looping: bool,
}

/// In-progress vertex drag in Mesh Edit mode (Stage 36).
#[derive(Debug, Clone, Copy)]
struct MeshDragState {
    vertex: u32,
    cursor_start: [f32; 2],
    original_local: [f32; 3],
}

/// Asset id given to a rigged body loaded from a file (it has no catalog row).
const CUSTOM_BODY_ID: &str = "custom_body";

/// Where the model on screen came from. Undo and project files use this to
/// load it again.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ModelSource {
    /// The placeholder cube.
    #[default]
    Placeholder,
    Asset(String),
    File(PathBuf),
    Generated,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum AppSnapshot {
    Avatar {
        avatar: Avatar,
        character_id: Option<String>,
        character_name: String,
        animation: AnimationSnapshot,
        selection: SceneSelection,
        object_overrides: HashMap<String, ObjectRuntimeOverrides>,
        bone_metadata: HashMap<String, BoneRigMetadata>,
        attachment_points: BTreeMap<String, AttachmentPointRuntime>,
        active_pose_id: Option<String>,
        saved_clips: Vec<SavedClip>,
        active_clip_id: Option<String>,
        expression_blend_weight: f32,
        editable_mesh: crate::mesh_edit::EditableMesh,
        model_source: ModelSource,
        part_clips: Vec<animation::PartClip>,
        playing_part_clip: Option<String>,
    },
    Static {
        model_source: ModelSource,
        label: String,
        selection: SceneSelection,
        object_overrides: HashMap<String, ObjectRuntimeOverrides>,
        bone_metadata: HashMap<String, BoneRigMetadata>,
        attachment_points: BTreeMap<String, AttachmentPointRuntime>,
        editable_mesh: crate::mesh_edit::EditableMesh,
        part_clips: Vec<animation::PartClip>,
        playing_part_clip: Option<String>,
    },
}

fn elapsed_ms(start: Instant) -> f32 {
    start.elapsed().as_secs_f32() * 1000.0
}

/// The 3D viewport `[x, y, w, h]` in framebuffer pixels, from the rect (in
/// logical points) the UI panels left free. Clamped to the framebuffer and
/// never empty.
fn viewport_pixels(rect: Option<egui::Rect>, pixels_per_point: f32, fb: [u32; 2]) -> [u32; 4] {
    let [fb_w, fb_h] = fb;
    let Some(rect) = rect else {
        return [0, 0, fb_w.max(1), fb_h.max(1)];
    };
    let to_px = |v: f32| (v * pixels_per_point).round().max(0.0) as u32;
    let x = to_px(rect.min.x).min(fb_w.saturating_sub(1));
    let y = to_px(rect.min.y).min(fb_h.saturating_sub(1));
    let right = to_px(rect.max.x).clamp(x + 1, fb_w.max(x + 1));
    let bottom = to_px(rect.max.y).clamp(y + 1, fb_h.max(y + 1));
    [x, y, (right - x).max(1), (bottom - y).max(1)]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PoseCacheKey {
    generation: u64,
    bone_count: usize,
    debug_pose: bool,
    selected_clip: Option<usize>,
    animation_time_bits: u32,
}

#[derive(Debug, Default, Clone)]
struct PoseCache {
    key: Option<PoseCacheKey>,
    world_transforms: Vec<Mat4>,
    palette: Option<SkinningPalette>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ObjectRuntimeOverrides {
    visible: Option<bool>,
    locked: Option<bool>,
    translation: Option<[f32; 3]>,
    rotation: Option<[f32; 4]>,
    scale: Option<[f32; 3]>,
}

impl ObjectRuntimeOverrides {
    fn is_empty(&self) -> bool {
        self.visible.is_none()
            && self.locked.is_none()
            && self.translation.is_none()
            && self.rotation.is_none()
            && self.scale.is_none()
    }

    fn apply_to_transform(&self, mut base: scene::SceneTransform) -> scene::SceneTransform {
        if let Some(translation) = self.translation {
            base.translation = translation;
        }
        if let Some(rotation) = self.rotation {
            base.rotation = rotation;
        }
        if let Some(scale) = self.scale {
            base.scale = scale;
        }
        base
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoneRigMetadata {
    display_name: Option<String>,
    translation_locked: bool,
    rotation_locked: bool,
    scale_locked: bool,
    mirror_bone_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AttachmentPointRuntime {
    id: String,
    bone_id: String,
    name: String,
    local_transform: scene::SceneTransform,
    compatible_slots: Vec<Slot>,
}

pub struct App {
    startup_mode: StartupMode,
    perf_target_frames: usize,
    vsync: bool,
    deterministic: bool,
    config: Config,
    paths: ResolvedPaths,
    clock: FrameClock,
    current_mode: EditorMode,
    selected_category: EditorCategory,

    // None until the first `resumed` event.
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    scene: Option<SceneRenderer>,
    debug_lines: Option<DebugLineRenderer>,

    // --- Avatar mode --------------------------------------------------------
    equipped_slots: HashMap<Slot, EquippedRuntime>,
    skeleton: Option<Skeleton>,
    animation_clips: Vec<AnimationClip>,
    animation_player: Option<AnimationPlayer>,
    /// Per-expression face textures (CPU side, re-uploaded on pick).
    face_images: HashMap<Expression, DynamicImage>,
    /// Procedural face quad. Present iff a body with a `head` bone is equipped.
    face_runtime: Option<EquippedRuntime>,

    // --- Static mode --------------------------------------------------------
    static_mesh: Option<Mesh>,
    static_material: Option<Material>,
    static_label: String,
    static_asset_id: Option<String>,

    /// Cached model matrix for whichever mode is active. Recomputed when the
    /// body (or static mesh) is loaded; reused every frame for every slot.
    fit_matrix: Mat4,

    /// Logical avatar state â€” `body_type` + slotâ†’asset id map.
    avatar: Avatar,
    character_store: CharacterStore,
    current_character_id: Option<String>,
    current_character_name: String,
    export_options: PngExportOptions,
    gif_export_options: GifExportOptions,

    /// SQLite-backed asset catalog. None if it failed to open (logged at WARN);
    /// the app still runs with custom-GLB loading.
    catalog: Option<Catalog>,
    current_assets: Vec<AssetMeta>,
    last_queried_category: Option<EditorCategory>,
    asset_search_query: String,
    asset_search_compatible_only: bool,
    loaded_script: Option<commands::CommandScript>,
    last_script_report: Option<commands::ScriptRunReport>,
    startup_script_path: Option<String>,
    startup_script_dry_run: bool,
    startup_script_report_path: Option<String>,
    /// Stage 30: path of the currently open project file (None = unsaved).
    current_project_path: Option<PathBuf>,
    startup_project_path: Option<String>,
    startup_project_validate_path: Option<String>,
    /// Stage 31: inbuilt AI chat state.
    ai_chat: AiChat,
    /// Stage 32: last parsed AI response, including any structured proposal.
    ai_response: Option<ParsedAiResponse>,
    /// Stage 32: dry-run analysis for the active AI proposal.
    ai_proposal_dry_run: Option<DryRunBatchReport>,
    /// Sign in with ChatGPT: client, sign-in task, models.
    chatgpt: ai::ChatGptState,
    /// The current proposal was applied (hide its Apply button).
    ai_proposal_applied: bool,
    /// What the assistant last applied, shown under the chat with Undo.
    ai_notice: Option<String>,
    /// Undo-stack length right after that edit (Undo is offered only while
    /// it is still the newest step).
    ai_notice_undo_len: Option<usize>,
    /// `--export-glb` / `--capture-views`: outputs written after the
    /// startup script.
    startup_export_glb: Option<String>,
    startup_capture_views: Option<String>,

    camera: OrbitCamera,
    light: Light,
    mouse: MouseState,
    modifiers: ModifiersState,
    panel_status: SidePanelStatus,
    toasts: Toasts,
    perf_stats: FrameStats,
    equipped_rows_dirty: bool,
    pose_cache: PoseCache,
    pose_generation: u64,
    command_router: Option<CommandRouter<AppSnapshot>>,
    scene_graph: SceneGraph,
    scene_selection: SceneSelection,
    object_overrides: HashMap<String, ObjectRuntimeOverrides>,
    bone_metadata: HashMap<String, BoneRigMetadata>,
    attachment_points: BTreeMap<String, AttachmentPointRuntime>,
    collapsed_bones: BTreeSet<String>,
    inspector_filter: String,
    tool_state: ui::ToolState,
    command_counter: u64,
    attachment_counter: u64,
    saved_poses: Vec<SavedPose>,
    active_pose_id: Option<String>,
    saved_clips: Vec<SavedClip>,
    active_clip_id: Option<String>,
    authored_playback_clip: Option<animation::AnimationClip>,
    expression_blend_weight: f32,
    /// Stage 36 — CPU-side editable copy of the loaded mesh (Mesh Edit mode).
    editable_mesh: crate::mesh_edit::EditableMesh,
    /// Stage 37 — per-vertex UVs + base-colour texture of the loaded body, kept
    /// so the AI can recognise visual mesh parts (BEAK/BODY/EYE…). Parallel to
    /// `editable_mesh.positions`. Empty/None when no textured body is loaded.
    mesh_uvs: Vec<[f32; 2]>,
    mesh_texture: Option<image::DynamicImage>,
    /// Where the current model was loaded from.
    model_source: ModelSource,
    /// Positions as loaded, so a saved project only stores real edits.
    mesh_original_positions: Vec<[f32; 3]>,
    /// Mesh nodes of the loaded GLB (vertex ranges, baked transforms,
    /// accessors), in vertex order. Empty for generated/placeholder meshes.
    mesh_parts: Vec<animation::ModelPart>,
    /// Normals as loaded (parallel to `mesh_original_positions`), so
    /// `part.reset` restores shading too. Empty when not tracked.
    mesh_original_normals: Vec<[f32; 3]>,
    /// Rigid-part motion clips (undoable, saved in the project).
    part_clips: Vec<animation::PartClip>,
    /// The part clip playing in the viewport, if any.
    part_playback: Option<PartPlayback>,
    /// Part selected in the Parts panel.
    selected_part: Option<String>,
    /// Stage 36 — projection state cached each frame so the mouse handler can
    /// pick/drag vertices (model matrix, camera view-proj, viewport in px).
    mesh_edit_view_proj: Option<Mat4>,
    mesh_edit_model: Option<Mat4>,
    mesh_edit_viewport: [f32; 4],
    mesh_edit_drag: Option<MeshDragState>,
    /// Proportional sculpt brush radius as a fraction (0..1) of the mesh's
    /// bounding-box diagonal. 0 = single-vertex editing.
    mesh_edit_brush_frac: f32,
    /// Stage 36 — count of vertex moves applied this session (for agent capture).
    mesh_edits_applied: usize,
    /// AI mesh generation — background response slot (kept separate from chat so
    /// the geometry JSON doesn't land in the conversation) + loading flag.
    mesh_gen_pending: Option<ai_chat::PendingSlot>,
    mesh_gen_loading: bool,

    // egui-wgpu pieces. Lazily constructed alongside the renderer because
    // egui_wgpu::Renderer needs the wgpu Device + surface format.
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    egui_renderer: Option<egui_wgpu::Renderer>,
}

impl App {
    pub fn new(options: StartupOptions) -> anyhow::Result<Self> {
        let paths = resolve_paths();
        info!(
            mode = ?paths.mode,
            assets = %paths.assets.display(),
            user_data = %paths.user_data.display(),
            "resolved runtime paths"
        );
        let cfg_path = paths.settings();
        let mut config = Config::load_or_default(&cfg_path)
            .map_err(|e| anyhow::anyhow!("loading {}: {e}", cfg_path.display()))?;
        info!(
            title = %config.window.title,
            width = config.window.width,
            height = config.window.height,
            "config loaded"
        );
        let initial_aspect =
            (config.window.width.max(1) as f32) / (config.window.height.max(1) as f32);
        let egui_ctx = egui::Context::default();
        ui::fonts::install(&egui_ctx);
        ui::theme::apply(&egui_ctx);
        // Optional UI zoom (e.g. 0.8 for more room on a small, high-DPI
        // screen). egui's Ctrl+= / Ctrl+- also zoom at runtime.
        if let Some(zoom) = std::env::var("AVATAR_STUDIO_UI_ZOOM")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|z| (0.5..=3.0).contains(z))
        {
            egui_ctx.set_zoom_factor(zoom);
        }
        egui_extras::install_image_loaders(&egui_ctx);

        let character_store = CharacterStore::new(paths.characters_dir());
        let saved_poses = pose_io::load_poses(&paths.user_data.join("poses"));
        let saved_clips = clip_io::load_clips(&paths.user_data.join("clips"));
        let mut clock = FrameClock::new();
        if options.deterministic {
            clock.pin_dt(std::time::Duration::from_secs_f32(1.0 / 60.0));
        }
        let current_mode = config.editor.last_mode;

        // A model saved by the removed Claude option would be rejected.
        if config.editor.ai_model.starts_with("claude") {
            config.editor.ai_model.clear();
        }

        Ok(Self {
            startup_mode: options.mode,
            perf_target_frames: options.perf_frames,
            vsync: options.vsync,
            deterministic: options.deterministic,
            config,
            paths,
            clock,
            current_mode,
            selected_category: EditorCategory::Character,
            window: None,
            renderer: None,
            scene: None,
            debug_lines: None,
            equipped_slots: HashMap::new(),
            skeleton: None,
            animation_clips: Vec::new(),
            animation_player: None,
            face_images: HashMap::new(),
            face_runtime: None,
            static_mesh: None,
            static_material: None,
            static_label: String::new(),
            static_asset_id: None,
            fit_matrix: Mat4::IDENTITY,
            avatar: Avatar::default(),
            character_store,
            current_character_id: None,
            current_character_name: "Avatar".to_string(),
            export_options: PngExportOptions::default(),
            gif_export_options: GifExportOptions::default(),
            catalog: None,
            current_assets: Vec::new(),
            last_queried_category: None,
            asset_search_query: String::new(),
            asset_search_compatible_only: false,
            loaded_script: None,
            last_script_report: None,
            startup_script_path: options.script_path.clone(),
            startup_script_dry_run: options.script_dry_run,
            startup_script_report_path: options.script_report_path.clone(),
            current_project_path: None,
            startup_project_path: options.project_path.clone(),
            startup_project_validate_path: options.project_validate_path.clone(),
            ai_chat: AiChat::default(),
            ai_response: None,
            ai_proposal_dry_run: None,
            chatgpt: ai::ChatGptState::default(),
            ai_proposal_applied: false,
            ai_notice: None,
            ai_notice_undo_len: None,
            startup_export_glb: options.export_glb_path.clone(),
            startup_capture_views: options.capture_views_dir.clone(),
            camera: OrbitCamera::new(initial_aspect),
            light: Light::default(),
            mouse: MouseState::default(),
            modifiers: ModifiersState::empty(),
            panel_status: SidePanelStatus {
                export_size: 1024,
                export_transparent: true,
                show_diagnostics: options.show_perf,
                ..SidePanelStatus::default()
            },
            toasts: Toasts::new().with_anchor(Anchor::BottomRight),
            perf_stats: FrameStats::default(),
            equipped_rows_dirty: true,
            pose_cache: PoseCache::default(),
            pose_generation: 0,
            command_router: Some(CommandRouter::default()),
            scene_graph: SceneGraph::new(),
            scene_selection: SceneSelection::default(),
            object_overrides: HashMap::new(),
            bone_metadata: HashMap::new(),
            attachment_points: BTreeMap::new(),
            collapsed_bones: BTreeSet::new(),
            inspector_filter: String::new(),
            tool_state: ui::ToolState::default(),
            command_counter: 0,
            attachment_counter: 0,
            saved_poses,
            active_pose_id: None,
            saved_clips,
            active_clip_id: None,
            authored_playback_clip: None,
            expression_blend_weight: 1.0,
            editable_mesh: crate::mesh_edit::EditableMesh::default(),
            mesh_uvs: Vec::new(),
            mesh_texture: None,
            model_source: ModelSource::default(),
            mesh_original_positions: Vec::new(),
            mesh_parts: Vec::new(),
            mesh_original_normals: Vec::new(),
            part_clips: Vec::new(),
            part_playback: None,
            selected_part: None,
            mesh_edit_view_proj: None,
            mesh_edit_model: None,
            mesh_edit_viewport: [0.0; 4],
            mesh_edit_drag: None,
            mesh_edit_brush_frac: 0.15,
            mesh_edits_applied: 0,
            mesh_gen_pending: None,
            mesh_gen_loading: false,
            egui_ctx,
            egui_state: None,
            egui_renderer: None,
        })
    }

    /// Pick a window size + position that fits the user's monitor.
    fn choose_window_geometry(
        &self,
        event_loop: &ActiveEventLoop,
    ) -> (
        winit::dpi::LogicalSize<f64>,
        Option<winit::dpi::PhysicalPosition<i32>>,
    ) {
        let want_w = self.config.window.width as f64;
        let want_h = self.config.window.height as f64;

        let Some(monitor) = event_loop.primary_monitor() else {
            return (winit::dpi::LogicalSize::new(want_w, want_h), None);
        };

        let mon_phys = monitor.size();
        let scale = monitor.scale_factor();
        let mon_logical_w = mon_phys.width as f64 / scale;
        let mon_logical_h = mon_phys.height as f64 / scale;

        let max_w = mon_logical_w * 0.90;
        let max_h = mon_logical_h * 0.85;

        let final_w = want_w.min(max_w);
        let final_h = want_h.min(max_h);
        let size = winit::dpi::LogicalSize::new(final_w, final_h);

        let monitor_pos = monitor.position();
        let win_phys_w = (final_w * scale).round() as i32;
        let win_phys_h = (final_h * scale).round() as i32;
        let pos = winit::dpi::PhysicalPosition::new(
            monitor_pos.x + (mon_phys.width as i32 - win_phys_w) / 2,
            monitor_pos.y
                + ((mon_phys.height as i32 - win_phys_h) / 2 - (30.0 * scale) as i32).max(0),
        );

        (size, Some(pos))
    }

    fn init_window_and_gpu(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<()> {
        let (inner_size, position) = self.choose_window_geometry(event_loop);

        let mut attrs = Window::default_attributes()
            .with_title(&self.config.window.title)
            .with_inner_size(inner_size);
        if let Some(pos) = position {
            attrs = attrs.with_position(pos);
        }
        let window = Arc::new(event_loop.create_window(attrs)?);

        let renderer = Renderer::new(window.clone(), self.config.render.clear_color, self.vsync)?;
        let surface_format = renderer.surface_format();

        let scene = SceneRenderer::new(&renderer.gpu.device, surface_format);
        let debug_lines = DebugLineRenderer::new(&renderer.gpu.device, surface_format);

        // Boot in static mode with the placeholder cube.
        let cube = Mesh::cube(&renderer.gpu.device, 1.0);
        let cube_material = scene.make_material(
            &renderer.gpu.device,
            &renderer.gpu.queue,
            None,
            [0.42, 0.55, 0.85, 1.0], // cornflower tint Ã— white texture
            "cube",
        );
        self.fit_matrix = fit_to_avatar_height(cube.bbox);
        self.static_mesh = Some(cube);
        self.static_material = Some(cube_material);
        self.static_label = "cube (placeholder)".into();
        self.panel_status.current_mesh_label = self.static_label.clone();
        self.panel_status.skeleton_label = "No skeleton".into();
        self.panel_status.avatar_mode = false;

        let egui_state = egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            window.as_ref(),
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        let egui_renderer =
            egui_wgpu::Renderer::new(&renderer.gpu.device, surface_format, None, 1, false);

        self.camera.set_aspect(renderer.size());

        info!("window + GPU + scene + egui initialized");
        self.window = Some(window);
        self.renderer = Some(renderer);
        self.scene = Some(scene);
        self.debug_lines = Some(debug_lines);
        self.egui_state = Some(egui_state);
        self.egui_renderer = Some(egui_renderer);

        // --- Asset catalog --------------------------------------------------
        let db_path = self.paths.catalog_db();
        match Catalog::open(&db_path) {
            Ok(mut catalog) => {
                let assets_root = self.paths.assets_processed();
                let scanned = assets::scan_metadata_dir(&assets_root);
                match catalog.upsert_many(&scanned) {
                    Ok(ingested) => info!(
                        scanned = scanned.len(),
                        ingested,
                        path = %assets_root.display(),
                        "asset catalog refreshed"
                    ),
                    Err(e) => warn!(error = %e, "catalog upsert failed"),
                }
                self.catalog = Some(catalog);
            }
            Err(e) => {
                warn!(path = %db_path.display(), error = %e, "asset catalog unavailable");
            }
        }

        self.refresh_current_assets();
        self.refresh_gallery_rows();
        self.sync_scene_graph();
        Ok(())
    }

    fn ensure_assets_fresh(&mut self) {
        if self.last_queried_category != Some(self.selected_category) {
            self.refresh_current_assets();
        }
    }

    fn refresh_current_assets(&mut self) {
        let cats = asset_categories_for(self.selected_category);
        let mut out = Vec::new();
        if let Some(catalog) = self.catalog.as_ref() {
            for &c in cats {
                match catalog.by_category(c) {
                    Ok(mut rows) => out.append(&mut rows),
                    Err(e) => warn!(category = ?c, error = %e, "catalog query failed"),
                }
            }
        }
        self.current_assets = out;
        self.last_queried_category = Some(self.selected_category);
    }

    fn refresh_gallery_rows(&mut self) {
        let characters_dir = self.paths.characters_dir();
        match self.character_store.list() {
            Ok(rows) => {
                self.panel_status.gallery_rows = rows
                    .into_iter()
                    .map(|row| {
                        let thumb_path = characters_dir.join(format!("{}.png", row.id));
                        let thumb_uri = if thumb_path.exists() {
                            thumb_path
                                .canonicalize()
                                .ok()
                                .and_then(|p| p.to_str().map(|s| format!("file://{}", s)))
                        } else {
                            None
                        };
                        SavedCharacterRow {
                            id: row.id,
                            name: row.name,
                            updated_at: row.updated_at,
                            thumb_uri,
                        }
                    })
                    .collect();
            }
            Err(e) => {
                warn!(error = %e, "character gallery refresh failed");
                self.panel_status.last_error = Some(format!("Gallery refresh failed: {e}"));
            }
        }
    }

    fn toast_success(&mut self, text: impl Into<String>, secs: u64) {
        let toast = Toast::custom(
            text.into(),
            ToastLevel::Custom("✓".into(), ui::theme::TOKENS.success),
        );
        self.toasts
            .add(toast)
            .duration(Some(Duration::from_secs(secs)));
    }

    fn toast_info(&mut self, text: impl Into<String>, secs: u64) {
        let toast = Toast::custom(
            text.into(),
            ToastLevel::Custom("ℹ".into(), ui::theme::TOKENS.accent),
        );
        self.toasts
            .add(toast)
            .duration(Some(Duration::from_secs(secs)));
    }

    fn toast_error(&mut self, text: impl Into<String>, secs: u64) {
        let toast = Toast::custom(
            text.into(),
            ToastLevel::Custom("✕".into(), ui::theme::TOKENS.error),
        );
        self.toasts
            .add(toast)
            .duration(Some(Duration::from_secs(secs)));
    }

    fn invalidate_pose_cache(&mut self) {
        self.pose_generation = self.pose_generation.wrapping_add(1);
        self.pose_cache = PoseCache::default();
    }

    fn current_snapshot(&self) -> AppSnapshot {
        if self.panel_status.avatar_mode {
            AppSnapshot::Avatar {
                avatar: self.avatar.clone(),
                character_id: self.current_character_id.clone(),
                character_name: self.current_character_name.clone(),
                animation: AnimationSnapshot {
                    clip_name: self.current_animation_name(),
                    time: self
                        .animation_player
                        .as_ref()
                        .map(|p| p.time)
                        .unwrap_or(0.0),
                    playing: self
                        .animation_player
                        .as_ref()
                        .map(|p| p.playing)
                        .unwrap_or(false),
                    looping: self
                        .animation_player
                        .as_ref()
                        .map(|p| p.looping)
                        .unwrap_or(false),
                },
                selection: self.scene_selection.clone(),
                object_overrides: self.object_overrides.clone(),
                bone_metadata: self.bone_metadata.clone(),
                attachment_points: self.attachment_points.clone(),
                active_pose_id: self.active_pose_id.clone(),
                saved_clips: self.saved_clips.clone(),
                active_clip_id: self.active_clip_id.clone(),
                expression_blend_weight: self.expression_blend_weight,
                editable_mesh: self.editable_mesh.clone(),
                model_source: self.model_source.clone(),
                part_clips: self.part_clips.clone(),
                playing_part_clip: self.part_playback.as_ref().map(|p| p.clip_id.clone()),
            }
        } else {
            AppSnapshot::Static {
                model_source: self.model_source.clone(),
                label: self.static_label.clone(),
                selection: self.scene_selection.clone(),
                object_overrides: self.object_overrides.clone(),
                bone_metadata: self.bone_metadata.clone(),
                attachment_points: self.attachment_points.clone(),
                editable_mesh: self.editable_mesh.clone(),
                part_clips: self.part_clips.clone(),
                playing_part_clip: self.part_playback.as_ref().map(|p| p.clip_id.clone()),
            }
        }
    }

    fn refresh_history_status(&mut self) {
        let Some(router) = self.command_router.as_ref() else {
            self.panel_status.can_undo = false;
            self.panel_status.can_redo = false;
            return;
        };
        self.panel_status.can_undo = router.can_undo();
        self.panel_status.can_redo = router.can_redo();
    }

    fn restore_snapshot(&mut self, snapshot: AppSnapshot) {
        match snapshot {
            AppSnapshot::Avatar {
                avatar,
                character_id,
                character_name,
                animation,
                selection,
                object_overrides,
                bone_metadata,
                attachment_points,
                active_pose_id,
                saved_clips,
                active_clip_id,
                expression_blend_weight,
                editable_mesh,
                model_source,
                part_clips,
                playing_part_clip,
            } => {
                if avatar.equipped(Slot::Body).is_some() {
                    // Only reload when the model or equipment really changed.
                    if avatar.slots != self.avatar.slots
                        || !self.shows_model(&model_source, &editable_mesh)
                    {
                        self.load_model(&model_source, &editable_mesh, "");
                        for (slot, asset_id) in avatar.iter() {
                            if slot != Slot::Body {
                                self.load_asset_by_id(asset_id);
                            }
                        }
                    }
                    for (slot, srgb) in &avatar.slot_colors {
                        self.restore_slot_color(*slot, *srgb);
                    }
                    self.avatar.expression = avatar.expression;
                    self.panel_status.current_expression = avatar.expression;
                    self.apply_face_expression(avatar.expression);
                    if let Some(player) = self.animation_player.as_mut() {
                        if let Some(name) = animation.clip_name.as_deref() {
                            if let Some(idx) = self
                                .animation_clips
                                .iter()
                                .position(|clip| clip.name == name)
                            {
                                player.selected_clip = idx;
                            }
                        }
                        player.time = animation.time;
                        player.playing = animation.playing;
                        player.looping = animation.looping;
                    }
                    self.current_character_id = character_id;
                    self.current_character_name = character_name;
                    self.equipped_rows_dirty = true;
                    self.invalidate_pose_cache();
                    self.panel_status.last_error = None;
                } else {
                    self.reset_to_cube();
                }
                self.bone_metadata = bone_metadata;
                self.attachment_points = attachment_points;
                self.object_overrides = object_overrides;
                self.active_pose_id = active_pose_id;
                self.saved_clips = saved_clips;
                self.active_clip_id = active_clip_id.clone();
                self.expression_blend_weight = expression_blend_weight;
                self.recompute_authored_playback_clip();
                self.reblend_face_texture();
                self.restore_editable_mesh(editable_mesh);
                self.restore_part_clips(part_clips, playing_part_clip);
                self.apply_scene_selection(selection);
            }
            AppSnapshot::Static {
                model_source,
                label,
                selection,
                object_overrides,
                bone_metadata,
                attachment_points,
                editable_mesh,
                part_clips,
                playing_part_clip,
            } => {
                if !self.shows_model(&model_source, &editable_mesh) {
                    self.load_model(&model_source, &editable_mesh, &label);
                }
                if model_source == ModelSource::Placeholder {
                    self.static_label = label;
                    self.panel_status.current_mesh_label = self.static_label.clone();
                }
                self.bone_metadata = bone_metadata;
                self.attachment_points = attachment_points;
                self.object_overrides = object_overrides;
                self.restore_editable_mesh(editable_mesh);
                self.restore_part_clips(part_clips, playing_part_clip);
                self.apply_scene_selection(selection);
            }
        }
        self.refresh_history_status();
        self.sync_scene_graph();
    }

    /// True when the model on screen is already the one `source` + `mesh`
    /// describe, so only vertex positions may differ.
    fn shows_model(&self, source: &ModelSource, mesh: &crate::mesh_edit::EditableMesh) -> bool {
        self.model_source == *source
            && self.editable_mesh.positions.len() == mesh.positions.len()
            && self.editable_mesh.indices == mesh.indices
    }

    fn load_model(
        &mut self,
        source: &ModelSource,
        mesh: &crate::mesh_edit::EditableMesh,
        label: &str,
    ) {
        match source {
            ModelSource::Asset(id) => self.load_asset_by_id(id),
            ModelSource::File(path) => self.load_custom_glb(path),
            ModelSource::Generated => {
                self.install_generated_mesh(&mesh.positions, &mesh.indices, label.to_string())
            }
            ModelSource::Placeholder => self.reset_to_cube(),
        }
    }

    /// Install generated geometry as a static, editable body. Headless (tests)
    /// only the CPU-side mesh is updated.
    fn install_generated_mesh(&mut self, positions: &[[f32; 3]], indices: &[u32], label: String) {
        if let (Some(renderer), Some(scene)) = (self.renderer.as_ref(), self.scene.as_ref()) {
            let normals = crate::mesh_gen::compute_normals(positions, indices);
            let vertices: Vec<Vertex> = positions
                .iter()
                .zip(&normals)
                .map(|(p, n)| Vertex::new(*p, *n, [0.0, 0.0]))
                .collect();
            let mesh = Mesh::from_data(
                &renderer.gpu.device,
                "ai_generated",
                &vertices,
                indices,
                false,
            );
            let material = scene.make_material(
                &renderer.gpu.device,
                &renderer.gpu.queue,
                None,
                [0.7, 0.7, 0.75, 1.0],
                "ai_generated",
            );
            self.enter_static_mode(mesh, material, label);
        }
        self.set_mesh_geometry(
            positions.to_vec(),
            indices.to_vec(),
            vec![[0.0, 0.0]; positions.len()],
            None,
            Vec::new(),
            Vec::new(),
        );
        self.model_source = ModelSource::Generated;
        self.static_asset_id = None;
        self.sync_scene_graph();
    }

    /// Make this the sculptable geometry of the model just loaded.
    fn set_mesh_geometry(
        &mut self,
        positions: Vec<[f32; 3]>,
        indices: Vec<u32>,
        uvs: Vec<[f32; 2]>,
        texture: Option<image::DynamicImage>,
        parts: Vec<animation::ModelPart>,
        normals: Vec<[f32; 3]>,
    ) {
        self.mesh_original_positions = positions.clone();
        self.mesh_parts = parts;
        self.editable_mesh.set_geometry(positions, indices);
        self.editable_mesh.set_normals(normals);
        self.mesh_original_normals = self.editable_mesh.normals.clone();
        // Clips and placements name the old model's parts.
        self.part_clips.clear();
        self.part_playback = None;
        self.selected_part = None;
        self.mesh_uvs = uvs;
        self.mesh_texture = texture;
        self.mesh_edit_drag = None;
    }

    fn restore_slot_color(&mut self, slot: Slot, srgb: [f32; 3]) {
        self.avatar.set_slot_color(slot, srgb);
        if let Some(rt) = self.equipped_slots.get_mut(&slot) {
            rt.tint_srgb = srgb;
            apply_tint_to_material(&mut rt.material, srgb);
        }
    }

    /// Apply a snapshotted editable mesh (undo/redo) and push the positions to
    /// the GPU so the deform is visible.
    fn restore_editable_mesh(&mut self, mesh: crate::mesh_edit::EditableMesh) {
        self.editable_mesh = mesh;
        self.upload_editable_mesh_positions();
    }

    /// Re-upload the editable mesh's positions to the GPU vertex buffer so the
    /// deform is visible. No-op when headless (no renderer) or empty.
    fn upload_editable_mesh_positions(&mut self) {
        let App {
            editable_mesh,
            renderer,
            equipped_slots,
            static_mesh,
            ..
        } = self;
        if editable_mesh.positions.is_empty() {
            return;
        }
        let Some(renderer) = renderer.as_ref() else {
            return;
        };
        let queue = &renderer.gpu.queue;
        let positions = &editable_mesh.positions;
        let normals = &editable_mesh.normals;
        let mesh = if let Some(rt) = equipped_slots.get_mut(&Slot::Body) {
            Some(&mut rt.mesh)
        } else {
            static_mesh.as_mut()
        };
        if let Some(mesh) = mesh {
            if normals.len() == positions.len() {
                mesh.update_positions_and_normals(queue, positions, normals);
            } else {
                mesh.update_positions(queue, positions);
            }
        }
    }

    /// Upload a one-off positions array (used for live drag preview without
    /// mutating the canonical `editable_mesh`).
    fn preview_mesh_positions(&mut self, positions: &[[f32; 3]]) {
        let App {
            renderer,
            equipped_slots,
            static_mesh,
            ..
        } = self;
        let Some(renderer) = renderer.as_ref() else {
            return;
        };
        let queue = &renderer.gpu.queue;
        if let Some(rt) = equipped_slots.get_mut(&Slot::Body) {
            rt.mesh.update_positions(queue, positions);
        } else if let Some(mesh) = static_mesh.as_mut() {
            mesh.update_positions(queue, positions);
        }
    }

    /// Project every editable-mesh vertex to viewport-relative screen pixels
    /// using the projection state cached during the last frame.
    fn mesh_edit_screen_positions(&self) -> Vec<Option<[f32; 2]>> {
        let (Some(vp), Some(model)) = (self.mesh_edit_view_proj, self.mesh_edit_model) else {
            return Vec::new();
        };
        let mvp = vp * model;
        let [_, _, vw, vh] = self.mesh_edit_viewport;
        if vw <= 0.0 || vh <= 0.0 {
            return Vec::new();
        }
        self.editable_mesh
            .positions
            .iter()
            .map(|p| crate::mesh_edit::project_to_screen(*p, mvp, [vw, vh]))
            .collect()
    }

    /// Convert a window-space cursor to viewport-relative pixels.
    fn mesh_edit_cursor_vp(&self, cursor: [f64; 2]) -> [f32; 2] {
        let [vx, vy, _, _] = self.mesh_edit_viewport;
        [cursor[0] as f32 - vx, cursor[1] as f32 - vy]
    }

    /// Pick the nearest editable-mesh vertex to the cursor, if within range.
    fn mesh_edit_pick(&self, cursor: [f64; 2]) -> Option<usize> {
        let screen = self.mesh_edit_screen_positions();
        if screen.is_empty() {
            return None;
        }
        let c = self.mesh_edit_cursor_vp(cursor);
        crate::mesh_edit::pick_nearest_vertex(c, &screen, MESH_EDIT_PICK_RADIUS_PX)
    }

    /// Begin a vertex drag if the cursor is over a vertex. Returns `true` when a
    /// vertex was grabbed (so the caller can suppress camera orbit).
    fn mesh_edit_begin_drag(&mut self, cursor: [f64; 2]) -> bool {
        // The dots sit at rest positions; don't pick them under a moving model.
        if self.part_clip_playing() {
            return false;
        }
        let Some(idx) = self.mesh_edit_pick(cursor) else {
            return false;
        };
        let original = self.editable_mesh.positions[idx];
        self.editable_mesh.selected_vertex = Some(idx as u32);
        self.mesh_edit_drag = Some(MeshDragState {
            vertex: idx as u32,
            cursor_start: self.mesh_edit_cursor_vp(cursor),
            original_local: original,
        });
        true
    }

    /// World→local new position of the dragged vertex for the current cursor.
    fn mesh_edit_drag_new_local(&self, drag: MeshDragState, cursor: [f64; 2]) -> Option<[f32; 3]> {
        let (vp, model) = (self.mesh_edit_view_proj?, self.mesh_edit_model?);
        let [_, _, vw, vh] = self.mesh_edit_viewport;
        let anchor_world = model.transform_point3(Vec3::from(drag.original_local));
        let cursor_now = self.mesh_edit_cursor_vp(cursor);
        let world_delta = crate::mesh_edit::drag_delta_world(
            drag.cursor_start,
            cursor_now,
            anchor_world.to_array(),
            vp,
            vp.inverse(),
            [vw, vh],
        );
        // Convert the world-space delta back to the mesh's local space.
        let inv_linear = Mat3::from_mat4(model).inverse();
        let local_delta = inv_linear * Vec3::from(world_delta);
        Some((Vec3::from(drag.original_local) + local_delta).to_array())
    }

    /// Affected `(index, new_position)` for the current drag, applying the
    /// proportional brush so a whole region follows the anchor (fatter/thinner).
    fn mesh_edit_proportional_moves(
        &self,
        drag: MeshDragState,
        cursor: [f64; 2],
    ) -> Vec<(u32, [f32; 3])> {
        let Some(new_local) = self.mesh_edit_drag_new_local(drag, cursor) else {
            return Vec::new();
        };
        let orig = drag.original_local;
        let local_delta = [
            new_local[0] - orig[0],
            new_local[1] - orig[1],
            new_local[2] - orig[2],
        ];
        let radius = self.mesh_edit_brush_frac
            * crate::mesh_edit::bbox_diagonal(&self.editable_mesh.positions);
        crate::mesh_edit::proportional_offsets(
            &self.editable_mesh.positions,
            drag.vertex as usize,
            local_delta,
            radius,
        )
    }

    /// Live-preview the drag (visual only — canonical mesh unchanged).
    fn mesh_edit_update_drag(&mut self, cursor: [f64; 2]) {
        let Some(drag) = self.mesh_edit_drag else {
            return;
        };
        let moves = self.mesh_edit_proportional_moves(drag, cursor);
        if moves.is_empty() {
            return;
        }
        let mut preview = self.editable_mesh.positions.clone();
        for (idx, pos) in &moves {
            if let Some(slot) = preview.get_mut(*idx as usize) {
                *slot = *pos;
            }
        }
        self.preview_mesh_positions(&preview);
    }

    /// Finish a drag: emit an undoable proportional move command, or restore the
    /// canonical positions if it was just a click (no movement).
    fn mesh_edit_end_drag(&mut self, cursor: [f64; 2]) {
        let Some(drag) = self.mesh_edit_drag.take() else {
            return;
        };
        let moves = self.mesh_edit_proportional_moves(drag, cursor);
        // A click (no movement) leaves the anchor at its original spot.
        let moved = moves
            .iter()
            .any(|(idx, pos)| *idx == drag.vertex && *pos != drag.original_local);
        if !moved {
            self.upload_editable_mesh_positions();
            return;
        }
        let (indices, new_positions): (Vec<u32>, Vec<[f32; 3]>) = moves.into_iter().unzip();
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::MeshMoveVertices(MeshMoveVerticesPayload {
                indices,
                new_positions,
            }),
        );
        let _ = self.execute_command(env);
    }

    fn next_command_id(&mut self) -> String {
        self.command_counter = self.command_counter.wrapping_add(1);
        format!("cmd_{}_{}", timestamp_millis(), self.command_counter)
    }

    fn command(&mut self, source: CommandSource, payload: CommandPayload) -> CommandEnvelope {
        CommandEnvelope::new(
            self.next_command_id(),
            timestamp_millis().to_string(),
            source,
            payload,
        )
    }

    fn execute_command(&mut self, command: CommandEnvelope) -> Result<(), CommandError> {
        let mut router = self.command_router.take().unwrap_or_default();
        let result = router.execute(self, command);
        self.command_router = Some(router);
        self.refresh_history_status();
        match result {
            Ok(result) => {
                self.sync_scene_graph();
                match result.command_name {
                    commands::CommandName::HistoryUndo => self.toast_info("Undid last edit", 2),
                    commands::CommandName::HistoryRedo => self.toast_info("Redid edit", 2),
                    _ => {}
                }
                self.panel_status.last_error = None;
                Ok(())
            }
            Err(err) => {
                self.panel_status.last_error = Some(format!("Command failed: {err}"));
                Err(err)
            }
        }
    }

    fn run_legacy_undoable(&mut self, label: impl Into<String>, mutation: impl FnOnce(&mut Self)) {
        let before = self.current_snapshot();
        mutation(self);
        self.sync_scene_graph();
        let after = self.current_snapshot();
        if before == after {
            self.refresh_history_status();
            return;
        }
        let command = self.command(
            CommandSource::Ui,
            CommandPayload::LegacyUndoable {
                label: label.into(),
            },
        );
        let Some(router) = self.command_router.as_mut() else {
            return;
        };
        if let Err(err) = router.record_external(command, before, after) {
            self.panel_status.last_error = Some(format!("History failed: {err}"));
        }
        self.refresh_history_status();
    }

    fn apply_scene_selection(&mut self, selection: SceneSelection) {
        self.scene_selection = selection;
        self.scene_selection
            .selected_objects
            .retain(|id| self.scene_graph.contains(id));
        self.scene_selection
            .selected_bones
            .retain(|id| self.scene_graph.contains(id));
        if self
            .scene_selection
            .active_object
            .as_ref()
            .is_some_and(|id| !self.scene_graph.contains(id))
        {
            self.scene_selection.active_object =
                self.scene_selection.selected_objects.first().cloned();
        }
        if self
            .scene_selection
            .active_bone
            .as_ref()
            .is_some_and(|id| !self.scene_graph.contains(id))
        {
            self.scene_selection.active_bone = self.scene_selection.selected_bones.first().cloned();
        }
        if self
            .scene_selection
            .active_clip
            .as_ref()
            .is_some_and(|id| !self.scene_graph.contains(id))
        {
            self.scene_selection.active_clip = None;
        }
        self.scene_graph.selection = self.scene_selection.clone();
    }

    fn scene_transform_to_mat4(transform: scene::SceneTransform) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            Vec3::from(transform.scale),
            Quat::from_array(transform.rotation).normalize(),
            Vec3::from(transform.translation),
        )
    }

    fn effective_scene_transform(
        &self,
        object_id: &str,
        base: scene::SceneTransform,
    ) -> scene::SceneTransform {
        self.object_overrides
            .get(object_id)
            .map(|overrides| overrides.apply_to_transform(base))
            .unwrap_or(base)
    }

    fn effective_visibility(&self, object_id: &str, default_visible: bool) -> bool {
        self.object_overrides
            .get(object_id)
            .and_then(|overrides| overrides.visible)
            .unwrap_or(default_visible)
    }

    fn effective_locked(&self, object_id: &str, default_locked: bool) -> bool {
        self.object_overrides
            .get(object_id)
            .and_then(|overrides| overrides.locked)
            .unwrap_or(default_locked)
    }

    fn set_object_translation_override(&mut self, object_id: &str, translation: [f32; 3]) {
        self.object_overrides
            .entry(object_id.to_string())
            .or_default()
            .translation = Some(translation);
    }

    fn set_object_rotation_override(&mut self, object_id: &str, rotation: [f32; 4]) {
        self.object_overrides
            .entry(object_id.to_string())
            .or_default()
            .rotation = Some(rotation);
    }

    fn set_object_scale_override(&mut self, object_id: &str, scale: [f32; 3]) {
        self.object_overrides
            .entry(object_id.to_string())
            .or_default()
            .scale = Some(scale);
    }

    fn set_object_visible_override(&mut self, object_id: &str, visible: bool) {
        self.object_overrides
            .entry(object_id.to_string())
            .or_default()
            .visible = Some(visible);
        self.prune_object_override(object_id);
    }

    fn set_object_locked_override(&mut self, object_id: &str, locked: bool) {
        self.object_overrides
            .entry(object_id.to_string())
            .or_default()
            .locked = Some(locked);
        self.prune_object_override(object_id);
    }

    fn clear_object_transform_override(&mut self, object_id: &str) {
        if let Some(overrides) = self.object_overrides.get_mut(object_id) {
            overrides.translation = None;
            overrides.rotation = None;
            overrides.scale = None;
        }
        self.prune_object_override(object_id);
    }

    fn prune_object_override(&mut self, object_id: &str) {
        if self
            .object_overrides
            .get(object_id)
            .is_some_and(ObjectRuntimeOverrides::is_empty)
        {
            self.object_overrides.remove(object_id);
        }
    }

    fn slot_from_mesh_id(object_id: &str) -> Option<Slot> {
        match object_id {
            "mesh_body_001" => Some(Slot::Body),
            "mesh_head_001" => Some(Slot::Head),
            "mesh_hair_001" => Some(Slot::Hair),
            "mesh_top_001" => Some(Slot::Top),
            "mesh_bottom_001" => Some(Slot::Bottom),
            "mesh_shoes_001" => Some(Slot::Shoes),
            "mesh_hat_001" => Some(Slot::Hat),
            "mesh_glasses_001" => Some(Slot::Glasses),
            "mesh_accessory_001" => Some(Slot::Accessory),
            _ => None,
        }
    }

    fn bone_metadata(&self, bone_id: &str) -> Option<&BoneRigMetadata> {
        self.bone_metadata.get(bone_id)
    }

    fn seed_default_collapsed_bones(&mut self) {
        self.collapsed_bones.clear();
        if self.skeleton.is_some() {
            self.collapsed_bones.insert("bone_chest".to_string());
        }
    }

    fn next_attachment_id(&mut self) -> String {
        self.attachment_counter = self.attachment_counter.wrapping_add(1);
        format!("attach_{:03}", self.attachment_counter)
    }

    fn skeleton_validation_report(&self) -> Option<scene::SkeletonValidationReport> {
        let skeleton_id = SceneId::new("skeleton_avatar_001").ok()?;
        self.scene_graph.validate_skeleton(&skeleton_id).ok()
    }

    fn skeleton_validation_json(&mut self) -> serde_json::Result<String> {
        self.sync_scene_graph();
        let report = self.skeleton_validation_report().unwrap_or_default();
        serde_json::to_string_pretty(&report)
    }

    fn bone_index_from_object_id(&self, object_id: &str) -> Option<usize> {
        let skeleton = self.skeleton.as_ref()?;
        object_id
            .strip_prefix("bone_")
            .and_then(|name| skeleton.bone_index(name))
            .map(|index| index.0)
    }

    fn base_bone_local_transform(
        &self,
        skeleton: &Skeleton,
        bone_index: usize,
    ) -> scene::SceneTransform {
        let bone = &skeleton.bones[bone_index];
        let (bind_scale, bind_rotation, bind_translation) =
            bone.local_bind_transform.to_scale_rotation_translation();
        if let Some(pose) = self.animation_player.as_ref().and_then(|player| {
            player.sample_pose(self.active_animation_clips(), skeleton.bones.len())
        }) {
            scene::SceneTransform {
                translation: pose.translations[bone_index]
                    .unwrap_or(bind_translation)
                    .to_array(),
                rotation: pose.rotations[bone_index]
                    .unwrap_or(bind_rotation)
                    .normalize()
                    .to_array(),
                scale: pose.scales[bone_index].unwrap_or(bind_scale).to_array(),
            }
        } else {
            scene::SceneTransform {
                translation: bind_translation.to_array(),
                rotation: bind_rotation.normalize().to_array(),
                scale: bind_scale.to_array(),
            }
        }
    }

    fn build_bone_world_transforms(
        &self,
        skeleton: &Skeleton,
        pose: Option<&Pose>,
        debug_pose: bool,
    ) -> Vec<Mat4> {
        if pose.is_none()
            && debug_pose
            && !skeleton.bones.iter().any(|bone| {
                self.object_overrides
                    .contains_key(&bone_scene_id(&bone.name))
            })
        {
            return skeleton.posed_world_transforms(true);
        }

        let mut out = vec![Mat4::IDENTITY; skeleton.bones.len()];
        for (idx, bone) in skeleton.bones.iter().enumerate() {
            let (bind_scale, bind_rotation, bind_translation) =
                bone.local_bind_transform.to_scale_rotation_translation();
            let mut local = scene::SceneTransform {
                translation: bind_translation.to_array(),
                rotation: bind_rotation.normalize().to_array(),
                scale: bind_scale.to_array(),
            };
            if let Some(pose) = pose {
                local.translation = pose.translations[idx]
                    .unwrap_or(bind_translation)
                    .to_array();
                local.rotation = pose.rotations[idx]
                    .unwrap_or(bind_rotation)
                    .normalize()
                    .to_array();
                local.scale = pose.scales[idx].unwrap_or(bind_scale).to_array();
            }
            let local = self.effective_scene_transform(&bone_scene_id(&bone.name), local);
            let local = Self::scene_transform_to_mat4(local);
            out[idx] = match bone.parent {
                Some(parent) => out[parent.0] * local,
                None => local,
            };
        }
        out
    }

    fn selected_object_world_transform(&self, posed_world_transforms: &[Mat4]) -> Option<Mat4> {
        let active = self.scene_selection.active_object.as_ref()?.as_str();
        if active == "avatar_001" {
            return Some(Self::scene_transform_to_mat4(
                self.effective_scene_transform("avatar_001", scene::SceneTransform::default()),
            ));
        }
        if active == "mesh_static_001" {
            let local =
                self.effective_scene_transform("mesh_static_001", scene::SceneTransform::default());
            return Some(Self::scene_transform_to_mat4(local) * self.fit_matrix);
        }
        if let Some(slot) = Self::slot_from_mesh_id(active) {
            let avatar_world = Self::scene_transform_to_mat4(
                self.effective_scene_transform("avatar_001", scene::SceneTransform::default()),
            );
            let local = Self::scene_transform_to_mat4(
                self.effective_scene_transform(active, scene::SceneTransform::default()),
            );
            if self.equipped_slots.contains_key(&slot) {
                return Some(avatar_world * local * self.fit_matrix);
            }
        }
        if let Some(index) = self.bone_index_from_object_id(active) {
            let avatar_world = Self::scene_transform_to_mat4(
                self.effective_scene_transform("avatar_001", scene::SceneTransform::default()),
            );
            let bone_world = *posed_world_transforms.get(index)?;
            return Some(avatar_world * bone_world);
        }
        self.scene_graph
            .get_object(self.scene_selection.active_object.as_ref()?)
            .map(|obj| Self::scene_transform_to_mat4(obj.transform))
    }

    fn sync_scene_graph(&mut self) {
        let prior_selection = self.scene_selection.clone();
        let mut graph = SceneGraph::new();
        if let Err(err) = self.populate_scene_graph(&mut graph) {
            warn!(error = %err, "scene graph sync failed");
            return;
        }
        self.scene_graph = graph;
        self.apply_scene_selection(prior_selection);
    }

    fn populate_scene_graph(&self, graph: &mut SceneGraph) -> Result<(), scene::SceneError> {
        let eye = self.camera.eye();
        let mut camera = SceneObject::new("camera_main", "Main Camera", SceneObjectKind::Camera)?
            .with_metadata("eye", json!(eye.to_array()))
            .with_metadata("target", json!(self.camera.target.to_array()))
            .with_metadata("yaw", json!(self.camera.yaw))
            .with_metadata("pitch", json!(self.camera.pitch))
            .with_metadata("distance", json!(self.camera.distance));
        camera.visible = self.effective_visibility("camera_main", camera.visible);
        camera.locked = self.effective_locked("camera_main", camera.locked);
        graph.insert(camera)?;
        let mut light = SceneObject::new("light_key", "Key Light", SceneObjectKind::Light)?
            .with_metadata("direction", json!(self.light.direction.to_array()))
            .with_metadata("color", json!(self.light.color.to_array()))
            .with_metadata("intensity", json!(self.light.intensity))
            .with_metadata("ambient", json!(self.light.ambient));
        light.visible = self.effective_visibility("light_key", light.visible);
        light.locked = self.effective_locked("light_key", light.locked);
        graph.insert(light)?;

        if self.panel_status.avatar_mode {
            let mut avatar = SceneObject::new(
                "avatar_001",
                &self.current_character_name,
                SceneObjectKind::Avatar,
            )?
            .with_metadata("body_type", json!(self.avatar.body_type))
            .with_metadata("skin_tone", json!(self.avatar.skin_tone))
            .with_metadata("character_id", json!(self.current_character_id));
            avatar.transform = self.effective_scene_transform("avatar_001", avatar.transform);
            avatar.visible = self.effective_visibility("avatar_001", avatar.visible);
            avatar.locked = self.effective_locked("avatar_001", avatar.locked);
            graph.insert(avatar)?;
            for &slot in Slot::ALL.iter() {
                if let Some(rt) = self.equipped_slots.get(&slot) {
                    self.insert_slot_scene_objects(graph, slot, rt)?;
                }
            }
            if let Some(face) = self.face_runtime.as_ref() {
                let mut face = SceneObject::new(
                    "blendshape_face_001",
                    "Face Expression",
                    SceneObjectKind::BlendshapeSet,
                )?
                .with_parent("avatar_001")?
                .with_asset_id(face.asset_id.clone())
                .with_metadata("expression", json!(self.avatar.expression.as_save_str()))
                .with_metadata("blend_weight", json!(self.expression_blend_weight));
                face.transform =
                    self.effective_scene_transform("blendshape_face_001", face.transform);
                face.visible = self.effective_visibility("blendshape_face_001", face.visible);
                face.locked = self.effective_locked("blendshape_face_001", face.locked);
                graph.insert(face)?;
            }
            if let Some(skeleton) = self.skeleton.as_ref() {
                self.insert_skeleton_scene_objects(graph, skeleton)?;
            }
            for (idx, clip) in self.animation_clips.iter().enumerate() {
                let clip_id = clip_scene_id(&clip.name, idx);
                let mut clip_object =
                    SceneObject::new(clip_id.as_str(), &clip.name, SceneObjectKind::AnimationClip)?
                        .with_parent("avatar_001")?
                        .with_metadata("duration", json!(clip.duration))
                        .with_metadata("channel_count", json!(clip.channels.len()));
                clip_object.visible = self.effective_visibility(&clip_id, clip_object.visible);
                clip_object.locked = self.effective_locked(&clip_id, clip_object.locked);
                graph.insert(clip_object)?;
            }
        } else if self.static_mesh.is_some() {
            let mut object = SceneObject::new(
                "mesh_static_001",
                self.static_label.as_str(),
                SceneObjectKind::MeshInstance,
            )?;
            object.asset_id = self.static_asset_id.clone();
            object.transform = self.effective_scene_transform("mesh_static_001", object.transform);
            object.visible = self.effective_visibility("mesh_static_001", object.visible);
            object.locked = self.effective_locked("mesh_static_001", object.locked);
            graph.insert(object)?;
        }

        Ok(())
    }

    fn insert_slot_scene_objects(
        &self,
        graph: &mut SceneGraph,
        slot: Slot,
        rt: &EquippedRuntime,
    ) -> Result<(), scene::SceneError> {
        let mesh_id = slot_mesh_id(slot);
        let material_id = slot_material_id(slot);
        let kind = if rt.is_skinned {
            SceneObjectKind::SkinnedMeshInstance
        } else {
            SceneObjectKind::MeshInstance
        };
        let mut mesh = SceneObject::new(mesh_id.as_str(), &rt.display_name, kind)?
            .with_parent("avatar_001")?
            .with_asset_id(rt.asset_id.clone())
            .with_metadata("slot", json!(slot_stable_name(slot)))
            .with_metadata("is_skinned", json!(rt.is_skinned))
            .with_metadata("index_count", json!(rt.mesh.index_count));
        mesh.transform = self.effective_scene_transform(&mesh_id, mesh.transform);
        mesh.visible = self.effective_visibility(&mesh_id, mesh.visible);
        mesh.locked = self.effective_locked(&mesh_id, mesh.locked);
        graph.insert(mesh)?;
        let mut material = SceneObject::new(
            material_id.as_str(),
            format!("{} Material", slot.label()),
            SceneObjectKind::Material,
        )?
        .with_parent(mesh_id.as_str())?
        .with_metadata("slot", json!(slot_stable_name(slot)))
        .with_metadata("supports_color", json!(rt.supports_color))
        .with_metadata("color_srgb", json!(rt.tint_srgb));
        material.visible = self.effective_visibility(&material_id, material.visible);
        material.locked = self.effective_locked(&material_id, material.locked);
        graph.insert(material)?;
        Ok(())
    }

    fn insert_skeleton_scene_objects(
        &self,
        graph: &mut SceneGraph,
        skeleton: &Skeleton,
    ) -> Result<(), scene::SceneError> {
        let sampled_pose = self.animation_player.as_ref().and_then(|player| {
            player.sample_pose(self.active_animation_clips(), skeleton.bones.len())
        });
        let mut skeleton_object = SceneObject::new(
            "skeleton_avatar_001",
            &skeleton.name,
            SceneObjectKind::Skeleton,
        )?
        .with_parent("avatar_001")?
        .with_metadata("bone_count", json!(skeleton.bones.len()))
        .with_metadata("warnings", json!(skeleton.warnings));
        skeleton_object.transform =
            self.effective_scene_transform("skeleton_avatar_001", skeleton_object.transform);
        skeleton_object.visible =
            self.effective_visibility("skeleton_avatar_001", skeleton_object.visible);
        skeleton_object.locked =
            self.effective_locked("skeleton_avatar_001", skeleton_object.locked);
        graph.insert(skeleton_object)?;
        for (index, bone) in skeleton.bones.iter().enumerate() {
            let id = bone_scene_id(&bone.name);
            let parent = bone
                .parent
                .and_then(|parent| skeleton.bones.get(parent.0))
                .map(|parent| bone_scene_id(&parent.name))
                .unwrap_or_else(|| "skeleton_avatar_001".to_string());
            let base_transform = sampled_pose
                .as_ref()
                .map(|_| self.base_bone_local_transform(skeleton, index))
                .unwrap_or_else(|| self.base_bone_local_transform(skeleton, index));
            let mut bone_object = SceneObject::new(id.as_str(), &bone.name, SceneObjectKind::Bone)?
                .with_parent(parent.as_str())?
                .with_metadata("bone_name", json!(bone.name))
                .with_metadata("bone_index", json!(index))
                .with_metadata(
                    "local_bind_transform",
                    json!(bone.local_bind_transform.to_cols_array()),
                )
                .with_metadata(
                    "world_bind_transform",
                    json!(bone.world_bind_transform.to_cols_array()),
                )
                .with_metadata(
                    "inverse_bind_matrix",
                    json!(bone.inverse_bind_matrix.to_cols_array()),
                );
            if let Some(meta) = self.bone_metadata.get(&id) {
                if let Some(display_name) = meta.display_name.as_ref() {
                    bone_object =
                        bone_object.with_metadata("display_name", json!(display_name.clone()));
                }
                bone_object = bone_object
                    .with_metadata("translation_locked", json!(meta.translation_locked))
                    .with_metadata("rotation_locked", json!(meta.rotation_locked))
                    .with_metadata("scale_locked", json!(meta.scale_locked));
                if let Some(mirror_bone_id) = meta.mirror_bone_id.as_ref() {
                    bone_object =
                        bone_object.with_metadata("mirror_bone", json!(mirror_bone_id.clone()));
                }
            }
            bone_object.transform = self.effective_scene_transform(&id, base_transform);
            bone_object.visible = self.effective_visibility(&id, bone_object.visible);
            bone_object.locked = self.effective_locked(&id, bone_object.locked);
            graph.insert(bone_object)?;
        }
        for attachment in self.attachment_points.values() {
            let mut object = SceneObject::new(
                attachment.id.as_str(),
                &attachment.name,
                SceneObjectKind::AttachmentPoint,
            )?
            .with_parent(attachment.bone_id.as_str())?
            .with_metadata("compatible_slots", json!(attachment.compatible_slots))
            .with_metadata("bone_id", json!(attachment.bone_id.clone()));
            object.transform =
                self.effective_scene_transform(&attachment.id, attachment.local_transform);
            object.visible = self.effective_visibility(&attachment.id, object.visible);
            object.locked = self.effective_locked(&attachment.id, object.locked);
            graph.insert(object)?;
        }
        Ok(())
    }

    pub fn scene_summary_json(&mut self) -> serde_json::Result<String> {
        self.sync_scene_graph();
        serde_json::to_string_pretty(&self.scene_graph.get_scene_summary())
    }

    pub fn scene_graph_json(&mut self) -> serde_json::Result<String> {
        self.sync_scene_graph();
        self.scene_graph.to_json_pretty()
    }

    /// Stage 20 — JSON dump of the current `SceneSelection`, written
    /// alongside `latest_scene_graph.json` during agent capture so AI
    /// agents see which object(s) the deterministic run had selected.
    pub fn scene_selection_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(&self.scene_selection)
    }

    pub fn editor_mode_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(&json!({
            "current_mode": self.current_mode,
            "available_modes": ui::EditorMode::ALL,
        }))
    }

    pub fn poses_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(&json!({
            "saved_poses": self.saved_poses,
            "active_pose_id": self.active_pose_id,
        }))
    }

    pub fn animations_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(&json!({
            "saved_clips": self.saved_clips,
            "active_clip_id": self.active_clip_id,
        }))
    }

    pub fn expression_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(&json!({
            "current_preset": self.avatar.expression.as_save_str(),
            "blend_weight": self.expression_blend_weight,
        }))
    }

    pub fn mesh_edit_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(&json!({
            "vertex_count": self.editable_mesh.positions.len(),
            "selected_vertex": self.editable_mesh.selected_vertex,
            "edit_count": self.mesh_edits_applied,
        }))
    }

    /// AI mesh generation — deterministic smoke test of the tessellate+assemble
    /// path (no AI call): parse a fixed bird-shaped primitive list and report
    /// the resulting geometry counts.
    pub fn mesh_gen_json(&self) -> serde_json::Result<String> {
        const FIXED: &str = r#"{"primitives":[
            {"shape":"ellipsoid","part":"BODY","center":[0,1,0],"size":[1,1,1.2]},
            {"shape":"cone","part":"BEAK","center":[1.2,1.2,0],"size":[0.5,0.3,0.3],"axis":"x"},
            {"shape":"sphere","part":"EYE_L","center":[0.7,1.5,0.4],"radius":0.15},
            {"shape":"sphere","part":"EYE_R","center":[0.7,1.5,-0.4],"radius":0.15}
        ]}"#;
        let (part_count, vertex_count, triangle_count, error) =
            match crate::mesh_gen::parse_primitives(FIXED) {
                Ok(prims) => {
                    let mesh = crate::mesh_gen::assemble(&prims);
                    (
                        prims.len(),
                        mesh.positions.len(),
                        mesh.indices.len() / 3,
                        None,
                    )
                }
                Err(e) => (0, 0, 0, Some(e)),
            };
        serde_json::to_string_pretty(&json!({
            "part_count": part_count,
            "vertex_count": vertex_count,
            "triangle_count": triangle_count,
            "error": error,
        }))
    }

    /// Stage 37 — analyse the rubber-duck asset's visual mesh parts without
    /// disturbing the active scene, for deterministic agent capture. Loads the
    /// duck GLB, runs `analyze_mesh_parts`, and serialises the result.
    pub fn mesh_parts_json(&self) -> serde_json::Result<String> {
        const DUCK_ASSET: &str = "body_duck_001";
        let parts = self
            .catalog
            .as_ref()
            .and_then(|c| c.find(DUCK_ASSET).ok().flatten())
            .and_then(|meta| {
                let path = self.paths.assets_processed().join(&meta.model);
                let loaded = self.load_glb_resources(&path, [1.0, 1.0, 1.0, 1.0]).ok()?;
                let (loaded, _material, _label) = loaded;
                let character = ai_contract::detect_character(&[meta.display_name.as_str()]);
                Some(crate::mesh_parts::analyze_mesh_parts(
                    &loaded.cpu_positions,
                    &loaded.cpu_uvs,
                    loaded.base_color_image.as_ref(),
                    character,
                ))
            })
            .unwrap_or_default();

        let parts_json: Vec<_> = parts
            .iter()
            .map(|p| {
                json!({
                    "role": p.role,
                    "color": p.color,
                    "vertex_count": p.vertex_count,
                    "bbox_min": p.bbox_min,
                    "bbox_max": p.bbox_max,
                })
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "asset": DUCK_ASSET,
            "part_count": parts.len(),
            "parts": parts_json,
        }))
    }

    pub fn dry_run_json(&self) -> serde_json::Result<String> {
        // Run a representative dry-run against the currently equipped expression
        // preset (always valid in a clean state) for deterministic output.
        let payload = CommandPayload::ExpressionApplyPreset(ExpressionApplyPresetPayload {
            preset: self.avatar.expression.as_save_str().to_string(),
        });
        let env = CommandEnvelope::new(
            "dry_run_probe",
            "deterministic",
            CommandSource::Test,
            payload,
        );
        let Some(router) = self.command_router.as_ref() else {
            return serde_json::to_string_pretty(&serde_json::json!({ "valid": false }));
        };
        let report = router.dry_run(self, &env);
        serde_json::to_string_pretty(&serde_json::json!({
            "command_name": report.command_name,
            "valid": report.valid,
            "diagnostic_count": report.diagnostics.len(),
            "predicted_change_count": report.predicted_changes.len(),
            "predicted_changes": report.predicted_changes.iter().map(|c| serde_json::json!({
                "target": c.target,
                "before": c.before,
                "after": c.after,
            })).collect::<Vec<_>>(),
        }))
    }

    /// Build a `ProjectFileV1` from the current app state.
    pub fn build_project_file(&self) -> ProjectFileV1 {
        let name = if self.current_character_name.is_empty() {
            "Unnamed Project"
        } else {
            &self.current_character_name
        };

        // Collect equipped slots.
        let mut slots: Vec<ProjectEquippedSlot> = Vec::new();
        for slot in avatar::Slot::ALL {
            // A body loaded from a file is recorded in `model`, not as a slot.
            if let Some(asset_id) = self.catalog_asset_in(slot) {
                let tint = self.equipped_slots.get(&slot).map(|r| r.tint_srgb);
                slots.push(ProjectEquippedSlot {
                    slot: slot_stable_name(slot).to_string(),
                    asset_id: asset_id.to_string(),
                    tint_srgb: tint,
                });
            }
        }

        let avatar = ProjectAvatarState {
            character_name: self.current_character_name.clone(),
            expression_preset: self.avatar.expression.as_save_str().to_string(),
            expression_blend_weight: self.expression_blend_weight,
            active_pose_id: self.active_pose_id.clone(),
            active_clip_id: self.active_clip_id.clone(),
            slots,
        };

        // Bone metadata.
        let bone_metadata: Vec<ProjectBoneMetadata> = self
            .bone_metadata
            .iter()
            .filter(|(_, m)| {
                m.display_name.is_some()
                    || m.translation_locked
                    || m.rotation_locked
                    || m.scale_locked
                    || m.mirror_bone_id.is_some()
            })
            .map(|(id, m)| ProjectBoneMetadata {
                bone_id: id.clone(),
                display_name: m.display_name.clone(),
                translation_locked: m.translation_locked,
                rotation_locked: m.rotation_locked,
                scale_locked: m.scale_locked,
                mirror_bone_id: m.mirror_bone_id.clone(),
            })
            .collect();

        // Attachment points.
        let attachment_points: Vec<project_format::ProjectAttachmentPoint> = self
            .attachment_points
            .values()
            .map(|ap| project_format::ProjectAttachmentPoint {
                id: ap.id.clone(),
                bone_id: ap.bone_id.clone(),
                name: ap.name.clone(),
                local_translation: ap.local_transform.translation,
                local_rotation: ap.local_transform.rotation,
                local_scale: ap.local_transform.scale,
                compatible_slots: ap
                    .compatible_slots
                    .iter()
                    .map(|s| slot_stable_name(*s).to_string())
                    .collect(),
            })
            .collect();

        let skeleton = ProjectSkeletonState {
            bone_metadata,
            attachment_points,
        };

        // Poses.
        let poses: Vec<ProjectPose> = self
            .saved_poses
            .iter()
            .map(|p| {
                let overrides = p
                    .bone_overrides
                    .iter()
                    .map(|(bone_id, ov)| {
                        (
                            bone_id.clone(),
                            project_format::ProjectBoneOverride {
                                translation: ov.translation,
                                rotation: ov.rotation,
                                scale: ov.scale,
                            },
                        )
                    })
                    .collect();
                ProjectPose {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    created_at: p.created_at.clone(),
                    bone_overrides: overrides,
                }
            })
            .collect();

        // Clips.
        let clips: Vec<ProjectClip> = self
            .saved_clips
            .iter()
            .map(|c| {
                let tracks = c
                    .tracks
                    .iter()
                    .map(|t| ProjectClipTrack {
                        bone_id: t.bone_id.clone(),
                        keyframes: t
                            .keyframes
                            .iter()
                            .map(|kf| ProjectKeyframe {
                                frame: kf.frame,
                                translation: kf.translation,
                                rotation: kf.rotation,
                                scale: kf.scale,
                            })
                            .collect(),
                    })
                    .collect();
                ProjectClip {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    fps: c.fps,
                    duration_frames: c.duration_frames,
                    looping: c.looping,
                    tracks,
                }
            })
            .collect();

        // Object overrides (non-empty only).
        let object_overrides: Vec<ProjectObjectOverride> = self
            .object_overrides
            .iter()
            .filter(|(_, ov)| !ov.is_empty())
            .map(|(id, ov)| ProjectObjectOverride {
                object_id: id.clone(),
                visible: ov.visible,
                locked: ov.locked,
                translation: ov.translation,
                rotation: ov.rotation,
                scale: ov.scale,
            })
            .collect();

        let export = ProjectExportSettings {
            export_size: self.export_options.size,
            export_transparent: self.export_options.transparent_background,
        };

        // Asset references = union of equipped slot asset IDs.
        let asset_references: Vec<String> = avatar::Slot::ALL
            .iter()
            .filter_map(|slot| self.catalog_asset_in(*slot).map(str::to_string))
            .collect();

        let mut proj = ProjectFileV1::new(name);
        proj.editor_mode = {
            serde_json::to_value(self.current_mode)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| "character".to_string())
        };
        proj.selection = self
            .scene_selection
            .selected_objects
            .iter()
            .map(|id| id.as_str().to_string())
            .collect();
        proj.avatar = avatar;
        proj.model = match &self.model_source {
            ModelSource::Placeholder => None,
            ModelSource::Asset(id) => Some(ProjectModel::Asset {
                asset_id: id.clone(),
            }),
            ModelSource::File(path) => Some(ProjectModel::File {
                path: path.to_string_lossy().into_owned(),
            }),
            ModelSource::Generated => Some(ProjectModel::Generated {
                indices: self.editable_mesh.indices.clone(),
                label: self.static_label.clone(),
            }),
        };
        let sculpted = self.model_source == ModelSource::Generated
            || self.editable_mesh.positions != self.mesh_original_positions;
        let normals_edited = !self.editable_mesh.normals.is_empty()
            && self.editable_mesh.normals != self.mesh_original_normals;
        proj.mesh_edit = (sculpted || normals_edited).then(|| ProjectMeshEdit {
            positions: self.editable_mesh.positions.clone(),
            normals: normals_edited.then(|| self.editable_mesh.normals.clone()),
            part_placements: self.editable_mesh.part_placements.clone(),
        });
        proj.part_clips = self.part_clips.clone();
        proj.skeleton = skeleton;
        proj.poses = poses;
        proj.clips = clips;
        proj.object_overrides = object_overrides;
        proj.export = export;
        proj.asset_references = asset_references;
        proj
    }

    fn catalog_asset_in(&self, slot: Slot) -> Option<&str> {
        self.avatar
            .equipped(slot)
            .filter(|id| *id != CUSTOM_BODY_ID)
    }

    /// Compact JSON summary of the current project state for agent capture.
    pub fn project_json(&self) -> serde_json::Result<String> {
        let proj = self.build_project_file();
        serde_json::to_string_pretty(&serde_json::json!({
            "projectVersion": proj.project_version,
            "projectName": proj.project_name,
            "editorMode": proj.editor_mode,
            "avatar": {
                "characterName": proj.avatar.character_name,
                "expressionPreset": proj.avatar.expression_preset,
                "expressionBlendWeight": proj.avatar.expression_blend_weight,
                "slotCount": proj.avatar.slots.len(),
            },
            "poseCount": proj.poses.len(),
            "clipCount": proj.clips.len(),
            "assetReferences": proj.asset_references,
            "model": proj.model.as_ref().map(|model| match model {
                ProjectModel::Asset { .. } => "asset",
                ProjectModel::File { .. } => "file",
                ProjectModel::Generated { .. } => "generated",
            }),
            "meshEditVertexCount": proj.mesh_edit.as_ref().map(|edit| edit.positions.len()),
            "partClipCount": proj.part_clips.len(),
        }))
    }

    pub fn asset_search_json(&self) -> serde_json::Result<String> {
        let results: Vec<_> = self
            .run_asset_search()
            .iter()
            .take(20)
            .map(|r| {
                json!({
                    "id": r.asset.id,
                    "display_name": r.asset.display_name,
                    "score": r.score,
                    "reason": r.breakdown.top_reason(),
                })
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "query": self.asset_search_query,
            "compatible_only": self.asset_search_compatible_only,
            "results": results,
        }))
    }

    pub fn script_run_json(&self) -> serde_json::Result<String> {
        match &self.last_script_report {
            Some(report) => report
                .to_json()
                .map_err(|e| serde_json::from_str::<()>(&e.to_string()).unwrap_err()),
            None => serde_json::to_string_pretty(&json!({
                "script_name": "",
                "dry_run": false,
                "total_steps": 0,
                "executed_steps": 0,
                "failed_steps": 0,
                "halted_early": false,
                "steps": [],
            })),
        }
    }

    fn handle_load_script(&mut self, path: String) {
        match std::fs::read_to_string(&path) {
            Ok(text) => match commands::CommandScript::from_json(&text) {
                Ok(script) => {
                    info!(name = %script.name, steps = script.commands.len(), "script loaded");
                    self.loaded_script = Some(script);
                    self.last_script_report = None;
                }
                Err(e) => {
                    self.toast_error(format!("Script parse error: {e}"), 6);
                }
            },
            Err(e) => {
                self.toast_error(format!("Cannot read script '{path}': {e}"), 6);
            }
        }
    }

    fn handle_dry_run_script(&mut self) {
        let Some(script) = self.loaded_script.clone() else {
            return;
        };
        let Some(router) = self.command_router.as_ref() else {
            return;
        };
        let report = router.dry_run_script(self, &script);
        info!(
            steps = report.total_steps,
            failed = report.failed_steps,
            "script dry-run complete"
        );
        self.last_script_report = Some(report);
    }

    fn handle_execute_script(&mut self) {
        let Some(script) = self.loaded_script.clone() else {
            return;
        };
        let mut router = match self.command_router.take() {
            Some(r) => r,
            None => return,
        };
        let report = router.execute_script(self, &script);
        self.command_router = Some(router);
        info!(
            steps = report.total_steps,
            failed = report.failed_steps,
            "script execution complete"
        );
        self.last_script_report = Some(report);
        self.refresh_history_status();
    }

    fn handle_export_history_as_script(&mut self) {
        let Some(router) = self.command_router.as_ref() else {
            return;
        };
        let script = router.export_history_as_script(HistoryExportOptions {
            name: "exported_history".into(),
            description: "Exported from Avatar Studio command history".into(),
        });
        let out_dir = self.paths.debug_screenshots_dir();
        let path = out_dir.join("exported_script.json");
        match script.to_json() {
            Ok(json) => {
                if let Err(e) = std::fs::write(&path, json) {
                    self.toast_error(format!("Export failed: {e}"), 6);
                } else {
                    self.toast_info(format!("Script exported to {}", path.display()), 4);
                }
            }
            Err(e) => {
                self.toast_error(format!("Serialize error: {e}"), 6);
            }
        }
    }

    fn run_asset_search(&self) -> Vec<assets::AssetSearchResult> {
        let all = self
            .catalog
            .as_ref()
            .and_then(|c| c.all().ok())
            .unwrap_or_default();
        if all.is_empty() {
            return Vec::new();
        }
        let body_type = if self.asset_search_compatible_only && self.panel_status.avatar_mode {
            self.avatar.equipped(Slot::Body).map(str::to_string)
        } else {
            None
        };
        let skeleton = if self.asset_search_compatible_only {
            self.skeleton
                .as_ref()
                .map(|_| animation::Skeleton::AVATAR_SKELETON_V1.to_string())
        } else {
            None
        };
        let query = AssetQuery {
            prompt: if self.asset_search_query.is_empty() {
                None
            } else {
                Some(self.asset_search_query.clone())
            },
            compatible_body_type: body_type,
            compatible_skeleton: skeleton,
            include_incompatible: !self.asset_search_compatible_only,
            ..AssetQuery::default()
        };
        search_assets(&all, &query)
    }

    fn command_for_asset(&mut self, id: String) -> Result<CommandEnvelope, String> {
        let meta = self
            .catalog
            .as_ref()
            .and_then(|c| c.find(&id).ok().flatten())
            .ok_or_else(|| format!("Asset '{id}' not in catalog"))?;
        let slot = Slot::from_asset_category(meta.category)
            .ok_or_else(|| format!("Asset category isn't equippable: {id}"))?;
        Ok(self.command(
            CommandSource::Ui,
            CommandPayload::AvatarEquipAsset(AvatarEquipAssetPayload {
                avatar_id: "current".to_string(),
                slot,
                asset_id: id,
            }),
        ))
    }

    fn command_for_slot_color(&mut self, slot: Slot, srgb: [f32; 3]) -> CommandEnvelope {
        self.command(
            CommandSource::Ui,
            CommandPayload::MaterialSetColor(MaterialSetColorPayload {
                target: MaterialTarget::AvatarSlot {
                    avatar_id: "current".to_string(),
                    slot,
                },
                color_srgb: srgb,
            }),
        )
    }

    fn apply_slot_color(&mut self, slot: Slot, srgb: [f32; 3]) {
        self.avatar.set_slot_color(slot, srgb);
        if let Some(rt) = self.equipped_slots.get_mut(&slot) {
            rt.tint_srgb = srgb;
            apply_tint_to_material(&mut rt.material, srgb);
        }
        self.equipped_rows_dirty = true;
        self.sync_scene_graph();
    }

    // ------------------------------------------------------------------------
    // Mode-switching helpers
    // ------------------------------------------------------------------------

    fn enter_static_mode(&mut self, mesh: Mesh, material: Material, label: String) {
        self.fit_matrix = fit_to_avatar_height(mesh.bbox);
        self.static_mesh = Some(mesh);
        self.static_material = Some(material);
        self.static_label = label;
        self.static_asset_id = None;
        // Drop the previous model's geometry; callers that have a sculptable
        // model call `set_mesh_geometry` afterwards.
        self.set_mesh_geometry(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
            Vec::new(),
        );
        self.model_source = ModelSource::Placeholder;

        // Drop avatar-mode state.
        self.equipped_slots.clear();
        self.skeleton = None;
        self.animation_clips.clear();
        self.animation_player = None;
        self.face_runtime = None;
        self.face_images.clear();
        self.avatar.clear_all();
        self.object_overrides.clear();
        self.bone_metadata.clear();
        self.attachment_points.clear();
        self.collapsed_bones.clear();
        self.attachment_counter = 0;
        self.current_character_id = None;
        self.current_character_name = "Avatar".to_string();
        self.equipped_rows_dirty = true;
        self.invalidate_pose_cache();

        // Reset status flags.
        let s = &mut self.panel_status;
        s.avatar_mode = false;
        s.current_mesh_label = self.static_label.clone();
        s.skeleton_label = "No skeleton".into();
        s.has_skeleton = false;
        s.show_skeleton = false;
        s.is_skinned = false;
        s.debug_pose = false;
        s.has_animation = false;
        s.animation_label = "No animation".into();
        s.animation_playing = false;
        s.animation_looping = false;
        s.animation_time = 0.0;
        s.animation_duration = 0.0;
        s.skeleton_warnings.clear();
        s.equipped_rows.clear();
        s.can_save_character = false;
        s.has_face = false;
        s.current_expression = Expression::default();
        s.last_error = None;
        self.sync_scene_graph();
    }

    /// Try to load a GLB from disk. `tint` is multiplied into the base color.
    fn load_glb_resources(
        &self,
        path: &std::path::Path,
        tint: [f32; 4],
    ) -> Result<(LoadedGlb, Material, String), String> {
        let renderer = self
            .renderer
            .as_ref()
            .ok_or_else(|| "renderer not ready".to_string())?;
        let scene = self
            .scene
            .as_ref()
            .ok_or_else(|| "scene not ready".to_string())?;
        let loaded = load_glb(&renderer.gpu.device, path).map_err(|e| format!("{e}"))?;
        let label = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("loaded.glb")
            .to_string();
        let material = scene.make_material(
            &renderer.gpu.device,
            &renderer.gpu.queue,
            loaded.base_color_image.as_ref(),
            tint,
            &label,
        );
        Ok((loaded, material, label))
    }

    /// Promote a freshly-loaded GLB to the active body. Switches to avatar
    /// mode, replaces any previously-equipped body and wearables.
    fn install_body(&mut self, loaded: LoadedGlb, material: Material, meta: Option<&AssetMeta>) {
        let label = meta
            .map(|m| m.display_name.clone())
            .unwrap_or_else(|| "custom body".to_string());
        let asset_id = meta
            .map(|m| m.id.clone())
            .unwrap_or_else(|| CUSTOM_BODY_ID.to_string());
        let body_type = meta
            .map(|m| m.id.clone())
            .unwrap_or_else(|| "custom".to_string());

        let dropped_wearables = self
            .equipped_slots
            .keys()
            .filter(|&&s| s != Slot::Body)
            .count();
        self.static_mesh = None;
        self.static_material = None;
        self.static_label.clear();
        self.static_asset_id = None;
        self.equipped_slots.clear();

        self.fit_matrix = fit_to_avatar_height(loaded.mesh.bbox);
        let has_skeleton = loaded.skeleton.is_some();
        let has_animation = !loaded.animation_clips.is_empty();
        let is_skinned = loaded.is_skinned;
        let skeleton_warnings = loaded.warnings.clone();
        let animation_label = loaded
            .animation_clips
            .first()
            .map(|clip| format!("Clip: {}", clip.name))
            .unwrap_or_else(|| "No animation".into());
        let animation_duration = loaded
            .animation_clips
            .first()
            .map(|clip| clip.duration)
            .unwrap_or(0.0);

        self.set_mesh_geometry(
            loaded.cpu_positions,
            loaded.cpu_indices,
            loaded.cpu_uvs,
            loaded.base_color_image,
            loaded.parts,
            loaded.cpu_normals,
        );
        self.model_source = meta
            .map(|m| ModelSource::Asset(m.id.clone()))
            .unwrap_or_default();
        self.skeleton = loaded.skeleton;
        self.animation_clips = loaded.animation_clips;
        self.animation_player = has_animation.then(AnimationPlayer::new_autoplay);

        self.avatar.clear_all();
        self.object_overrides.clear();
        self.bone_metadata.clear();
        self.attachment_points.clear();
        self.collapsed_bones.clear();
        self.attachment_counter = 0;
        self.current_character_id = None;
        self.current_character_name = label.clone();
        self.avatar.body_type = body_type;
        self.avatar.equip(Slot::Body, asset_id.clone());

        let tint_srgb = self.seed_slot_color(Slot::Body, meta);
        let mut material = material;
        apply_tint_to_material(&mut material, tint_srgb);
        self.avatar.set_slot_color(Slot::Body, tint_srgb);

        self.equipped_slots.insert(
            Slot::Body,
            EquippedRuntime {
                asset_id,
                display_name: label.clone(),
                mesh: loaded.mesh,
                material,
                is_skinned,
                tint_srgb,
                supports_color: true, // body always recolorable
            },
        );
        self.equipped_rows_dirty = true;
        self.invalidate_pose_cache();

        // Build face quad if the body has a head bone (must happen before
        // we take an exclusive borrow on panel_status below).
        self.face_runtime = None;
        let head_info = self.skeleton.as_ref().and_then(|skel| {
            skel.bone_index("head")
                .map(|i| (i.0, skel.bones[i.0].world_bind_transform, skel.bones.len()))
        });
        if let Some((head_idx, head_world, bone_count)) = head_info {
            self.rebuild_face_image_cache();
            let expr = self.avatar.expression;
            self.face_runtime = self.build_face_runtime(head_idx, head_world, bone_count, expr);
        }
        self.seed_default_collapsed_bones();
        let has_face = self.face_runtime.is_some();
        let current_expression = self.avatar.expression;

        // Refresh status.
        let s = &mut self.panel_status;
        s.avatar_mode = true;
        s.current_mesh_label = label;
        s.has_skeleton = has_skeleton;
        s.show_skeleton = has_skeleton;
        s.is_skinned = is_skinned;
        s.debug_pose = false;
        s.has_animation = has_animation;
        s.animation_playing = has_animation;
        s.animation_looping = has_animation;
        s.animation_time = 0.0;
        s.animation_duration = animation_duration;
        s.animation_label = animation_label;
        s.skeleton_label = if has_skeleton {
            format!("Skeleton: {}", Skeleton::AVATAR_SKELETON_V1)
        } else {
            "No skeleton".into()
        };
        s.skeleton_warnings = skeleton_warnings;
        s.current_expression = current_expression;
        s.has_face = has_face;
        s.can_save_character = true;

        s.last_error = if dropped_wearables > 0 {
            Some(format!(
                "Unequipped {dropped_wearables} wearable(s) for new body"
            ))
        } else {
            None
        };
        self.sync_scene_graph();
    }

    /// Drop a wearable's GPU resources into the slot. Body slot is rejected
    /// here â€” bodies go through `install_body`.
    fn install_wearable(
        &mut self,
        slot: Slot,
        loaded: LoadedGlb,
        material: Material,
        meta: &AssetMeta,
    ) {
        if slot == Slot::Body {
            warn!(asset_id = %meta.id, "install_wearable refused Body slot");
            return;
        }
        // If the user previously coloured this slot AND the new asset is the
        // same id, keep the colour. Otherwise reseed from metadata defaults.
        let prior_id = self.avatar.equipped(slot).map(str::to_owned);
        let keep_color = prior_id.as_deref() == Some(meta.id.as_str());
        let tint_srgb = if keep_color {
            self.avatar
                .slot_color(slot)
                .unwrap_or_else(|| self.seed_slot_color(slot, Some(meta)))
        } else {
            // Different asset â†’ drop any stale colour and reseed.
            self.avatar.slot_colors.remove(&slot);
            self.seed_slot_color(slot, Some(meta))
        };
        let mut material = material;
        apply_tint_to_material(&mut material, tint_srgb);
        self.avatar.set_slot_color(slot, tint_srgb);
        self.equipped_slots.insert(
            slot,
            EquippedRuntime {
                asset_id: meta.id.clone(),
                display_name: meta.display_name.clone(),
                mesh: loaded.mesh,
                material,
                is_skinned: loaded.is_skinned,
                tint_srgb,
                supports_color: meta.supports_color,
            },
        );
        self.equipped_rows_dirty = true;
        self.invalidate_pose_cache();
        self.avatar.equip(slot, meta.id.clone());
        self.panel_status.last_error = None;
        info!(asset_id = %meta.id, slot = ?slot, "wearable equipped");
        self.sync_scene_graph();
    }

    /// Decide an initial sRGB tint for a freshly-equipped slot.
    /// Priority: remembered user pick â†’ metadata `default_color` â†’
    /// `default_slot_tint` â†’ opaque white.
    fn seed_slot_color(&self, slot: Slot, meta: Option<&AssetMeta>) -> [f32; 3] {
        if let Some(over) = self.avatar.slot_color(slot) {
            return over;
        }
        if let Some(m) = meta {
            if let Some(c) = m.default_color {
                return c;
            }
        }
        let t = default_slot_tint(slot);
        [t[0], t[1], t[2]]
    }

    /// (Re)compute the procedural face textures and stash them on the app.
    fn rebuild_face_image_cache(&mut self) {
        self.face_images.clear();
        for (expr, img) in face_textures::generate_all() {
            self.face_images.insert(expr, img);
        }
    }

    /// Build the procedural face-quad EquippedRuntime for the given head bone.
    fn build_face_runtime(
        &self,
        head_bone_idx: usize,
        head_world: Mat4,
        bone_count: usize,
        expression: Expression,
    ) -> Option<EquippedRuntime> {
        let renderer = self.renderer.as_ref()?;
        let scene = self.scene.as_ref()?;
        let device = &renderer.gpu.device;
        let queue = &renderer.gpu.queue;

        // Head bone local axes in world space (bone-transform columns).
        let cols = head_world.to_cols_array_2d();
        let right = Vec3::new(cols[0][0], cols[0][1], cols[0][2]).normalize_or_zero();
        let up = Vec3::new(cols[1][0], cols[1][1], cols[1][2]).normalize_or_zero();
        let forward = Vec3::new(cols[2][0], cols[2][1], cols[2][2]).normalize_or_zero();
        let origin = Vec3::new(cols[3][0], cols[3][1], cols[3][2]);

        // Quad lives a hair forward of the head cube's front face.
        let half = 0.16_f32; // â†’ 0.32m square
        let push = 0.18_f32; // depth offset; head cube is ~0.16m half-width
        let center = origin + forward * push;
        let bl = center - right * half - up * half;
        let br = center + right * half - up * half;
        let tr = center + right * half + up * half;
        let tl = center - right * half + up * half;
        let n = forward.to_array();
        let head_joint = head_bone_idx as u32;

        // CCW from +forward.
        let vertices = vec![
            Vertex::skinned(
                bl.to_array(),
                n,
                [0.0, 1.0],
                [head_joint, 0, 0, 0],
                [1.0, 0.0, 0.0, 0.0],
            ),
            Vertex::skinned(
                br.to_array(),
                n,
                [1.0, 1.0],
                [head_joint, 0, 0, 0],
                [1.0, 0.0, 0.0, 0.0],
            ),
            Vertex::skinned(
                tr.to_array(),
                n,
                [1.0, 0.0],
                [head_joint, 0, 0, 0],
                [1.0, 0.0, 0.0, 0.0],
            ),
            Vertex::skinned(
                tl.to_array(),
                n,
                [0.0, 0.0],
                [head_joint, 0, 0, 0],
                [1.0, 0.0, 0.0, 0.0],
            ),
        ];
        let indices: Vec<u32> = vec![0, 1, 2, 0, 2, 3];
        let mesh = Mesh::from_data(device, "face_quad", &vertices, &indices, true);

        let face_image = self.face_images.get(&expression);
        let material = scene.make_material(
            device,
            queue,
            face_image,
            [1.0, 1.0, 1.0, 1.0], // no tint â€” show the procedural pixels as-is
            "face",
        );

        // bone_count kept for future validators; not used yet.
        let _ = bone_count;

        Some(EquippedRuntime {
            asset_id: format!("face_{}", expression.as_save_str()),
            display_name: "Face".to_string(),
            mesh,
            material,
            is_skinned: true,
            tint_srgb: [1.0, 1.0, 1.0],
            supports_color: false,
        })
    }

    /// Swap the face quad's texture to the given expression's PNG. Cheap.
    fn apply_face_expression(&mut self, expression: Expression) {
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let Some(rt) = self.face_runtime.as_mut() else {
            return;
        };
        let Some(img) = self.face_images.get(&expression) else {
            return;
        };
        let texture =
            Texture::from_dynamic_image(&renderer.gpu.device, &renderer.gpu.queue, img, "face");
        scene.rebuild_material_with_texture(
            &renderer.gpu.device,
            &mut rt.material,
            texture,
            "face",
        );
    }

    /// Upload an already-blended image directly to the face quad texture.
    fn apply_face_texture_image(&mut self, img: &image::DynamicImage) {
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let Some(rt) = self.face_runtime.as_mut() else {
            return;
        };
        let texture =
            Texture::from_dynamic_image(&renderer.gpu.device, &renderer.gpu.queue, img, "face");
        scene.rebuild_material_with_texture(
            &renderer.gpu.device,
            &mut rt.material,
            texture,
            "face",
        );
    }

    /// Recompute the blended face texture from `expression_blend_weight` and upload it.
    fn reblend_face_texture(&mut self) {
        let Some(neutral) = self.face_images.get(&Expression::Neutral).cloned() else {
            return;
        };
        let expr = self.avatar.expression;
        let Some(target) = self.face_images.get(&expr).cloned() else {
            return;
        };
        let blended =
            face_textures::blend_face_images(&neutral, &target, self.expression_blend_weight);
        self.apply_face_texture_image(&blended);
    }

    /// Returns Ok(slot) if the wearable can be equipped given current state.
    fn validate_wearable(&self, meta: &AssetMeta) -> Result<Slot, String> {
        if self.skeleton.is_none() {
            return Err("Load a body first.".into());
        }
        let slot = Slot::from_asset_category(meta.category)
            .ok_or_else(|| "Asset category isn't equippable.".to_string())?;
        if slot == Slot::Body {
            return Err("Use the Character tab to swap the body.".into());
        }
        if meta.compatible_skeleton.as_deref() != Some(Skeleton::AVATAR_SKELETON_V1) {
            return Err(format!(
                "Incompatible: requires skeleton {}",
                Skeleton::AVATAR_SKELETON_V1
            ));
        }
        if !meta.compatible_body_types.is_empty()
            && !meta.compatible_body_types.contains(&self.avatar.body_type)
        {
            return Err(format!("Incompatible with body {}", self.avatar.body_type));
        }
        Ok(slot)
    }

    fn reset_to_cube(&mut self) {
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        let Some(scene) = self.scene.as_ref() else {
            return;
        };
        let cube = Mesh::cube(&renderer.gpu.device, 1.0);
        let mat = scene.make_material(
            &renderer.gpu.device,
            &renderer.gpu.queue,
            None,
            [0.42, 0.55, 0.85, 1.0],
            "cube",
        );
        self.enter_static_mode(cube, mat, "cube (placeholder)".into());
    }

    fn handle_side_panel_action(&mut self, action: SidePanelAction) {
        match action {
            SidePanelAction::LoadCustomGlb => {
                let picked = rfd::FileDialog::new()
                    .add_filter("glTF binary", &["glb"])
                    .add_filter("All files", &["*"])
                    .set_title("Load a model")
                    .pick_file();
                if let Some(path) = picked {
                    self.load_custom_glb(&path);
                }
            }
            SidePanelAction::LoadAsset(id) => {
                match self
                    .command_for_asset(id)
                    .and_then(|command| self.execute_command(command).map_err(|e| e.to_string()))
                {
                    Ok(()) => {}
                    Err(err) => {
                        self.panel_status.last_error = Some(err.clone());
                        self.toast_error(err, 6);
                    }
                }
            }
            SidePanelAction::Undo => {
                let command = self.command(CommandSource::Ui, CommandPayload::HistoryUndo);
                let _ = self.execute_command(command);
            }
            SidePanelAction::Redo => {
                let command = self.command(CommandSource::Ui, CommandPayload::HistoryRedo);
                let _ = self.execute_command(command);
            }
            SidePanelAction::UnequipSlot(slot) => {
                if slot == Slot::Body {
                    warn!("ignored UnequipSlot(Body) â€” use Reset to cube to drop the body");
                    return;
                }
                if self.equipped_slots.contains_key(&slot) {
                    self.run_legacy_undoable("unequip slot", |app| {
                        app.equipped_slots.remove(&slot);
                        app.avatar.unequip(slot);
                        app.panel_status.last_error = None;
                        app.equipped_rows_dirty = true;
                    });
                }
            }
            SidePanelAction::ResetToCube => {
                self.run_legacy_undoable("reset to cube", |app| app.reset_to_cube());
            }
            SidePanelAction::SaveCharacter => self.save_current_character(),
            SidePanelAction::LoadCharacter(id) => {
                self.run_legacy_undoable("load character", |app| app.load_saved_character(&id));
            }
            SidePanelAction::RefreshGallery => self.refresh_gallery_rows(),
            SidePanelAction::SetExportSize(size) => {
                if png::validate_size(size).is_ok() {
                    self.export_options.size = size;
                    self.panel_status.export_size = size;
                }
            }
            SidePanelAction::SetExportPortrait(value) => {
                self.export_options.view = if value {
                    ExportView::Portrait
                } else {
                    ExportView::FullBody
                };
                self.panel_status.export_portrait = value;
            }
            SidePanelAction::SetExportTransparent(value) => {
                self.export_options.transparent_background = value;
                self.panel_status.export_transparent = value;
            }
            SidePanelAction::ExportPng => match self.export_current_png(self.paths.exports_dir()) {
                Ok(path) => {
                    self.panel_status.last_export_label =
                        Some(format!("Exported {}", path.display()));
                    self.panel_status.last_error = None;
                    self.toast_success(format!("Exported {}", path.display()), 4);
                }
                Err(e) => {
                    self.panel_status.last_error = Some(format!("Export failed: {e}"));
                    self.toast_error(format!("Export failed: {e}"), 6);
                }
            },
            SidePanelAction::ExportGif => match self.export_current_gif(self.paths.exports_dir()) {
                Ok(path) => {
                    self.panel_status.last_export_label =
                        Some(format!("Exported {}", path.display()));
                    self.panel_status.last_error = None;
                    self.toast_success(format!("Exported {}", path.display()), 4);
                }
                Err(e) => {
                    self.panel_status.last_error = Some(format!("GIF export failed: {e}"));
                    self.toast_error(format!("GIF export failed: {e}"), 6);
                }
            },
            SidePanelAction::SetSlotColor(slot, srgb) => {
                let command = self.command_for_slot_color(slot, srgb);
                if let Err(err) = self.execute_command(command) {
                    self.toast_error(format!("Command failed: {err}"), 6);
                }
            }
            SidePanelAction::SetExpression(expr) => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::ExpressionApplyPreset(ExpressionApplyPresetPayload {
                        preset: expr.as_save_str().to_string(),
                    }),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "expression.apply_preset dispatch failed");
                }
            }
            SidePanelAction::ApplyExpressionPreset(preset) => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::ExpressionApplyPreset(ExpressionApplyPresetPayload { preset }),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "expression.apply_preset dispatch failed");
                }
            }
            SidePanelAction::SetBlendWeight(weight) => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::ExpressionSetBlendWeight(ExpressionSetBlendWeightPayload {
                        weight,
                    }),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "expression.set_blend_weight dispatch failed");
                }
            }
            SidePanelAction::SetShowSkeleton(value) => {
                self.panel_status.show_skeleton = value && self.skeleton.is_some();
            }
            SidePanelAction::SetDebugPose(value) => {
                self.run_legacy_undoable("set debug pose", |app| {
                    app.panel_status.debug_pose =
                        value && app.skeleton.is_some() && app.animation_player.is_none();
                    app.invalidate_pose_cache();
                });
            }
            SidePanelAction::SetAnimationPlaying(value) => {
                self.run_legacy_undoable("set animation playing", |app| {
                    if let Some(player) = app.animation_player.as_mut() {
                        if value {
                            player.play();
                        } else {
                            player.pause();
                        }
                        app.panel_status.animation_playing = player.playing;
                    }
                });
            }
            SidePanelAction::SetAnimationLooping(value) => {
                self.run_legacy_undoable("set animation looping", |app| {
                    if let Some(player) = app.animation_player.as_mut() {
                        player.set_looping(value);
                        app.panel_status.animation_looping = player.looping;
                    }
                });
            }
            SidePanelAction::SeekAnimation(time) => {
                self.run_legacy_undoable("seek animation", |app| {
                    if let (Some(player), Some(clip)) =
                        (app.animation_player.as_mut(), app.animation_clips.first())
                    {
                        player.seek(time, clip);
                        app.panel_status.animation_time = player.time;
                        app.invalidate_pose_cache();
                    }
                });
            }
            // Stage 20 inspector actions.
            SidePanelAction::SelectObject(id) => {
                self.dispatch_select_object(id);
            }
            SidePanelAction::DeselectAll => {
                self.dispatch_deselect_all();
            }
            SidePanelAction::SetInspectorFilter(filter) => {
                self.inspector_filter = filter;
            }
            SidePanelAction::SetSceneObjectVisible { id, visible } => {
                self.dispatch_scene_set_visible(id, visible);
            }
            SidePanelAction::SetSceneObjectLocked { id, locked } => {
                self.dispatch_scene_set_locked(id, locked);
            }
            SidePanelAction::SetActiveTool(tool) => {
                self.tool_state.active = tool;
                if matches!(tool, ui::EditorTool::Select) {
                    self.tool_state.axis = ui::AxisConstraint::None;
                }
            }
            SidePanelAction::SetAxisConstraint(axis) => {
                self.tool_state.axis = axis;
            }
            SidePanelAction::SetObjectTranslation { id, translation } => {
                self.dispatch_set_object_translation(id, translation);
            }
            SidePanelAction::SetObjectRotation { id, rotation_quat } => {
                self.dispatch_set_object_rotation(id, rotation_quat);
            }
            SidePanelAction::SetObjectScale { id, scale } => {
                self.dispatch_set_object_scale(id, scale);
            }
            SidePanelAction::ResetObjectTransform(id) => {
                self.dispatch_reset_object_transform(id);
            }
            SidePanelAction::SetEditorMode(mode) => {
                self.dispatch_set_editor_mode(mode);
            }
            SidePanelAction::ToggleBoneCollapsed(id) => {
                if !self.collapsed_bones.insert(id.clone()) {
                    self.collapsed_bones.remove(&id);
                }
            }
            SidePanelAction::SetBoneDisplayName {
                bone_id,
                display_name,
            } => {
                self.dispatch_set_bone_display_name(bone_id, display_name);
            }
            SidePanelAction::SetBoneLockFlags {
                bone_id,
                translation_locked,
                rotation_locked,
                scale_locked,
            } => {
                self.dispatch_set_bone_lock_flags(
                    bone_id,
                    translation_locked,
                    rotation_locked,
                    scale_locked,
                );
            }
            SidePanelAction::SetBoneMirror {
                bone_id,
                mirror_bone_id,
            } => {
                self.dispatch_set_bone_mirror(bone_id, mirror_bone_id);
            }
            SidePanelAction::AddAttachmentPoint { bone_id } => {
                self.dispatch_add_attachment_point(bone_id);
            }
            SidePanelAction::RemoveAttachmentPoint { attachment_id } => {
                self.dispatch_remove_attachment_point(attachment_id);
            }
            SidePanelAction::SetAttachmentPoint {
                attachment_id,
                bone_id,
                name,
                translation,
                rotation,
                scale,
                compatible_slots,
            } => {
                self.dispatch_set_attachment_point(
                    attachment_id,
                    bone_id,
                    name,
                    translation,
                    rotation,
                    scale,
                    compatible_slots,
                );
            }
            // Stage 24 Pose mode actions.
            SidePanelAction::ApplyPose(pose_id) => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::PoseApply(PoseApplyPayload { pose_id }),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "pose.apply dispatch failed");
                }
            }
            SidePanelAction::ResetPose => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::PoseReset(PoseResetPayload::default()),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "pose.reset dispatch failed");
                }
            }
            SidePanelAction::SavePose { name } => {
                self.save_current_pose(name);
            }
            SidePanelAction::DeletePose(pose_id) => {
                self.delete_pose(pose_id);
            }
            // Stage 25 animation actions.
            SidePanelAction::CreateClip {
                name,
                fps,
                duration_frames,
                looping,
            } => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::AnimationCreateClip(AnimationCreateClipPayload {
                        name,
                        fps,
                        duration_frames,
                        looping,
                    }),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "animation.create_clip dispatch failed");
                }
            }
            SidePanelAction::DeleteClip(clip_id) => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::AnimationDeleteClip(AnimationDeleteClipPayload { clip_id }),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "animation.delete_clip dispatch failed");
                }
            }
            SidePanelAction::ApplyClip(clip_id) => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::AnimationSetActiveClip(AnimationSetActiveClipPayload {
                        clip_id,
                    }),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "animation.set_active_clip dispatch failed");
                }
            }
            SidePanelAction::InsertKeyframe { bone_id } => {
                self.dispatch_insert_keyframe(bone_id);
            }
            SidePanelAction::DeleteKeyframe {
                clip_id,
                bone_id,
                frame,
            } => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::AnimationDeleteKeyframe(AnimationDeleteKeyframePayload {
                        clip_id,
                        bone_id,
                        frame,
                    }),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "animation.delete_keyframe dispatch failed");
                }
            }
            SidePanelAction::SeekToFrame(frame) => {
                if let (Some(player), Some(clip)) = (
                    self.animation_player.as_mut(),
                    self.authored_playback_clip
                        .as_ref()
                        .or_else(|| self.animation_clips.first()),
                ) {
                    player.seek_to_frame(frame, clip);
                    self.panel_status.animation_time = player.time;
                    self.panel_status.current_frame = player.current_frame();
                    self.invalidate_pose_cache();
                }
            }
            // Stage 27 asset search.
            SidePanelAction::SetAssetSearchQuery(q) => {
                self.asset_search_query = q;
            }
            SidePanelAction::SetAssetSearchCompatibleOnly(v) => {
                self.asset_search_compatible_only = v;
            }
            // Stage 28 scripting.
            SidePanelAction::LoadScript(path) => {
                self.handle_load_script(path);
            }
            SidePanelAction::DryRunScript => {
                self.handle_dry_run_script();
            }
            SidePanelAction::ExecuteScript => {
                self.handle_execute_script();
            }
            SidePanelAction::ExportHistoryAsScript => {
                self.handle_export_history_as_script();
            }
            SidePanelAction::NewProject => {
                let env = self.command(
                    commands::CommandSource::Ui,
                    commands::CommandPayload::ProjectNew(commands::ProjectNewPayload::default()),
                );
                if let Err(e) = self.execute_command(env) {
                    warn!(error = %e, "project.new failed");
                }
            }
            SidePanelAction::OpenProject(path) => {
                // An empty path means "ask": the Open… button sends one.
                let path = if path.is_empty() {
                    project_dialog()
                        .pick_file()
                        .map(|p| p.to_string_lossy().into_owned())
                } else {
                    Some(path)
                };
                if let Some(path) = path {
                    self.run_project_command(commands::CommandPayload::ProjectOpen(
                        commands::ProjectOpenPayload { path },
                    ));
                }
            }
            SidePanelAction::SaveProject => {
                if self.current_project_path.is_some() {
                    self.run_project_command(commands::CommandPayload::ProjectSave(
                        commands::ProjectSavePayload::default(),
                    ));
                } else {
                    self.save_project_as(String::new());
                }
            }
            SidePanelAction::SaveProjectAs(path) => self.save_project_as(path),
            SidePanelAction::ExportGlb => self.export_glb_with_dialog(),

            // AI mesh generation actions.
            SidePanelAction::GenerateMeshFromModel(extra) => {
                self.handle_mesh_generate(extra);
            }
            SidePanelAction::SetMeshGenRefineText(text) => {
                self.panel_status.mesh_gen_refine_text = text;
            }
            SidePanelAction::SetMeshBrushRadius(frac) => {
                self.mesh_edit_brush_frac = frac.clamp(0.0, 1.0);
            }

            // Stage 31 — AI chat actions
            SidePanelAction::AiSendMessage(text) if !text.is_empty() => {
                self.handle_ai_send(text);
            }
            SidePanelAction::AiSendMessage(_) => {}
            SidePanelAction::AiClearChat => {
                self.ai_chat.clear();
                self.clear_ai_proposal_state();
            }
            SidePanelAction::AiSetModel(model) => {
                self.config.editor.ai_model = model;
            }
            SidePanelAction::AiSignIn => self.start_sign_in(),
            SidePanelAction::AiCancelSignIn => self.cancel_sign_in(),
            SidePanelAction::AiSignOut => self.sign_out(),
            SidePanelAction::AiOpenManageUsage => {
                if let Err(e) = chatgpt::open_system_browser(chatgpt::MANAGE_USAGE_URL) {
                    self.toast_error(format!("Could not open the browser: {e}"), 4);
                }
            }
            SidePanelAction::AiDismissPlanNotice => {
                self.config.editor.chatgpt_plan_notice_shown = true;
            }
            SidePanelAction::SelectPart(part) => self.selected_part = part,
            SidePanelAction::PlacePart {
                part,
                center,
                rotation_degrees,
                scale,
            } => self.place_part_from_panel(part, center, rotation_degrees, scale),
            SidePanelAction::ResetPart(part) => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::PartReset(commands::PartResetPayload { part }),
                );
                if let Err(e) = self.execute_command(env) {
                    self.toast_error(format!("Reset failed: {e}"), 4);
                }
            }
            SidePanelAction::PlayPartClip(id) => self.play_part_clip(&id),
            SidePanelAction::StopPartClip => self.stop_part_clip(),
            SidePanelAction::DeletePartClip(clip_id) => {
                let env = self.command(
                    CommandSource::Ui,
                    CommandPayload::AnimationDeletePartClip(
                        commands::AnimationDeletePartClipPayload { clip_id },
                    ),
                );
                if let Err(e) = self.execute_command(env) {
                    self.toast_error(format!("Delete failed: {e}"), 4);
                }
            }
            SidePanelAction::AiDryRunProposal => {
                self.handle_ai_dry_run_proposal();
            }
            SidePanelAction::AiApplyProposal => {
                self.handle_ai_apply_proposal();
            }
            SidePanelAction::AiSaveProposalAsScript => {
                self.handle_ai_save_proposal_as_script();
            }
            SidePanelAction::AiRejectProposal => {
                self.clear_ai_proposal_state();
                self.toast_info("Dismissed AI proposal", 2);
            }
        }
    }

    fn save_project_as(&mut self, path: String) {
        let path = if path.is_empty() {
            project_dialog()
                .set_file_name("untitled.openstage.json")
                .save_file()
                .map(|p| p.to_string_lossy().into_owned())
        } else {
            Some(path)
        };
        if let Some(path) = path {
            self.run_project_command(commands::CommandPayload::ProjectSaveAs(
                commands::ProjectSaveAsPayload { path },
            ));
        }
    }

    fn run_project_command(&mut self, payload: commands::CommandPayload) {
        let command = self.command(commands::CommandSource::Ui, payload);
        if let Err(e) = self.execute_command(command) {
            warn!(error = %e, "project command failed");
            self.panel_status.last_error = Some(e.to_string());
            self.toast_error(e.to_string(), 8);
        }
    }

    fn write_project(&mut self, path: &Path) -> Result<(), CommandError> {
        let mut proj = self.build_project_file();
        // A model kept next to the project is stored relative, so the two can
        // move together.
        if let Some(ProjectModel::File { path: model }) = proj.model.as_mut() {
            let absolute = std::env::current_dir()
                .map(|dir| dir.join(path))
                .unwrap_or_else(|_| path.to_path_buf());
            if let Some(relative) = absolute
                .parent()
                .and_then(|dir| Path::new(model.as_str()).strip_prefix(dir).ok())
            {
                *model = relative.to_string_lossy().into_owned();
            }
        }
        let json = proj
            .to_json()
            .map_err(|e| CommandError::Serialize(e.to_string()))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CommandError::Validation(e.to_string()))?;
        }
        std::fs::write(path, json).map_err(|e| CommandError::Validation(e.to_string()))
    }

    fn remember_project(&mut self, path: &Path) {
        let recent = &mut self.config.editor.recent_projects;
        recent.retain(|p| p != path);
        recent.insert(0, path.to_path_buf());
        recent.truncate(10);
    }

    fn load_project_model(
        &mut self,
        proj: &ProjectFileV1,
        project_path: &Path,
    ) -> Result<(), CommandError> {
        // Older files don't record the model, but a rigged body is in the slots.
        let model = proj.model.clone().or_else(|| {
            let body = slot_stable_name(Slot::Body);
            proj.avatar
                .slots
                .iter()
                .find(|s| s.slot == body)
                .map(|s| ProjectModel::Asset {
                    asset_id: s.asset_id.clone(),
                })
        });
        let wanted = match model {
            None => {
                self.reset_to_cube();
                return Ok(());
            }
            Some(ProjectModel::Generated { indices, label }) => {
                let positions = proj
                    .mesh_edit
                    .as_ref()
                    .map(|edit| edit.positions.as_slice())
                    .unwrap_or_default();
                if positions.is_empty() || indices.iter().any(|&i| i as usize >= positions.len()) {
                    return Err(CommandError::Validation(
                        "the project's generated mesh is incomplete".into(),
                    ));
                }
                self.install_generated_mesh(positions, &indices, label);
                return Ok(());
            }
            Some(ProjectModel::Asset { asset_id }) => ModelSource::Asset(asset_id),
            Some(ProjectModel::File { path }) => {
                let resolved = project_path
                    .parent()
                    .map(|dir| dir.join(&path))
                    .unwrap_or_else(|| PathBuf::from(&path));
                let resolved = std::env::current_dir()
                    .map(|dir| dir.join(&resolved))
                    .unwrap_or(resolved);
                if !resolved.is_file() {
                    return Err(CommandError::Validation(format!(
                        "model file not found: {}",
                        resolved.display()
                    )));
                }
                ModelSource::File(resolved)
            }
        };

        // Clear the marker first so a failed load is detectable even when the
        // same model is already on screen.
        let previous = std::mem::take(&mut self.model_source);
        self.load_model(&wanted, &crate::mesh_edit::EditableMesh::default(), "");
        if self.model_source != wanted {
            self.model_source = previous;
            let reason = self.panel_status.last_error.clone().unwrap_or_default();
            return Err(CommandError::Validation(format!(
                "could not load the project's model. {reason}"
            )));
        }
        Ok(())
    }

    /// Restore everything on top of the loaded model. Returns what could not be
    /// restored.
    fn restore_project_state(&mut self, proj: &ProjectFileV1) -> Vec<String> {
        let mut problems = Vec::new();

        for equipped in &proj.avatar.slots {
            let Some(slot) = Slot::ALL
                .into_iter()
                .find(|s| slot_stable_name(*s) == equipped.slot)
            else {
                problems.push(format!("unknown slot '{}'", equipped.slot));
                continue;
            };
            if slot != Slot::Body {
                self.load_asset_by_id(&equipped.asset_id);
                if self.avatar.equipped(slot) != Some(equipped.asset_id.as_str()) {
                    problems.push(format!("could not equip '{}'", equipped.asset_id));
                    continue;
                }
            }
            if let Some(tint) = equipped.tint_srgb {
                self.restore_slot_color(slot, tint);
            }
        }

        if let Some(edit) = &proj.mesh_edit {
            if edit.positions.len() == self.editable_mesh.positions.len() {
                self.editable_mesh.positions.clone_from(&edit.positions);
                if let Some(normals) = &edit.normals {
                    if normals.len() == edit.positions.len() {
                        self.editable_mesh.normals.clone_from(normals);
                    } else {
                        problems.push("the saved normals don't match the model".into());
                    }
                }
                self.editable_mesh.part_placements = edit
                    .part_placements
                    .iter()
                    .filter(|(name, _)| self.mesh_parts.iter().any(|p| p.name == **name))
                    .map(|(name, placement)| (name.clone(), *placement))
                    .collect();
                self.upload_editable_mesh_positions();
            } else {
                problems.push("the model file changed, so the saved sculpt was not applied".into());
            }
        }

        self.current_character_id = None;
        if !proj.avatar.character_name.is_empty() {
            self.current_character_name = proj.avatar.character_name.clone();
        }

        self.bone_metadata = proj
            .skeleton
            .bone_metadata
            .iter()
            .map(|m| {
                (
                    m.bone_id.clone(),
                    BoneRigMetadata {
                        display_name: m.display_name.clone(),
                        translation_locked: m.translation_locked,
                        rotation_locked: m.rotation_locked,
                        scale_locked: m.scale_locked,
                        mirror_bone_id: m.mirror_bone_id.clone(),
                    },
                )
            })
            .collect();
        self.attachment_points = proj
            .skeleton
            .attachment_points
            .iter()
            .map(|ap| {
                (
                    ap.id.clone(),
                    AttachmentPointRuntime {
                        id: ap.id.clone(),
                        bone_id: ap.bone_id.clone(),
                        name: ap.name.clone(),
                        local_transform: scene::SceneTransform {
                            translation: ap.local_translation,
                            rotation: ap.local_rotation,
                            scale: ap.local_scale,
                        },
                        compatible_slots: Slot::ALL
                            .into_iter()
                            .filter(|s| {
                                ap.compatible_slots
                                    .iter()
                                    .any(|name| name == slot_stable_name(*s))
                            })
                            .collect(),
                    },
                )
            })
            .collect();
        // New attachment ids must not collide with restored ones.
        self.attachment_counter = self
            .attachment_points
            .keys()
            .filter_map(|id| id.rsplit('_').next()?.parse().ok())
            .max()
            .unwrap_or(0);
        self.object_overrides = proj
            .object_overrides
            .iter()
            .map(|o| {
                (
                    o.object_id.clone(),
                    ObjectRuntimeOverrides {
                        visible: o.visible,
                        locked: o.locked,
                        translation: o.translation,
                        rotation: o.rotation,
                        scale: o.scale,
                    },
                )
            })
            .collect();

        // Restore poses and clips (replace existing).
        self.saved_poses = proj
            .poses
            .iter()
            .map(|p| SavedPose {
                id: p.id.clone(),
                name: p.name.clone(),
                created_at: p.created_at.clone(),
                bone_overrides: p
                    .bone_overrides
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            BoneOverrideEntry {
                                translation: v.translation,
                                rotation: v.rotation,
                                scale: v.scale,
                            },
                        )
                    })
                    .collect(),
            })
            .collect();
        self.saved_clips = proj
            .clips
            .iter()
            .map(|c| SavedClip {
                id: c.id.clone(),
                name: c.name.clone(),
                fps: c.fps,
                duration_frames: c.duration_frames,
                looping: c.looping,
                tracks: c
                    .tracks
                    .iter()
                    .map(|t| crate::clip_io::ClipTrack {
                        bone_id: t.bone_id.clone(),
                        keyframes: t
                            .keyframes
                            .iter()
                            .map(|kf| crate::clip_io::ClipKeyframe {
                                frame: kf.frame,
                                translation: kf.translation,
                                rotation: kf.rotation,
                                scale: kf.scale,
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect();
        self.active_pose_id = proj.avatar.active_pose_id.clone();
        self.active_clip_id = proj.avatar.active_clip_id.clone();

        // Part clips: keep those whose parts this model still has.
        let part_names = self.movable_part_names();
        let (valid, invalid): (Vec<_>, Vec<_>) = proj
            .part_clips
            .iter()
            .cloned()
            .partition(|clip| clip.validate(&part_names).is_ok());
        for clip in invalid {
            problems.push(format!("part clip '{}' doesn't fit this model", clip.name));
        }
        self.restore_part_clips(valid, None);

        self.expression_blend_weight = proj.avatar.expression_blend_weight;
        if let Err(e) = self.expression_apply_preset(&ExpressionApplyPresetPayload {
            preset: proj.avatar.expression_preset.clone(),
        }) {
            problems.push(format!("expression: {e}"));
        }
        self.apply_face_expression(self.avatar.expression);
        self.reblend_face_texture();

        self.export_options.size = proj.export.export_size;
        self.export_options.transparent_background = proj.export.export_transparent;

        if let Ok(mode) = serde_json::from_value::<EditorMode>(proj.editor_mode.clone().into()) {
            self.current_mode = mode;
            self.config.editor.last_mode = mode;
            self.panel_status.inspector_visible = ui::mode_layout(mode).show_inspector;
        }

        self.recompute_authored_playback_clip();
        self.invalidate_pose_cache();
        self.equipped_rows_dirty = true;
        self.sync_scene_graph();
        let mut selection = SceneSelection::default();
        selection.set_objects(
            proj.selection
                .iter()
                .filter_map(|id| SceneId::new(id.as_str()).ok())
                .filter(|id| self.scene_graph.contains(id))
                .collect::<Vec<_>>(),
        );
        self.apply_scene_selection(selection);
        problems
    }

    /// Build the Stage 33 structured live context for the AI system prompt.
    /// Best available name for the loaded asset (for character recognition).
    /// A statically-loaded body (e.g. the rubber duck) is the most specific
    /// identity — prefer its catalog name. `current_character_name` is only
    /// meaningful for a real avatar; in static mode it's the placeholder
    /// "Avatar", which would defeat character recognition.
    fn ai_loaded_asset_name(&self) -> String {
        if let ModelSource::File(path) = &self.model_source {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                return stem.to_string();
            }
        }
        if let Some(id) = self.static_asset_id.as_deref() {
            self.catalog
                .as_ref()
                .and_then(|c| c.find(id).ok().flatten())
                .map(|m| m.display_name)
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| self.static_label.clone())
        } else if !self.current_character_name.is_empty() {
            self.current_character_name.clone()
        } else {
            self.static_label.clone()
        }
    }

    /// Stage 37 visual part analysis of the current editable mesh. Empty when
    /// the mesh has no texture (nothing to colour-classify).
    fn current_mesh_parts(&self, loaded_asset_name: &str) -> Vec<crate::mesh_parts::VisualPart> {
        if self.mesh_texture.is_none() {
            return Vec::new();
        }
        let character = ai_contract::detect_character(&[loaded_asset_name]);
        crate::mesh_parts::analyze_mesh_parts(
            &self.editable_mesh.positions,
            &self.mesh_uvs,
            self.mesh_texture.as_ref(),
            character,
        )
    }

    /// Resolve a sculpt payload's target to a world-space `(center, radius)`.
    /// Part names are matched case-insensitively against the Stage 37 visual
    /// parts of the loaded mesh; explicit centres pass through with the radius
    /// expressed as a fraction of the mesh bbox diagonal.
    fn resolve_sculpt_region(
        &self,
        payload: &MeshSculptRegionPayload,
    ) -> Result<([f32; 3], f32), String> {
        let diag = crate::mesh_edit::bbox_diagonal(&self.editable_mesh.positions);
        if diag <= 0.0 {
            return Err("no editable mesh loaded".to_string());
        }
        if let Some(part) = payload
            .part
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let parts = self.current_mesh_parts(&self.ai_loaded_asset_name());
            let target = parts
                .iter()
                .find(|vp| vp.role.eq_ignore_ascii_case(part))
                .ok_or_else(|| {
                    let known: Vec<&str> = parts.iter().map(|p| p.role.as_str()).collect();
                    format!(
                        "part '{part}' not detected on this mesh (detected: [{}]) — \
                         pass an explicit `center` instead",
                        known.join(", ")
                    )
                })?;
            let center = [
                (target.bbox_min[0] + target.bbox_max[0]) * 0.5,
                (target.bbox_min[1] + target.bbox_max[1]) * 0.5,
                (target.bbox_min[2] + target.bbox_max[2]) * 0.5,
            ];
            let radius = if payload.radius_frac > 0.0 {
                payload.radius_frac * diag
            } else {
                // Enclose the part's own bounds, with margin so the falloff
                // still gives the part's edge meaningful weight.
                let d = [
                    target.bbox_max[0] - target.bbox_min[0],
                    target.bbox_max[1] - target.bbox_min[1],
                    target.bbox_max[2] - target.bbox_min[2],
                ];
                let half_diag = 0.5 * (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                (half_diag * 1.25).max(diag * 0.02)
            };
            Ok((center, radius))
        } else if let Some(center) = payload.center {
            let frac = if payload.radius_frac > 0.0 {
                payload.radius_frac
            } else {
                0.15 // sensible default brush for an explicit centre
            };
            Ok((center, frac * diag))
        } else {
            Err("either `part` or `center` must be provided".to_string())
        }
    }

    fn build_live_context(&self) -> LiveContext {
        self.build_live_context_with(Vec::new())
    }

    /// Live context for the prompt; `view_labels` name the pictures attached
    /// to the message.
    fn build_live_context_with(&self, view_labels: Vec<String>) -> LiveContext {
        let current_mode = serde_json::to_value(self.current_mode)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "character".to_string());

        // Equipped slots with display names.
        let equipped_slots: Vec<(String, String, String)> = avatar::Slot::ALL
            .iter()
            .filter_map(|slot| {
                let asset_id = self.avatar.equipped(*slot)?;
                let display_name = self
                    .equipped_slots
                    .get(slot)
                    .map(|r| r.display_name.clone())
                    .unwrap_or_else(|| asset_id.to_string());
                Some((
                    slot_stable_name(*slot).to_string(),
                    asset_id.to_string(),
                    display_name,
                ))
            })
            .collect();

        // Saved poses.
        let saved_poses: Vec<(String, String)> = self
            .saved_poses
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();

        // Saved clips.
        let saved_clips: Vec<(String, String)> = self
            .saved_clips
            .iter()
            .map(|c| (c.id.clone(), c.name.clone()))
            .collect();

        // Catalog sample — up to 20 assets, grouped by slot.
        let catalog_sample: Vec<(String, String, String)> = self
            .catalog
            .as_ref()
            .and_then(|c| c.all().ok())
            .unwrap_or_default()
            .into_iter()
            .take(20)
            .map(|m| (m.category.as_sql_str().to_string(), m.id, m.display_name))
            .collect();

        // Skeleton bones — expose scene IDs, display names, and parent IDs.
        let skeleton_bones: Vec<ai_contract::BoneInfo> = self
            .skeleton
            .as_ref()
            .map(|skel| {
                skel.bones
                    .iter()
                    .enumerate()
                    .map(|(i, bone)| {
                        let scene_id = bone_scene_id(&bone.name);
                        let display_name = self
                            .bone_metadata
                            .get(&scene_id)
                            .and_then(|m| m.display_name.clone())
                            .unwrap_or_else(|| bone.name.clone());
                        let parent_scene_id = bone
                            .parent
                            .and_then(|p| skel.bones.get(p.0))
                            .map(|pb| bone_scene_id(&pb.name))
                            .unwrap_or_default();
                        let _ = i; // index available if needed
                        ai_contract::BoneInfo {
                            scene_id,
                            display_name,
                            parent_scene_id,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let loaded_asset_name = self.ai_loaded_asset_name();

        // Stage 37 — recognise visual parts of an unrigged textured mesh so the
        // AI can reason about a rigless character (e.g. the rubber duck). Only
        // meaningful when there is no skeleton; skip the work otherwise.
        let mesh_parts = if skeleton_bones.is_empty() {
            self.current_mesh_parts(&loaded_asset_name)
        } else {
            Vec::new()
        };

        LiveContext {
            current_mode,
            expression_preset: self.avatar.expression.as_save_str().to_string(),
            expression_blend_weight: self.expression_blend_weight,
            equipped_slots,
            saved_poses,
            saved_clips,
            catalog_sample,
            skeleton_bones,
            loaded_asset_name,
            mesh_parts,
            model_parts: self
                .part_infos()
                .into_iter()
                .filter(|p| p.movable)
                .map(|p| ai_contract::ModelPartInfo {
                    name: p.name,
                    center: p.center.to_array(),
                    size: p.size.to_array(),
                    vertex_count: p.vertex_count,
                })
                .collect(),
            model_bounds: self
                .model_bounds()
                .filter(|_| !self.mesh_parts.is_empty())
                .map(|(lo, hi)| (lo.to_array(), hi.to_array())),
            part_clips: self
                .part_clips
                .iter()
                .map(|c| ai_contract::PartClipInfo {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    duration_seconds: c.duration_seconds,
                    looping: c.looping,
                    tracks_json: serde_json::to_string(&c.tracks).unwrap_or_default(),
                })
                .collect(),
            view_labels,
        }
    }

    fn clear_ai_proposal_state(&mut self) {
        self.ai_response = None;
        self.ai_proposal_dry_run = None;
        self.ai_proposal_applied = false;
    }

    fn current_ai_proposal(&self) -> Option<&AiCommandProposal> {
        self.ai_response.as_ref()?.proposal.as_ref()
    }

    fn proposal_script_name(&self, proposal: &AiCommandProposal) -> String {
        if proposal.summary.trim().is_empty() {
            format!("AI Proposal {}", timestamp_millis())
        } else {
            proposal.summary.clone()
        }
    }

    fn ai_proposal_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(&json!({
            "kind": self.ai_response.as_ref().map(|r| &r.kind),
            "chatText": self.ai_response.as_ref().map(|r| r.chat_text.clone()).unwrap_or_default(),
            "rawText": self.ai_response.as_ref().map(|r| r.raw_text.clone()).unwrap_or_default(),
            "parseError": self.ai_response.as_ref().and_then(|r| r.parse_error.clone()),
            "proposal": self.ai_response.as_ref().and_then(|r| r.proposal.clone()),
            "dryRun": self.ai_proposal_dry_run.clone(),
        }))
    }

    fn refresh_ai_proposal_analysis(&mut self) {
        let Some(proposal) = self.current_ai_proposal().cloned() else {
            self.ai_proposal_dry_run = None;
            return;
        };
        let Some(router) = self.command_router.as_ref() else {
            self.ai_proposal_dry_run = None;
            return;
        };
        let script = proposal.to_script(self.proposal_script_name(&proposal));
        let mut report = router.dry_run_batch(self, &script);
        // Commands the assistant may not use fail the dry-run.
        for (index, step) in proposal.commands.iter().enumerate() {
            if ai::forbidden_for_ai(step.name) {
                if let Some(step_report) = report.reports.get_mut(index) {
                    step_report.valid = false;
                    step_report.predicted_changes.clear();
                    step_report.diagnostics.push(commands::ValidationWarning {
                        code: "NOT_FOR_AI".into(),
                        message: format!(
                            "{} is not available to the assistant; place parts with part.place",
                            step.name.as_str()
                        ),
                        severity: commands::ValidationSeverity::Error,
                    });
                }
            }
        }
        report.error_count = report.reports.iter().filter(|r| !r.valid).count();
        report.valid = report.error_count == 0;
        self.ai_proposal_dry_run = Some(report.clone());
        if let Some(parsed) = self.ai_response.as_mut() {
            if let Some(proposal) = parsed.proposal.as_mut() {
                proposal.predicted_changes = report
                    .reports
                    .iter()
                    .flat_map(|r| r.predicted_changes.clone())
                    .collect();
                proposal.warnings.retain(|w| !w.starts_with("dry-run: "));
                proposal.errors.retain(|e| !e.starts_with("dry-run: "));
                for (index, step_report) in report.reports.iter().enumerate() {
                    for diag in &step_report.diagnostics {
                        let line = format!(
                            "dry-run: step {} {}: {}",
                            index + 1,
                            step_report.command_name,
                            diag.message
                        );
                        match diag.severity {
                            commands::ValidationSeverity::Info
                            | commands::ValidationSeverity::Warning => {
                                proposal.warnings.push(line);
                            }
                            commands::ValidationSeverity::Error
                            | commands::ValidationSeverity::Fatal => {
                                proposal.errors.push(line);
                            }
                        }
                    }
                }
            }
        }
    }

    fn process_latest_ai_response(&mut self) {
        let Some(message) = self
            .ai_chat
            .messages
            .iter()
            .rev()
            .find(|m| matches!(m.role, ai_chat::MessageRole::Assistant))
        else {
            self.clear_ai_proposal_state();
            return;
        };
        let prompt = self
            .ai_chat
            .messages
            .iter()
            .rev()
            .find(|m| matches!(m.role, ai_chat::MessageRole::User))
            .map(|m| m.content.clone())
            .unwrap_or_default();
        let mut parsed = ai_proposal::parse_ai_response(&prompt, &message.content);
        if let Some(proposal) = parsed.proposal.as_mut() {
            proposal.id = format!("proposal_{}", self.next_command_id());
        }
        self.ai_response = Some(parsed);
        self.refresh_ai_proposal_analysis();
        // "Auto fix": undoable edits that pass the dry-run run right away, as
        // one undo step; anything else waits for the Apply click.
        if self.proposal_auto_applicable() {
            self.apply_ai_proposal(true);
        }
    }

    fn poll_ai_response(&mut self) -> bool {
        if !self.ai_chat.poll_response() {
            return false;
        }
        self.process_latest_ai_response();
        true
    }

    fn handle_ai_dry_run_proposal(&mut self) {
        if self.current_ai_proposal().is_none() {
            self.toast_info("No AI proposal to dry-run", 2);
            return;
        }
        self.refresh_ai_proposal_analysis();
        if self
            .ai_proposal_dry_run
            .as_ref()
            .map(|r| r.valid)
            .unwrap_or(false)
        {
            self.toast_success("AI proposal dry-run passed", 2);
        } else {
            self.toast_info("AI proposal dry-run needs review", 3);
        }
    }

    fn handle_ai_apply_proposal(&mut self) {
        let Some(proposal) = self.current_ai_proposal() else {
            self.toast_info("No AI proposal to apply", 2);
            return;
        };
        if self.ai_proposal_applied {
            self.toast_info("This proposal was already applied", 2);
            return;
        }
        let groupable = proposal.commands.iter().all(|s| {
            !matches!(
                s.name,
                commands::CommandName::HistoryUndo
                    | commands::CommandName::HistoryRedo
                    | commands::CommandName::LegacyUndoable
                    | commands::CommandName::ProjectNew
                    | commands::CommandName::ProjectOpen
                    | commands::CommandName::ProjectSave
                    | commands::CommandName::ProjectSaveAs
                    | commands::CommandName::ProjectClose
                    | commands::CommandName::ProjectValidate
            )
        });
        let proposal = proposal.clone();
        if let Some(report) = self.ai_proposal_dry_run.as_ref() {
            if !report.valid {
                self.toast_error("AI proposal has dry-run errors", 3);
                return;
            }
        }
        if groupable {
            self.apply_ai_proposal(false);
            return;
        }
        for step in &proposal.commands {
            let env = self.command(CommandSource::AiPrompt, step.payload.clone());
            if let Err(err) = self.execute_command(env) {
                self.toast_error(format!("AI proposal failed: {err}"), 4);
                return;
            }
        }
        self.ai_proposal_applied = true;
        self.toast_success(
            format!(
                "Applied AI proposal ({} command(s))",
                proposal.commands.len()
            ),
            3,
        );
    }

    fn handle_ai_save_proposal_as_script(&mut self) {
        let Some(proposal) = self.current_ai_proposal().cloned() else {
            self.toast_info("No AI proposal to save", 2);
            return;
        };
        let script = proposal.to_script(self.proposal_script_name(&proposal));
        let dir = self.paths.user_data.join("scripts");
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.toast_error(format!("Could not create scripts dir: {err}"), 4);
            return;
        }
        let path = dir.join(format!("ai_proposal_{}.json", timestamp_millis()));
        match script.to_json() {
            Ok(body) => match std::fs::write(&path, body) {
                Ok(_) => self.toast_success(format!("Saved AI proposal to {}", path.display()), 4),
                Err(err) => self.toast_error(format!("Could not save script: {err}"), 4),
            },
            Err(err) => self.toast_error(format!("Could not serialize script: {err}"), 4),
        }
    }

    fn handle_ai_send(&mut self, text: String) {
        let (client, model) = match self.ai_request_target() {
            Ok(target) => target,
            Err(reason) => {
                self.ai_chat.last_error = Some(reason);
                return;
            }
        };
        self.clear_ai_proposal_state();
        self.ai_notice = None;
        self.ai_chat.messages.push(ai_chat::AiMessage {
            role: ai_chat::MessageRole::User,
            content: text,
        });
        self.ai_chat.is_loading = true;
        self.ai_chat.last_error = None;

        // Pictures of the model as it is now, so the assistant can judge it.
        let views = if self.mesh_parts.is_empty() && self.editable_mesh.positions.is_empty() {
            Vec::new()
        } else {
            self.ai_views(ai::AI_VIEW_SIZE)
        };
        let labels: Vec<String> = views.iter().map(|v| v.label.to_string()).collect();
        let system = ai_contract::build_system_prompt(&self.build_live_context_with(labels));
        let images = views.into_iter().map(|v| v.png).collect();

        let result: ai_chat::PendingSlot = std::sync::Arc::new(std::sync::Mutex::new(None));
        self.ai_chat.pending = Some(std::sync::Arc::clone(&result));
        ai_chat::send_request(
            client,
            model,
            system,
            self.ai_chat.messages.clone(),
            images,
            result,
            self.egui_ctx.clone(),
        );
    }

    /// Kick off AI mesh generation from the currently-loaded model's detected
    /// structure. `extra` is an optional refinement instruction appended to the
    /// prompt (e.g. "make the beak longer") for iterative correction.
    fn handle_mesh_generate(&mut self, extra: Option<String>) {
        let (client, model) = match self.ai_request_target() {
            Ok(target) => target,
            Err(reason) => {
                self.toast_error(reason, 4);
                return;
            }
        };
        if self.mesh_gen_loading {
            return; // one request at a time
        }
        let ctx = self.build_live_context();
        let character = ai_contract::detect_character(&[ctx.loaded_asset_name.as_str()]);
        let mut prompt = crate::mesh_gen::build_generation_prompt(
            character,
            &ctx.loaded_asset_name,
            &ctx.mesh_parts,
        );
        if let Some(instruction) = extra.filter(|s| !s.trim().is_empty()) {
            prompt.push_str(&format!(
                "\nRefinement requested by the user: {instruction}\n\
                 Adjust the primitives accordingly and return the full updated list.\n"
            ));
        }

        let messages = vec![ai_chat::AiMessage {
            role: ai_chat::MessageRole::User,
            content: prompt,
        }];
        let system = "You are a 3D mesh generation assistant. You place simple \
                      primitives to approximate an object. Return ONLY a JSON object \
                      with a \"primitives\" array — no prose, no code fences."
            .to_string();

        let result: ai_chat::PendingSlot = std::sync::Arc::new(std::sync::Mutex::new(None));
        self.mesh_gen_pending = Some(std::sync::Arc::clone(&result));
        self.mesh_gen_loading = true;
        self.toast_info("Generating mesh from the loaded model…", 2);
        ai_chat::send_request(
            client,
            model,
            system,
            messages,
            Vec::new(),
            result,
            self.egui_ctx.clone(),
        );
    }

    /// Poll the mesh-generation background slot; on a response, parse the AI's
    /// primitives, assemble geometry, and dispatch the `mesh.generate` command.
    fn poll_mesh_gen_response(&mut self) -> bool {
        let Some(pending) = &self.mesh_gen_pending else {
            return false;
        };
        let mut guard = pending.lock().unwrap();
        let Some(result) = guard.take() else {
            return false;
        };
        drop(guard);
        self.mesh_gen_pending = None;
        self.mesh_gen_loading = false;

        let raw = match result {
            Ok(text) => text,
            Err(e) => {
                self.toast_error(format!("Mesh generation failed: {e}"), 5);
                return true;
            }
        };
        let primitives = match crate::mesh_gen::parse_primitives(&raw) {
            Ok(p) => p,
            Err(e) => {
                self.toast_error(format!("Could not parse generated mesh: {e}"), 5);
                return true;
            }
        };
        let mesh = crate::mesh_gen::assemble(&primitives);
        let summary = format!("AI mesh ({} primitives)", primitives.len());
        let env = self.command(
            CommandSource::AiPrompt,
            CommandPayload::MeshGenerate(MeshGeneratePayload {
                positions: mesh.positions,
                indices: mesh.indices,
                summary: summary.clone(),
            }),
        );
        match self.execute_command(env) {
            Ok(()) => self.toast_success(summary, 3),
            Err(e) => self.toast_error(format!("Generated mesh rejected: {e}"), 5),
        }
        true
    }

    fn dispatch_select_object(&mut self, id: String) {
        let payload = commands::SelectionSetPayload {
            object_ids: vec![id],
        };
        let env = self.command(
            commands::CommandSource::Ui,
            commands::CommandPayload::SelectionSet(payload),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "selection.set dispatch failed");
        }
    }

    fn dispatch_deselect_all(&mut self) {
        let env = self.command(
            commands::CommandSource::Ui,
            commands::CommandPayload::SelectionClear(commands::SelectionClearPayload::default()),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "selection.clear dispatch failed");
        }
    }

    fn dispatch_set_editor_mode(&mut self, mode: EditorMode) {
        let env = self.command(
            commands::CommandSource::Ui,
            commands::CommandPayload::EditorSetMode(commands::EditorSetModePayload { mode }),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "editor.set_mode dispatch failed");
        }
    }

    fn dispatch_scene_set_visible(&mut self, id: String, visible: bool) {
        let payload = commands::SceneSetVisiblePayload {
            object_id: id,
            visible,
        };
        let env = self.command(
            commands::CommandSource::Ui,
            commands::CommandPayload::SceneSetVisible(payload),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "scene.set_visible dispatch failed");
        }
    }

    fn dispatch_scene_set_locked(&mut self, id: String, locked: bool) {
        let payload = commands::SceneSetLockedPayload {
            object_id: id,
            locked,
        };
        let env = self.command(
            commands::CommandSource::Ui,
            commands::CommandPayload::SceneSetLocked(payload),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "scene.set_locked dispatch failed");
        }
    }

    fn dispatch_set_object_translation(&mut self, id: String, translation: [f32; 3]) {
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::TransformSetTranslation(commands::TransformSetTranslationPayload {
                object_id: id,
                translation,
            }),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "transform.set_translation dispatch failed");
        }
    }

    fn dispatch_set_object_rotation(&mut self, id: String, rotation: [f32; 4]) {
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::TransformSetRotation(commands::TransformSetRotationPayload {
                object_id: id,
                rotation,
            }),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "transform.set_rotation dispatch failed");
        }
    }

    fn dispatch_set_object_scale(&mut self, id: String, scale: [f32; 3]) {
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::TransformSetScale(commands::TransformSetScalePayload {
                object_id: id,
                scale,
            }),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "transform.set_scale dispatch failed");
        }
    }

    fn dispatch_reset_object_transform(&mut self, id: String) {
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::TransformReset(commands::TransformResetPayload { object_id: id }),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "transform.reset dispatch failed");
        }
    }

    fn dispatch_set_bone_display_name(&mut self, bone_id: String, display_name: String) {
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::SkeletonSetBoneDisplayName(
                commands::SkeletonSetBoneDisplayNamePayload {
                    bone_id,
                    name: display_name,
                },
            ),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "skeleton.set_bone_display_name dispatch failed");
        }
    }

    fn dispatch_set_bone_lock_flags(
        &mut self,
        bone_id: String,
        translation_locked: bool,
        rotation_locked: bool,
        scale_locked: bool,
    ) {
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::SkeletonSetBoneLockFlags(commands::SkeletonSetBoneLockFlagsPayload {
                bone_id,
                translation_locked,
                rotation_locked,
                scale_locked,
            }),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "skeleton.set_bone_lock_flags dispatch failed");
        }
    }

    fn dispatch_set_bone_mirror(&mut self, bone_id: String, mirror_bone_id: Option<String>) {
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::SkeletonSetBoneMirror(commands::SkeletonSetBoneMirrorPayload {
                bone_id,
                mirror_bone_id,
            }),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "skeleton.set_bone_mirror dispatch failed");
        }
    }

    fn dispatch_add_attachment_point(&mut self, bone_id: String) {
        let id = self.next_attachment_id();
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::SkeletonAddAttachmentPoint(
                commands::SkeletonAddAttachmentPointPayload {
                    id: id.clone(),
                    bone_id: bone_id.clone(),
                    name: format!("Attachment {}", self.attachment_counter),
                    local_translation: [0.0, 0.0, 0.0],
                    local_rotation: [0.0, 0.0, 0.0, 1.0],
                    local_scale: [1.0, 1.0, 1.0],
                    compatible_slots: vec![Slot::Accessory],
                },
            ),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "skeleton.add_attachment_point dispatch failed");
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_set_attachment_point(
        &mut self,
        attachment_id: String,
        bone_id: String,
        name: String,
        translation: [f32; 3],
        rotation: [f32; 4],
        scale: [f32; 3],
        compatible_slots: Vec<Slot>,
    ) {
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::SkeletonSetAttachmentPoint(
                commands::SkeletonSetAttachmentPointPayload {
                    attachment_id,
                    bone_id,
                    name,
                    local_translation: translation,
                    local_rotation: rotation,
                    local_scale: scale,
                    compatible_slots,
                },
            ),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "skeleton.set_attachment_point dispatch failed");
        }
    }

    fn dispatch_remove_attachment_point(&mut self, attachment_id: String) {
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::SkeletonRemoveAttachmentPoint(
                commands::SkeletonRemoveAttachmentPointPayload { attachment_id },
            ),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "skeleton.remove_attachment_point dispatch failed");
        }
    }

    /// Side-panel asset row click â€” dispatches by the asset's category.
    fn current_animation_name(&self) -> Option<String> {
        self.animation_player.as_ref().and_then(|player| {
            self.active_animation_clips()
                .get(player.selected_clip)
                .map(|clip| clip.name.clone())
        })
    }

    /// Returns the active clip slice for sampling: the authored clip (if active)
    /// or the GLB-loaded clips list. `player.selected_clip` is always 0 when
    /// an authored clip is active.
    fn active_animation_clips(&self) -> &[animation::AnimationClip] {
        if let Some(authored) = &self.authored_playback_clip {
            std::slice::from_ref(authored)
        } else {
            &self.animation_clips
        }
    }

    /// Recompute `authored_playback_clip` from the current `active_clip_id`.
    fn recompute_authored_playback_clip(&mut self) {
        let Some(clip_id) = self.active_clip_id.clone() else {
            self.authored_playback_clip = None;
            return;
        };
        let Some(saved) = self.saved_clips.iter().find(|c| c.id == clip_id).cloned() else {
            self.authored_playback_clip = None;
            return;
        };
        let bone_map: std::collections::HashMap<String, usize> = self
            .skeleton
            .as_ref()
            .map(|sk| {
                sk.bones
                    .iter()
                    .enumerate()
                    .map(|(i, b)| (bone_scene_id(&b.name), i))
                    .collect()
            })
            .unwrap_or_default();
        self.authored_playback_clip = Some(clip_io::to_animation_clip(&saved, &bone_map));
        if let Some(player) = self.animation_player.as_mut() {
            player.selected_clip = 0;
            player.fps = saved.fps;
        }
    }

    fn save_current_character(&mut self) {
        if !self.panel_status.avatar_mode || self.avatar.equipped(Slot::Body).is_none() {
            self.panel_status.last_error = Some("Load a body before saving.".into());
            self.toast_error("Load a body before saving.", 6);
            return;
        }
        let id = self
            .current_character_id
            .clone()
            .unwrap_or_else(new_character_id);
        let save = AvatarSave::new(
            id.clone(),
            self.current_character_name.clone(),
            &self.avatar,
            self.current_animation_name(),
        );
        match self.character_store.save(&save) {
            Ok(path) => {
                self.current_character_id = Some(id.clone());
                self.current_character_name = save.name;
                self.panel_status.last_save_label = Some(format!("Saved {}", path.display()));
                self.panel_status.last_error = None;
                self.toast_success(format!("Saved '{}'", self.current_character_name), 3);
                // Best-effort thumbnail; don't fail the save if it errors.
                if let Err(e) = self.write_character_thumbnail(&id) {
                    warn!(error = %e, id = %id, "character thumbnail failed");
                }
                self.refresh_gallery_rows();
            }
            Err(e) => {
                warn!(error = %e, "character save failed");
                self.panel_status.last_error = Some(format!("Save failed: {e}"));
                self.toast_error(format!("Save failed: {e}"), 6);
            }
        }
    }

    fn write_character_thumbnail(&mut self, id: &str) -> anyhow::Result<()> {
        const THUMB_SIZE: u32 = 256;
        let dir = self.paths.characters_dir();
        let shot = self.capture_scene_internal(THUMB_SIZE, ExportView::FullBody, false)?;
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{id}.png"));
        image::save_buffer(
            &path,
            &shot.pixels,
            shot.width,
            shot.height,
            image::ColorType::Rgba8,
        )?;
        Ok(())
    }

    fn save_current_pose(&mut self, name: String) {
        use std::time::SystemTime;
        let id = format!("pose_{}_{}", stable_token(&name), timestamp_millis());
        let bone_overrides: HashMap<String, BoneOverrideEntry> = self
            .object_overrides
            .iter()
            .filter(|(k, _)| k.starts_with("bone_"))
            .map(|(k, v)| {
                (
                    k.clone(),
                    BoneOverrideEntry {
                        translation: v.translation,
                        rotation: v.rotation,
                        scale: v.scale,
                    },
                )
            })
            .collect();
        let created_at = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| format!("{}", d.as_secs()))
            .unwrap_or_else(|_| "0".to_string());
        let pose = SavedPose {
            id: id.clone(),
            name,
            created_at,
            bone_overrides,
        };
        let poses_dir = self.paths.user_data.join("poses");
        match pose_io::save_pose(&poses_dir, &pose) {
            Ok(()) => {
                self.active_pose_id = Some(id);
                self.saved_poses.push(pose);
                self.saved_poses.sort_by(|a, b| a.name.cmp(&b.name));
                self.toast_success("Pose saved", 3);
            }
            Err(e) => {
                warn!(error = %e, "pose save failed");
                self.panel_status.last_error = Some(format!("Pose save failed: {e}"));
                self.toast_error(format!("Pose save failed: {e}"), 6);
            }
        }
    }

    fn delete_pose(&mut self, pose_id: String) {
        let poses_dir = self.paths.user_data.join("poses");
        match pose_io::delete_pose(&poses_dir, &pose_id) {
            Ok(()) => {
                self.saved_poses.retain(|p| p.id != pose_id);
                if self.active_pose_id.as_deref() == Some(&pose_id) {
                    self.active_pose_id = None;
                }
                self.toast_info("Pose deleted", 3);
            }
            Err(e) => {
                warn!(error = %e, pose_id = %pose_id, "pose delete failed");
                self.panel_status.last_error = Some(format!("Pose delete failed: {e}"));
            }
        }
    }

    fn dispatch_insert_keyframe(&mut self, bone_id: String) {
        let Some(clip_id) = self.active_clip_id.clone() else {
            warn!("InsertKeyframe: no active clip");
            return;
        };
        let current_frame = self
            .animation_player
            .as_ref()
            .map(|p| p.current_frame())
            .unwrap_or(0);
        let ov = self
            .object_overrides
            .get(&bone_id)
            .cloned()
            .unwrap_or_default();
        let env = self.command(
            CommandSource::Ui,
            CommandPayload::AnimationInsertKeyframe(AnimationInsertKeyframePayload {
                clip_id,
                bone_id,
                frame: current_frame,
                translation: ov.translation,
                rotation: ov.rotation,
                scale: ov.scale,
            }),
        );
        if let Err(e) = self.execute_command(env) {
            warn!(error = %e, "animation.insert_keyframe dispatch failed");
        }
    }

    fn load_saved_character(&mut self, id: &str) {
        let save = match self.character_store.load(id) {
            Ok(save) => save,
            Err(e) => {
                self.panel_status.last_error = Some(format!("Load failed: {e}"));
                self.toast_error(format!("Load failed: {e}"), 6);
                return;
            }
        };
        let body_id = save.base_body.clone();
        if body_id == avatar::DEFAULT_BODY_TYPE {
            self.panel_status.last_error = Some("Saved character has no body.".into());
            self.toast_error("Saved character has no body.", 6);
            return;
        }

        self.load_asset_by_id(&body_id);
        if self.avatar.equipped(Slot::Body) != Some(body_id.as_str()) {
            self.panel_status.last_error =
                Some(format!("Could not load saved body asset {body_id}"));
            self.toast_error(format!("Could not load saved body asset {body_id}"), 6);
            return;
        }

        for asset_id in save.slots.values() {
            self.load_asset_by_id(asset_id);
        }
        for (slot, srgb) in &save.colors {
            self.restore_slot_color(*slot, *srgb);
        }
        self.avatar.expression = save.expression;
        self.panel_status.current_expression = save.expression;
        self.apply_face_expression(save.expression);
        if let (Some(anim_name), Some(player)) =
            (save.animation.as_deref(), self.animation_player.as_mut())
        {
            if let Some(idx) = self
                .animation_clips
                .iter()
                .position(|clip| clip.name == anim_name)
            {
                player.selected_clip = idx;
                player.time = 0.0;
            }
        }
        self.current_character_id = Some(save.id.clone());
        self.current_character_name = save.name.clone();
        self.panel_status.last_save_label = Some(format!("Loaded {}", save.name));
        self.panel_status.last_error = None;
        self.toast_info(format!("Loaded '{}'", self.current_character_name), 2);
        self.refresh_gallery_rows();
    }

    fn load_asset_by_id(&mut self, id: &str) {
        let Some(meta) = self
            .catalog
            .as_ref()
            .and_then(|c| c.find(id).ok().flatten())
        else {
            warn!(asset_id = %id, "asset id not found in catalog");
            self.panel_status.last_error = Some(format!("Asset '{id}' not in catalog"));
            return;
        };

        let path = self.paths.assets_processed().join(&meta.model);
        let slot_kind = Slot::from_asset_category(meta.category);

        match slot_kind {
            Some(Slot::Body) => {
                // Body-category assets can be either real avatar bodies
                // (rigged/skinned) or static sample meshes like Rubber Duck.
                match self.load_glb_resources(&path, [1.0, 1.0, 1.0, 1.0]) {
                    Ok((loaded, material, _label)) => {
                        if loaded.skeleton.is_some() && loaded.is_skinned {
                            self.install_body(loaded, material, Some(&meta));
                            return;
                        }
                        if meta.compatible_skeleton.is_some() {
                            self.panel_status.last_error = Some(format!(
                                "{} declares a skeleton but did not load as a skinned body.",
                                meta.display_name
                            ));
                            return;
                        }

                        // Stage 36/37 — make the static body's vertices editable
                        // and retain UVs + texture for AI mesh-part recognition.
                        self.enter_static_mode(loaded.mesh, material, meta.display_name.clone());
                        self.set_mesh_geometry(
                            loaded.cpu_positions,
                            loaded.cpu_indices,
                            loaded.cpu_uvs,
                            loaded.base_color_image,
                            loaded.parts,
                            loaded.cpu_normals,
                        );
                        self.model_source = ModelSource::Asset(meta.id.clone());
                        self.static_asset_id = Some(meta.id.clone());
                        self.frame_static_model();
                        self.sync_scene_graph();
                    }
                    Err(e) => {
                        warn!(file = %path.display(), error = %e, "body load failed");
                        self.panel_status.last_error = Some(format!("Load failed: {e}"));
                    }
                }
            }
            Some(slot) => {
                // Wearable. Validate, then load + install.
                let slot_check = match self.validate_wearable(&meta) {
                    Ok(s) => s,
                    Err(e) => {
                        self.panel_status.last_error = Some(e);
                        return;
                    }
                };
                debug_assert_eq!(slot_check, slot);
                // Pass a neutral tint; `install_wearable` overwrites
                // `material.base_color` with the seeded slot color.
                match self.load_glb_resources(&path, [1.0, 1.0, 1.0, 1.0]) {
                    Ok((loaded, material, _label)) => {
                        self.install_wearable(slot, loaded, material, &meta);
                    }
                    Err(e) => {
                        warn!(file = %path.display(), error = %e, "wearable load failed");
                        self.panel_status.last_error = Some(format!("Load failed: {e}"));
                    }
                }
            }
            None => {
                self.panel_status.last_error =
                    Some(format!("Asset category isn't equippable: {}", id));
            }
        }
    }

    /// "Load custom GLBâ€¦" file-picker path. Anything we don't recognize as a
    /// rigged body goes into static mode.
    fn load_custom_glb(&mut self, path: &std::path::Path) {
        // Absolute, so undo and saved projects can find the file again.
        let path = std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf());
        match self.load_glb_resources(&path, [1.0, 1.0, 1.0, 1.0]) {
            Ok((loaded, material, label)) => {
                if loaded.skeleton.is_some() && loaded.is_skinned {
                    // Treat as a custom body. No metadata → use defaults.
                    self.install_body(loaded, material, None);
                } else {
                    self.enter_static_mode(loaded.mesh, material, label);
                    self.set_mesh_geometry(
                        loaded.cpu_positions,
                        loaded.cpu_indices,
                        loaded.cpu_uvs,
                        loaded.base_color_image,
                        loaded.parts,
                        loaded.cpu_normals,
                    );
                    self.frame_static_model();
                }
                self.model_source = ModelSource::File(path);
                self.sync_scene_graph();
            }
            Err(e) => {
                warn!(file = %path.display(), error = %e, "custom GLB load failed");
                self.panel_status.last_error = Some(format!("Load failed: {e}"));
            }
        }
    }

    fn capture_current_scene(
        &mut self,
        options: PngExportOptions,
    ) -> anyhow::Result<renderer::RgbaScreenshot> {
        png::validate_size(options.size)?;
        self.capture_scene_internal(options.size, options.view, options.transparent_background)
    }

    /// Same draw path as `capture_current_scene` but without the export-size
    /// gate. Used for per-character gallery thumbnails (e.g. 256×256).
    fn capture_scene_internal(
        &mut self,
        size: u32,
        view: ExportView,
        transparent_background: bool,
    ) -> anyhow::Result<renderer::RgbaScreenshot> {
        self.capture_scene_with_yaw(size, view, transparent_background, 0.0)
    }

    fn capture_scene_with_yaw(
        &mut self,
        size: u32,
        view: ExportView,
        transparent_background: bool,
        yaw_offset: f32,
    ) -> anyhow::Result<renderer::RgbaScreenshot> {
        let mut camera = self.camera;
        camera.set_aspect([size, size]);
        // Static models (vehicles, props) are framed by their bounds; avatars
        // keep the full-body / portrait presets.
        let framed = (!self.panel_status.avatar_mode && view == ExportView::FullBody)
            .then(|| {
                self.framing_camera(
                    1.0,
                    parts::DEFAULT_FRAMING_YAW,
                    parts::DEFAULT_FRAMING_PITCH,
                    parts::ROOMY_FRAMING_MARGIN,
                )
            })
            .flatten();
        match (framed, view) {
            (Some(framed), _) => camera = framed,
            (None, ExportView::FullBody) => camera.preset_full_body(),
            (None, ExportView::Portrait) => camera.preset_face(),
        }
        camera.yaw += yaw_offset;
        let part_palette = self.current_part_palette();
        self.capture_with_camera(size, &camera, transparent_background, part_palette.as_ref())
    }

    /// Render the scene offscreen with `camera`. `part_palette` moves the
    /// static model's parts (a playing part clip); `None` draws them at rest.
    fn capture_with_camera(
        &mut self,
        size: u32,
        camera: &OrbitCamera,
        transparent_background: bool,
        part_palette: Option<&SkinningPalette>,
    ) -> anyhow::Result<renderer::RgbaScreenshot> {
        let camera = *camera;

        let posed_world_transforms = self
            .skeleton
            .as_ref()
            .map(|s| {
                if let Some(pose) = self
                    .animation_player
                    .as_ref()
                    .and_then(|p| p.sample_pose(self.active_animation_clips(), s.bones.len()))
                {
                    s.world_transforms_from_pose(&pose)
                } else {
                    s.posed_world_transforms(self.panel_status.debug_pose)
                }
            })
            .unwrap_or_default();
        let skinning_palette = self.skeleton.as_ref().and_then(|s| {
            if posed_world_transforms.is_empty() {
                None
            } else {
                SkinningPalette::from_world_transforms(s, &posed_world_transforms).ok()
            }
        });
        let palette_ref = skinning_palette.as_ref();
        let model = self.fit_matrix;
        let mut instances: Vec<SceneInstance<'_>> = Vec::new();
        if self.panel_status.avatar_mode {
            for &slot in Slot::ALL.iter() {
                if let Some(rt) = self.equipped_slots.get(&slot) {
                    instances.push(SceneInstance {
                        mesh: &rt.mesh,
                        model,
                        material: &rt.material,
                        skinning_palette: if rt.is_skinned {
                            palette_ref
                        } else if rt.mesh.rigid_parts && slot == Slot::Body {
                            part_palette
                        } else {
                            None
                        },
                    });
                }
            }
            if let Some(rt) = self.face_runtime.as_ref() {
                instances.push(SceneInstance {
                    mesh: &rt.mesh,
                    model,
                    material: &rt.material,
                    skinning_palette: if rt.is_skinned { palette_ref } else { None },
                });
            }
        } else if let (Some(mesh), Some(material)) =
            (self.static_mesh.as_ref(), self.static_material.as_ref())
        {
            instances.push(SceneInstance {
                mesh,
                model,
                material,
                skinning_palette: if mesh.rigid_parts { part_palette } else { None },
            });
        }
        if instances.is_empty() {
            anyhow::bail!("nothing to export");
        }

        let linear_clear = renderer::color::srgb_to_linear(self.config.render.clear_color);
        let clear = if transparent_background {
            wgpu::Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }
        } else {
            wgpu::Color {
                r: linear_clear[0] as f64,
                g: linear_clear[1] as f64,
                b: linear_clear[2] as f64,
                a: 1.0,
            }
        };
        let scene = self
            .scene
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("scene not ready"))?;
        let renderer = self
            .renderer
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("renderer not ready"))?;
        let viewport = [0, 0, size, size];
        let screenshot = renderer.capture_rgba(size, size, clear, |fc| {
            scene.draw(fc, viewport, &camera, &self.light, &instances);
        })?;
        if !screenshot.is_non_empty() {
            anyhow::bail!("captured PNG was empty");
        }
        Ok(screenshot)
    }

    /// Write the loaded model, with any sculpting, to `destination`.
    fn export_model_glb(&self, destination: &Path) -> Result<(), String> {
        let source = match &self.model_source {
            ModelSource::Asset(id) => self
                .catalog
                .as_ref()
                .and_then(|c| c.find(id).ok().flatten())
                .map(|meta| self.paths.assets_processed().join(meta.model))
                .ok_or_else(|| format!("asset '{id}' is not in the catalog"))?,
            ModelSource::File(path) => path.clone(),
            ModelSource::Generated => {
                return Err("AI-generated meshes can't be exported to GLB yet".into())
            }
            ModelSource::Placeholder => return Err("load a model first".into()),
        };
        let original = source.canonicalize().ok();
        if original.is_some() && original == destination.canonicalize().ok() {
            return Err("choose another name, so the original model is kept".into());
        }
        let bytes =
            std::fs::read(&source).map_err(|e| format!("read {}: {e}", source.display()))?;
        if self.mesh_parts.is_empty() {
            return Err("the loaded model has no mesh parts to export".into());
        }
        // Normals turned by `part.place` are written back; sculpting doesn't
        // recompute normals, so those vertices keep the file's.
        let normals = (self.editable_mesh.normals.len() == self.editable_mesh.positions.len())
            .then_some(self.editable_mesh.normals.as_slice());
        let animations = self.part_animations_for_export();
        let patched = export::gltf::export_glb(
            &bytes,
            &self.mesh_parts,
            &self.editable_mesh.positions,
            normals,
            &animations,
        )
        .map_err(|e| e.to_string())?;
        std::fs::write(destination, patched)
            .map_err(|e| format!("write {}: {e}", destination.display()))
    }

    fn export_glb_with_dialog(&mut self) {
        let directory = self.paths.exports_dir();
        let _ = std::fs::create_dir_all(&directory);
        let mut dialog = rfd::FileDialog::new()
            .add_filter("glTF binary", &["glb"])
            .set_title("Export model")
            .set_file_name("model.glb");
        if let Ok(absolute) = directory.canonicalize() {
            dialog = dialog.set_directory(absolute);
        }
        let Some(destination) = dialog.save_file() else {
            return;
        };
        match self.export_model_glb(&destination) {
            Ok(()) => {
                self.panel_status.last_export_label =
                    Some(format!("Exported {}", destination.display()));
                self.toast_success("Model exported.", 3);
            }
            Err(e) => {
                warn!(error = %e, "GLB export failed");
                self.panel_status.last_error = Some(format!("Export failed: {e}"));
                self.toast_error(format!("Export failed: {e}"), 6);
            }
        }
    }

    fn export_current_png(&mut self, dir: impl AsRef<Path>) -> Result<PathBuf, String> {
        let options = self.export_options;
        let screenshot = self
            .capture_current_scene(options)
            .map_err(|e| e.to_string())?;
        let file = format!(
            "avatar_{}_{}_{}.png",
            options.view.as_str(),
            options.size,
            timestamp_millis()
        );
        let path = dir.as_ref().join(file);
        png::write_rgba_png(
            &path,
            screenshot.width,
            screenshot.height,
            &screenshot.pixels,
        )
        .map_err(|e| e.to_string())?;
        Ok(path)
    }

    fn export_current_gif(&mut self, dir: impl AsRef<Path>) -> Result<PathBuf, String> {
        let options = self.gif_export_options;
        video::validate_options(options).map_err(|e| e.to_string())?;
        let mut frames = Vec::with_capacity(options.frames as usize);
        for i in 0..options.frames {
            let yaw = (i as f32 / options.frames as f32) * std::f32::consts::TAU;
            let shot = self
                .capture_scene_with_yaw(options.size, ExportView::FullBody, false, yaw)
                .map_err(|e| e.to_string())?;
            frames.push(shot.pixels);
        }
        let delay_ms = (options.duration_ms / options.frames).max(1);
        let file = if self.deterministic {
            "agent_turntable.gif".to_string()
        } else {
            format!(
                "avatar_turntable_{}_{}f_{}.gif",
                options.size,
                options.frames,
                timestamp_millis()
            )
        };
        let path = dir.as_ref().join(file);
        video::write_rgba_gif(&path, options.size, options.size, &frames, delay_ms)
            .map_err(|e| e.to_string())?;
        Ok(path)
    }

    fn run_agent_gif(&mut self) -> anyhow::Result<PathBuf> {
        self.load_asset_by_id("body_phase4_rig_001");
        self.load_asset_by_id("top_phase7_basic_001");
        if self.avatar.equipped(Slot::Body).is_none() {
            anyhow::bail!("agent gif could not load Phase 4 Rig body");
        }
        if let Some(player) = self.animation_player.as_mut() {
            player.playing = false;
            player.looping = false;
            player.time = 0.0;
        }
        self.export_current_gif(self.paths.exports_dir())
            .map_err(|e| anyhow::anyhow!(e))
    }

    fn run_agent_capture(&mut self) -> anyhow::Result<Vec<PathBuf>> {
        self.load_asset_by_id("body_phase4_rig_001");
        self.load_asset_by_id("top_phase7_basic_001");
        if self.avatar.equipped(Slot::Body).is_none() {
            anyhow::bail!("agent capture could not load Phase 4 Rig body");
        }
        self.tool_state.show_gizmo = false;
        if self.deterministic {
            self.current_mode = EditorMode::Character;
            self.config.editor.last_mode = self.current_mode;
            // Freeze the animation player at t=0 so the captured pose is
            // bit-stable across runs.
            if let Some(player) = self.animation_player.as_mut() {
                player.playing = false;
                player.looping = false;
                player.time = 0.0;
            }
            // Auto-select the active avatar so the exported selection JSON
            // is reproducible (otherwise it'd be empty).
            self.sync_scene_graph();
            let avatar_id = SceneId::new("avatar_001").expect("static id is valid");
            if self.scene_graph.contains(&avatar_id) {
                self.scene_selection.set_objects([avatar_id]);
                self.scene_graph.selection = self.scene_selection.clone();
            }

            // Stage 36 — apply two deterministic vertex edits so the captured
            // mesh-edit JSON is reproducible and exercises the command path.
            if self.editable_mesh.positions.len() >= 2 {
                for idx in 0u32..2 {
                    let base = self.editable_mesh.positions[idx as usize];
                    let env = self.command(
                        CommandSource::Test,
                        CommandPayload::MeshMoveVertex(MeshMoveVertexPayload {
                            vertex_index: idx,
                            new_position: [base[0] + 0.01, base[1], base[2]],
                        }),
                    );
                    let _ = self.execute_command(env);
                }
                self.editable_mesh.selected_vertex = Some(1);
            }
        }

        let out_dir = self.paths.debug_screenshots_dir();
        std::fs::create_dir_all(&out_dir)?;
        let mut paths = Vec::new();
        let graph_path = out_dir.join("latest_scene_graph.json");
        std::fs::write(&graph_path, self.scene_graph_json()?)?;
        paths.push(graph_path);
        let summary_path = out_dir.join("latest_scene_summary.json");
        std::fs::write(&summary_path, self.scene_summary_json()?)?;
        paths.push(summary_path);
        let selection_path = out_dir.join("latest_selection.json");
        std::fs::write(&selection_path, self.scene_selection_json()?)?;
        paths.push(selection_path);
        let mode_path = out_dir.join("latest_editor_mode.json");
        std::fs::write(&mode_path, self.editor_mode_json()?)?;
        paths.push(mode_path);
        let validation_path = out_dir.join("latest_skeleton_validation.json");
        std::fs::write(&validation_path, self.skeleton_validation_json()?)?;
        paths.push(validation_path);
        let poses_path = out_dir.join("latest_poses.json");
        std::fs::write(&poses_path, self.poses_json()?)?;
        paths.push(poses_path);
        let anim_path = out_dir.join("latest_animations.json");
        std::fs::write(&anim_path, self.animations_json()?)?;
        paths.push(anim_path);
        let expr_path = out_dir.join("latest_expression.json");
        std::fs::write(&expr_path, self.expression_json()?)?;
        paths.push(expr_path);
        let mesh_edit_path = out_dir.join("latest_mesh_edit.json");
        std::fs::write(&mesh_edit_path, self.mesh_edit_json()?)?;
        paths.push(mesh_edit_path);
        let mesh_parts_path = out_dir.join("latest_mesh_parts.json");
        std::fs::write(&mesh_parts_path, self.mesh_parts_json()?)?;
        paths.push(mesh_parts_path);
        let mesh_gen_path = out_dir.join("latest_mesh_gen.json");
        std::fs::write(&mesh_gen_path, self.mesh_gen_json()?)?;
        paths.push(mesh_gen_path);
        let search_path = out_dir.join("latest_asset_search.json");
        std::fs::write(&search_path, self.asset_search_json()?)?;
        paths.push(search_path);
        let script_path = out_dir.join("latest_script_run.json");
        std::fs::write(&script_path, self.script_run_json()?)?;
        paths.push(script_path);
        let dry_run_path = out_dir.join("latest_dry_run.json");
        std::fs::write(&dry_run_path, self.dry_run_json()?)?;
        paths.push(dry_run_path);
        let ai_proposal_path = out_dir.join("latest_ai_proposal.json");
        std::fs::write(&ai_proposal_path, self.ai_proposal_json()?)?;
        paths.push(ai_proposal_path);
        if self.model_source != ModelSource::Placeholder {
            let model_path = out_dir.join("latest_model.glb");
            self.export_model_glb(&model_path)
                .map_err(anyhow::Error::msg)?;
            paths.push(model_path);
        }
        let project_path_file = out_dir.join("latest_project.json");
        std::fs::write(&project_path_file, self.project_json()?)?;
        paths.push(project_path_file);
        for view in [ExportView::FullBody, ExportView::Portrait] {
            let options = PngExportOptions {
                size: 1024,
                transparent_background: false,
                view,
            };
            let shot = self.capture_current_scene(options)?;
            let filename = if self.deterministic {
                format!("agent_{}.png", view.as_str())
            } else {
                format!("agent_{}_{}.png", view.as_str(), timestamp_millis())
            };
            let path = out_dir.join(filename);
            png::write_rgba_png(&path, shot.width, shot.height, &shot.pixels)?;
            paths.push(path);
        }
        let manifest = out_dir.join("latest_agent_capture.json");
        let body = if self.deterministic {
            format!(
                "{{\n  \"deterministic\": true,\n  \"files\": [{}]\n}}\n",
                paths
                    .iter()
                    .map(|p| format!("\"{}\"", p.file_name().unwrap().to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            format!(
                "{{\n  \"capturedAt\": \"{}\",\n  \"files\": [{}]\n}}\n",
                timestamp_millis(),
                paths
                    .iter()
                    .map(|p| format!("\"{}\"", p.display().to_string().replace('\\', "/")))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        std::fs::write(&manifest, body)?;
        paths.push(manifest);
        Ok(paths)
    }

    /// `--export-glb` / `--capture-views`, run after the startup script.
    fn write_startup_outputs(&mut self) {
        if let Some(path) = self.startup_export_glb.take() {
            match self.export_model_glb(Path::new(&path)) {
                Ok(()) => info!(path = %path, "model exported"),
                Err(e) => error!("--export-glb failed: {e}"),
            }
        }
        if let Some(dir) = self.startup_capture_views.take() {
            match self.write_capture_views(Path::new(&dir)) {
                Ok(paths) => info!(count = paths.len(), dir = %dir, "views captured"),
                Err(e) => error!("--capture-views failed: {e:?}"),
            }
        }
    }

    fn setup_agent_perf(&mut self) -> anyhow::Result<()> {
        self.load_asset_by_id("body_phase4_rig_001");
        self.load_asset_by_id("top_phase7_basic_001");
        if self.avatar.equipped(Slot::Body).is_none() {
            anyhow::bail!("agent perf could not load Phase 4 Rig body");
        }
        self.panel_status.show_diagnostics = true;
        self.perf_stats.clear();
        self.clock.reset();
        Ok(())
    }

    fn write_agent_perf_report(&self) -> anyhow::Result<PathBuf> {
        let out_dir = self.paths.perf_dir();
        std::fs::create_dir_all(&out_dir)?;
        let path = out_dir.join("latest_perf_report.json");
        let size = self.renderer.as_ref().map(|r| r.size()).unwrap_or([0, 0]);
        let report = self.perf_stats.to_report(
            timestamp_millis().to_string(),
            size,
            if self.panel_status.avatar_mode {
                "avatar"
            } else {
                "static"
            },
            self.panel_status.diagnostics.instance_count,
        );
        let json = serde_json::to_string_pretty(&report)?;
        std::fs::write(&path, json)?;
        Ok(path)
    }

    /// Refresh `panel_status.equipped_rows` from `equipped_slots` only when
    /// equipment or colors changed. The export/save flags still mirror every
    /// frame because they are cheap scalar copies.
    fn refresh_equipped_rows(&mut self) {
        if self.equipped_rows_dirty {
            let mut rows = Vec::with_capacity(self.equipped_slots.len());
            for &slot in Slot::ALL.iter() {
                if let Some(rt) = self.equipped_slots.get(&slot) {
                    rows.push(EquippedSlotRow {
                        slot,
                        display_name: rt.display_name.clone(),
                        color_srgb: rt.tint_srgb,
                        supports_color: rt.supports_color,
                    });
                }
            }
            self.panel_status.equipped_rows = rows;
            self.equipped_rows_dirty = false;
        }
        self.panel_status.can_save_character =
            self.panel_status.avatar_mode && self.avatar.equipped(Slot::Body).is_some();
        self.panel_status.export_size = self.export_options.size;
        self.panel_status.export_portrait = self.export_options.view == ExportView::Portrait;
        self.panel_status.export_transparent = self.export_options.transparent_background;
        self.panel_status.inspector_visible = ui::mode_layout(self.current_mode).show_inspector;
        self.panel_status.active_tool = self.tool_state.active;
        self.panel_status.axis_constraint = self.tool_state.axis;
        self.panel_status.show_gizmo = self.tool_state.show_gizmo;
        self.panel_status.inspector = ui::build_inspector_status(
            &self.scene_graph,
            &self.scene_selection,
            &self.inspector_filter,
        );
        self.panel_status.skeleton_tree =
            ui::build_skeleton_tree(&self.scene_graph, &self.collapsed_bones);
        self.panel_status.skeleton_validation = self.skeleton_validation_report();
        let pose_pairs: Vec<(String, String)> = self
            .saved_poses
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        self.panel_status.pose_gallery =
            ui::build_pose_gallery(&pose_pairs, self.active_pose_id.as_deref());
        self.panel_status.active_pose_id = self.active_pose_id.clone();

        // Clip gallery + timeline for Animation mode.
        let clip_pairs: Vec<(String, String, u32, u32)> = self
            .saved_clips
            .iter()
            .map(|c| (c.id.clone(), c.name.clone(), c.fps, c.duration_frames))
            .collect();
        self.panel_status.clip_gallery =
            ui::build_clip_gallery(&clip_pairs, self.active_clip_id.as_deref());
        self.panel_status.active_clip_id = self.active_clip_id.clone();
        let timeline_inputs: Vec<ui::TimelineInput> = if let Some(clip_id) = &self.active_clip_id {
            self.saved_clips
                .iter()
                .find(|c| &c.id == clip_id)
                .map(|clip| {
                    clip.tracks
                        .iter()
                        .map(|t| ui::TimelineInput {
                            bone_id: t.bone_id.clone(),
                            display_name: self
                                .bone_metadata
                                .get(&t.bone_id)
                                .and_then(|m| m.display_name.clone())
                                .unwrap_or_else(|| t.bone_id.clone()),
                            frames: t.keyframes.iter().map(|k| k.frame).collect(),
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        self.panel_status.timeline_tracks = ui::build_timeline(&timeline_inputs);

        // Expression gallery for Expression mode.
        const EXPRESSION_PRESETS: &[(&str, &str)] = &[
            ("neutral", "Neutral"),
            ("happy", "Happy"),
            ("sad", "Sad"),
            ("surprised", "Surprised"),
            ("angry", "Angry"),
        ];
        let active_preset = self.avatar.expression.as_save_str();
        self.panel_status.expression_gallery =
            ui::build_expression_gallery(EXPRESSION_PRESETS, Some(active_preset));
        self.panel_status.expression_blend_weight = self.expression_blend_weight;

        // Stage 36 — mesh edit panel state.
        self.panel_status.mesh_edit_vertex_count = self.editable_mesh.positions.len();
        self.panel_status.mesh_edit_selected = self.editable_mesh.selected_vertex;
        self.panel_status.mesh_edit_brush_frac = self.mesh_edit_brush_frac;

        // AI mesh-gen panel state: detected character + part count of loaded model.
        // Only computed in Mesh Edit mode — the part analysis samples every vertex.
        self.panel_status.mesh_gen_loading = self.mesh_gen_loading;
        if self.current_mode == EditorMode::MeshEdit
            && !self.editable_mesh.positions.is_empty()
            && self.skeleton.is_none()
        {
            let name = if let Some(id) = self.static_asset_id.as_deref() {
                self.catalog
                    .as_ref()
                    .and_then(|c| c.find(id).ok().flatten())
                    .map(|m| m.display_name)
                    .unwrap_or_else(|| self.static_label.clone())
            } else {
                self.current_character_name.clone()
            };
            let character = ai_contract::detect_character(&[name.as_str()]);
            self.panel_status.mesh_gen_character = character.label().to_string();
            self.panel_status.mesh_gen_part_count = if self.mesh_texture.is_some() {
                crate::mesh_parts::analyze_mesh_parts(
                    &self.editable_mesh.positions,
                    &self.mesh_uvs,
                    self.mesh_texture.as_ref(),
                    character,
                )
                .len()
            } else {
                0
            };
        } else {
            self.panel_status.mesh_gen_character.clear();
            self.panel_status.mesh_gen_part_count = 0;
        }

        // Asset search results for Asset mode.
        // Script panel status for AI mode.
        if let Some(script) = &self.loaded_script {
            self.panel_status.script_name = script.name.clone();
            self.panel_status.script_step_count = script.commands.len();
        } else {
            self.panel_status.script_name.clear();
            self.panel_status.script_step_count = 0;
        }
        if let Some(report) = &self.last_script_report {
            self.panel_status.script_last_dry_run = report.dry_run;
            self.panel_status.script_run_summary = format!(
                "{}/{} {}",
                report.executed_steps - report.failed_steps,
                report.total_steps,
                if report.failed_steps == 0 {
                    "OK"
                } else {
                    "FAILED"
                }
            );
            self.panel_status.script_run_results = report
                .steps
                .iter()
                .map(|s| ui::ScriptRunStepRow {
                    step_index: s.step_index,
                    command_name: s.command_name.clone(),
                    success: s.success,
                    note: s
                        .error
                        .as_deref()
                        .or(s.dry_run_note.as_deref())
                        .unwrap_or("")
                        .to_string(),
                })
                .collect();
        } else {
            self.panel_status.script_run_results.clear();
            self.panel_status.script_run_summary.clear();
        }

        self.panel_status.asset_search_query = self.asset_search_query.clone();
        self.panel_status.asset_search_compatible_only = self.asset_search_compatible_only;
        if !self.asset_search_query.is_empty() || self.asset_search_compatible_only {
            let results = self.run_asset_search();
            self.panel_status.asset_search_results = results
                .iter()
                .take(30)
                .map(|r| ui::AssetSearchDisplayRow {
                    id: r.asset.id.clone(),
                    display_name: r.asset.display_name.clone(),
                    score: r.score,
                    top_reason: r.breakdown.top_reason(),
                })
                .collect();
        } else {
            self.panel_status.asset_search_results.clear();
        }

        // Project panel status for AI mode.
        self.panel_status.current_project_path = self
            .current_project_path
            .as_deref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        self.panel_status.recent_projects = self
            .config
            .editor
            .recent_projects
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();

        // Stage 31 — AI chat panel status.
        self.panel_status.ai_messages = self
            .ai_chat
            .messages
            .iter()
            .map(|m| (m.role.as_str().to_string(), m.content.clone()))
            .collect();
        self.panel_status.ai_loading = self.ai_chat.is_loading;
        self.panel_status.ai_last_error = self.ai_chat.last_error.clone();
        // Open the ChatGPT credential store once the assistant is on screen
        // (it is a side panel in every mode of the interactive editor).
        let assistant_shown = ui::mode_layout(self.current_mode)
            .has_section(ui::LeftSection::AiChat)
            || (self.startup_mode == StartupMode::Interactive
                && ui::shell::assistant_visible(&self.egui_ctx));
        if assistant_shown {
            self.ensure_chatgpt();
        }
        self.fill_chatgpt_status();
        self.panel_status.ai_proposal_applied = self.ai_proposal_applied;
        self.panel_status.ai_notice = self.ai_notice.clone();
        self.panel_status.ai_notice_can_undo = self.ai_notice_undo_len.is_some()
            && self
                .command_router
                .as_ref()
                .map(|r| r.command_history().len())
                == self.ai_notice_undo_len
            && self.panel_status.can_undo;

        // Parts panel.
        self.panel_status.parts = self
            .part_infos()
            .into_iter()
            .map(|info| ui::PartRow {
                rotation_degrees: info.placement.euler_degrees(),
                scale: info.placement.scale,
                moved: !info.placement.is_identity() || self.part_moved(&info.name),
                center: info.center.to_array(),
                size: info.size.to_array(),
                movable: info.movable,
                name: info.name,
            })
            .collect();
        if self
            .selected_part
            .as_ref()
            .is_some_and(|name| !self.panel_status.parts.iter().any(|p| p.name == *name))
        {
            self.selected_part = None;
        }
        self.panel_status.selected_part = self.selected_part.clone();
        let playing = self.part_playback.as_ref().map(|p| p.clip_id.clone());
        self.panel_status.part_clips = self
            .part_clips
            .iter()
            .map(|c| ui::PartClipRow {
                id: c.id.clone(),
                name: c.name.clone(),
                duration_seconds: c.duration_seconds,
                looping: c.looping,
                track_count: c.tracks.len(),
                playing: playing.as_deref() == Some(c.id.as_str()),
            })
            .collect();
        self.panel_status.part_clip_playing = playing.is_some();
        self.panel_status.ai_response_kind = self
            .ai_response
            .as_ref()
            .map(|r| match r.kind {
                AiResponseKind::Chat => "chat",
                AiResponseKind::CommandProposal => "command_proposal",
                AiResponseKind::ParseError => "parse_error",
            })
            .unwrap_or("chat")
            .to_string();
        self.panel_status.ai_proposal_parse_error = self
            .ai_response
            .as_ref()
            .and_then(|r| r.parse_error.clone());
        self.panel_status.ai_has_proposal = self.current_ai_proposal().is_some();
        self.panel_status.ai_proposal_valid = self
            .ai_proposal_dry_run
            .as_ref()
            .map(|r| r.valid)
            .unwrap_or(false);
        self.panel_status.ai_proposal_summary = self
            .current_ai_proposal()
            .map(|p| p.summary.clone())
            .unwrap_or_default();
        self.panel_status.ai_proposal_requires_approval = self
            .current_ai_proposal()
            .map(|p| p.requires_user_approval)
            .unwrap_or(false);
        self.panel_status.ai_proposal_confidence =
            self.current_ai_proposal().and_then(|p| p.confidence);
        self.panel_status.ai_proposal_commands = self
            .current_ai_proposal()
            .map(|proposal| {
                proposal
                    .commands
                    .iter()
                    .map(|step| AiProposalCommandRow {
                        command_name: step.name.as_str().to_string(),
                        comment: step.comment.clone().unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.panel_status.ai_proposal_changes = self
            .ai_proposal_dry_run
            .as_ref()
            .map(|report| {
                report
                    .reports
                    .iter()
                    .flat_map(|r| {
                        r.predicted_changes.iter().map(|change| {
                            let before = change.before.clone().unwrap_or_else(|| "?".to_string());
                            let after = change.after.clone().unwrap_or_else(|| "?".to_string());
                            match &change.note {
                                Some(note) => {
                                    format!("{}: {} -> {} ({})", change.target, before, after, note)
                                }
                                None => format!("{}: {} -> {}", change.target, before, after),
                            }
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.panel_status.ai_proposal_warnings = self
            .current_ai_proposal()
            .map(|p| p.warnings.clone())
            .unwrap_or_default();
        self.panel_status.ai_proposal_errors = self
            .current_ai_proposal()
            .map(|p| p.errors.clone())
            .unwrap_or_default();
    }

    /// Runs one frame. Returns any side-panel action the user triggered so
    /// the caller can act on it *after* the borrow-heavy render block ends.
    fn redraw(&mut self) -> Option<SidePanelAction> {
        let frame_start = Instant::now();

        // Tick animation here so the slot-iteration block below can use a
        // shared `&` borrow of self.skeleton + self.animation_*.
        let dt = self.clock.tick();
        self.tick_part_playback(dt.as_secs_f32());
        // Prefer the authored playback clip; fall back to the GLB-loaded clips.
        let playback_clip = self
            .authored_playback_clip
            .as_ref()
            .or_else(|| self.animation_clips.first());
        if let (Some(player), Some(clip)) = (self.animation_player.as_mut(), playback_clip) {
            player.tick(dt, clip);
            self.panel_status.animation_time = player.time;
            self.panel_status.animation_playing = player.playing;
            self.panel_status.animation_looping = player.looping;
            self.panel_status.animation_duration = clip.duration;
            self.panel_status.current_frame = player.current_frame();
            self.panel_status.animation_fps = player.fps;
        }
        self.sync_scene_graph();
        self.refresh_equipped_rows();

        // Stage 36 — compute vertex overlay dots before the egui closure so the
        // paint loop captures only locals (avoids borrowing self twice).
        let (mesh_overlay_dots, mesh_overlay_origin) =
            if self.current_mode == EditorMode::MeshEdit && !self.part_clip_playing() {
                let screen = self.mesh_edit_screen_positions();
                let dots = crate::mesh_edit::compute_vertex_dots(
                    &screen,
                    self.editable_mesh.selected_vertex,
                    3.0,
                    6.0,
                );
                (
                    dots,
                    [self.mesh_edit_viewport[0], self.mesh_edit_viewport[1]],
                )
            } else {
                (Vec::new(), [0.0, 0.0])
            };

        // --- 1. Run an egui frame --------------------------------------------
        let window = self.window.as_ref()?;
        let egui_state = self.egui_state.as_mut()?;
        let egui_start = Instant::now();
        let raw_input = egui_state.take_egui_input(window);
        let mut panel_action: Option<SidePanelAction> = None;
        // The space the panels leave for the 3D scene, in logical points.
        let mut viewport_points: Option<egui::Rect> = None;
        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            let frame = ui::draw_editor(
                ctx,
                &mut self.selected_category,
                self.current_mode,
                &self.panel_status,
                &self.current_assets,
            );
            // Right panel wins when several panels produce an action in the
            // same frame; the others flow through next tick.
            panel_action = frame.action;
            viewport_points = Some(frame.viewport);
            // Toasts sit in the viewport's bottom-right corner, clear of the
            // panels.
            let screen = ctx.screen_rect();
            let margin = egui::vec2(
                (screen.max.x - frame.viewport.max.x).max(0.0) + 12.0,
                (screen.max.y - frame.viewport.max.y).max(0.0) + 12.0,
            );
            self.toasts = std::mem::take(&mut self.toasts).with_margin(margin);

            // Stage 36 — paint the vertex overlay dots over the 3D viewport.
            if !mesh_overlay_dots.is_empty() {
                let ppp = ctx.pixels_per_point();
                let painter = ctx.layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::new("mesh_edit_overlay"),
                ));
                for dot in &mesh_overlay_dots {
                    let px = (mesh_overlay_origin[0] + dot.center[0]) / ppp;
                    let py = (mesh_overlay_origin[1] + dot.center[1]) / ppp;
                    let color = if dot.selected {
                        egui::Color32::from_rgb(255, 200, 40)
                    } else {
                        egui::Color32::from_rgb(80, 180, 255)
                    };
                    painter.circle_filled(egui::pos2(px, py), dot.radius, color);
                }
            }

            self.toasts.show(ctx);
        });
        egui_state.handle_platform_output(window, full_output.platform_output);
        let egui_ms = elapsed_ms(egui_start);

        let tessellate_start = Instant::now();
        let pixels_per_point = full_output.pixels_per_point;
        let paint_jobs = self
            .egui_ctx
            .tessellate(full_output.shapes, pixels_per_point);
        let textures_delta = full_output.textures_delta;
        let tessellate_ms = elapsed_ms(tessellate_start);

        // The scene goes in the space the panels left (the side panels are
        // resizable and the right one can be hidden).
        let renderer_ref = self.renderer.as_ref()?;
        let [fb_w, fb_h] = renderer_ref.size();
        let viewport_rect = viewport_pixels(viewport_points, pixels_per_point, [fb_w, fb_h]);
        let [_, _, viewport_w, viewport_h] = viewport_rect;
        self.camera.set_aspect([viewport_w, viewport_h]);

        // --- 2. Pose math ----------------------------------------------------
        let pose_start = Instant::now();
        let sampled_pose = self.animation_player.as_ref().and_then(|player| {
            player.sample_pose(
                &self.animation_clips,
                self.skeleton.as_ref().map(|s| s.bones.len()).unwrap_or(0),
            )
        });
        let (posed_world_transforms, skinning_palette) = if let Some(s) = self.skeleton.as_ref() {
            let selected_clip = self.animation_player.as_ref().map(|p| p.selected_clip);
            let animation_time = self
                .animation_player
                .as_ref()
                .map(|p| p.time)
                .unwrap_or(0.0);
            let key = PoseCacheKey {
                generation: self.pose_generation,
                bone_count: s.bones.len(),
                debug_pose: self.panel_status.debug_pose,
                selected_clip,
                animation_time_bits: animation_time.to_bits(),
            };
            if self.pose_cache.key == Some(key) {
                (
                    self.pose_cache.world_transforms.clone(),
                    self.pose_cache.palette.clone(),
                )
            } else {
                let world = self.build_bone_world_transforms(
                    s,
                    sampled_pose.as_ref(),
                    self.panel_status.debug_pose,
                );
                let palette = if world.is_empty() {
                    None
                } else {
                    match SkinningPalette::from_world_transforms(s, &world) {
                        Ok(p) => Some(p),
                        Err(e) => {
                            warn!(error = %e, "skinning palette unavailable");
                            None
                        }
                    }
                };
                self.pose_cache.key = Some(key);
                self.pose_cache.world_transforms = world.clone();
                self.pose_cache.palette = palette.clone();
                (world, palette)
            }
        } else {
            (Vec::new(), None)
        };
        let pose_ms = elapsed_ms(pose_start);

        // --- 3. Build scene instance list -----------------------------------
        let scene_build_start = Instant::now();
        let avatar_mode = self.panel_status.avatar_mode;
        let fit = self.fit_matrix;
        let show_skeleton = self.panel_status.show_skeleton;
        let show_gizmo = self.tool_state.show_gizmo;
        let avatar_visible = self.effective_visibility("avatar_001", true);
        let avatar_world = Self::scene_transform_to_mat4(
            self.effective_scene_transform("avatar_001", scene::SceneTransform::default()),
        );
        let slot_models: Vec<(Slot, Mat4)> = if avatar_mode && avatar_visible {
            Slot::ALL
                .iter()
                .filter_map(|&slot| {
                    self.equipped_slots.get(&slot)?;
                    let mesh_id = slot_mesh_id(slot);
                    if !self.effective_visibility(&mesh_id, true) {
                        return None;
                    }
                    let local = Self::scene_transform_to_mat4(
                        self.effective_scene_transform(&mesh_id, scene::SceneTransform::default()),
                    );
                    Some((slot, avatar_world * local * fit))
                })
                .collect()
        } else {
            Vec::new()
        };
        let face_model = if avatar_mode
            && avatar_visible
            && self.effective_visibility("blendshape_face_001", true)
            && self.face_runtime.is_some()
        {
            let local = Self::scene_transform_to_mat4(self.effective_scene_transform(
                "blendshape_face_001",
                scene::SceneTransform::default(),
            ));
            Some(avatar_world * local * fit)
        } else {
            None
        };
        let static_model = if !avatar_mode
            && self.static_mesh.is_some()
            && self.static_material.is_some()
            && self.effective_visibility("mesh_static_001", true)
        {
            let local = Self::scene_transform_to_mat4(
                self.effective_scene_transform("mesh_static_001", scene::SceneTransform::default()),
            );
            Some(local * fit)
        } else {
            None
        };
        let selected_gizmo_world = if show_gizmo {
            self.selected_object_world_transform(&posed_world_transforms)
        } else {
            None
        };

        // Stage 36 — cache projection state for Mesh Edit picking/dragging.
        if self.current_mode == EditorMode::MeshEdit {
            let body_model = slot_models
                .iter()
                .find(|(s, _)| *s == Slot::Body)
                .map(|(_, m)| *m)
                .or(static_model);
            self.mesh_edit_model = body_model;
            self.mesh_edit_view_proj = Some(self.camera.view_proj());
            let [vx, vy, vw, vh] = viewport_rect;
            self.mesh_edit_viewport = [vx as f32, vy as f32, vw as f32, vh as f32];
        }

        let palette_ref = skinning_palette.as_ref();
        // A playing part clip moves the static model's parts.
        let part_palette = self.current_part_palette();
        let part_palette_ref = part_palette.as_ref();
        let mut instances: Vec<SceneInstance<'_>> = Vec::new();
        if avatar_mode {
            for (slot, model) in &slot_models {
                if let Some(rt) = self.equipped_slots.get(slot) {
                    instances.push(SceneInstance {
                        mesh: &rt.mesh,
                        model: *model,
                        material: &rt.material,
                        skinning_palette: if rt.is_skinned {
                            palette_ref
                        } else if rt.mesh.rigid_parts && *slot == Slot::Body {
                            part_palette_ref
                        } else {
                            None
                        },
                    });
                }
            }
            if let (Some(rt), Some(model)) = (self.face_runtime.as_ref(), face_model) {
                instances.push(SceneInstance {
                    mesh: &rt.mesh,
                    model,
                    material: &rt.material,
                    skinning_palette: if rt.is_skinned { palette_ref } else { None },
                });
            }
        } else if let (Some(mesh), Some(material), Some(model)) = (
            self.static_mesh.as_ref(),
            self.static_material.as_ref(),
            static_model,
        ) {
            instances.push(SceneInstance {
                mesh,
                model,
                material,
                skinning_palette: if mesh.rigid_parts {
                    part_palette_ref
                } else {
                    None
                },
            });
        }
        let instance_count = instances.len() as u32;
        let scene_build_ms = elapsed_ms(scene_build_start);

        let (Some(renderer), Some(scene), Some(debug_lines), Some(egui_renderer)) = (
            self.renderer.as_mut(),
            self.scene.as_ref(),
            self.debug_lines.as_ref(),
            self.egui_renderer.as_mut(),
        ) else {
            return None;
        };
        let camera = &self.camera;
        let light = &self.light;
        let skeleton = &self.skeleton;

        // --- 4. Render -------------------------------------------------------
        let render_start = Instant::now();
        let result = renderer.render(|fc| {
            if !instances.is_empty() {
                scene.draw(fc, viewport_rect, camera, light, &instances);
            }
            if show_skeleton {
                if let Some(skeleton) = skeleton.as_ref() {
                    debug_lines.draw_skeleton(
                        fc,
                        viewport_rect,
                        camera,
                        skeleton,
                        &posed_world_transforms,
                        avatar_world,
                    );
                }
            }
            if let Some(world) = selected_gizmo_world {
                debug_lines.draw_axes(fc, viewport_rect, camera, world, 0.25);
            }

            // egui paint
            let screen_desc = egui_wgpu::ScreenDescriptor {
                size_in_pixels: fc.size,
                pixels_per_point,
            };
            for (id, delta) in &textures_delta.set {
                egui_renderer.update_texture(fc.device, fc.queue, *id, delta);
            }
            egui_renderer.update_buffers(
                fc.device,
                fc.queue,
                fc.encoder,
                &paint_jobs,
                &screen_desc,
            );
            let mut pass = fc
                .encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: fc.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                })
                .forget_lifetime();
            egui_renderer.render(&mut pass, &paint_jobs, &screen_desc);
            drop(pass);
            for id in &textures_delta.free {
                egui_renderer.free_texture(id);
            }
        });

        if let Err(e) = result {
            error!("render error: {e:?}");
        }
        let render_submit_ms = elapsed_ms(render_start);
        let gpu_ms = renderer.last_gpu_ms();

        let total_ms = elapsed_ms(frame_start);
        let sample = FrameSample {
            total_ms,
            egui_ms,
            tessellate_ms,
            pose_ms,
            scene_build_ms,
            render_submit_ms,
            gpu_ms,
            instance_count,
        };
        self.perf_stats.push(sample);
        self.panel_status.diagnostics.current_fps = if total_ms > 0.0 {
            1000.0 / total_ms
        } else {
            0.0
        };
        self.panel_status.diagnostics.average_fps = self.perf_stats.average_fps();
        self.panel_status.diagnostics.last_frame_ms = total_ms;
        self.panel_status.diagnostics.p95_frame_ms = self.perf_stats.p95_frame_ms();
        self.panel_status.diagnostics.total_frame_ms = total_ms;
        self.panel_status.diagnostics.egui_ms = egui_ms;
        self.panel_status.diagnostics.tessellate_ms = tessellate_ms;
        self.panel_status.diagnostics.pose_ms = pose_ms;
        self.panel_status.diagnostics.scene_build_ms = scene_build_ms;
        self.panel_status.diagnostics.render_submit_ms = render_submit_ms;
        self.panel_status.diagnostics.gpu_ms = self.perf_stats.average_gpu_ms();
        self.panel_status.diagnostics.instance_count = instance_count;
        self.panel_status.diagnostics.sample_count = self.perf_stats.len() as u32;

        panel_action
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        if let Err(e) = self.init_window_and_gpu(event_loop) {
            error!("init failed: {e:?}");
            event_loop.exit();
            return;
        }
        // Stage 30: if --project-validate was provided, validate and exit.
        if let Some(path) = self.startup_project_validate_path.take() {
            let env = self.command(
                commands::CommandSource::Test,
                commands::CommandPayload::ProjectValidate(commands::ProjectValidatePayload {
                    path,
                }),
            );
            if let Err(e) = self.execute_command(env) {
                error!("project-validate failed: {e}");
            }
            event_loop.exit();
            return;
        }
        // Stage 30: if --project was provided, open it on startup.
        if let Some(path) = self.startup_project_path.take() {
            let env = self.command(
                commands::CommandSource::Test,
                commands::CommandPayload::ProjectOpen(commands::ProjectOpenPayload { path }),
            );
            if let Err(e) = self.execute_command(env) {
                warn!(error = %e, "startup --project open failed");
            }
        }

        // Stage 28: if a script was provided on the CLI, run it and optionally exit.
        if let Some(path) = self.startup_script_path.take() {
            self.handle_load_script(path);
            if self.startup_script_dry_run {
                self.handle_dry_run_script();
            } else {
                self.handle_execute_script();
            }
            self.write_startup_outputs();
            if let Some(report_path) = self.startup_script_report_path.take() {
                if let Ok(json) = self.script_run_json() {
                    let _ = std::fs::write(&report_path, json);
                }
                event_loop.exit();
                return;
            }
        }

        match self.startup_mode {
            StartupMode::AgentCapture => {
                match self.run_agent_capture() {
                    Ok(paths) => {
                        for path in paths {
                            info!(path = %path.display(), "agent capture artifact written");
                        }
                    }
                    Err(e) => error!("agent capture failed: {e:?}"),
                }
                event_loop.exit();
            }
            StartupMode::AgentPerf => {
                if let Err(e) = self.setup_agent_perf() {
                    error!("agent perf setup failed: {e:?}");
                    event_loop.exit();
                    return;
                }
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            StartupMode::AgentGif => {
                match self.run_agent_gif() {
                    Ok(path) => info!(path = %path.display(), "agent GIF artifact written"),
                    Err(e) => error!("agent GIF export failed: {e:?}"),
                }
                event_loop.exit();
            }
            StartupMode::Interactive => {}
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if let Some(w) = self.window.as_ref() {
            if w.id() != window_id {
                return;
            }
        }

        let egui_consumed =
            if let (Some(state), Some(window)) = (self.egui_state.as_mut(), self.window.as_ref()) {
                let response = state.on_window_event(window, &event);
                if response.repaint {
                    window.request_redraw();
                }
                response.consumed
            } else {
                false
            };

        match event {
            WindowEvent::CloseRequested => {
                info!("close requested; shutting down");
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                debug!(?size, "resize");
                if let Some(r) = self.renderer.as_mut() {
                    r.resize(size);
                }
                self.camera.set_aspect([size.width, size.height]);
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(w) = self.window.as_ref() {
                    w.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::RedrawRequested => {
                // Stage 31: integrate any completed AI response.
                if self.poll_ai_response() {
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
                }
                if self.poll_chatgpt() {
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
                }
                // AI mesh generation response.
                if self.poll_mesh_gen_response() {
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
                }
                let action = self.redraw();
                self.ensure_assets_fresh();
                if let Some(action) = action {
                    self.handle_side_panel_action(action);
                    if let Some(w) = self.window.as_ref() {
                        w.request_redraw();
                    }
                }
                if self.startup_mode == StartupMode::AgentPerf
                    && self.perf_stats.len() >= self.perf_target_frames
                {
                    match self.write_agent_perf_report() {
                        Ok(path) => info!(path = %path.display(), "agent perf report written"),
                        Err(e) => error!("agent perf report failed: {e:?}"),
                    }
                    event_loop.exit();
                }
            }

            WindowEvent::MouseInput { state, button, .. } if !egui_consumed => {
                // Stage 36 — left button picks/drags vertices in Mesh Edit mode.
                if self.current_mode == EditorMode::MeshEdit && button == MouseButton::Left {
                    if let Some(pos) = self.mouse.last_pos {
                        match state {
                            ElementState::Pressed => {
                                self.mesh_edit_begin_drag([pos.x, pos.y]);
                            }
                            ElementState::Released => {
                                self.mesh_edit_end_drag([pos.x, pos.y]);
                            }
                        }
                    }
                }
                self.mouse.on_button(button, state);
            }
            WindowEvent::CursorLeft { .. } => {
                self.mouse.last_pos = None;
            }
            WindowEvent::CursorMoved { position, .. } => {
                if !egui_consumed {
                    // In Mesh Edit mode, an active vertex drag takes priority over
                    // camera orbit; otherwise fall through to normal camera control.
                    if self.current_mode == EditorMode::MeshEdit && self.mesh_edit_drag.is_some() {
                        self.mesh_edit_update_drag([position.x, position.y]);
                    } else if let Some(last) = self.mouse.last_pos {
                        let dx = (position.x - last.x) as f32;
                        let dy = (position.y - last.y) as f32;
                        if self.mouse.lmb {
                            self.camera.orbit(dx * ORBIT_SENS, -dy * ORBIT_SENS);
                        }
                        if self.mouse.rmb {
                            self.camera.pan(dx, dy);
                        }
                    }
                }
                self.mouse.last_pos = Some(position);
            }
            WindowEvent::MouseWheel { delta, .. } if !egui_consumed => {
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y as f32) / 50.0,
                };
                self.camera.zoom(steps);
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(code),
                        state: ElementState::Pressed,
                        repeat: false,
                        ..
                    },
                ..
            } if !egui_consumed && !self.egui_ctx.wants_keyboard_input() => match code {
                KeyCode::KeyZ if self.modifiers.control_key() && self.modifiers.shift_key() => {
                    let command = self.command(CommandSource::Ui, CommandPayload::HistoryRedo);
                    let _ = self.execute_command(command);
                }
                KeyCode::KeyZ if self.modifiers.control_key() => {
                    let command = self.command(CommandSource::Ui, CommandPayload::HistoryUndo);
                    let _ = self.execute_command(command);
                }
                KeyCode::KeyY if self.modifiers.control_key() => {
                    let command = self.command(CommandSource::Ui, CommandPayload::HistoryRedo);
                    let _ = self.execute_command(command);
                }
                KeyCode::KeyQ if !self.modifiers.control_key() => {
                    self.tool_state.active = ui::EditorTool::Select;
                    self.tool_state.axis = ui::AxisConstraint::None;
                }
                KeyCode::KeyW if !self.modifiers.control_key() => {
                    self.tool_state.active = ui::EditorTool::Move;
                }
                KeyCode::KeyE if !self.modifiers.control_key() => {
                    self.tool_state.active = ui::EditorTool::Rotate;
                }
                KeyCode::KeyR if !self.modifiers.control_key() => {
                    self.tool_state.active = ui::EditorTool::Scale;
                }
                KeyCode::KeyX if !self.modifiers.control_key() => {
                    self.tool_state.axis = ui::AxisConstraint::X;
                }
                KeyCode::KeyY if !self.modifiers.control_key() => {
                    self.tool_state.axis = ui::AxisConstraint::Y;
                }
                KeyCode::KeyZ if !self.modifiers.control_key() => {
                    self.tool_state.axis = ui::AxisConstraint::Z;
                }
                KeyCode::Escape => {
                    self.tool_state.axis = ui::AxisConstraint::None;
                }
                KeyCode::KeyF => self.camera.focus(),
                KeyCode::F3 => {
                    self.panel_status.show_diagnostics = !self.panel_status.show_diagnostics;
                }
                KeyCode::Digit1 => self.camera.preset_full_body(),
                KeyCode::Digit2 => self.camera.preset_face(),
                _ => {}
            },

            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(w) = self.window.as_ref() {
            w.request_redraw();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Err(e) = self.config.save(&self.paths.settings()) {
            warn!("could not save settings: {e}");
        }
    }
}

impl CommandRuntime for App {
    type Snapshot = AppSnapshot;

    fn snapshot(&self) -> Self::Snapshot {
        self.current_snapshot()
    }

    fn restore_snapshot(&mut self, snapshot: &Self::Snapshot) -> Result<(), CommandError> {
        App::restore_snapshot(self, snapshot.clone());
        Ok(())
    }

    fn validate_selection_set(&self, payload: &SelectionSetPayload) -> ValidationResult {
        let mut selection = SceneSelection::default();
        let mut ids = Vec::with_capacity(payload.object_ids.len());
        for raw in &payload.object_ids {
            let Ok(id) = SceneId::new(raw.clone()) else {
                return ValidationResult::error(
                    "INVALID_OBJECT_ID",
                    format!("invalid scene object id: {raw}"),
                );
            };
            if !self.scene_graph.contains(&id) {
                return ValidationResult::error(
                    "OBJECT_NOT_FOUND",
                    format!("scene object not found: {raw}"),
                );
            }
            ids.push(id);
        }
        selection.set_objects(ids);
        match selection.validate_against(&self.scene_graph) {
            Ok(()) => ValidationResult::valid(),
            Err(err) => ValidationResult::error("INVALID_SELECTION", err.to_string()),
        }
    }

    fn set_selection(&mut self, payload: &SelectionSetPayload) -> Result<(), CommandError> {
        let ids = payload
            .object_ids
            .iter()
            .map(|id| SceneId::new(id.clone()).map_err(|e| CommandError::Validation(e.to_string())))
            .collect::<Result<Vec<_>, _>>()?;
        let mut selection = SceneSelection::default();
        selection.set_objects(ids);
        selection
            .validate_against(&self.scene_graph)
            .map_err(|e| CommandError::Validation(e.to_string()))?;
        self.scene_selection = selection;
        self.scene_graph.selection = self.scene_selection.clone();
        Ok(())
    }

    fn clear_selection(&mut self) -> Result<(), CommandError> {
        self.scene_selection.clear();
        self.scene_graph.selection.clear();
        Ok(())
    }

    fn validate_avatar_equip_asset(&self, payload: &AvatarEquipAssetPayload) -> ValidationResult {
        if !matches!(payload.avatar_id.as_str(), "current" | "avatar_001") {
            return ValidationResult::error("UNKNOWN_AVATAR", "unknown avatar id");
        }
        let Some(meta) = self
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.find(&payload.asset_id).ok().flatten())
        else {
            return ValidationResult::error("ASSET_NOT_FOUND", "asset not found");
        };
        let Some(slot) = Slot::from_asset_category(meta.category) else {
            return ValidationResult::error("NOT_EQUIPPABLE", "asset category is not equippable");
        };
        if slot != payload.slot {
            return ValidationResult::error(
                "SLOT_MISMATCH",
                format!(
                    "asset belongs to slot {}, not {}",
                    slot.label(),
                    payload.slot.label()
                ),
            );
        }
        if slot == Slot::Body {
            return ValidationResult::valid();
        }
        match self.validate_wearable(&meta) {
            Ok(_) => ValidationResult::valid(),
            Err(err) => ValidationResult::error("INCOMPATIBLE_ASSET", err),
        }
    }

    fn equip_asset(&mut self, payload: &AvatarEquipAssetPayload) -> Result<(), CommandError> {
        self.load_asset_by_id(&payload.asset_id);
        if let Some(err) = self.panel_status.last_error.clone() {
            let failed = err.starts_with("Load failed")
                || err.contains("not in catalog")
                || err.starts_with("Incompatible")
                || err.contains("declares a skeleton")
                || err.contains("isn't equippable");
            if failed {
                return Err(CommandError::Runtime(err));
            }
        }
        Ok(())
    }

    fn validate_material_set_color(&self, payload: &MaterialSetColorPayload) -> ValidationResult {
        let in_range = payload
            .color_srgb
            .iter()
            .all(|c| c.is_finite() && (0.0..=1.0).contains(c));
        if !in_range {
            return ValidationResult::error("COLOR_OUT_OF_RANGE", "color must be finite 0..=1");
        }
        match &payload.target {
            MaterialTarget::AvatarSlot { avatar_id, slot } => {
                if !matches!(avatar_id.as_str(), "current" | "avatar_001") {
                    return ValidationResult::error("UNKNOWN_AVATAR", "unknown avatar id");
                }
                let Some(rt) = self.equipped_slots.get(slot) else {
                    return ValidationResult::error("SLOT_EMPTY", "slot is not equipped");
                };
                if rt.supports_color {
                    ValidationResult::valid()
                } else {
                    ValidationResult::error("COLOR_LOCKED", "slot does not support color edits")
                }
            }
        }
    }

    fn set_material_color(
        &mut self,
        payload: &MaterialSetColorPayload,
    ) -> Result<(), CommandError> {
        match payload.target {
            MaterialTarget::AvatarSlot { slot, .. } => {
                self.apply_slot_color(slot, payload.color_srgb);
                Ok(())
            }
        }
    }

    fn validate_scene_set_visible(
        &self,
        payload: &commands::SceneSetVisiblePayload,
    ) -> ValidationResult {
        if payload.object_id.trim().is_empty() {
            return ValidationResult::error("EMPTY_OBJECT_ID", "object id is empty");
        }
        let Ok(id) = SceneId::new(payload.object_id.clone()) else {
            return ValidationResult::error(
                "INVALID_OBJECT_ID",
                format!("invalid scene object id: {}", payload.object_id),
            );
        };
        if !self.scene_graph.contains(&id) {
            return ValidationResult::error(
                "OBJECT_NOT_FOUND",
                format!("scene object not found: {}", payload.object_id),
            );
        }
        ValidationResult::valid()
    }

    fn scene_set_visible(
        &mut self,
        payload: &commands::SceneSetVisiblePayload,
    ) -> Result<(), CommandError> {
        SceneId::new(payload.object_id.clone())
            .map_err(|e| CommandError::Validation(e.to_string()))?;
        self.set_object_visible_override(&payload.object_id, payload.visible);
        Ok(())
    }

    fn validate_scene_set_locked(
        &self,
        payload: &commands::SceneSetLockedPayload,
    ) -> ValidationResult {
        if payload.object_id.trim().is_empty() {
            return ValidationResult::error("EMPTY_OBJECT_ID", "object id is empty");
        }
        let Ok(id) = SceneId::new(payload.object_id.clone()) else {
            return ValidationResult::error(
                "INVALID_OBJECT_ID",
                format!("invalid scene object id: {}", payload.object_id),
            );
        };
        if !self.scene_graph.contains(&id) {
            return ValidationResult::error(
                "OBJECT_NOT_FOUND",
                format!("scene object not found: {}", payload.object_id),
            );
        }
        ValidationResult::valid()
    }

    fn scene_set_locked(
        &mut self,
        payload: &commands::SceneSetLockedPayload,
    ) -> Result<(), CommandError> {
        SceneId::new(payload.object_id.clone())
            .map_err(|e| CommandError::Validation(e.to_string()))?;
        self.set_object_locked_override(&payload.object_id, payload.locked);
        Ok(())
    }

    fn validate_transform_set_translation(
        &self,
        payload: &commands::TransformSetTranslationPayload,
    ) -> ValidationResult {
        let Ok(id) = SceneId::new(payload.object_id.clone()) else {
            return ValidationResult::error("INVALID_OBJECT_ID", "invalid object id");
        };
        let Some(object) = self.scene_graph.get_object(&id) else {
            return ValidationResult::error("OBJECT_NOT_FOUND", "scene object not found");
        };
        if object.locked {
            return ValidationResult::error("OBJECT_LOCKED", "object is locked");
        }
        if self
            .bone_metadata(&payload.object_id)
            .is_some_and(|meta| meta.translation_locked)
        {
            return ValidationResult::error("TRANSLATION_LOCKED", "bone translation is locked");
        }
        if payload.translation.iter().all(|value| value.is_finite()) {
            ValidationResult::valid()
        } else {
            ValidationResult::error("INVALID_TRANSLATION", "translation must be finite")
        }
    }

    fn transform_set_translation(
        &mut self,
        payload: &commands::TransformSetTranslationPayload,
    ) -> Result<(), CommandError> {
        self.set_object_translation_override(&payload.object_id, payload.translation);
        if payload.object_id.starts_with("bone_") {
            self.invalidate_pose_cache();
        }
        Ok(())
    }

    fn validate_transform_set_rotation(
        &self,
        payload: &commands::TransformSetRotationPayload,
    ) -> ValidationResult {
        let Ok(id) = SceneId::new(payload.object_id.clone()) else {
            return ValidationResult::error("INVALID_OBJECT_ID", "invalid object id");
        };
        let Some(object) = self.scene_graph.get_object(&id) else {
            return ValidationResult::error("OBJECT_NOT_FOUND", "scene object not found");
        };
        if object.locked {
            return ValidationResult::error("OBJECT_LOCKED", "object is locked");
        }
        if self
            .bone_metadata(&payload.object_id)
            .is_some_and(|meta| meta.rotation_locked)
        {
            return ValidationResult::error("ROTATION_LOCKED", "bone rotation is locked");
        }
        if !payload.rotation.iter().all(|value| value.is_finite()) {
            return ValidationResult::error("INVALID_ROTATION", "rotation must be finite");
        }
        let length = payload
            .rotation
            .iter()
            .map(|value| value * value)
            .sum::<f32>()
            .sqrt();
        if (length - 1.0).abs() > 1e-3 {
            ValidationResult::error("NON_UNIT_ROTATION", "rotation must be unit length")
        } else {
            ValidationResult::valid()
        }
    }

    fn transform_set_rotation(
        &mut self,
        payload: &commands::TransformSetRotationPayload,
    ) -> Result<(), CommandError> {
        self.set_object_rotation_override(&payload.object_id, payload.rotation);
        if payload.object_id.starts_with("bone_") {
            self.invalidate_pose_cache();
        }
        Ok(())
    }

    fn validate_transform_set_scale(
        &self,
        payload: &commands::TransformSetScalePayload,
    ) -> ValidationResult {
        let Ok(id) = SceneId::new(payload.object_id.clone()) else {
            return ValidationResult::error("INVALID_OBJECT_ID", "invalid object id");
        };
        let Some(object) = self.scene_graph.get_object(&id) else {
            return ValidationResult::error("OBJECT_NOT_FOUND", "scene object not found");
        };
        if object.locked {
            return ValidationResult::error("OBJECT_LOCKED", "object is locked");
        }
        if self
            .bone_metadata(&payload.object_id)
            .is_some_and(|meta| meta.scale_locked)
        {
            return ValidationResult::error("SCALE_LOCKED", "bone scale is locked");
        }
        if payload
            .scale
            .iter()
            .all(|value| value.is_finite() && *value > 0.0)
        {
            ValidationResult::valid()
        } else {
            ValidationResult::error("INVALID_SCALE", "scale must be finite and positive")
        }
    }

    fn transform_set_scale(
        &mut self,
        payload: &commands::TransformSetScalePayload,
    ) -> Result<(), CommandError> {
        self.set_object_scale_override(&payload.object_id, payload.scale);
        if payload.object_id.starts_with("bone_") {
            self.invalidate_pose_cache();
        }
        Ok(())
    }

    fn validate_transform_apply_delta(
        &self,
        payload: &commands::TransformApplyDeltaPayload,
    ) -> ValidationResult {
        let Ok(id) = SceneId::new(payload.object_id.clone()) else {
            return ValidationResult::error("INVALID_OBJECT_ID", "invalid object id");
        };
        let Some(object) = self.scene_graph.get_object(&id) else {
            return ValidationResult::error("OBJECT_NOT_FOUND", "scene object not found");
        };
        if object.locked {
            return ValidationResult::error("OBJECT_LOCKED", "object is locked");
        }
        if payload.delta_translation.is_some()
            && self
                .bone_metadata(&payload.object_id)
                .is_some_and(|meta| meta.translation_locked)
        {
            return ValidationResult::error("TRANSLATION_LOCKED", "bone translation is locked");
        }
        if let Some(translation) = payload.delta_translation {
            if !translation.iter().all(|value| value.is_finite()) {
                return ValidationResult::error(
                    "INVALID_TRANSLATION",
                    "delta translation must be finite",
                );
            }
        }
        if payload.delta_rotation_quat.is_some()
            && self
                .bone_metadata(&payload.object_id)
                .is_some_and(|meta| meta.rotation_locked)
        {
            return ValidationResult::error("ROTATION_LOCKED", "bone rotation is locked");
        }
        if let Some(rotation) = payload.delta_rotation_quat {
            if !rotation.iter().all(|value| value.is_finite()) {
                return ValidationResult::error(
                    "INVALID_ROTATION",
                    "delta rotation must be finite",
                );
            }
            let length = rotation
                .iter()
                .map(|value| value * value)
                .sum::<f32>()
                .sqrt();
            if (length - 1.0).abs() > 1e-3 {
                return ValidationResult::error(
                    "NON_UNIT_ROTATION",
                    "delta rotation must be unit length",
                );
            }
        }
        if payload.delta_scale.is_some()
            && self
                .bone_metadata(&payload.object_id)
                .is_some_and(|meta| meta.scale_locked)
        {
            return ValidationResult::error("SCALE_LOCKED", "bone scale is locked");
        }
        if let Some(scale) = payload.delta_scale {
            if !scale.iter().all(|value| value.is_finite()) {
                return ValidationResult::error("INVALID_SCALE", "delta scale must be finite");
            }
        }
        ValidationResult::valid()
    }

    fn transform_apply_delta(
        &mut self,
        payload: &commands::TransformApplyDeltaPayload,
    ) -> Result<(), CommandError> {
        let current = self
            .scene_graph
            .get_object(
                &SceneId::new(payload.object_id.clone())
                    .map_err(|e| CommandError::Validation(e.to_string()))?,
            )
            .map(|object| object.transform)
            .ok_or_else(|| CommandError::Validation("scene object not found".to_string()))?;
        if let Some(delta) = payload.delta_translation {
            let next = [
                current.translation[0] + delta[0],
                current.translation[1] + delta[1],
                current.translation[2] + delta[2],
            ];
            self.set_object_translation_override(&payload.object_id, next);
        }
        if let Some(delta) = payload.delta_rotation_quat {
            let next = (Quat::from_array(delta) * Quat::from_array(current.rotation))
                .normalize()
                .to_array();
            self.set_object_rotation_override(&payload.object_id, next);
        }
        if let Some(delta) = payload.delta_scale {
            let next = [
                (current.scale[0] + delta[0]).max(0.001),
                (current.scale[1] + delta[1]).max(0.001),
                (current.scale[2] + delta[2]).max(0.001),
            ];
            self.set_object_scale_override(&payload.object_id, next);
        }
        if payload.object_id.starts_with("bone_") {
            self.invalidate_pose_cache();
        }
        Ok(())
    }

    fn validate_transform_reset(
        &self,
        payload: &commands::TransformResetPayload,
    ) -> ValidationResult {
        let Ok(id) = SceneId::new(payload.object_id.clone()) else {
            return ValidationResult::error("INVALID_OBJECT_ID", "invalid object id");
        };
        if self.scene_graph.contains(&id) {
            ValidationResult::valid()
        } else {
            ValidationResult::error("OBJECT_NOT_FOUND", "scene object not found")
        }
    }

    fn transform_reset(
        &mut self,
        payload: &commands::TransformResetPayload,
    ) -> Result<(), CommandError> {
        self.clear_object_transform_override(&payload.object_id);
        if payload.object_id.starts_with("bone_") {
            self.invalidate_pose_cache();
        }
        Ok(())
    }

    fn validate_skeleton_set_bone_display_name(
        &self,
        payload: &commands::SkeletonSetBoneDisplayNamePayload,
    ) -> ValidationResult {
        let Ok(id) = SceneId::new(payload.bone_id.clone()) else {
            return ValidationResult::error("INVALID_BONE_ID", "invalid bone id");
        };
        let Some(object) = self.scene_graph.get_object(&id) else {
            return ValidationResult::error("BONE_NOT_FOUND", "bone not found");
        };
        if object.kind != SceneObjectKind::Bone {
            return ValidationResult::error("NOT_A_BONE", "target object is not a bone");
        }
        ValidationResult::valid()
    }

    fn skeleton_set_bone_display_name(
        &mut self,
        payload: &commands::SkeletonSetBoneDisplayNamePayload,
    ) -> Result<(), CommandError> {
        let entry = self
            .bone_metadata
            .entry(payload.bone_id.clone())
            .or_default();
        let trimmed = payload.name.trim();
        entry.display_name = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        if entry == &BoneRigMetadata::default() {
            self.bone_metadata.remove(&payload.bone_id);
        }
        Ok(())
    }

    fn validate_skeleton_set_bone_lock_flags(
        &self,
        payload: &commands::SkeletonSetBoneLockFlagsPayload,
    ) -> ValidationResult {
        let Ok(id) = SceneId::new(payload.bone_id.clone()) else {
            return ValidationResult::error("INVALID_BONE_ID", "invalid bone id");
        };
        let Some(object) = self.scene_graph.get_object(&id) else {
            return ValidationResult::error("BONE_NOT_FOUND", "bone not found");
        };
        if object.kind == SceneObjectKind::Bone {
            ValidationResult::valid()
        } else {
            ValidationResult::error("NOT_A_BONE", "target object is not a bone")
        }
    }

    fn skeleton_set_bone_lock_flags(
        &mut self,
        payload: &commands::SkeletonSetBoneLockFlagsPayload,
    ) -> Result<(), CommandError> {
        let entry = self
            .bone_metadata
            .entry(payload.bone_id.clone())
            .or_default();
        entry.translation_locked = payload.translation_locked;
        entry.rotation_locked = payload.rotation_locked;
        entry.scale_locked = payload.scale_locked;
        if entry == &BoneRigMetadata::default() {
            self.bone_metadata.remove(&payload.bone_id);
        }
        Ok(())
    }

    fn validate_skeleton_set_bone_mirror(
        &self,
        payload: &commands::SkeletonSetBoneMirrorPayload,
    ) -> ValidationResult {
        let Ok(id) = SceneId::new(payload.bone_id.clone()) else {
            return ValidationResult::error("INVALID_BONE_ID", "invalid bone id");
        };
        let Some(object) = self.scene_graph.get_object(&id) else {
            return ValidationResult::error("BONE_NOT_FOUND", "bone not found");
        };
        if object.kind != SceneObjectKind::Bone {
            return ValidationResult::error("NOT_A_BONE", "target object is not a bone");
        }
        if let Some(mirror_bone_id) = payload.mirror_bone_id.as_ref() {
            let Ok(mirror_id) = SceneId::new(mirror_bone_id.clone()) else {
                return ValidationResult::error("INVALID_MIRROR_BONE", "invalid mirror bone id");
            };
            let Some(mirror) = self.scene_graph.get_object(&mirror_id) else {
                return ValidationResult::error("MIRROR_BONE_NOT_FOUND", "mirror bone not found");
            };
            if mirror.kind != SceneObjectKind::Bone {
                return ValidationResult::error("MIRROR_NOT_A_BONE", "mirror target is not a bone");
            }
            if payload.bone_id == *mirror_bone_id {
                return ValidationResult::error("SELF_MIRROR", "bone cannot mirror itself");
            }
        }
        ValidationResult::valid()
    }

    fn skeleton_set_bone_mirror(
        &mut self,
        payload: &commands::SkeletonSetBoneMirrorPayload,
    ) -> Result<(), CommandError> {
        let entry = self
            .bone_metadata
            .entry(payload.bone_id.clone())
            .or_default();
        entry.mirror_bone_id = payload.mirror_bone_id.clone();
        if entry == &BoneRigMetadata::default() {
            self.bone_metadata.remove(&payload.bone_id);
        }
        Ok(())
    }

    fn validate_skeleton_add_attachment_point(
        &self,
        payload: &commands::SkeletonAddAttachmentPointPayload,
    ) -> ValidationResult {
        let Ok(id) = SceneId::new(payload.id.clone()) else {
            return ValidationResult::error("INVALID_ATTACHMENT_ID", "invalid attachment id");
        };
        if self.scene_graph.contains(&id) || self.attachment_points.contains_key(&payload.id) {
            return ValidationResult::error(
                "DUPLICATE_ATTACHMENT_ID",
                "attachment id already exists",
            );
        }
        let Ok(bone_id) = SceneId::new(payload.bone_id.clone()) else {
            return ValidationResult::error("INVALID_BONE_ID", "invalid bone id");
        };
        let Some(bone) = self.scene_graph.get_object(&bone_id) else {
            return ValidationResult::error("BONE_NOT_FOUND", "bone not found");
        };
        if bone.kind != SceneObjectKind::Bone {
            return ValidationResult::error("NOT_A_BONE", "attachment parent must be a bone");
        }
        if payload.name.trim().is_empty() {
            return ValidationResult::error("EMPTY_ATTACHMENT_NAME", "attachment name is required");
        }
        if payload.compatible_slots.is_empty() {
            return ValidationResult::error(
                "EMPTY_COMPATIBLE_SLOTS",
                "attachment needs at least one slot",
            );
        }
        if !payload.local_translation.iter().all(|v| v.is_finite())
            || !payload.local_rotation.iter().all(|v| v.is_finite())
            || !payload
                .local_scale
                .iter()
                .all(|v| v.is_finite() && *v > 0.0)
        {
            return ValidationResult::error(
                "INVALID_ATTACHMENT_TRANSFORM",
                "attachment transform must be finite and scale positive",
            );
        }
        ValidationResult::valid()
    }

    fn skeleton_add_attachment_point(
        &mut self,
        payload: &commands::SkeletonAddAttachmentPointPayload,
    ) -> Result<(), CommandError> {
        self.attachment_points.insert(
            payload.id.clone(),
            AttachmentPointRuntime {
                id: payload.id.clone(),
                bone_id: payload.bone_id.clone(),
                name: payload.name.clone(),
                local_transform: scene::SceneTransform {
                    translation: payload.local_translation,
                    rotation: payload.local_rotation,
                    scale: payload.local_scale,
                },
                compatible_slots: payload.compatible_slots.clone(),
            },
        );
        Ok(())
    }

    fn validate_skeleton_remove_attachment_point(
        &self,
        payload: &commands::SkeletonRemoveAttachmentPointPayload,
    ) -> ValidationResult {
        if self.attachment_points.contains_key(&payload.attachment_id) {
            ValidationResult::valid()
        } else {
            ValidationResult::error("ATTACHMENT_NOT_FOUND", "attachment point not found")
        }
    }

    fn skeleton_remove_attachment_point(
        &mut self,
        payload: &commands::SkeletonRemoveAttachmentPointPayload,
    ) -> Result<(), CommandError> {
        self.attachment_points.remove(&payload.attachment_id);
        self.object_overrides.remove(&payload.attachment_id);
        Ok(())
    }

    fn validate_skeleton_set_attachment_point(
        &self,
        payload: &commands::SkeletonSetAttachmentPointPayload,
    ) -> ValidationResult {
        if !self.attachment_points.contains_key(&payload.attachment_id) {
            return ValidationResult::error("ATTACHMENT_NOT_FOUND", "attachment point not found");
        }
        let Ok(bone_id) = SceneId::new(payload.bone_id.clone()) else {
            return ValidationResult::error("INVALID_BONE_ID", "invalid bone id");
        };
        let Some(bone) = self.scene_graph.get_object(&bone_id) else {
            return ValidationResult::error("BONE_NOT_FOUND", "bone not found");
        };
        if bone.kind != SceneObjectKind::Bone {
            return ValidationResult::error("NOT_A_BONE", "attachment parent must be a bone");
        }
        if payload.name.trim().is_empty() {
            return ValidationResult::error("EMPTY_ATTACHMENT_NAME", "attachment name is required");
        }
        if payload.compatible_slots.is_empty() {
            return ValidationResult::error(
                "EMPTY_COMPATIBLE_SLOTS",
                "attachment needs at least one slot",
            );
        }
        if !payload.local_translation.iter().all(|v| v.is_finite())
            || !payload.local_rotation.iter().all(|v| v.is_finite())
            || !payload
                .local_scale
                .iter()
                .all(|v| v.is_finite() && *v > 0.0)
        {
            return ValidationResult::error(
                "INVALID_ATTACHMENT_TRANSFORM",
                "attachment transform must be finite and scale positive",
            );
        }
        ValidationResult::valid()
    }

    fn skeleton_set_attachment_point(
        &mut self,
        payload: &commands::SkeletonSetAttachmentPointPayload,
    ) -> Result<(), CommandError> {
        if let Some(attachment) = self.attachment_points.get_mut(&payload.attachment_id) {
            attachment.bone_id = payload.bone_id.clone();
            attachment.name = payload.name.clone();
            attachment.local_transform = scene::SceneTransform {
                translation: payload.local_translation,
                rotation: payload.local_rotation,
                scale: payload.local_scale,
            };
            attachment.compatible_slots = payload.compatible_slots.clone();
        }
        Ok(())
    }

    fn validate_pose_apply(&self, payload: &PoseApplyPayload) -> ValidationResult {
        if payload.pose_id.trim().is_empty() {
            return ValidationResult::error("EMPTY_POSE_ID", "pose id is empty");
        }
        if self.saved_poses.iter().any(|p| p.id == payload.pose_id) {
            ValidationResult::valid()
        } else {
            ValidationResult::error("POSE_NOT_FOUND", "pose not found")
        }
    }

    fn pose_apply(&mut self, payload: &PoseApplyPayload) -> Result<(), CommandError> {
        let Some(pose) = self
            .saved_poses
            .iter()
            .find(|p| p.id == payload.pose_id)
            .cloned()
        else {
            return Err(CommandError::Validation("POSE_NOT_FOUND".into()));
        };
        for (bone_id, entry) in &pose.bone_overrides {
            let ov = self.object_overrides.entry(bone_id.clone()).or_default();
            ov.translation = entry.translation;
            ov.rotation = entry.rotation;
            ov.scale = entry.scale;
        }
        self.active_pose_id = Some(payload.pose_id.clone());
        self.invalidate_pose_cache();
        Ok(())
    }

    fn validate_pose_reset(&self, _payload: &PoseResetPayload) -> ValidationResult {
        ValidationResult::valid()
    }

    fn pose_reset(&mut self, _payload: &PoseResetPayload) -> Result<(), CommandError> {
        for (id, ov) in &mut self.object_overrides {
            if id.starts_with("bone_") {
                ov.translation = None;
                ov.rotation = None;
                ov.scale = None;
            }
        }
        self.object_overrides.retain(|_, v| !v.is_empty());
        self.active_pose_id = None;
        self.invalidate_pose_cache();
        Ok(())
    }

    fn validate_animation_create_clip(
        &self,
        payload: &AnimationCreateClipPayload,
    ) -> ValidationResult {
        if payload.name.trim().is_empty() {
            return ValidationResult::error("EMPTY_NAME", "clip name is empty");
        }
        if payload.fps == 0 || payload.fps > 120 {
            return ValidationResult::error("INVALID_FPS", "fps must be 1–120");
        }
        if payload.duration_frames == 0 || payload.duration_frames > 3600 {
            return ValidationResult::error("INVALID_DURATION", "duration_frames must be 1–3600");
        }
        ValidationResult::valid()
    }

    fn animation_create_clip(
        &mut self,
        payload: &AnimationCreateClipPayload,
    ) -> Result<(), CommandError> {
        let id = format!(
            "clip_{}_{}",
            stable_token(&payload.name),
            timestamp_millis()
        );
        let clip = SavedClip {
            id: id.clone(),
            name: payload.name.clone(),
            fps: payload.fps,
            duration_frames: payload.duration_frames,
            looping: payload.looping,
            tracks: Vec::new(),
        };
        let clips_dir = self.paths.user_data.join("clips");
        if let Err(e) = clip_io::save_clip(&clips_dir, &clip) {
            return Err(CommandError::Runtime(format!("save clip: {e}")));
        }
        self.saved_clips.push(clip);
        self.saved_clips.sort_by(|a, b| a.name.cmp(&b.name));
        self.active_clip_id = Some(id);
        self.recompute_authored_playback_clip();
        Ok(())
    }

    fn validate_animation_delete_clip(
        &self,
        payload: &AnimationDeleteClipPayload,
    ) -> ValidationResult {
        if payload.clip_id.trim().is_empty() {
            return ValidationResult::error("EMPTY_CLIP_ID", "clip id is empty");
        }
        if self.saved_clips.iter().any(|c| c.id == payload.clip_id) {
            ValidationResult::valid()
        } else {
            ValidationResult::error("CLIP_NOT_FOUND", "clip not found")
        }
    }

    fn animation_delete_clip(
        &mut self,
        payload: &AnimationDeleteClipPayload,
    ) -> Result<(), CommandError> {
        let clips_dir = self.paths.user_data.join("clips");
        if let Err(e) = clip_io::delete_clip(&clips_dir, &payload.clip_id) {
            return Err(CommandError::Runtime(format!("delete clip: {e}")));
        }
        self.saved_clips.retain(|c| c.id != payload.clip_id);
        if self.active_clip_id.as_deref() == Some(&payload.clip_id) {
            self.active_clip_id = None;
            self.authored_playback_clip = None;
        }
        Ok(())
    }

    fn validate_animation_set_active_clip(
        &self,
        payload: &AnimationSetActiveClipPayload,
    ) -> ValidationResult {
        if self.saved_clips.iter().any(|c| c.id == payload.clip_id) {
            ValidationResult::valid()
        } else {
            ValidationResult::error("CLIP_NOT_FOUND", "clip not found")
        }
    }

    fn animation_set_active_clip(
        &mut self,
        payload: &AnimationSetActiveClipPayload,
    ) -> Result<(), CommandError> {
        self.active_clip_id = Some(payload.clip_id.clone());
        self.recompute_authored_playback_clip();
        if let Some(player) = self.animation_player.as_mut() {
            player.time = 0.0;
        }
        self.invalidate_pose_cache();
        Ok(())
    }

    fn validate_animation_insert_keyframe(
        &self,
        payload: &AnimationInsertKeyframePayload,
    ) -> ValidationResult {
        if payload.clip_id.trim().is_empty() || payload.bone_id.trim().is_empty() {
            return ValidationResult::error("EMPTY_ID", "clip_id and bone_id are required");
        }
        let Some(clip) = self.saved_clips.iter().find(|c| c.id == payload.clip_id) else {
            return ValidationResult::error("CLIP_NOT_FOUND", "clip not found");
        };
        if payload.frame > clip.duration_frames {
            return ValidationResult::error("FRAME_OUT_OF_RANGE", "frame exceeds duration");
        }
        ValidationResult::valid()
    }

    fn animation_insert_keyframe(
        &mut self,
        payload: &AnimationInsertKeyframePayload,
    ) -> Result<(), CommandError> {
        let Some(clip) = self
            .saved_clips
            .iter_mut()
            .find(|c| c.id == payload.clip_id)
        else {
            return Err(CommandError::Validation("CLIP_NOT_FOUND".into()));
        };
        let track = clip
            .tracks
            .iter_mut()
            .find(|t| t.bone_id == payload.bone_id);
        let kf = clip_io::ClipKeyframe {
            frame: payload.frame,
            translation: payload.translation,
            rotation: payload.rotation,
            scale: payload.scale,
        };
        if let Some(track) = track {
            if let Some(existing) = track
                .keyframes
                .iter_mut()
                .find(|k| k.frame == payload.frame)
            {
                *existing = kf;
            } else {
                track.keyframes.push(kf);
                track.keyframes.sort_by_key(|k| k.frame);
            }
        } else {
            clip.tracks.push(clip_io::ClipTrack {
                bone_id: payload.bone_id.clone(),
                keyframes: vec![kf],
            });
        }
        let clips_dir = self.paths.user_data.join("clips");
        let clip_clone = clip.clone();
        if let Err(e) = clip_io::save_clip(&clips_dir, &clip_clone) {
            warn!(error = %e, "insert_keyframe: save_clip failed");
        }
        self.recompute_authored_playback_clip();
        self.invalidate_pose_cache();
        Ok(())
    }

    fn validate_animation_delete_keyframe(
        &self,
        payload: &AnimationDeleteKeyframePayload,
    ) -> ValidationResult {
        if payload.clip_id.trim().is_empty() || payload.bone_id.trim().is_empty() {
            return ValidationResult::error("EMPTY_ID", "clip_id and bone_id are required");
        }
        let Some(clip) = self.saved_clips.iter().find(|c| c.id == payload.clip_id) else {
            return ValidationResult::error("CLIP_NOT_FOUND", "clip not found");
        };
        let exists = clip
            .tracks
            .iter()
            .find(|t| t.bone_id == payload.bone_id)
            .is_some_and(|t| t.keyframes.iter().any(|k| k.frame == payload.frame));
        if exists {
            ValidationResult::valid()
        } else {
            ValidationResult::error("KEYFRAME_NOT_FOUND", "keyframe not found")
        }
    }

    fn animation_delete_keyframe(
        &mut self,
        payload: &AnimationDeleteKeyframePayload,
    ) -> Result<(), CommandError> {
        let Some(clip) = self
            .saved_clips
            .iter_mut()
            .find(|c| c.id == payload.clip_id)
        else {
            return Err(CommandError::Validation("CLIP_NOT_FOUND".into()));
        };
        if let Some(track) = clip
            .tracks
            .iter_mut()
            .find(|t| t.bone_id == payload.bone_id)
        {
            track.keyframes.retain(|k| k.frame != payload.frame);
        }
        let clips_dir = self.paths.user_data.join("clips");
        let clip_clone = clip.clone();
        if let Err(e) = clip_io::save_clip(&clips_dir, &clip_clone) {
            warn!(error = %e, "delete_keyframe: save_clip failed");
        }
        self.recompute_authored_playback_clip();
        self.invalidate_pose_cache();
        Ok(())
    }

    fn validate_expression_apply_preset(
        &self,
        payload: &ExpressionApplyPresetPayload,
    ) -> ValidationResult {
        const VALID: &[&str] = &["neutral", "happy", "sad", "surprised", "angry"];
        if VALID.contains(&payload.preset.as_str()) {
            ValidationResult::valid()
        } else {
            ValidationResult::error("UNKNOWN_PRESET", "unknown expression preset")
        }
    }

    fn expression_apply_preset(
        &mut self,
        payload: &ExpressionApplyPresetPayload,
    ) -> Result<(), CommandError> {
        let expr = match payload.preset.as_str() {
            "neutral" => Expression::Neutral,
            "happy" => Expression::Happy,
            "sad" => Expression::Sad,
            "surprised" => Expression::Surprised,
            "angry" => Expression::Angry,
            _ => return Err(CommandError::Validation("UNKNOWN_PRESET".into())),
        };
        self.avatar.expression = expr;
        self.panel_status.current_expression = expr;
        self.reblend_face_texture();
        Ok(())
    }

    fn validate_expression_set_blend_weight(
        &self,
        payload: &ExpressionSetBlendWeightPayload,
    ) -> ValidationResult {
        if payload.weight.is_finite() && (0.0..=1.0).contains(&payload.weight) {
            ValidationResult::valid()
        } else {
            ValidationResult::error("INVALID_WEIGHT", "weight must be finite 0..=1")
        }
    }

    fn expression_set_blend_weight(
        &mut self,
        payload: &ExpressionSetBlendWeightPayload,
    ) -> Result<(), CommandError> {
        self.expression_blend_weight = payload.weight;
        self.reblend_face_texture();
        Ok(())
    }

    // ── Stage 36 mesh edit ──────────────────────────────────────────────────────

    fn validate_mesh_move_vertex(&self, payload: &MeshMoveVertexPayload) -> ValidationResult {
        if !payload.new_position.iter().all(|c| c.is_finite()) {
            return ValidationResult::error("INVALID_POSITION", "vertex position must be finite");
        }
        if (payload.vertex_index as usize) >= self.editable_mesh.positions.len() {
            return ValidationResult::error(
                "VERTEX_OUT_OF_RANGE",
                "vertex_index out of range for the loaded mesh",
            );
        }
        ValidationResult::valid()
    }

    fn mesh_move_vertex(&mut self, payload: &MeshMoveVertexPayload) -> Result<(), CommandError> {
        if !self
            .editable_mesh
            .move_vertex(payload.vertex_index, payload.new_position)
        {
            return Err(CommandError::Runtime(
                "vertex_index out of range".to_string(),
            ));
        }
        self.mesh_edits_applied += 1;
        self.upload_editable_mesh_positions();
        Ok(())
    }

    fn validate_mesh_move_vertices(&self, payload: &MeshMoveVerticesPayload) -> ValidationResult {
        if payload.indices.len() != payload.new_positions.len() {
            return ValidationResult::error("LEN_MISMATCH", "indices/positions length differ");
        }
        let n = self.editable_mesh.positions.len() as u32;
        if payload.indices.iter().any(|&i| i >= n) {
            return ValidationResult::error("VERTEX_OUT_OF_RANGE", "vertex index out of range");
        }
        if !payload
            .new_positions
            .iter()
            .all(|p| p.iter().all(|c| c.is_finite()))
        {
            return ValidationResult::error("NON_FINITE", "vertex position not finite");
        }
        ValidationResult::valid()
    }

    fn mesh_move_vertices(
        &mut self,
        payload: &MeshMoveVerticesPayload,
    ) -> Result<(), CommandError> {
        for (&idx, &pos) in payload.indices.iter().zip(&payload.new_positions) {
            self.editable_mesh.move_vertex(idx, pos);
        }
        self.mesh_edits_applied += 1;
        self.upload_editable_mesh_positions();
        Ok(())
    }

    fn validate_mesh_generate(&self, payload: &MeshGeneratePayload) -> ValidationResult {
        if payload.positions.is_empty() {
            return ValidationResult::error("EMPTY_MESH", "generated mesh has no vertices");
        }
        if payload.indices.is_empty() || !payload.indices.len().is_multiple_of(3) {
            return ValidationResult::error("BAD_INDICES", "indices must be a multiple of 3");
        }
        let n = payload.positions.len() as u32;
        if payload.indices.iter().any(|&i| i >= n) {
            return ValidationResult::error("INDEX_RANGE", "index out of vertex range");
        }
        ValidationResult::valid()
    }

    fn mesh_generate(&mut self, payload: &MeshGeneratePayload) -> Result<(), CommandError> {
        let label = if payload.summary.is_empty() {
            "AI-generated mesh".to_string()
        } else {
            payload.summary.clone()
        };
        self.install_generated_mesh(&payload.positions, &payload.indices, label);
        Ok(())
    }

    // ── AI sculpt (mesh.sculpt_region) ─────────────────────────────────────────

    fn validate_mesh_sculpt_region(&self, payload: &MeshSculptRegionPayload) -> ValidationResult {
        let basics = payload.basic_validation();
        if !basics.valid {
            return basics;
        }
        if self.editable_mesh.positions.is_empty() {
            return ValidationResult::error("NO_MESH", "no editable mesh loaded");
        }
        if payload.is_identity() {
            return ValidationResult::error(
                "IDENTITY_EDIT",
                "translation is zero and scale is 1.0 — the sculpt would change nothing",
            );
        }
        match self.resolve_sculpt_region(payload) {
            Ok(_) => ValidationResult::valid(),
            Err(e) => ValidationResult::error("REGION_UNRESOLVED", e),
        }
    }

    fn mesh_sculpt_region(
        &mut self,
        payload: &MeshSculptRegionPayload,
    ) -> Result<(), CommandError> {
        let (center, radius) = self
            .resolve_sculpt_region(payload)
            .map_err(CommandError::Runtime)?;
        let moves = crate::mesh_edit::transform_region(
            &self.editable_mesh.positions,
            center,
            radius,
            payload.translation,
            payload.scale,
        );
        if moves.is_empty() {
            return Err(CommandError::Runtime(
                "sculpt region contains no vertices".to_string(),
            ));
        }
        for (idx, pos) in moves {
            self.editable_mesh.move_vertex(idx, pos);
        }
        self.mesh_edits_applied += 1;
        self.upload_editable_mesh_positions();
        Ok(())
    }

    // ── Rigid parts (app_parts.rs) ─────────────────────────────────────────────

    fn validate_part_place(&self, payload: &commands::PartPlacePayload) -> ValidationResult {
        self.check_part_place(payload)
    }

    fn part_place(&mut self, payload: &commands::PartPlacePayload) -> Result<(), CommandError> {
        self.apply_part_place(payload)
    }

    fn validate_part_reset(&self, payload: &commands::PartResetPayload) -> ValidationResult {
        self.check_part_reset(payload)
    }

    fn part_reset(&mut self, payload: &commands::PartResetPayload) -> Result<(), CommandError> {
        self.apply_part_reset(payload)
    }

    fn part_clip_ids(&self) -> Vec<String> {
        self.part_clip_id_list()
    }

    fn validate_animation_create_part_clip(
        &self,
        payload: &commands::AnimationCreatePartClipPayload,
        existing_ids: &[String],
    ) -> ValidationResult {
        self.check_create_part_clip(payload, existing_ids)
    }

    fn animation_create_part_clip(
        &mut self,
        payload: &commands::AnimationCreatePartClipPayload,
    ) -> Result<(), CommandError> {
        self.apply_create_part_clip(payload)
    }

    fn animation_delete_part_clip(
        &mut self,
        payload: &commands::AnimationDeletePartClipPayload,
    ) -> Result<(), CommandError> {
        self.apply_delete_part_clip(payload)
    }

    // ── Stage 30 project commands ──────────────────────────────────────────────

    fn project_save(
        &mut self,
        _payload: &commands::ProjectSavePayload,
    ) -> Result<(), CommandError> {
        let path = self.current_project_path.clone().ok_or_else(|| {
            CommandError::Validation("no project path; use project.save_as first".into())
        })?;
        self.write_project(&path)?;
        info!(path = %path.display(), "project saved");
        self.toast_success("Project saved.", 3);
        Ok(())
    }

    fn project_save_as(
        &mut self,
        payload: &commands::ProjectSaveAsPayload,
    ) -> Result<(), CommandError> {
        let path = PathBuf::from(&payload.path);
        self.write_project(&path)?;
        self.current_project_path = Some(path.clone());
        self.remember_project(&path);
        info!(path = %path.display(), "project saved as");
        self.toast_success("Project saved.", 3);
        Ok(())
    }

    fn project_open(&mut self, payload: &commands::ProjectOpenPayload) -> Result<(), CommandError> {
        let path = PathBuf::from(&payload.path);
        let json = std::fs::read_to_string(&path).map_err(|e| {
            CommandError::Validation(format!("cannot read '{}': {e}", path.display()))
        })?;
        let proj = ProjectFileV1::from_json(&json)
            .map_err(|e| CommandError::Deserialize(e.to_string()))?;

        // Load the model first: if it can't be loaded, fail with the scene
        // untouched rather than half-open the project.
        self.load_project_model(&proj, &path)?;
        let problems = self.restore_project_state(&proj);
        self.remember_project(&path);

        info!(path = %path.display(), "project opened");
        if problems.is_empty() {
            self.current_project_path = Some(path);
            self.toast_success("Project loaded.", 3);
        } else {
            // Forget the path so "Save" can't overwrite the file with less
            // than it held.
            self.current_project_path = None;
            let message = format!("Project opened with problems: {}", problems.join("; "));
            warn!("{message}");
            self.panel_status.last_error = Some(message.clone());
            self.toast_error(message, 8);
        }
        Ok(())
    }

    fn project_new(&mut self, _payload: &commands::ProjectNewPayload) -> Result<(), CommandError> {
        self.current_project_path = None;
        self.current_character_name = "Unnamed Project".to_string();
        self.toast_success("New project created.", 3);
        Ok(())
    }

    fn project_close(
        &mut self,
        _payload: &commands::ProjectClosePayload,
    ) -> Result<(), CommandError> {
        self.current_project_path = None;
        self.toast_info("Project closed.", 3);
        Ok(())
    }

    fn project_validate(
        &mut self,
        payload: &commands::ProjectValidatePayload,
    ) -> Result<(), CommandError> {
        let json = std::fs::read_to_string(&payload.path).map_err(|e| {
            CommandError::Validation(format!("cannot read '{}': {e}", payload.path))
        })?;
        let proj = ProjectFileV1::from_json(&json)
            .map_err(|e| CommandError::Deserialize(e.to_string()))?;
        let known: Vec<String> = self
            .catalog
            .as_ref()
            .and_then(|c| c.all().ok())
            .unwrap_or_default()
            .into_iter()
            .map(|m| m.id)
            .collect();
        let report = project_format::validate_project(&proj, &known);
        if report.valid {
            info!(path = %payload.path, "project validated: valid");
            self.toast_success("Project is valid.", 4);
        } else {
            warn!(
                path = %payload.path,
                errors = report.errors.len(),
                "project validated: invalid"
            );
            for err in &report.errors {
                self.toast_error(format!("Validation error: {err}"), 6);
            }
        }
        Ok(())
    }

    fn validate_editor_set_mode(
        &self,
        payload: &commands::EditorSetModePayload,
    ) -> ValidationResult {
        if ui::EditorMode::ALL.contains(&payload.mode) {
            ValidationResult::valid()
        } else {
            ValidationResult::error("INVALID_MODE", "editor mode is not supported")
        }
    }

    fn set_editor_mode(
        &mut self,
        payload: &commands::EditorSetModePayload,
    ) -> Result<(), CommandError> {
        self.current_mode = payload.mode;
        self.config.editor.last_mode = payload.mode;
        self.panel_status.inspector_visible = ui::mode_layout(self.current_mode).show_inspector;
        Ok(())
    }

    fn preview_command_payload(&self, payload: &CommandPayload) -> Vec<PredictedChange> {
        match payload {
            CommandPayload::ExpressionApplyPreset(p) => vec![PredictedChange::new(
                "avatar.expression",
                Some(self.avatar.expression.as_save_str().to_string()),
                p.preset.clone(),
            )],
            CommandPayload::ExpressionSetBlendWeight(p) => vec![PredictedChange::new(
                "expression.blend_weight",
                Some(format!("{:.2}", self.expression_blend_weight)),
                format!("{:.2}", p.weight),
            )],
            CommandPayload::TransformSetTranslation(p) => {
                let before = self
                    .object_overrides
                    .get(&p.object_id)
                    .and_then(|o| o.translation)
                    .map(|t| format!("[{:.2},{:.2},{:.2}]", t[0], t[1], t[2]));
                vec![PredictedChange::new(
                    format!("{}.translation", p.object_id),
                    before,
                    format!(
                        "[{:.2},{:.2},{:.2}]",
                        p.translation[0], p.translation[1], p.translation[2]
                    ),
                )]
            }
            CommandPayload::TransformSetScale(p) => {
                let before = self
                    .object_overrides
                    .get(&p.object_id)
                    .and_then(|o| o.scale)
                    .map(|s| format!("[{:.2},{:.2},{:.2}]", s[0], s[1], s[2]));
                vec![PredictedChange::new(
                    format!("{}.scale", p.object_id),
                    before,
                    format!("[{:.2},{:.2},{:.2}]", p.scale[0], p.scale[1], p.scale[2]),
                )]
            }
            CommandPayload::TransformReset(p) => {
                vec![PredictedChange::new(
                    format!("{}.transform", p.object_id),
                    Some("overridden".to_string()),
                    "identity".to_string(),
                )
                .with_note("clears all transform overrides")]
            }
            CommandPayload::SceneSetVisible(p) => vec![PredictedChange::new(
                format!("{}.visible", p.object_id),
                None,
                p.visible.to_string(),
            )],
            CommandPayload::SceneSetLocked(p) => vec![PredictedChange::new(
                format!("{}.locked", p.object_id),
                None,
                p.locked.to_string(),
            )],
            CommandPayload::PoseApply(p) => vec![PredictedChange::new(
                "active_pose",
                self.active_pose_id.clone(),
                p.pose_id.clone(),
            )],
            CommandPayload::PoseReset(_) => vec![PredictedChange::new(
                "active_pose",
                self.active_pose_id.clone(),
                "none".to_string(),
            )
            .with_note("clears all bone overrides")],
            CommandPayload::AnimationCreateClip(p) => vec![PredictedChange::new(
                "clips",
                None,
                format!("+ '{}'  {}fps {}fr", p.name, p.fps, p.duration_frames),
            )],
            CommandPayload::AnimationDeleteClip(p) => vec![PredictedChange::new(
                format!("clip.{}", p.clip_id),
                Some("exists".to_string()),
                "deleted".to_string(),
            )],
            CommandPayload::AvatarEquipAsset(p) => vec![PredictedChange::new(
                format!("avatar.slot.{}", p.slot.label()),
                self.avatar.equipped(p.slot).map(str::to_string),
                p.asset_id.clone(),
            )],
            CommandPayload::MeshSculptRegion(p) => {
                let target = p
                    .part
                    .clone()
                    .or_else(|| {
                        p.center
                            .map(|c| format!("[{:.2},{:.2},{:.2}]", c[0], c[1], c[2]))
                    })
                    .unwrap_or_else(|| "?".to_string());
                let affected = self
                    .resolve_sculpt_region(p)
                    .map(|(center, radius)| {
                        crate::mesh_edit::transform_region(
                            &self.editable_mesh.positions,
                            center,
                            radius,
                            p.translation,
                            p.scale,
                        )
                        .len()
                    })
                    .unwrap_or(0);
                vec![PredictedChange::new(
                    format!("mesh.region.{target}"),
                    Some(format!("{} vertices unchanged", affected)),
                    format!(
                        "{} vertices sculpted (translate [{:.2},{:.2},{:.2}], scale [{:.2},{:.2},{:.2}])",
                        affected,
                        p.translation[0],
                        p.translation[1],
                        p.translation[2],
                        p.scale[0],
                        p.scale[1],
                        p.scale[2]
                    ),
                )]
            }
            CommandPayload::PartPlace(_)
            | CommandPayload::PartReset(_)
            | CommandPayload::AnimationCreatePartClip(_)
            | CommandPayload::AnimationDeletePartClip(_) => self.preview_part_payload(payload),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_pixels_scales_and_clamps() {
        let rect = egui::Rect::from_min_max(egui::pos2(272.0, 44.0), egui::pos2(832.0, 588.0));
        assert_eq!(
            viewport_pixels(Some(rect), 1.5, [1728, 918]),
            [408, 66, 840, 816]
        );
        // Past the framebuffer edge: clamped, never empty.
        let wide = egui::Rect::from_min_max(egui::pos2(100.0, 10.0), egui::pos2(5000.0, 5000.0));
        assert_eq!(
            viewport_pixels(Some(wide), 1.0, [800, 600]),
            [100, 10, 700, 590]
        );
        let gone = egui::Rect::from_min_max(egui::pos2(900.0, 700.0), egui::pos2(900.0, 700.0));
        let [_, _, w, h] = viewport_pixels(Some(gone), 1.0, [800, 600]);
        assert!(w >= 1 && h >= 1);
        assert_eq!(viewport_pixels(None, 1.0, [800, 600]), [0, 0, 800, 600]);
    }

    #[test]
    fn scene_sync_exports_camera_and_light_for_empty_app() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.sync_scene_graph();
        let summary = app.scene_graph.get_scene_summary();
        assert_eq!(summary.object_count, 2);
        assert!(app
            .scene_graph
            .contains(&SceneId::new("camera_main").unwrap()));
        assert!(app
            .scene_graph
            .contains(&SceneId::new("light_key").unwrap()));
        let json = app.scene_graph_json().unwrap();
        assert!(json.contains("camera_main"));
    }

    #[test]
    fn selection_commands_validate_against_scene_graph_ids() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.sync_scene_graph();
        let valid = app.validate_selection_set(&SelectionSetPayload {
            object_ids: vec!["camera_main".to_string()],
        });
        assert!(valid.valid);
        app.set_selection(&SelectionSetPayload {
            object_ids: vec!["camera_main".to_string()],
        })
        .unwrap();
        assert_eq!(
            app.scene_selection.active_object,
            Some(SceneId::new("camera_main").unwrap())
        );

        let invalid = app.validate_selection_set(&SelectionSetPayload {
            object_ids: vec!["missing".to_string()],
        });
        assert!(!invalid.valid);
    }

    #[test]
    fn mesh_sculpt_region_center_moves_region_and_undoes() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.editable_mesh.set_geometry(
            vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [10.0, 0.0, 0.0]],
            vec![0, 1, 2],
        );
        let env = app.command(
            CommandSource::Test,
            CommandPayload::MeshSculptRegion(MeshSculptRegionPayload {
                part: None,
                center: Some([0.0, 0.0, 0.0]),
                radius_frac: 0.05, // 0.5 world units on this 10-unit mesh
                translation: [0.0, 1.0, 0.0],
                scale: [1.0, 1.0, 1.0],
            }),
        );
        app.execute_command(env).unwrap();
        assert!(
            app.editable_mesh.positions[0][1] > 0.9,
            "centre vertex lifted by ~full delta, got {:?}",
            app.editable_mesh.positions[0]
        );
        assert!(
            app.editable_mesh.positions[1][1] > 0.5,
            "nearby vertex lifted with falloff"
        );
        assert_eq!(
            app.editable_mesh.positions[2],
            [10.0, 0.0, 0.0],
            "far vertex untouched"
        );

        let undo = app.command(CommandSource::Test, CommandPayload::HistoryUndo);
        app.execute_command(undo).unwrap();
        assert_eq!(app.editable_mesh.positions[0], [0.0, 0.0, 0.0]);
        assert_eq!(app.editable_mesh.positions[1], [0.1, 0.0, 0.0]);
    }

    #[test]
    fn mesh_sculpt_region_validation_rejects_identity_and_unknown_part() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.editable_mesh
            .set_geometry(vec![[0.0, 0.0, 0.0], [1.0, 1.0, 1.0]], vec![0, 1]);

        let identity = app.validate_mesh_sculpt_region(&MeshSculptRegionPayload {
            part: None,
            center: Some([0.0, 0.0, 0.0]),
            radius_frac: 0.2,
            translation: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
        });
        assert!(!identity.valid, "identity edit rejected");

        // No texture loaded → no detected parts → part target must fail with
        // an actionable message.
        let unknown = app.validate_mesh_sculpt_region(&MeshSculptRegionPayload {
            part: Some("BEAK".to_string()),
            center: None,
            radius_frac: 0.0,
            translation: [0.0, 0.5, 0.0],
            scale: [1.0, 1.0, 1.0],
        });
        assert!(!unknown.valid, "unknown part rejected");

        let ok = app.validate_mesh_sculpt_region(&MeshSculptRegionPayload {
            part: None,
            center: Some([0.0, 0.0, 0.0]),
            radius_frac: 0.0, // default brush
            translation: [0.0, 0.5, 0.0],
            scale: [1.0, 1.0, 1.0],
        });
        assert!(ok.valid, "explicit centre with default radius accepted");
    }

    #[test]
    fn set_mode_updates_current_mode_and_config() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.set_editor_mode(&commands::EditorSetModePayload {
            mode: EditorMode::Object,
        })
        .unwrap();
        assert_eq!(app.current_mode, EditorMode::Object);
        assert_eq!(app.config.editor.last_mode, EditorMode::Object);
    }

    #[test]
    fn editor_mode_json_reports_current_and_available_modes() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.current_mode = EditorMode::Material;
        let json = app.editor_mode_json().unwrap();
        assert!(json.contains("\"current_mode\": \"material\""));
        assert!(json.contains("\"available_modes\""));
        assert!(json.contains("\"ai\""));
    }

    #[test]
    fn mesh_move_vertex_runtime_mutates_and_snapshot_captures_editable_mesh() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.editable_mesh
            .set_geometry(vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]], vec![0, 1]);

        // Snapshot taken before the edit must capture the original positions.
        let before = app.snapshot();
        match &before {
            AppSnapshot::Static { editable_mesh, .. } => {
                assert_eq!(editable_mesh.positions[0], [0.0, 0.0, 0.0]);
            }
            _ => panic!("default cube app should snapshot as Static"),
        }

        let payload = MeshMoveVertexPayload {
            vertex_index: 0,
            new_position: [9.0, 9.0, 9.0],
        };
        assert!(app.validate_mesh_move_vertex(&payload).valid);
        app.mesh_move_vertex(&payload).unwrap();
        assert_eq!(app.editable_mesh.positions[0], [9.0, 9.0, 9.0]);

        // The earlier snapshot is independent of the live state (clone semantics).
        match &before {
            AppSnapshot::Static { editable_mesh, .. } => {
                assert_eq!(editable_mesh.positions[0], [0.0, 0.0, 0.0]);
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn mesh_move_vertex_validation_rejects_out_of_range_and_nan() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.editable_mesh
            .set_geometry(vec![[0.0, 0.0, 0.0]], vec![0]);
        assert!(
            !app.validate_mesh_move_vertex(&MeshMoveVertexPayload {
                vertex_index: 9,
                new_position: [0.0, 0.0, 0.0],
            })
            .valid
        );
        assert!(
            !app.validate_mesh_move_vertex(&MeshMoveVertexPayload {
                vertex_index: 0,
                new_position: [f32::NAN, 0.0, 0.0],
            })
            .valid
        );
    }

    /// Helper: dispatch a mesh.move_vertex command through the real router.
    fn move_vertex_cmd(app: &mut App, idx: u32, pos: [f32; 3]) {
        let env = app.command(
            CommandSource::Ui,
            CommandPayload::MeshMoveVertex(MeshMoveVertexPayload {
                vertex_index: idx,
                new_position: pos,
            }),
        );
        app.execute_command(env).expect("move vertex command");
    }

    #[test]
    fn mesh_edit_full_undo_redo_round_trip_through_router() {
        // Headless App has no renderer, so restore falls through reset_to_cube
        // (a no-op) and then re-applies the snapshotted editable mesh — exactly
        // the path real undo takes. This exercises the whole command+snapshot
        // backbone for two stacked edits.
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.editable_mesh.set_geometry(
            vec![[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [2.0, 2.0, 2.0]],
            vec![0, 1, 2],
        );

        move_vertex_cmd(&mut app, 0, [9.0, 0.0, 0.0]);
        move_vertex_cmd(&mut app, 2, [0.0, 0.0, 9.0]);
        assert_eq!(app.editable_mesh.positions[0], [9.0, 0.0, 0.0]);
        assert_eq!(app.editable_mesh.positions[2], [0.0, 0.0, 9.0]);

        // Undo the second edit, then the first.
        let undo = |app: &mut App| {
            let env = app.command(CommandSource::Ui, CommandPayload::HistoryUndo);
            app.execute_command(env).expect("undo");
        };
        undo(&mut app);
        assert_eq!(
            app.editable_mesh.positions[2],
            [2.0, 2.0, 2.0],
            "2nd edit undone"
        );
        assert_eq!(
            app.editable_mesh.positions[0],
            [9.0, 0.0, 0.0],
            "1st edit still applied"
        );
        undo(&mut app);
        assert_eq!(
            app.editable_mesh.positions[0],
            [0.0, 0.0, 0.0],
            "1st edit undone"
        );

        // Redo both.
        let redo = |app: &mut App| {
            let env = app.command(CommandSource::Ui, CommandPayload::HistoryRedo);
            app.execute_command(env).expect("redo");
        };
        redo(&mut app);
        assert_eq!(
            app.editable_mesh.positions[0],
            [9.0, 0.0, 0.0],
            "1st edit redone"
        );
        redo(&mut app);
        assert_eq!(
            app.editable_mesh.positions[2],
            [0.0, 0.0, 9.0],
            "2nd edit redone"
        );
    }

    #[test]
    fn mesh_edit_command_out_of_range_is_rejected_by_router() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.editable_mesh
            .set_geometry(vec![[0.0, 0.0, 0.0]], vec![0]);
        let env = app.command(
            CommandSource::Ui,
            CommandPayload::MeshMoveVertex(MeshMoveVertexPayload {
                vertex_index: 7,
                new_position: [1.0, 1.0, 1.0],
            }),
        );
        // Router validates before executing → command is rejected, mesh untouched.
        assert!(app.execute_command(env).is_err());
        assert_eq!(app.editable_mesh.positions[0], [0.0, 0.0, 0.0]);
    }

    #[test]
    fn static_body_resolves_specific_name_not_avatar_placeholder() {
        // Regression: a statically-loaded duck must report its catalog/static
        // name ("Rubber Duck"), not the "Avatar" placeholder that
        // enter_static_mode sets on current_character_name — otherwise the AI
        // can't recognise it as a bird/duck.
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.static_asset_id = Some("body_duck_001".to_string());
        app.static_label = "Rubber Duck".to_string();
        app.current_character_name = "Avatar".to_string(); // placeholder

        let ctx = app.build_live_context();
        assert_eq!(
            ctx.loaded_asset_name, "Rubber Duck",
            "static body should resolve its specific name"
        );
        // And that name must be recognised as a bird.
        assert_eq!(
            ai_contract::detect_character(&[ctx.loaded_asset_name.as_str()]),
            ai_contract::CharacterType::Bird
        );
    }

    #[test]
    fn mesh_edits_applied_counter_tracks_successful_moves() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.editable_mesh
            .set_geometry(vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]], vec![0, 1]);
        assert_eq!(app.mesh_edits_applied, 0);
        move_vertex_cmd(&mut app, 0, [5.0, 0.0, 0.0]);
        move_vertex_cmd(&mut app, 1, [0.0, 5.0, 0.0]);
        assert_eq!(app.mesh_edits_applied, 2);
    }

    fn temp_project_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "openstage_{name}_{}.openstage.json",
            std::process::id()
        ))
    }

    /// An app with two sculptable vertices, as if a model had just loaded.
    fn app_with_two_vertices() -> App {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.set_mesh_geometry(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            vec![0, 1, 0],
            Vec::new(),
            None,
            Vec::new(),
            Vec::new(),
        );
        app
    }

    #[test]
    fn project_file_stores_the_sculpt_only_once_edited() {
        let mut app = app_with_two_vertices();
        app.model_source = ModelSource::Asset("body_duck_001".into());

        let clean = app.build_project_file();
        assert_eq!(clean.mesh_edit, None);
        assert_eq!(
            clean.model,
            Some(ProjectModel::Asset {
                asset_id: "body_duck_001".into()
            })
        );

        app.editable_mesh.move_vertex(1, [2.0, 0.0, 0.0]);
        assert_eq!(
            app.build_project_file().mesh_edit.unwrap().positions,
            vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]]
        );
    }

    #[test]
    fn body_loaded_from_a_file_is_not_saved_as_a_catalog_slot() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.avatar.equip(Slot::Body, CUSTOM_BODY_ID);
        app.model_source = ModelSource::File(PathBuf::from("hero.glb"));
        let proj = app.build_project_file();
        assert!(proj.avatar.slots.is_empty());
        assert!(proj.asset_references.is_empty());
        assert!(matches!(proj.model, Some(ProjectModel::File { .. })));
    }

    #[test]
    fn project_open_restores_overrides_attachments_selection_and_mode() {
        let mut app = App::new(StartupOptions::default()).unwrap();
        app.object_overrides.insert(
            "camera_main".into(),
            ObjectRuntimeOverrides {
                visible: Some(false),
                ..Default::default()
            },
        );
        app.attachment_points.insert(
            "attach_007".into(),
            AttachmentPointRuntime {
                id: "attach_007".into(),
                bone_id: "bone_head".into(),
                name: "Hat".into(),
                local_transform: scene::SceneTransform::default(),
                compatible_slots: vec![Slot::Hair],
            },
        );
        app.bone_metadata.insert(
            "bone_head".into(),
            BoneRigMetadata {
                rotation_locked: true,
                ..Default::default()
            },
        );
        app.sync_scene_graph();
        app.scene_selection
            .set_objects([SceneId::new("camera_main").unwrap()]);
        app.current_mode = EditorMode::MeshEdit;

        let path = temp_project_path("restore");
        app.project_save_as(&commands::ProjectSaveAsPayload {
            path: path.to_string_lossy().into_owned(),
        })
        .unwrap();

        let mut reopened = App::new(StartupOptions::default()).unwrap();
        reopened
            .project_open(&commands::ProjectOpenPayload {
                path: path.to_string_lossy().into_owned(),
            })
            .unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(reopened.object_overrides, app.object_overrides);
        assert_eq!(reopened.attachment_points, app.attachment_points);
        assert_eq!(reopened.bone_metadata, app.bone_metadata);
        assert_eq!(
            reopened.scene_selection.selected_objects,
            vec![SceneId::new("camera_main").unwrap()]
        );
        assert_eq!(reopened.current_mode, EditorMode::MeshEdit);
        assert_eq!(reopened.next_attachment_id(), "attach_008");
    }

    #[test]
    fn project_open_with_a_missing_model_changes_nothing() {
        let path = temp_project_path("missing_model");
        let mut proj = ProjectFileV1::new("Broken");
        proj.model = Some(ProjectModel::File {
            path: "no_such_model.glb".into(),
        });
        std::fs::write(&path, proj.to_json().unwrap()).unwrap();

        let mut app = app_with_two_vertices();
        app.current_character_name = "Keep me".into();
        let err = app
            .project_open(&commands::ProjectOpenPayload {
                path: path.to_string_lossy().into_owned(),
            })
            .unwrap_err();
        let _ = std::fs::remove_file(&path);

        assert!(err.to_string().contains("model file not found"), "{err}");
        assert_eq!(app.current_character_name, "Keep me");
        assert_eq!(app.editable_mesh.positions.len(), 2);
        assert_eq!(app.current_project_path, None);
    }

    #[test]
    fn undo_keeps_the_loaded_model_and_only_restores_vertices() {
        let mut app = app_with_two_vertices();
        app.model_source = ModelSource::File(PathBuf::from("mine.glb"));
        move_vertex_cmd(&mut app, 0, [9.0, 9.0, 9.0]);
        let undo = app.command(CommandSource::Test, CommandPayload::HistoryUndo);
        app.execute_command(undo).unwrap();

        assert_eq!(
            app.model_source,
            ModelSource::File(PathBuf::from("mine.glb"))
        );
        assert_eq!(app.editable_mesh.positions[0], [0.0, 0.0, 0.0]);
        assert_eq!(app.build_project_file().mesh_edit, None);
    }
}
