//! Rigid-part commands: place a part of the loaded model, reset it, and
//! author part motion clips (`animation::PartClip`).
//!
//! The payloads live here together with the pure geometry they imply, so the
//! app and the test runtimes compute identical results:
//!
//! * `part.place` edits the part's vertices (and normals) in model space. It
//!   rotates / uniformly scales the part about its current bounding-box
//!   centre, then moves it so that centre lands on `center` (if given).
//! * Part clips get a stable id derived from their name
//!   (see [`part_clip_id`]), so a later step of the same proposal can refer
//!   to a clip an earlier step creates.

use animation::{PartClip, PartTrack, SegmentRequest, Shape};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::ValidationResult;

/// Largest / smallest uniform scale `part.place` accepts in one step.
pub const PART_SCALE_RANGE: (f32, f32) = (0.01, 100.0);

/// Move, rotate and/or uniformly scale one rigid part of the loaded model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartPlacePayload {
    /// Part name, exactly as the app lists it.
    pub part: String,
    /// Model-space position the part's bounding-box centre should end up at.
    /// Omit to keep the centre where it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center: Option<[f32; 3]>,
    /// Rotation applied about the part's current bounding-box centre,
    /// `[x, y, z]` degrees composed as `Ry * Rx * Rz` (relative to how the
    /// part sits now, not to the file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_degrees: Option<[f32; 3]>,
    /// Uniform scale factor about the centre (1 = unchanged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
}

impl PartPlacePayload {
    /// Runtime-independent checks: a part name, at least one change, finite
    /// numbers, a sane scale.
    pub fn basic_validation(&self) -> ValidationResult {
        if self.part.trim().is_empty() {
            return ValidationResult::error("EMPTY_PART", "`part` must name a part");
        }
        if self.center.is_none() && self.rotation_degrees.is_none() && self.scale.is_none() {
            return ValidationResult::error(
                "NO_CHANGE",
                "give at least one of `center`, `rotationDegrees`, `scale`",
            );
        }
        let finite = self
            .center
            .iter()
            .flatten()
            .chain(self.rotation_degrees.iter().flatten())
            .chain(self.scale.iter())
            .all(|v| v.is_finite());
        if !finite {
            return ValidationResult::error("NON_FINITE", "all values must be finite numbers");
        }
        if let Some(scale) = self.scale {
            let (lo, hi) = PART_SCALE_RANGE;
            if !(lo..=hi).contains(&scale) {
                return ValidationResult::error(
                    "BAD_SCALE",
                    format!("scale must be within {lo}..={hi} (1 = unchanged), got {scale}"),
                );
            }
        }
        ValidationResult::valid()
    }

    /// The rotation as a quaternion (identity when absent).
    pub fn rotation(&self) -> Quat {
        self.rotation_degrees
            .map(|d| animation::part_clip::euler_degrees_to_quat(Vec3::from(d)))
            .unwrap_or(Quat::IDENTITY)
    }

    pub fn scale_factor(&self) -> f32 {
        self.scale.unwrap_or(1.0)
    }
}

/// `part.segment`: split a part into new named parts (see
/// [`animation::segment`]). The payload is the segmentation request itself.
pub type PartSegmentPayload = SegmentRequest;

/// Checks that need only the payload (no model): names, finite numbers,
/// shape sanity. The runtime adds the model checks (part exists, selections
/// match vertices, regions exist).
pub fn segment_basic_validation(payload: &PartSegmentPayload) -> ValidationResult {
    if payload.part.trim().is_empty() {
        return ValidationResult::error("EMPTY_PART", "`part` must name the part to split");
    }
    if payload.into.is_empty() {
        return ValidationResult::error("NO_NEW_PARTS", "`into` must list at least one new part");
    }
    if let Some(w) = payload.blend_width {
        if !(w.is_finite() && w >= 0.0) {
            return ValidationResult::error(
                "BAD_BLEND_WIDTH",
                "blendWidth must be finite and >= 0",
            );
        }
    }
    let mut seen: Vec<&str> = Vec::new();
    for spec in &payload.into {
        if !animation::segment::valid_part_name(&spec.name) {
            return ValidationResult::error(
                "BAD_NAME",
                format!(
                    "part name '{}' must be 1-64 letters, digits, '_' or '-'",
                    spec.name
                ),
            );
        }
        if seen.contains(&spec.name.as_str()) || spec.name == payload.part {
            return ValidationResult::error(
                "DUPLICATE_NAME",
                format!("part name '{}' is used twice", spec.name),
            );
        }
        seen.push(&spec.name);
        if spec.pivot.is_some_and(|p| !p.iter().all(|v| v.is_finite())) {
            return ValidationResult::error("NON_FINITE", "pivot must be finite numbers");
        }
        if spec
            .blend_width
            .is_some_and(|w| !(w.is_finite() && w >= 0.0))
        {
            return ValidationResult::error(
                "BAD_BLEND_WIDTH",
                "blendWidth must be finite and >= 0",
            );
        }
        for shape in spec
            .select
            .include
            .iter()
            .chain(&spec.select.require)
            .chain(&spec.select.exclude)
        {
            let ok = match shape {
                Shape::Region(name) => !name.trim().is_empty(),
                Shape::Box { min, max } => {
                    min.iter().chain(max).all(|v| v.is_finite()) && (0..3).all(|a| min[a] <= max[a])
                }
                Shape::Sphere { center, radius } => {
                    center.iter().all(|v| v.is_finite()) && radius.is_finite() && *radius > 0.0
                }
                Shape::HalfSpace { point, normal } => {
                    point.iter().chain(normal).all(|v| v.is_finite())
                        && normal.iter().any(|v| *v != 0.0)
                }
                Shape::Component(animation::ComponentRef::Near(p)) => {
                    p.iter().all(|v| v.is_finite())
                }
                Shape::Component(animation::ComponentRef::Index(_)) => true,
                Shape::Nearest { point, others } => {
                    !others.is_empty()
                        && point
                            .iter()
                            .chain(others.iter().flatten())
                            .all(|v| v.is_finite())
                }
            };
            if !ok {
                return ValidationResult::error(
                    "BAD_SHAPE",
                    format!(
                        "a selector of '{}' is invalid (finite numbers, radius > 0, \
                         non-zero normal, box min <= max, nearest needs `others`)",
                        spec.name
                    ),
                );
            }
        }
    }
    ValidationResult::valid()
}

/// `part.set_pivot`: move the point a part rotates about (its hinge).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartSetPivotPayload {
    pub part: String,
    /// Model-space point.
    pub pivot: [f32; 3],
}

impl PartSetPivotPayload {
    pub fn basic_validation(&self) -> ValidationResult {
        if self.part.trim().is_empty() {
            return ValidationResult::error("EMPTY_PART", "`part` must name a part");
        }
        if !self.pivot.iter().all(|v| v.is_finite()) {
            return ValidationResult::error("NON_FINITE", "pivot must be finite numbers");
        }
        ValidationResult::valid()
    }
}

/// `part.merge`: fold a segmented part (and the parts riding on it) back
/// into the part it was carved from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartMergePayload {
    pub part: String,
}

/// Put one part (or every part) back where the file has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartResetPayload {
    /// Part name; omit to reset every part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
}

/// Create a rigid-part motion clip and start playing it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnimationCreatePartClipPayload {
    pub name: String,
    pub duration_seconds: f32,
    #[serde(default)]
    pub looping: bool,
    #[serde(default)]
    pub tracks: Vec<PartTrack>,
}

impl AnimationCreatePartClipPayload {
    /// The id the clip will get.
    pub fn clip_id(&self) -> String {
        part_clip_id(&self.name)
    }

    pub fn to_clip(&self) -> PartClip {
        PartClip {
            id: self.clip_id(),
            name: self.name.trim().to_string(),
            duration_seconds: self.duration_seconds,
            looping: self.looping,
            tracks: self.tracks.clone(),
        }
    }

    /// Checks that need only the payload, the model's part names and the ids
    /// of the clips that exist when this step runs.
    pub fn validation(&self, part_names: &[&str], existing_ids: &[String]) -> ValidationResult {
        if self.name.trim().is_empty() {
            return ValidationResult::error("EMPTY_NAME", "clip `name` must not be empty");
        }
        if part_names.is_empty() {
            return ValidationResult::error(
                "NO_PARTS",
                "the loaded model has no movable parts (load a static model first)",
            );
        }
        if self.tracks.is_empty() {
            return ValidationResult::error("NO_TRACKS", "a part clip needs at least one track");
        }
        let id = self.clip_id();
        if existing_ids.contains(&id) {
            return ValidationResult::error(
                "DUPLICATE_CLIP",
                format!(
                    "a part clip with id '{id}' already exists; delete it first \
                     (animation.delete_part_clip) or choose another name"
                ),
            );
        }
        match self.to_clip().validate(part_names) {
            Ok(()) => ValidationResult::valid(),
            Err(e) => ValidationResult::error("INVALID_CLIP", e.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnimationDeletePartClipPayload {
    pub clip_id: String,
}

impl AnimationDeletePartClipPayload {
    pub fn validation(&self, existing_ids: &[String]) -> ValidationResult {
        if existing_ids.contains(&self.clip_id) {
            ValidationResult::valid()
        } else if existing_ids.is_empty() {
            ValidationResult::error(
                "CLIP_NOT_FOUND",
                format!("no part clip '{}' (there are none)", self.clip_id),
            )
        } else {
            ValidationResult::error(
                "CLIP_NOT_FOUND",
                format!(
                    "no part clip '{}' (known: {})",
                    self.clip_id,
                    existing_ids.join(", ")
                ),
            )
        }
    }
}

/// Stable clip id for a clip name: `part_clip_<snake_case_name>`.
pub fn part_clip_id(name: &str) -> String {
    let mut token = String::with_capacity(name.len());
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            token.push(ch.to_ascii_lowercase());
        } else if !token.ends_with('_') {
            token.push('_');
        }
    }
    let token = token.trim_matches('_');
    if token.is_empty() {
        "part_clip".to_string()
    } else {
        format!("part_clip_{token}")
    }
}

/// Axis-aligned bounds of `positions`; `None` when empty.
pub fn bounds(positions: &[[f32; 3]]) -> Option<(Vec3, Vec3)> {
    let mut iter = positions.iter().map(|p| Vec3::from(*p));
    let first = iter.next()?;
    Some(iter.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p))))
}

/// Bounding-box centre of `positions`; `None` when empty.
pub fn bounds_center(positions: &[[f32; 3]]) -> Option<Vec3> {
    bounds(positions).map(|(lo, hi)| (lo + hi) * 0.5)
}

/// Apply `payload` to one part's vertices (and normals, when given; they
/// must be parallel to `positions`). Rotation and scale pivot on the current
/// bounding-box centre; afterwards the part is translated so its new
/// bounding-box centre lands on `payload.center` (if set). Returns `false`
/// for an empty part.
pub fn place_part(
    positions: &mut [[f32; 3]],
    normals: Option<&mut [[f32; 3]]>,
    payload: &PartPlacePayload,
) -> bool {
    let Some(pivot) = bounds_center(positions) else {
        return false;
    };
    let rotation = payload.rotation();
    let scale = payload.scale_factor();
    if rotation != Quat::IDENTITY || scale != 1.0 {
        for p in positions.iter_mut() {
            *p = (pivot + rotation * ((Vec3::from(*p) - pivot) * scale)).to_array();
        }
        if rotation != Quat::IDENTITY {
            if let Some(normals) = normals {
                for n in normals.iter_mut() {
                    *n = (rotation * Vec3::from(*n)).normalize_or_zero().to_array();
                }
            }
        }
    }
    if let Some(target) = payload.center {
        let now = bounds_center(positions).unwrap_or(pivot);
        let shift = Vec3::from(target) - now;
        if shift != Vec3::ZERO {
            for p in positions.iter_mut() {
                *p = (Vec3::from(*p) + shift).to_array();
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rotor() -> Vec<[f32; 3]> {
        // A flat two-blade rotor in the XZ plane around (0, 3, 0).
        vec![
            [-5.0, 3.0, -0.2],
            [5.0, 3.0, -0.2],
            [5.0, 3.0, 0.2],
            [-5.0, 3.0, 0.2],
        ]
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        Vec3::from(a).abs_diff_eq(Vec3::from(b), 1e-4)
    }

    #[test]
    fn payload_parses_camel_case_and_rejects_unknown_keys() {
        let p: PartPlacePayload = serde_json::from_value(json!({
            "part": "blades_0", "center": [0, 3, 0], "rotationDegrees": [90, 0, 0], "scale": 1.0
        }))
        .unwrap();
        assert_eq!(p.rotation_degrees, Some([90.0, 0.0, 0.0]));
        assert!(serde_json::from_value::<PartPlacePayload>(
            json!({ "part": "blades_0", "rotation": [0, 0, 0, 1] })
        )
        .is_err());
        let back = serde_json::to_value(&p).unwrap();
        assert_eq!(back["rotationDegrees"][0], 90.0);
    }

    #[test]
    fn basic_validation_catches_bad_payloads() {
        let ok = PartPlacePayload {
            part: "a".into(),
            center: None,
            rotation_degrees: Some([0.0, 45.0, 0.0]),
            scale: None,
        };
        assert!(ok.basic_validation().valid);
        let mut p = ok.clone();
        p.part = " ".into();
        assert!(!p.basic_validation().valid);
        let mut p = ok.clone();
        p.rotation_degrees = None;
        assert!(!p.basic_validation().valid, "no change at all");
        let mut p = ok.clone();
        p.center = Some([f32::NAN, 0.0, 0.0]);
        assert!(!p.basic_validation().valid);
        let mut p = ok;
        p.scale = Some(0.0);
        assert!(!p.basic_validation().valid);
    }

    #[test]
    fn rotation_pivots_on_the_bounding_box_centre_and_turns_normals() {
        let mut positions = rotor();
        let mut normals = vec![[0.0, 1.0, 0.0]; 4];
        let payload = PartPlacePayload {
            part: "r".into(),
            center: None,
            rotation_degrees: Some([90.0, 0.0, 0.0]),
            scale: None,
        };
        assert!(place_part(&mut positions, Some(&mut normals), &payload));
        // Blades now stand in the XY plane; the hub stays put.
        assert!(close(
            bounds_center(&positions).unwrap().to_array(),
            [0.0, 3.0, 0.0]
        ));
        assert!(close(positions[0], [-5.0, 3.2, 0.0]), "{:?}", positions[0]);
        for n in &normals {
            assert!(close(*n, [0.0, 0.0, 1.0]), "{n:?}");
        }
    }

    #[test]
    fn center_moves_the_part_after_rotating() {
        let mut positions = rotor();
        let payload = PartPlacePayload {
            part: "r".into(),
            center: Some([1.0, 0.5, -2.0]),
            rotation_degrees: Some([0.0, 0.0, 30.0]),
            scale: Some(0.5),
        };
        place_part(&mut positions, None, &payload);
        let c = bounds_center(&positions).unwrap();
        assert!(close(c.to_array(), [1.0, 0.5, -2.0]), "{c}");
        let (lo, hi) = bounds(&positions).unwrap();
        // Scaled by half: the 10-unit span is now 5 units long (tilted 30°).
        let span = (hi - lo).length();
        assert!(span < 5.2 && span > 4.0, "{span}");
    }

    #[test]
    fn clip_ids_are_stable_snake_case() {
        assert_eq!(part_clip_id("Flying"), "part_clip_flying");
        assert_eq!(part_clip_id("  Fly forward! "), "part_clip_fly_forward");
        assert_eq!(part_clip_id("???"), "part_clip");
    }

    #[test]
    fn create_part_clip_validation() {
        let payload: AnimationCreatePartClipPayload = serde_json::from_value(json!({
            "name": "Flying", "durationSeconds": 2.0, "looping": true,
            "tracks": [ { "kind": "spin", "part": "blades_0", "axis": [0, 1, 0], "revolutionsPerSecond": 5 } ]
        }))
        .unwrap();
        let parts = ["body", "blades_0"];
        assert!(payload.validation(&parts, &[]).valid);
        assert!(!payload.validation(&[], &[]).valid, "no parts");
        let dup = payload.validation(&parts, &["part_clip_flying".to_string()]);
        assert!(!dup.valid);
        assert!(dup
            .first_error_message()
            .unwrap()
            .contains("already exists"));
        let mut bad = payload.clone();
        bad.tracks = vec![PartTrack::Spin {
            part: Some("tail".into()),
            axis: [1.0, 0.0, 0.0],
            revolutions_per_second: 1.0,
            pivot: None,
        }];
        let unknown = bad.validation(&parts, &[]);
        assert!(unknown
            .first_error_message()
            .unwrap()
            .contains("unknown part"));
        let mut bad = payload;
        bad.duration_seconds = 0.0;
        assert!(!bad.validation(&parts, &[]).valid);
    }

    #[test]
    fn delete_part_clip_validation_lists_known_ids() {
        let payload = AnimationDeletePartClipPayload {
            clip_id: "part_clip_x".into(),
        };
        assert!(payload.validation(&["part_clip_x".into()]).valid);
        let err = payload.validation(&["part_clip_y".into()]);
        assert!(err.first_error_message().unwrap().contains("part_clip_y"));
    }
}
