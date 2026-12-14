//! Dry-run validation system (Stage 29).
//!
//! Extends the boolean `valid/invalid` check from Stage 18 into a first-class
//! preview surface: each command returns `PredictedChange` entries describing
//! what it would alter, plus aggregated severity diagnostics.
//!
//! Preview computation is **non-mutating** — it never clones GPU-backed state.

use serde::{Deserialize, Serialize};

use crate::validation::{ValidationResult, ValidationSeverity, ValidationWarning};

// ── Core types ─────────────────────────────────────────────────────────────────

/// One predicted state transition a command would apply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PredictedChange {
    /// Human-readable path of what changes (e.g. `"avatar.expression"`,
    /// `"bone_head.translation"`).
    pub target: String,
    /// String representation of the value before the change (`None` = unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// String representation of the value after the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Optional human note (e.g. "creates new clip").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl PredictedChange {
    pub fn new(
        target: impl Into<String>,
        before: Option<String>,
        after: impl Into<String>,
    ) -> Self {
        Self {
            target: target.into(),
            before,
            after: Some(after.into()),
            note: None,
        }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

/// Full dry-run result for a single command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunReport {
    pub command_name: String,
    /// `false` when any diagnostic has severity `error` or `fatal`.
    pub valid: bool,
    pub diagnostics: Vec<ValidationWarning>,
    pub predicted_changes: Vec<PredictedChange>,
}

impl DryRunReport {
    /// Build from a `ValidationResult` plus pre-computed predictions.
    pub fn from_validation(
        command_name: &str,
        validation: ValidationResult,
        predicted_changes: Vec<PredictedChange>,
    ) -> Self {
        Self {
            command_name: command_name.to_string(),
            valid: validation.valid,
            diagnostics: validation.warnings,
            predicted_changes,
        }
    }

    /// Returns the highest `ValidationSeverity` across all diagnostics, or
    /// `None` when there are no diagnostics.
    pub fn max_severity(&self) -> Option<ValidationSeverity> {
        self.diagnostics
            .iter()
            .map(|d| d.severity)
            .max_by_key(|s| match s {
                ValidationSeverity::Info => 0,
                ValidationSeverity::Warning => 1,
                ValidationSeverity::Error => 2,
                ValidationSeverity::Fatal => 3,
            })
    }

    pub fn has_fatal(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| matches!(d.severity, ValidationSeverity::Fatal))
    }

    pub fn has_errors(&self) -> bool {
        !self.valid
    }
}

/// Aggregated dry-run result for a batch of commands (from `dry_run_script`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunBatchReport {
    /// One report per step (only steps reached before a fatal halt).
    pub reports: Vec<DryRunReport>,
    /// `false` when any step has `valid = false`.
    pub valid: bool,
    pub error_count: usize,
    pub fatal_count: usize,
    /// Index of the first step with a `fatal` diagnostic (if any).
    pub first_fatal_index: Option<usize>,
    pub total_steps: usize,
}

impl DryRunBatchReport {
    pub fn to_json(&self) -> Result<String, crate::CommandError> {
        serde_json::to_string_pretty(self)
            .map_err(|e| crate::CommandError::Serialize(e.to_string()))
    }
}

/// What earlier steps of a dry-run batch would have changed, for the steps
/// whose validity depends on it. Without this, `animation.delete_part_clip`
/// of a clip created two steps earlier would be rejected because the clip
/// does not exist *yet*.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BatchContext {
    /// Part clips that exist after the steps recorded so far.
    pub part_clip_ids: Vec<String>,
    /// Parts earlier `part.segment` steps create.
    pub added_parts: Vec<String>,
    /// Parts earlier `part.merge` steps remove.
    pub removed_parts: Vec<String>,
}

impl BatchContext {
    /// Start from the runtime's current state.
    pub fn new<R: crate::CommandRuntime>(runtime: &R) -> Self {
        Self {
            part_clip_ids: runtime.part_clip_ids(),
            added_parts: Vec::new(),
            removed_parts: Vec::new(),
        }
    }

    /// Dry-run `payload` as if every step recorded so far had run.
    pub fn dry_run<R: crate::CommandRuntime>(
        &self,
        runtime: &R,
        payload: &crate::CommandPayload,
    ) -> DryRunReport {
        use crate::CommandPayload;
        let pending = |part: &str| self.added_parts.iter().any(|p| p == part);
        let validation = match payload {
            CommandPayload::AnimationCreatePartClip(p) => runtime
                .validate_animation_create_part_clip_after(
                    p,
                    &self.part_clip_ids,
                    &self.added_parts,
                    &self.removed_parts,
                ),
            // A part an earlier step creates can't be judged against the
            // model yet: check the payload alone (the grouped apply is all or
            // nothing, so a real problem still stops the whole proposal).
            CommandPayload::PartSegment(p) if pending(&p.part) => {
                crate::parts::segment_basic_validation(p)
            }
            CommandPayload::PartSetPivot(p) if pending(&p.part) => p.basic_validation(),
            CommandPayload::PartMerge(p) if pending(&p.part) => crate::ValidationResult::valid(),
            CommandPayload::AnimationDeletePartClip(p) => {
                runtime.validate_animation_delete_part_clip(p, &self.part_clip_ids)
            }
            _ => return runtime.build_dry_run_report(payload),
        };
        let changes = if validation.valid {
            runtime.preview_command_payload(payload)
        } else {
            Vec::new()
        };
        DryRunReport::from_validation(payload.name().as_str(), validation, changes)
    }

    /// Record the effect of a step that passed its dry-run.
    pub fn record(&mut self, payload: &crate::CommandPayload) {
        use crate::CommandPayload;
        match payload {
            CommandPayload::AnimationCreatePartClip(p) => self.part_clip_ids.push(p.clip_id()),
            CommandPayload::AnimationDeletePartClip(p) => {
                self.part_clip_ids.retain(|id| *id != p.clip_id)
            }
            CommandPayload::PartSegment(p) => {
                for spec in &p.into {
                    self.removed_parts.retain(|n| *n != spec.name);
                    self.added_parts.push(spec.name.clone());
                }
            }
            CommandPayload::PartMerge(p) => {
                self.added_parts.retain(|n| *n != p.part);
                self.removed_parts.push(p.part.clone());
            }
            _ => {}
        }
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validation::{ValidationResult, ValidationSeverity, ValidationWarning};

    #[test]
    fn dry_run_report_valid_from_clean_validation() {
        let report = DryRunReport::from_validation(
            "transform.set_translation",
            ValidationResult::valid(),
            vec![PredictedChange::new(
                "bone_head.translation",
                Some("[0,0,0]".into()),
                "[1,2,3]",
            )],
        );
        assert!(report.valid);
        assert!(report.diagnostics.is_empty());
        assert_eq!(report.predicted_changes.len(), 1);
        assert_eq!(report.max_severity(), None);
    }

    #[test]
    fn dry_run_report_invalid_from_error_validation() {
        let report = DryRunReport::from_validation(
            "avatar.equip_asset",
            ValidationResult::error("NOT_FOUND", "asset not found"),
            vec![],
        );
        assert!(!report.valid);
        assert!(report.has_errors());
        assert_eq!(report.max_severity(), Some(ValidationSeverity::Error));
    }

    #[test]
    fn severity_levels_order_correctly() {
        let mut result = ValidationResult::valid();
        result.warnings.push(ValidationWarning {
            code: "W1".into(),
            message: "a warning".into(),
            severity: ValidationSeverity::Warning,
        });
        result.warnings.push(ValidationWarning {
            code: "F1".into(),
            message: "a fatal".into(),
            severity: ValidationSeverity::Fatal,
        });
        let report = DryRunReport::from_validation("cmd", result, vec![]);
        assert_eq!(report.max_severity(), Some(ValidationSeverity::Fatal));
        assert!(report.has_fatal());
    }

    #[test]
    fn predicted_change_builder() {
        let change = PredictedChange::new("avatar.expression", Some("neutral".into()), "happy")
            .with_note("changes face texture");
        assert_eq!(change.target, "avatar.expression");
        assert_eq!(change.before.as_deref(), Some("neutral"));
        assert_eq!(change.after.as_deref(), Some("happy"));
        assert_eq!(change.note.as_deref(), Some("changes face texture"));
    }

    #[test]
    fn batch_report_aggregates_validity() {
        let ok = DryRunReport::from_validation("cmd_a", ValidationResult::valid(), vec![]);
        let bad =
            DryRunReport::from_validation("cmd_b", ValidationResult::error("ERR", "fail"), vec![]);
        let batch = DryRunBatchReport {
            valid: false,
            error_count: 1,
            fatal_count: 0,
            first_fatal_index: None,
            total_steps: 2,
            reports: vec![ok, bad],
        };
        assert!(!batch.valid);
        assert_eq!(batch.error_count, 1);
        assert_eq!(batch.first_fatal_index, None);
    }
}
