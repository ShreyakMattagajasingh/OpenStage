//! The AI assistant's plumbing: Sign in with ChatGPT (worker threads, never
//! the UI thread), model choice, labelled renders of the model for the
//! assistant to look at, and auto-applying safe proposals as one undo step.
//!
//! Child module of `app`, so it works on `App`'s private state.

use std::sync::Mutex;

use commands::CommandName;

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
    pub label: &'static str,
    pub png: Vec<u8>,
}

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
                Ok(png) => views.push(AiView { label, png }),
                Err(e) => warn!(error = %e, "AI view render failed"),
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
            // A few frames early on (rotors visibly turned) plus middle and end.
            for time in [0.0, 0.03, 0.06, duration * 0.5, duration] {
                let palette = self
                    .part_clip(&clip_id)
                    .map(|clip| animation::part_skinning_palette(&self.part_matrices(clip, time)));
                let shot = self.capture_with_camera(512, &camera, false, palette.as_ref())?;
                let path = dir.join(format!("{clip_id}_t{time:.2}.png"));
                std::fs::write(&path, encode_png(shot.width, shot.height, shot.pixels)?)?;
                written.push(path);
            }
        }
        Ok(written)
    }

    // ── Proposals ─────────────────────────────────────────────────────────────

    /// The current proposal may run without an approval click.
    pub(super) fn proposal_auto_applicable(&self) -> bool {
        let Some(proposal) = self.current_ai_proposal() else {
            return false;
        };
        !proposal.commands.is_empty()
            && proposal.commands.iter().all(|s| auto_applicable(s.name))
            && self.ai_proposal_dry_run.as_ref().is_some_and(|r| r.valid)
    }

    /// Run the current proposal as one undo step. `auto` = applied without a
    /// click (reported in the chat).
    pub(super) fn apply_ai_proposal(&mut self, auto: bool) {
        let Some(proposal) = self.current_ai_proposal().cloned() else {
            return;
        };
        let envelopes: Vec<CommandEnvelope> = proposal
            .commands
            .iter()
            .map(|step| self.command(CommandSource::AiPrompt, step.payload.clone()))
            .collect();
        let count = envelopes.len();
        let label = format!("AI: {}", proposal.summary);
        let mut router = self.command_router.take().unwrap_or_default();
        let outcome = router.execute_group(self, &label, envelopes);
        self.command_router = Some(router);
        self.refresh_history_status();
        self.sync_scene_graph();
        match outcome {
            Ok(_) => {
                self.ai_proposal_applied = true;
                self.ai_notice_undo_len = self
                    .command_router
                    .as_ref()
                    .map(|r| r.command_history().len());
                let steps = if count == 1 {
                    "1 edit".to_string()
                } else {
                    format!("{count} edits, one undo step")
                };
                let verb = if auto {
                    "Applied automatically"
                } else {
                    "Applied"
                };
                self.ai_notice = Some(format!("{verb}: {} ({steps}).", proposal.summary));
                self.panel_status.last_error = None;
                self.toast_success(format!("Applied AI proposal ({count} command(s))"), 3);
            }
            Err((index, err)) => {
                let step = proposal
                    .commands
                    .get(index)
                    .map(|s| s.name.as_str())
                    .unwrap_or("?");
                let message = format!(
                    "Couldn't apply step {} ({step}): {err}. Nothing changed.",
                    index + 1
                );
                self.ai_notice = None;
                self.panel_status.last_error = Some(message.clone());
                self.toast_error(message, 5);
            }
        }
    }
}

fn encode_png(width: u32, height: u32, pixels: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    let image = image::RgbaImage::from_raw(width, height, pixels)
        .ok_or_else(|| anyhow::anyhow!("bad screenshot size"))?;
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}
