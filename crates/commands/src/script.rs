//! Command scripting: save, load, dry-run, and replay structured sequences of
//! commands. Scripts are dedicated JSON documents (`scriptVersion`, `name`,
//! `commands`) — distinct from raw command-history dumps.
//!
//! Execution routes every step through the normal `CommandRouter`, so the undo
//! stack and validation pipeline work identically to UI-driven mutations.

use serde::{Deserialize, Serialize};

use crate::{
    CommandEnvelope, CommandError, CommandName, CommandPayload, CommandResult, CommandSource,
    ValidationResult,
};

// ── Data types ─────────────────────────────────────────────────────────────────

/// One step in a `CommandScript`. Stores only name + payload; envelope
/// ids/timestamps are generated fresh at execution time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStep {
    pub name: CommandName,
    pub payload: CommandPayload,
    /// Optional human comment; not used during execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// A saved sequence of commands that can be executed, dry-run, or replayed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandScript {
    /// Always 1 for this release.
    #[serde(default = "default_script_version")]
    pub script_version: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// When `true`, execution halts on the first error and the remaining steps
    /// are skipped. When `false`, errors are recorded but execution continues.
    #[serde(default = "default_stop_on_error")]
    pub stop_on_error: bool,
    pub commands: Vec<ScriptStep>,
}

fn default_script_version() -> u32 {
    1
}
fn default_stop_on_error() -> bool {
    true
}

impl CommandScript {
    /// Parse from JSON text.
    pub fn from_json(json: &str) -> Result<Self, CommandError> {
        serde_json::from_str(json).map_err(|e| CommandError::Deserialize(e.to_string()))
    }

    /// Serialize to pretty-printed JSON.
    pub fn to_json(&self) -> Result<String, CommandError> {
        serde_json::to_string_pretty(self).map_err(|e| CommandError::Serialize(e.to_string()))
    }
}

/// Per-step result inside a `ScriptRunReport`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptStepResult {
    pub step_index: usize,
    pub command_name: String,
    pub success: bool,
    /// Present when the step failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Present when dry-running — describes what would change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run_note: Option<String>,
}

/// Full outcome of running or dry-running a `CommandScript`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptRunReport {
    pub script_name: String,
    pub dry_run: bool,
    pub total_steps: usize,
    pub executed_steps: usize,
    pub failed_steps: usize,
    pub halted_early: bool,
    pub steps: Vec<ScriptStepResult>,
}

impl ScriptRunReport {
    pub fn success(&self) -> bool {
        self.failed_steps == 0
    }

    pub fn to_json(&self) -> Result<String, CommandError> {
        serde_json::to_string_pretty(self).map_err(|e| CommandError::Serialize(e.to_string()))
    }
}

/// Options for exporting `CommandHistory` as a `CommandScript`.
#[derive(Debug, Clone, Default)]
pub struct HistoryExportOptions {
    /// Script name embedded in the output.
    pub name: String,
    /// Optional description.
    pub description: String,
}

// ── Filtering helpers ──────────────────────────────────────────────────────────

/// Returns `true` when a command should be included in exported scripts.
/// Excludes: `history.*`, `legacy.undoable`, `editor.set_mode`,
/// `animation.set_active_clip` (view-only state), `selection.*`.
pub fn is_scriptable(name: CommandName) -> bool {
    !matches!(
        name,
        CommandName::HistoryUndo
            | CommandName::HistoryRedo
            | CommandName::LegacyUndoable
            | CommandName::EditorSetMode
            | CommandName::AnimationSetActiveClip
            | CommandName::SelectionSet
            | CommandName::SelectionClear
            | CommandName::ProjectNew
            | CommandName::ProjectOpen
            | CommandName::ProjectSave
            | CommandName::ProjectSaveAs
            | CommandName::ProjectClose
            | CommandName::ProjectValidate
    )
}

/// Returns `true` when a command source should be included in exported scripts.
/// Includes: Ui, AiPrompt, Script, Mcp. Excludes: Test, Replay.
pub fn is_scriptable_source(source: CommandSource) -> bool {
    matches!(
        source,
        CommandSource::Ui | CommandSource::AiPrompt | CommandSource::Script | CommandSource::Mcp
    )
}

// ── Script execution helpers (used by CommandRouter) ──────────────────────────

/// Build a `CommandEnvelope` from a `ScriptStep` with a fresh id and timestamp.
pub fn step_to_envelope(step: &ScriptStep, step_index: usize, timestamp: &str) -> CommandEnvelope {
    CommandEnvelope::new(
        format!("script_step_{step_index}"),
        timestamp,
        CommandSource::Script,
        step.payload.clone(),
    )
}

/// Run a single step against an execute closure and build its result record.
pub fn run_step<F>(
    step: &ScriptStep,
    step_index: usize,
    timestamp: &str,
    dry_run: bool,
    execute: F,
) -> ScriptStepResult
where
    F: FnOnce(CommandEnvelope) -> Result<CommandResult, CommandError>,
{
    let env = step_to_envelope(step, step_index, timestamp);
    if dry_run {
        // Dry-run: record what would execute without mutating.
        ScriptStepResult {
            step_index,
            command_name: step.name.as_str().to_string(),
            success: true,
            error: None,
            dry_run_note: Some(format!("would execute {}", step.name.as_str())),
        }
    } else {
        match execute(env) {
            Ok(_) => ScriptStepResult {
                step_index,
                command_name: step.name.as_str().to_string(),
                success: true,
                error: None,
                dry_run_note: None,
            },
            Err(e) => ScriptStepResult {
                step_index,
                command_name: step.name.as_str().to_string(),
                success: false,
                error: Some(e.to_string()),
                dry_run_note: None,
            },
        }
    }
}

// ── Validation ────────────────────────────────────────────────────────────────

/// Validate a `ScriptStep` without executing — checks name/payload consistency.
pub fn validate_step(step: &ScriptStep) -> ValidationResult {
    if step.name != step.payload.name() {
        ValidationResult::error(
            "NAME_PAYLOAD_MISMATCH",
            format!(
                "step name {} does not match payload {}",
                step.name.as_str(),
                step.payload.name().as_str()
            ),
        )
    } else {
        ValidationResult::valid()
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SelectionSetPayload;

    fn sample_script() -> CommandScript {
        CommandScript {
            script_version: 1,
            name: "Test Script".into(),
            description: "A sample script".into(),
            stop_on_error: true,
            commands: vec![ScriptStep {
                name: CommandName::SelectionSet,
                payload: CommandPayload::SelectionSet(SelectionSetPayload {
                    object_ids: vec!["avatar_001".into()],
                }),
                comment: Some("select avatar".into()),
            }],
        }
    }

    #[test]
    fn script_json_round_trips() {
        let script = sample_script();
        let json = script.to_json().expect("serialize");
        let back = CommandScript::from_json(&json).expect("deserialize");
        assert_eq!(script, back);
        // JSON contains expected keys.
        assert!(json.contains("scriptVersion"));
        assert!(json.contains("stopOnError"));
        assert!(json.contains("commands"));
    }

    #[test]
    fn is_scriptable_excludes_non_scriptable_commands() {
        assert!(!is_scriptable(CommandName::HistoryUndo));
        assert!(!is_scriptable(CommandName::HistoryRedo));
        assert!(!is_scriptable(CommandName::LegacyUndoable));
        assert!(!is_scriptable(CommandName::EditorSetMode));
        assert!(!is_scriptable(CommandName::SelectionSet));
        // Mutating commands are scriptable.
        assert!(is_scriptable(CommandName::AvatarEquipAsset));
        assert!(is_scriptable(CommandName::PoseApply));
        assert!(is_scriptable(CommandName::ExpressionApplyPreset));
        assert!(is_scriptable(CommandName::AnimationCreateClip));
    }

    #[test]
    fn validate_step_catches_name_payload_mismatch() {
        let bad_step = ScriptStep {
            name: CommandName::SelectionSet, // name says SelectionSet…
            payload: CommandPayload::SelectionSet(SelectionSetPayload {
                object_ids: vec!["ok".into()],
            }),
            comment: None,
        };
        // Matching — should be valid.
        assert!(validate_step(&bad_step).valid);

        // Mismatched name.
        let mismatched = ScriptStep {
            name: CommandName::AvatarEquipAsset, // wrong name
            payload: CommandPayload::SelectionSet(SelectionSetPayload {
                object_ids: vec!["x".into()],
            }),
            comment: None,
        };
        assert!(!validate_step(&mismatched).valid);
    }

    #[test]
    fn history_export_options_defaults() {
        let opts = HistoryExportOptions::default();
        assert!(opts.name.is_empty());
        assert!(opts.description.is_empty());
    }

    #[test]
    fn script_run_report_success_flag() {
        let report = ScriptRunReport {
            script_name: "x".into(),
            dry_run: false,
            total_steps: 2,
            executed_steps: 2,
            failed_steps: 0,
            halted_early: false,
            steps: vec![],
        };
        assert!(report.success());

        let failing = ScriptRunReport {
            failed_steps: 1,
            ..report
        };
        assert!(!failing.success());
    }
}
