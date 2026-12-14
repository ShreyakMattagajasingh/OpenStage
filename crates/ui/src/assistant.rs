//! The AI assistant: ChatGPT account, chat history (with what the assistant
//! applied and any command proposal) and the message composer. Drawn in the
//! right-hand panel, which is available in every mode.

use egui::{Align, Frame, Layout, Margin, RichText, Stroke};

use crate::layout::{SidePanelAction, SidePanelStatus};
use crate::theme::{radius, size, space, text, TOKENS};
use crate::{components, icons};

const INPUT_ID: &str = "ai_chat_input";

/// Example requests shown in an empty chat; clicking one fills the input.
const SUGGESTIONS: [(&str, &str); 3] = [
    (
        "Fix the model",
        "Fix the model: put any parts that are out of place back where they belong.",
    ),
    (
        "Make it fly",
        "Make a looping flying animation: spin the rotors.",
    ),
    (
        "Fly forward",
        "Make an animation of it flying forward, rotors spinning.",
    ),
];

/// Fills `ui` (the right panel's body): account on top, composer at the
/// bottom, history in between.
pub(crate) fn draw_assistant(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    egui::TopBottomPanel::top("assistant.account")
        .frame(Frame::none().inner_margin(Margin {
            left: 0.0,
            right: 0.0,
            top: space::S2,
            bottom: space::S2,
        }))
        .show_separator_line(false)
        .show_inside(ui, |ui| draw_account(ui, status, action));

    egui::TopBottomPanel::bottom("assistant.composer")
        .frame(Frame::none().inner_margin(Margin {
            left: 0.0,
            right: 0.0,
            top: space::S2,
            bottom: space::S2,
        }))
        .show_separator_line(false)
        .show_inside(ui, |ui| draw_composer(ui, status, action));

    egui::CentralPanel::default()
        .frame(
            Frame::none()
                .fill(TOKENS.bg)
                .stroke(Stroke::new(1.0, TOKENS.divider))
                .rounding(radius::LG)
                .inner_margin(Margin::same(space::S2)),
        )
        .show_inside(ui, |ui| draw_history(ui, status, action));
}

// ── Account ──────────────────────────────────────────────────────────────

/// Sign in with ChatGPT (no API keys) and pick a model.
fn draw_account(ui: &mut egui::Ui, status: &SidePanelStatus, action: &mut Option<SidePanelAction>) {
    if !status.chatgpt_available {
        components::card(ui, TOKENS.panel, TOKENS.divider, |ui| {
            ui.label(
                RichText::new(
                    status
                        .chatgpt_status
                        .as_deref()
                        .unwrap_or("ChatGPT sign-in is unavailable."),
                )
                .color(TOKENS.error),
            );
        });
        return;
    }
    if status.chatgpt_signing_in {
        components::card(ui, TOKENS.panel, TOKENS.divider, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(RichText::new("Finish signing in in your browser…").color(TOKENS.text));
            });
            ui.add_space(space::S1);
            if components::secondary_button(ui, icons::X, "Cancel").clicked() {
                *action = Some(SidePanelAction::AiCancelSignIn);
            }
        });
    } else if !status.chatgpt_signed_in {
        components::card(ui, TOKENS.panel, TOKENS.border, |ui| {
            ui.label(
                RichText::new("Sign in to use the assistant")
                    .size(text::BODY + 1.0)
                    .strong()
                    .color(TOKENS.text),
            );
            components::hint(ui, "It works with your ChatGPT plan. No API key needed.");
            ui.add_space(space::S2);
            if components::cta_button(ui, icons::SPARKLE, "Continue with ChatGPT")
                .on_hover_text("Opens your browser to sign in")
                .clicked()
            {
                *action = Some(SidePanelAction::AiSignIn);
            }
        });
    } else {
        ui.horizontal(|ui| {
            ui.set_height(size::CONTROL);
            let (color, tip) = if status.chatgpt_plan_usage {
                (TOKENS.success, "Signed in with ChatGPT")
            } else {
                (TOKENS.warning, "Signed in, but plan usage is not allowed")
            };
            let (dot, resp) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.0, color);
            resp.on_hover_text(tip);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if components::icon_button(ui, icons::SIGN_OUT, "Sign out").clicked() {
                    *action = Some(SidePanelAction::AiSignOut);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&status.chatgpt_account_label).color(TOKENS.text),
                        )
                        .truncate(),
                    )
                    .on_hover_text(format!("Signed in as {}", status.chatgpt_account_label));
                });
            });
        });
        if !status.chatgpt_plan_usage {
            ui.label(
                RichText::new(
                    "Plan usage wasn't allowed for this sign-in. Sign out and continue \
                     with ChatGPT again, allowing plan usage.",
                )
                .size(text::SMALL + 1.0)
                .color(TOKENS.warning),
            );
        } else if status.ai_models_loading && status.ai_models.is_empty() {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(12.0));
                components::hint(ui, "Loading your models…");
            });
        } else if !status.ai_models.is_empty() {
            components::labeled_row(ui, "Model", |ui| {
                let selected = status
                    .ai_models
                    .iter()
                    .find(|(slug, _)| *slug == status.ai_model)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| {
                        if status.ai_model.is_empty() {
                            "Default".to_string()
                        } else {
                            status.ai_model.clone()
                        }
                    });
                egui::ComboBox::from_id_salt("ai-model")
                    .width(ui.available_width() - 4.0)
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for (slug, name) in &status.ai_models {
                            if ui
                                .selectable_label(*slug == status.ai_model, name)
                                .clicked()
                            {
                                *action = Some(SidePanelAction::AiSetModel(slug.clone()));
                            }
                        }
                    });
            });
        }
    }
    if status.ai_plan_notice {
        ui.add_space(space::S1);
        components::card(ui, TOKENS.panel, TOKENS.border, |ui| {
            ui.label(
                RichText::new("You're using your ChatGPT plan")
                    .strong()
                    .color(TOKENS.text),
            );
            components::hint(
                ui,
                "Requests from the assistant count toward your ChatGPT plan's usage \
                 limits. No API key is needed.",
            );
            ui.horizontal(|ui| {
                if components::secondary_button(ui, icons::CHECK, "Got it").clicked() {
                    *action = Some(SidePanelAction::AiDismissPlanNotice);
                }
                if ui.link(RichText::new("Manage usage")).clicked() {
                    *action = Some(SidePanelAction::AiOpenManageUsage);
                }
            });
        });
    }
    if let Some(message) = &status.chatgpt_status {
        ui.label(
            RichText::new(message)
                .size(text::SMALL + 1.0)
                .color(TOKENS.warning),
        );
    }
}

// ── History ──────────────────────────────────────────────────────────────

fn draw_history(ui: &mut egui::Ui, status: &SidePanelStatus, action: &mut Option<SidePanelAction>) {
    egui::ScrollArea::vertical()
        .id_salt("ai-chat-history")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = space::S2;
            if status.ai_messages.is_empty() && !status.ai_loading {
                draw_welcome(ui, status);
            }
            let max_bubble = (ui.available_width() * 0.88).max(120.0);
            for (role, content) in &status.ai_messages {
                bubble(ui, role == "user", content, max_bubble);
            }
            if status.ai_loading {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0));
                    components::hint(ui, "Thinking…");
                });
            }

            if let Some(notice) = &status.ai_notice {
                components::card(
                    ui,
                    TOKENS.success.gamma_multiply(0.10),
                    TOKENS.success.gamma_multiply(0.5),
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(icons::CHECK_CIRCLE).color(TOKENS.success));
                            ui.label(RichText::new(notice).color(TOKENS.text));
                        });
                        if status.ai_notice_can_undo {
                            ui.add_space(space::S1);
                            if components::secondary_button(
                                ui,
                                icons::ARROW_COUNTER_CLOCKWISE,
                                "Undo",
                            )
                            .on_hover_text("Undo what the assistant just applied")
                            .clicked()
                            {
                                *action = Some(SidePanelAction::Undo);
                            }
                        }
                    },
                );
            }

            if let Some(err) = &status.ai_last_error {
                error_card(ui, &format!("Error: {err}"));
            }
            if let Some(err) = &status.ai_proposal_parse_error {
                error_card(ui, &format!("Proposal parse error: {err}"));
            }
            if status.ai_has_proposal {
                draw_proposal(ui, status, action);
            }
        });
}

fn draw_welcome(ui: &mut egui::Ui, status: &SidePanelStatus) {
    ui.add_space(space::S2);
    ui.vertical_centered(|ui| {
        ui.label(
            RichText::new(icons::SPARKLE)
                .size(26.0)
                .color(TOKENS.text_muted),
        );
        ui.label(
            RichText::new("What should we change?")
                .size(text::BODY + 2.0)
                .color(TOKENS.text),
        );
    });
    components::hint(
        ui,
        "Describe a change to the loaded model. The assistant can move parts back \
         into place and create part animations, then you can play them under \
         Part animations.",
    );
    ui.add_space(space::S1);
    ui.add_enabled_ui(status.chatgpt_plan_usage, |ui| {
        for (label, prompt) in SUGGESTIONS {
            let resp = ui
                .add(
                    egui::Button::new(
                        RichText::new(format!("{}  {label}", icons::MAGIC_WAND)).color(TOKENS.text),
                    )
                    .fill(TOKENS.surface)
                    .min_size(egui::vec2(ui.available_width(), size::CONTROL)),
                )
                .on_hover_text(prompt)
                .on_disabled_hover_text("Sign in first");
            if resp.clicked() {
                ui.memory_mut(|m| {
                    m.data
                        .insert_temp(egui::Id::new(INPUT_ID), prompt.to_string())
                });
            }
        }
    });
}

fn bubble(ui: &mut egui::Ui, is_user: bool, content: &str, max_width: f32) {
    let layout = if is_user {
        Layout::right_to_left(Align::TOP)
    } else {
        Layout::left_to_right(Align::TOP)
    };
    ui.with_layout(layout, |ui| {
        let (fill, rounding) = if is_user {
            (
                TOKENS.surface_active,
                egui::Rounding {
                    nw: radius::XL,
                    ne: radius::XL,
                    sw: radius::XL,
                    se: radius::SM,
                },
            )
        } else {
            (
                TOKENS.surface,
                egui::Rounding {
                    nw: radius::XL,
                    ne: radius::XL,
                    sw: radius::SM,
                    se: radius::XL,
                },
            )
        };
        Frame::none()
            .fill(fill)
            .rounding(rounding)
            .inner_margin(Margin::symmetric(10.0, 7.0))
            .show(ui, |ui| {
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.set_max_width(max_width - 20.0);
                    if !is_user {
                        ui.label(
                            RichText::new(format!("{}  Assistant", icons::SPARKLE))
                                .size(text::SMALL)
                                .color(TOKENS.text_subtle),
                        );
                    }
                    ui.add(egui::Label::new(RichText::new(content).color(TOKENS.text)).wrap());
                });
            });
    });
}

fn error_card(ui: &mut egui::Ui, message: &str) {
    components::card(
        ui,
        TOKENS.error.gamma_multiply(0.10),
        TOKENS.error.gamma_multiply(0.5),
        |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(icons::WARNING).color(TOKENS.error));
                ui.label(RichText::new(message).color(TOKENS.error));
            });
        },
    );
}

fn draw_proposal(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    components::card(ui, TOKENS.panel, TOKENS.border, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Proposed changes")
                    .strong()
                    .color(TOKENS.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if status.ai_proposal_valid {
                    components::pill(ui, "Dry-run OK", TOKENS.success);
                } else {
                    components::pill(ui, "Needs fixes", TOKENS.error);
                }
            });
        });
        if !status.ai_proposal_summary.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new(&status.ai_proposal_summary).color(TOKENS.text_muted),
                )
                .wrap(),
            );
        }
        if status.ai_proposal_requires_approval || status.ai_proposal_confidence.is_some() {
            ui.horizontal_wrapped(|ui| {
                if status.ai_proposal_requires_approval {
                    components::pill(ui, "Approval required", TOKENS.warning);
                }
                if let Some(confidence) = status.ai_proposal_confidence {
                    components::pill(
                        ui,
                        &format!("Confidence {:.0}%", confidence * 100.0),
                        TOKENS.text_muted,
                    );
                }
            });
        }

        let n = status.ai_proposal_commands.len();
        egui::CollapsingHeader::new(
            RichText::new(format!("{n} command{}", if n == 1 { "" } else { "s" }))
                .size(text::SMALL + 1.0)
                .color(TOKENS.text_muted),
        )
        .id_salt("ai-proposal-commands")
        .default_open(n <= 4)
        .show(ui, |ui| {
            for row in &status.ai_proposal_commands {
                ui.label(
                    RichText::new(&row.command_name)
                        .monospace()
                        .color(TOKENS.text),
                );
                if !row.comment.is_empty() {
                    components::hint(ui, &row.comment);
                }
            }
        });

        if !status.ai_proposal_changes.is_empty() {
            egui::CollapsingHeader::new(
                RichText::new("Predicted changes")
                    .size(text::SMALL + 1.0)
                    .color(TOKENS.text_muted),
            )
            .id_salt("ai-proposal-changes")
            .show(ui, |ui| {
                for change in status.ai_proposal_changes.iter().take(8) {
                    components::hint(ui, change);
                }
            });
        }
        for warning in &status.ai_proposal_warnings {
            ui.label(
                RichText::new(format!("{}  {warning}", icons::WARNING))
                    .size(text::SMALL + 1.0)
                    .color(TOKENS.warning),
            );
        }
        for error in &status.ai_proposal_errors {
            ui.label(
                RichText::new(format!("{}  {error}", icons::WARNING_CIRCLE))
                    .size(text::SMALL + 1.0)
                    .color(TOKENS.error),
            );
        }

        ui.add_space(space::S1);
        ui.columns(2, |cols| {
            let can_apply =
                status.ai_proposal_valid && !status.ai_loading && !status.ai_proposal_applied;
            let label = if status.ai_proposal_applied {
                "Applied"
            } else {
                "Apply"
            };
            if cols[0]
                .add_enabled_ui(can_apply, |ui| {
                    components::primary_button_wide(ui, icons::CHECK, label)
                })
                .inner
                .clicked()
            {
                *action = Some(SidePanelAction::AiApplyProposal);
            }
            if components::secondary_button_wide(&mut cols[1], icons::ARROW_CLOCKWISE, "Dry-run")
                .clicked()
            {
                *action = Some(SidePanelAction::AiDryRunProposal);
            }
        });
        ui.columns(2, |cols| {
            if components::secondary_button_wide(&mut cols[0], icons::FLOPPY_DISK, "Save script")
                .on_hover_text("Save the proposal as a script file")
                .clicked()
            {
                *action = Some(SidePanelAction::AiSaveProposalAsScript);
            }
            if components::secondary_button_wide(&mut cols[1], icons::X, "Reject").clicked() {
                *action = Some(SidePanelAction::AiRejectProposal);
            }
        });
    });
}

// ── Composer ─────────────────────────────────────────────────────────────

fn draw_composer(
    ui: &mut egui::Ui,
    status: &SidePanelStatus,
    action: &mut Option<SidePanelAction>,
) {
    let input_id = egui::Id::new(INPUT_ID);
    let mut input: String = ui.memory(|m| m.data.get_temp(input_id).unwrap_or_default());

    let hint = if status.chatgpt_plan_usage {
        "Ask the assistant to fix or animate the model…"
    } else {
        "Sign in above to chat"
    };
    let resp = ui.add(
        egui::TextEdit::multiline(&mut input)
            .id(input_id.with("edit"))
            .hint_text(components::placeholder(hint))
            .desired_width(f32::INFINITY)
            .desired_rows(3)
            .margin(egui::vec2(10.0, 8.0)),
    );
    ui.memory_mut(|m| m.data.insert_temp(input_id, input.clone()));

    let can_send = !input.trim().is_empty() && !status.ai_loading && status.chatgpt_plan_usage;
    let send_label = if status.ai_loading {
        "Thinking…"
    } else {
        "Send"
    };

    ui.add_space(space::S1);
    ui.horizontal(|ui| {
        if components::icon_button(ui, icons::BROOM, "Clear chat").clicked() {
            *action = Some(SidePanelAction::AiClearChat);
        }
        ui.label(
            RichText::new("Ctrl+Enter to send")
                .size(text::SMALL)
                .color(TOKENS.text_subtle),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let send = ui
                .add_enabled_ui(can_send, |ui| {
                    components::primary_button(ui, icons::PAPER_PLANE, send_label)
                })
                .inner;
            let send = if status.chatgpt_plan_usage {
                send
            } else {
                send.on_disabled_hover_text("Sign in with ChatGPT first")
            };
            if send.clicked() && can_send {
                *action = Some(SidePanelAction::AiSendMessage(input.trim().to_string()));
                ui.memory_mut(|m| m.data.insert_temp(input_id, String::new()));
            }
        });
    });
    if status.chatgpt_plan_usage {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(
                RichText::new("Using your ChatGPT plan ·")
                    .size(text::SMALL)
                    .color(TOKENS.text_subtle),
            );
            if ui
                .link(RichText::new("Manage usage").size(text::SMALL))
                .on_hover_text("Opens ChatGPT's usage settings")
                .clicked()
            {
                *action = Some(SidePanelAction::AiOpenManageUsage);
            }
        });
    }

    // Send on Ctrl+Enter (when the text field is focused).
    if resp.has_focus()
        && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter))
        && can_send
    {
        *action = Some(SidePanelAction::AiSendMessage(input.trim().to_string()));
        ui.memory_mut(|m| m.data.insert_temp(input_id, String::new()));
    }
}
