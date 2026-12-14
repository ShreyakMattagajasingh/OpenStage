//! The AI assistant's plumbing: Sign in with ChatGPT (worker threads, never
//! the UI thread), model choice, the per-model conversations, the
//! tool-calling turn, and labelled renders of the model (the tools'
//! `render_views` and `--capture-views`).
//!
//! Child module of `app`, so it works on `App`'s private state.

use std::sync::Mutex;

use commands::CommandName;

use crate::segment_analysis;

use super::*;

type TaskSlot<T> = Arc<Mutex<Option<Result<T, String>>>>;

/// A browser sign-in running on a worker thread.
pub struct SignInTask {
    cancel: chatgpt::CancelToken,
    result: TaskSlot<chatgpt::Account>,
}

/// Sign in with ChatGPT state owned by the app.
#[derive(Default)]
pub struct ChatGptState {
    /// Opened lazily the first time the AI panel is shown.
    client: Option<Arc<chatgpt::ChatGpt>>,
    tried_open: bool,
    sign_in: Option<SignInTask>,
    models_pending: Option<TaskSlot<Vec<chatgpt::Model>>>,
    models: Vec<chatgpt::Model>,
    /// Last message about the account (sign-in failed, cancelled, …).
    status: Option<String>,
}

/// One labelled render of the model for the assistant.
pub struct AiView {
    pub label: String,
    pub png: Vec<u8>,
}

/// Colour-coded overlays rendered for the assistant: `(label, yaw°, pitch°)`.
const AI_OVERLAY_VIEWS: [(&str, f32, f32); 2] = [
    (
        "candidate regions, colour-coded and labelled (grey = no region) — camera on the +Z side, slightly above (+X to the right)",
        0.0,
        10.0,
    ),
    (
        "candidate regions, colour-coded and labelled — three-quarter view from +X +Z, above",
        45.0,
        30.0,
    ),
];

/// Viewpoints rendered for the assistant: `(label, yaw°, pitch°)`. Labels
/// say where the camera is in model axes; the model's own front is for the
/// assistant to judge.
const AI_VIEWS: [(&str, f32, f32); 4] = [
    (
        "view 1 — camera on the +Z side at model height, looking toward −Z (+X is to the image's right)",
        0.0,
        3.0,
    ),
    (
        "view 2 — camera on the +X side at model height, looking toward −X (+Z is to the image's left)",
        90.0,
        3.0,
    ),
    (
        "view 3 — camera straight above, looking down −Y (+X to the right, +Z toward the image bottom)",
        0.0,
        89.0,
    ),
    (
        "view 4 — three-quarter view from +X +Z, above",
        45.0,
        30.0,
    ),
];

pub const AI_VIEW_SIZE: u32 = 512;

/// Commands the assistant's proposals may apply without an approval click:
/// undoable edits of the scene, the model and its animation.
pub fn auto_applicable(name: CommandName) -> bool {
    matches!(
        name,
        CommandName::PartPlace
            | CommandName::PartSegment
            | CommandName::PartSetPivot
            | CommandName::PartMerge
            | CommandName::AnimationCreatePartClip
            | CommandName::AnimationDeletePartClip
            | CommandName::MeshSculptRegion
            | CommandName::MeshMoveVertex
            | CommandName::MeshMoveVertices
            | CommandName::MaterialSetColor
            | CommandName::ExpressionApplyPreset
            | CommandName::ExpressionSetBlendWeight
            | CommandName::SceneSetVisible
            | CommandName::SceneSetLocked
            | CommandName::TransformSetTranslation
            | CommandName::TransformSetRotation
            | CommandName::TransformSetScale
            | CommandName::TransformApplyDelta
            | CommandName::TransformReset
            | CommandName::AnimationCreateClip
            | CommandName::AnimationDeleteClip
            | CommandName::AnimationInsertKeyframe
            | CommandName::AnimationDeleteKeyframe
            | CommandName::PoseApply
            | CommandName::PoseReset
    )
}

/// Commands the assistant may not use at all. `part.reset` would put parts
/// back from the file, which is exactly what the assistant must work out on
/// its own from the model's shape.
pub fn forbidden_for_ai(name: CommandName) -> bool {
    matches!(name, CommandName::PartReset)
}

impl App {
    // ── ChatGPT client ────────────────────────────────────────────────────────

    /// Open the credential store under `user_data/chatgpt` (no network).
    pub(super) fn ensure_chatgpt(&mut self) {
        if self.chatgpt.tried_open {
            return;
        }
        self.chatgpt.tried_open = true;
        let dir = self.paths.user_data.join("chatgpt");
        match chatgpt::ChatGpt::open(chatgpt::Config::new("OpenStage", dir)) {
            Ok(client) => {
                let client = Arc::new(client);
                let signed_in = client.plan_usage_granted();
                self.chatgpt.client = Some(client);
                if signed_in {
                    self.start_model_fetch();
                }
            }
            Err(e) => {
                warn!(error = %e, "ChatGPT credential store unavailable");
                self.chatgpt.status = Some(format!("ChatGPT sign-in unavailable: {e}"));
            }
        }
    }

    fn chatgpt_client(&self) -> Option<Arc<chatgpt::ChatGpt>> {
        self.chatgpt.client.clone()
    }

    pub(super) fn start_sign_in(&mut self) {
        self.ensure_chatgpt();
        let Some(client) = self.chatgpt_client() else {
            return;
        };
        if self.chatgpt.sign_in.is_some() {
            return;
        }
        let cancel = chatgpt::CancelToken::new();
        let result: TaskSlot<chatgpt::Account> = Arc::new(Mutex::new(None));
        self.chatgpt.status = None;
        self.chatgpt.sign_in = Some(SignInTask {
            cancel: cancel.clone(),
            result: result.clone(),
        });
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let outcome = client
                .sign_in(&mut |url| chatgpt::open_system_browser(url), &cancel)
                .map_err(|e| e.to_string());
            *result.lock().unwrap_or_else(|p| p.into_inner()) = Some(outcome);
            ctx.request_repaint();
        });
    }

    pub(super) fn cancel_sign_in(&mut self) {
        if let Some(task) = &self.chatgpt.sign_in {
            task.cancel.cancel();
        }
    }

    pub(super) fn sign_out(&mut self) {
        let Some(client) = self.chatgpt_client() else {
            return;
        };
        self.chatgpt.models.clear();
        self.chatgpt.models_pending = None;
        // Revoking talks to OpenAI; tokens are cleared locally either way.
        std::thread::spawn(move || {
            if let Err(e) = client.sign_out(false) {
                warn!(error = %e, "ChatGPT sign-out");
            }
        });
        self.chatgpt.status = Some("Signed out.".into());
    }

    fn start_model_fetch(&mut self) {
        let Some(client) = self.chatgpt_client() else {
            return;
        };
        if self.chatgpt.models_pending.is_some() {
            return;
        }
        let slot: TaskSlot<Vec<chatgpt::Model>> = Arc::new(Mutex::new(None));
        self.chatgpt.models_pending = Some(slot.clone());
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let outcome = client
                .list_models()
                .map_err(|e| ai_chat::describe_error(&e));
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(outcome);
            ctx.request_repaint();
        });
    }

    /// Integrate finished sign-in / model-list work. Returns true when
    /// something changed.
    pub(super) fn poll_chatgpt(&mut self) -> bool {
        let mut changed = false;
        let sign_in = self
            .chatgpt
            .sign_in
            .as_ref()
            .and_then(|task| task.result.lock().unwrap_or_else(|p| p.into_inner()).take());
        if let Some(outcome) = sign_in {
            self.chatgpt.sign_in = None;
            changed = true;
            match outcome {
                Ok(account) if account.plan_usage => {
                    self.chatgpt.status = None;
                    self.start_model_fetch();
                }
                Ok(_) => {
                    self.chatgpt.status = Some(
                        "Signed in, but plan usage wasn't allowed, so the assistant can't run."
                            .into(),
                    );
                }
                Err(e) => self.chatgpt.status = Some(e),
            }
        }
        let models = self
            .chatgpt
            .models_pending
            .as_ref()
            .and_then(|slot| slot.lock().unwrap_or_else(|p| p.into_inner()).take());
        if let Some(outcome) = models {
            self.chatgpt.models_pending = None;
            changed = true;
            match outcome {
                Ok(models) => {
                    let preferred =
                        Some(self.config.editor.ai_model.as_str()).filter(|m| !m.is_empty());
                    if let Some(model) = chatgpt::default_model(&models, preferred) {
                        self.config.editor.ai_model = model.slug.clone();
                    }
                    self.chatgpt.models = models;
                }
                Err(e) => self.chatgpt.status = Some(format!("Could not list models: {e}")),
            }
        }
        changed
    }

    /// The model to send requests to: the saved choice if the account still
    /// lists it, else the account's first model.
    pub(super) fn selected_ai_model(&self) -> Option<String> {
        let preferred = Some(self.config.editor.ai_model.as_str()).filter(|m| !m.is_empty());
        chatgpt::default_model(&self.chatgpt.models, preferred).map(|m| m.slug.clone())
    }

    /// Everything needed to send a turn, or the reason it can't be sent.
    pub(super) fn ai_request_target(&mut self) -> Result<(Arc<chatgpt::ChatGpt>, String), String> {
        self.ensure_chatgpt();
        let Some(client) = self.chatgpt_client() else {
            return Err("ChatGPT sign-in is unavailable on this machine.".into());
        };
        if !client.is_signed_in() {
            return Err("Sign in first: press \"Continue with ChatGPT\".".into());
        }
        if !client.plan_usage_granted() {
            return Err(
                "Plan usage wasn't allowed for this sign-in; sign out and continue with \
                 ChatGPT again."
                    .into(),
            );
        }
        match self.selected_ai_model() {
            Some(model) => Ok((client, model)),
            None => {
                self.start_model_fetch();
                Err("Still loading your ChatGPT models; try again in a moment.".into())
            }
        }
    }

    pub(super) fn fill_chatgpt_status(&mut self) {
        let model = self.selected_ai_model().unwrap_or_default();
        let status = &mut self.panel_status;
        let account = self.chatgpt.client.as_ref().and_then(|c| c.account());
        status.chatgpt_available = self.chatgpt.client.is_some();
        status.chatgpt_signed_in = account.is_some();
        status.chatgpt_plan_usage = account.as_ref().is_some_and(|a| a.plan_usage);
        status.chatgpt_account_label = account.map(|a| a.label).unwrap_or_default();
        status.chatgpt_signing_in = self.chatgpt.sign_in.is_some();
        status.chatgpt_status = self.chatgpt.status.clone();
        status.ai_models = self
            .chatgpt
            .models
            .iter()
            .map(|m| (m.slug.clone(), m.display_name.clone()))
            .collect();
        status.ai_models_loading = self.chatgpt.models_pending.is_some();
        status.ai_model = model;
        status.ai_plan_notice =
            status.chatgpt_plan_usage && !self.config.editor.chatgpt_plan_notice_shown;
    }

    // ── Renders for the assistant ─────────────────────────────────────────────

    /// The model at rest from [`AI_VIEWS`], each framing the whole model.
    pub(super) fn ai_views(&mut self, size: u32) -> Vec<AiView> {
        let mut views = Vec::new();
        for (label, yaw, pitch) in AI_VIEWS {
            let Some(camera) = self.framing_camera(
                1.0,
                yaw.to_radians(),
                pitch.to_radians(),
                parts::TIGHT_FRAMING_MARGIN,
            ) else {
                break;
            };
            match self
                .capture_with_camera(size, &camera, false, None)
                .and_then(|shot| encode_png(shot.width, shot.height, shot.pixels))
            {
                Ok(png) => views.push(AiView {
                    label: label.to_string(),
                    png,
                }),
                Err(e) => warn!(error = %e, "AI view render failed"),
            }
        }
        views.extend(self.ai_overlay_views(size));
        views
    }

    /// Model → clip matrix for a framing camera (what the GPU draws).
    fn overlay_mvp(&self, yaw: f32, pitch: f32) -> Option<(Mat4, Vec3)> {
        let camera = self.framing_camera(
            1.0,
            yaw.to_radians(),
            pitch.to_radians(),
            parts::TIGHT_FRAMING_MARGIN,
        )?;
        let forward = (camera.target - camera.eye()).normalize_or_zero();
        let model_forward = self
            .fit_matrix
            .inverse()
            .transform_vector3(forward)
            .normalize_or_zero();
        Some((camera.view_proj() * self.fit_matrix, model_forward))
    }

    /// CPU renders with the candidate regions (and, once the model has been
    /// segmented, its parts blended by weight) colour-coded and labelled.
    /// Static models only.
    pub(super) fn ai_overlay_views(&self, size: u32) -> Vec<AiView> {
        self.overlay_views(true, true, size, true)
    }

    /// The region overlays (`regions`) and / or the parts overlay (`parts`);
    /// `number` prefixes the labels with their place after the plain views.
    pub(super) fn overlay_views(
        &self,
        regions: bool,
        parts: bool,
        size: u32,
        number: bool,
    ) -> Vec<AiView> {
        if self.mesh_parts.is_empty() || self.mesh_parts.iter().any(|p| p.skinned) {
            return Vec::new();
        }
        let model = self.model_data();
        let analysis = segment_analysis::analyze(&model);
        let mut views = Vec::new();
        let mut push = |label: String, image: image::RgbImage| {
            let mut out = std::io::Cursor::new(Vec::new());
            if image.write_to(&mut out, image::ImageFormat::Png).is_ok() {
                views.push(AiView {
                    label,
                    png: out.into_inner(),
                });
            }
        };
        if regions && !analysis.regions.is_empty() {
            for (label, yaw, pitch) in AI_OVERLAY_VIEWS {
                if let Some((mvp, light)) = self.overlay_mvp(yaw, pitch) {
                    let (colors, labels) = analysis.region_colors(&model, Some(mvp));
                    push(
                        if number {
                            format!("view {} — {label}", views_len_hint(label))
                        } else {
                            label.to_string()
                        },
                        segment_analysis::render_overlay(
                            &model, &colors, &labels, mvp, light, size,
                        ),
                    );
                }
            }
        }
        if parts && self.editable_mesh.rig.is_segmented() {
            if let Some((mvp, light)) = self.overlay_mvp(45.0, 30.0) {
                let (colors, labels) = segment_analysis::part_colors(&model, Some(mvp));
                push(
                    "the current PARTS, colour-coded (blended colours = soft seams) — \
                     three-quarter view from +X +Z, above"
                        .to_string(),
                    segment_analysis::render_overlay(&model, &colors, &labels, mvp, light, size),
                );
            }
        }
        views
    }

    /// `--capture-views DIR`: the assistant's views at rest, plus frames of
    /// the playing part clip (if any) from the three-quarter view.
    pub(super) fn write_capture_views(&mut self, dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
        std::fs::create_dir_all(dir)?;
        let mut written = Vec::new();
        for (index, view) in self.ai_views(AI_VIEW_SIZE).into_iter().enumerate() {
            let path = dir.join(format!("view_{}.png", index + 1));
            std::fs::write(&path, &view.png)?;
            written.push(path);
        }
        // The labels, so a reader knows what each picture is.
        let labels: Vec<String> = written
            .iter()
            .zip(self.ai_view_labels())
            .map(|(p, l)| format!("{}: {l}", p.display()))
            .collect();
        std::fs::write(dir.join("views.txt"), labels.join("\n"))?;
        let playing = self
            .playing_part_clip()
            .map(|clip| (clip.id.clone(), clip.duration_seconds));
        if let Some((clip_id, duration)) = playing {
            let camera = self
                .framing_camera(
                    1.0,
                    45f32.to_radians(),
                    30f32.to_radians(),
                    parts::ROOMY_FRAMING_MARGIN,
                )
                .ok_or_else(|| anyhow::anyhow!("no model to frame"))?;
            // A few frames early on (rotors visibly turned), quarter points
            // (a hinge at its widest), middle and end.
            for time in [
                0.0,
                0.03,
                0.06,
                duration * 0.25,
                duration * 0.5,
                duration * 0.75,
                duration,
            ] {
                let palette = self
                    .part_clip(&clip_id)
                    .map(|clip| animation::part_skinning_palette(&self.part_matrices(clip, time)));
                let shot = self.capture_with_camera(512, &camera, false, palette.as_ref())?;
                let path = dir.join(format!("{clip_id}_t{time:.2}.png"));
                std::fs::write(&path, encode_png(shot.width, shot.height, shot.pixels)?)?;
                written.push(path);
            }
            // Side view, framed tight, to judge details (a hinge, a seam).
            if let Some(side) =
                self.framing_camera(1.0, 0.0, 3f32.to_radians(), parts::TIGHT_FRAMING_MARGIN)
            {
                for time in [0.0, duration * 0.25, duration * 0.5] {
                    let palette = self.part_clip(&clip_id).map(|clip| {
                        animation::part_skinning_palette(&self.part_matrices(clip, time))
                    });
                    let shot = self.capture_with_camera(512, &side, false, palette.as_ref())?;
                    let path = dir.join(format!("{clip_id}_side_t{time:.2}.png"));
                    std::fs::write(&path, encode_png(shot.width, shot.height, shot.pixels)?)?;
                    written.push(path);
                }
            }
        }
        Ok(written)
    }

    // ── Conversations: one per model ──────────────────────────────────────────

    /// The conversation key of the model on screen.
    pub(super) fn current_chat_key(&self) -> String {
        let id = match &self.model_source {
            ModelSource::Asset(id) => ai_chat::ModelId::Asset(id),
            ModelSource::File(path) => ai_chat::ModelId::File(path),
            ModelSource::Generated => ai_chat::ModelId::Generated,
            ModelSource::Placeholder => ai_chat::ModelId::None,
        };
        ai_chat::model_key(&id)
    }

    /// Name of the model on screen, for the chat header.
    pub(super) fn current_chat_label(&self) -> String {
        match &self.model_source {
            ModelSource::Placeholder => "No model loaded".into(),
            ModelSource::Generated => "AI-generated mesh".into(),
            _ => self.ai_loaded_asset_name(),
        }
    }

    /// Show the conversation of the model on screen (every frame, cheap):
    /// when the model changed, the old chat is saved and the new model's is
    /// loaded. A running turn keeps its chat until it ends.
    pub(super) fn sync_ai_chat(&mut self) -> bool {
        let key = self.current_chat_key();
        let label = self.current_chat_label();
        let switched = self.ai_chat.switch_to(&self.chat_store, &key, &label);
        if switched {
            // The notice and its Undo belong to the other model's chat.
            self.ai_notice = None;
            self.ai_notice_undo_len = None;
            self.ai_notice_steps = 0;
            self.ai_notice_labels.clear();
        }
        switched
    }

    /// The saved conversation of a project's model (project files carry it).
    pub(super) fn project_chat(&self) -> Vec<crate::project::ProjectChatMessage> {
        self.ai_chat
            .messages
            .iter()
            .map(|m| crate::project::ProjectChatMessage {
                role: m.role.as_str().to_string(),
                text: m.content.clone(),
            })
            .collect()
    }

    /// Take the conversation stored in a project file for the model now on
    /// screen. The chat already kept for this model wins when it is longer
    /// (it continues the project's).
    pub(super) fn restore_project_chat(&mut self, saved: &[crate::project::ProjectChatMessage]) {
        self.sync_ai_chat();
        let incoming: Vec<ai_chat::AiMessage> = saved
            .iter()
            .filter_map(|m| {
                let role = match m.role.as_str() {
                    "user" => ai_chat::MessageRole::User,
                    "assistant" => ai_chat::MessageRole::Assistant,
                    _ => return None,
                };
                Some(ai_chat::AiMessage {
                    role,
                    content: m.text.clone(),
                })
            })
            .collect();
        let keeps_local = self.ai_chat.messages.len() > incoming.len()
            && self.ai_chat.messages.starts_with(&incoming);
        if !incoming.is_empty() && !keeps_local && !self.ai_chat.is_loading {
            self.ai_chat.messages = incoming;
            self.ai_chat.save(&self.chat_store);
        }
    }

    // ── The assistant's turn ──────────────────────────────────────────────────

    /// Send the user's message: one turn on a worker thread, with the tools.
    pub(super) fn handle_ai_send(&mut self, text: String) {
        if self.ai_turn.is_some() {
            return;
        }
        let (client, model) = match self.ai_request_target() {
            Ok(target) => target,
            Err(reason) => {
                self.ai_chat.last_error = Some(reason);
                return;
            }
        };
        self.sync_ai_chat();
        self.ai_notice = None;
        self.ai_notice_undo_len = None;
        self.ai_notice_steps = 0;
        self.ai_notice_labels.clear();
        self.ai_chat.push(ai_chat::MessageRole::User, text);
        self.ai_chat.is_loading = true;
        self.ai_chat.last_error = None;
        self.ai_chat.activity = "Thinking…".into();
        self.ai_chat.save(&self.chat_store);

        // The state of the model when the message was sent; the tools give
        // the current state after any edit.
        let system = ai_contract::build_system_prompt(&self.build_live_context());
        let cfg = ai_tools::ToolConfig::from_env(&self.paths.user_data);
        self.ai_turn = Some(ai_chat::start_turn(
            client,
            model,
            system,
            &self.ai_chat.messages,
            cfg,
            self.egui_ctx.clone(),
        ));
    }

    /// Stop the running turn (edits already made stay; Undo takes them back).
    pub(super) fn cancel_ai_turn(&mut self) {
        if let Some(turn) = &self.ai_turn {
            turn.cancel.cancel();
        }
    }

    /// Every frame: run the state tools the worker queued, and integrate the
    /// finished turn. Returns true when something changed.
    pub(super) fn poll_ai_turn(&mut self) -> bool {
        let Some(turn) = self.ai_turn.take() else {
            return false;
        };
        let mut changed = false;
        self.tool_caller = super::tools::ToolCaller::Assistant;
        for _ in 0..4 {
            let Ok(call) = turn.calls.try_recv() else {
                break;
            };
            let out = ai_tools::run_state(self, &call.name, call.args).unwrap_or_else(|| {
                ai_tools::ToolOutput::error(format!("Unknown tool: {}", call.name))
            });
            let _ = call.reply.send(out);
            changed = true;
        }
        let (activity, outcome) = {
            let mut shared = turn.shared.lock().unwrap_or_else(|p| p.into_inner());
            (shared.activity.clone(), shared.outcome.take())
        };
        if activity != self.ai_chat.activity {
            self.ai_chat.activity = activity;
            changed = true;
        }
        let Some(outcome) = outcome else {
            self.ai_turn = Some(turn);
            return changed;
        };

        // The turn is over: its answer belongs to the chat it started in.
        self.ai_chat.is_loading = false;
        self.ai_chat.activity.clear();
        let origin_label = self.ai_chat.label.clone();
        let mut answer = None;
        match outcome {
            Ok(result) => {
                let text = if result.text.trim().is_empty() {
                    if result.tool_calls > 0 {
                        "Done.".to_string()
                    } else {
                        "(The assistant sent no reply.)".to_string()
                    }
                } else {
                    result.text.trim().to_string()
                };
                self.ai_chat
                    .push(ai_chat::MessageRole::Assistant, text.clone());
                self.ai_chat.last_error = None;
                answer = Some(text);
            }
            Err(failure) => self.ai_chat.last_error = Some(failure.message),
        }
        self.ai_chat.save(&self.chat_store);
        // The assistant may have loaded another model: show that model's
        // chat now, with the answer, so the user is not left looking at the
        // wrong conversation.
        if self.sync_ai_chat() {
            if let Some(text) = answer {
                self.ai_chat.push(
                    ai_chat::MessageRole::Assistant,
                    format!("(Continued from the chat of {origin_label}.)\n\n{text}"),
                );
                self.ai_chat.save(&self.chat_store);
            }
        }
        self.refresh_history_status();
        true
    }
}

/// Overlay views are numbered after the plain views.
fn views_len_hint(label: &str) -> usize {
    AI_VIEWS.len()
        + 1
        + AI_OVERLAY_VIEWS
            .iter()
            .position(|(l, _, _)| *l == label)
            .unwrap_or(0)
}

impl App {
    /// Labels of the pictures [`App::ai_views`] produces, in order (without
    /// rendering).
    pub(super) fn ai_view_labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = AI_VIEWS.iter().map(|(l, _, _)| l.to_string()).collect();
        if !self.mesh_parts.is_empty() && !self.mesh_parts.iter().any(|p| p.skinned) {
            if !self.mesh_uvs.is_empty() && self.mesh_texture.is_some() {
                labels.extend(AI_OVERLAY_VIEWS.iter().map(|(l, _, _)| (*l).to_string()));
            }
            if self.editable_mesh.rig.is_segmented() {
                labels.push("current parts overlay".into());
            }
        }
        labels
    }
}

pub(super) fn encode_png(width: u32, height: u32, pixels: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    let image = image::RgbaImage::from_raw(width, height, pixels)
        .ok_or_else(|| anyhow::anyhow!("bad screenshot size"))?;
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}
