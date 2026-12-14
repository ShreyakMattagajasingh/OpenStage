//! Rigid part motion clips: spin a rotor, slide a door, fly the whole model.
//!
//! A [`PartClip`] is plain data (serde, camelCase) that the AI and the UI can
//! author. [`sample_part_clip`] turns it into one model-space matrix per part
//! at a given time; whole-model tracks (`part: null`) are already applied on
//! top. Those matrices drive the renderer's skin palette (see
//! [`part_skinning_palette`]) and the GLB exporter's node animation.
//!
//! Conventions:
//! * Model space is the loader's baked space: +Y up.
//! * Rotations and spins pivot about the part's bounding-box centre (or the
//!   model's centre for whole-model tracks).
//! * `eulerDegrees = [x, y, z]` is applied as `Ry * Rx * Rz` (yaw about Y,
//!   then pitch about X, then roll about Z) and interpolates linearly in
//!   degrees, so `0 → 720` is two full turns.
//! * Keys are linearly interpolated and held before the first / after the
//!   last key. Looping clips wrap time into `[0, duration)`; others clamp.

use glam::{EulerRot, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{SkinningPalette, MAX_BONES};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartClip {
    pub id: String,
    pub name: String,
    pub duration_seconds: f32,
    #[serde(default)]
    pub looping: bool,
    #[serde(default)]
    pub tracks: Vec<PartTrack>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PartTrack {
    /// Constant spin about `axis` (model space) through the pivot.
    Spin {
        #[serde(default)]
        part: Option<String>,
        axis: [f32; 3],
        revolutions_per_second: f32,
    },
    /// Keyed offset (model-space units).
    Translate {
        #[serde(default)]
        part: Option<String>,
        keys: Vec<OffsetKey>,
    },
    /// Keyed rotation about the pivot.
    Rotate {
        #[serde(default)]
        part: Option<String>,
        keys: Vec<EulerKey>,
    },
}

impl PartTrack {
    /// Target part name; `None` = the whole model.
    pub fn part(&self) -> Option<&str> {
        match self {
            PartTrack::Spin { part, .. }
            | PartTrack::Translate { part, .. }
            | PartTrack::Rotate { part, .. } => part.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OffsetKey {
    pub time: f32,
    pub offset: [f32; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EulerKey {
    pub time: f32,
    pub euler_degrees: [f32; 3],
}

/// A part's name and rotation pivot, in the order the sampled matrices are
/// returned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartPivot<'a> {
    pub name: &'a str,
    pub center: Vec3,
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum PartClipError {
    #[error("clip id must not be empty")]
    EmptyId,
    #[error("durationSeconds must be a finite number > 0, got {0}")]
    BadDuration(f32),
    #[error("track {track}: {field} must be a finite number")]
    NotFinite { track: usize, field: &'static str },
    #[error("track {track}: unknown part '{part}' (known parts: {known})")]
    UnknownPart {
        track: usize,
        part: String,
        known: String,
    },
    #[error("track {track}: spin axis must not be zero")]
    ZeroAxis { track: usize },
    #[error("track {track}: needs at least one key")]
    NoKeys { track: usize },
    #[error("track {track}: key times must be >= 0 and strictly increasing")]
    UnsortedKeys { track: usize },
}

impl PartClip {
    /// Check the clip against the model's part names.
    pub fn validate(&self, part_names: &[&str]) -> Result<(), PartClipError> {
        if self.id.trim().is_empty() {
            return Err(PartClipError::EmptyId);
        }
        if !(self.duration_seconds.is_finite() && self.duration_seconds > 0.0) {
            return Err(PartClipError::BadDuration(self.duration_seconds));
        }
        for (track_index, track) in self.tracks.iter().enumerate() {
            let not_finite = |field| PartClipError::NotFinite {
                track: track_index,
                field,
            };
            if let Some(part) = track.part() {
                if !part_names.contains(&part) {
                    return Err(PartClipError::UnknownPart {
                        track: track_index,
                        part: part.to_string(),
                        known: part_names.join(", "),
                    });
                }
            }
            match track {
                PartTrack::Spin {
                    axis,
                    revolutions_per_second,
                    ..
                } => {
                    if !axis.iter().all(|v| v.is_finite()) {
                        return Err(not_finite("axis"));
                    }
                    if !revolutions_per_second.is_finite() {
                        return Err(not_finite("revolutionsPerSecond"));
                    }
                    if Vec3::from(*axis).length_squared() <= 1e-12 {
                        return Err(PartClipError::ZeroAxis { track: track_index });
                    }
                }
                PartTrack::Translate { keys, .. } => {
                    check_times(track_index, keys.iter().map(|k| k.time))?;
                    if !keys.iter().all(|k| k.offset.iter().all(|v| v.is_finite())) {
                        return Err(not_finite("offset"));
                    }
                }
                PartTrack::Rotate { keys, .. } => {
                    check_times(track_index, keys.iter().map(|k| k.time))?;
                    if !keys
                        .iter()
                        .all(|k| k.euler_degrees.iter().all(|v| v.is_finite()))
                    {
                        return Err(not_finite("eulerDegrees"));
                    }
                }
            }
        }
        Ok(())
    }

    /// Map playback time onto clip time (wrap when looping, clamp otherwise).
    pub fn clip_time(&self, time: f32) -> f32 {
        let duration = self.duration_seconds;
        if !(duration.is_finite() && duration > 0.0 && time.is_finite()) {
            return 0.0;
        }
        if self.looping {
            time.rem_euclid(duration)
        } else {
            time.clamp(0.0, duration)
        }
    }
}

fn check_times(track: usize, times: impl Iterator<Item = f32>) -> Result<(), PartClipError> {
    let mut previous: Option<f32> = None;
    let mut any = false;
    for time in times {
        any = true;
        if !time.is_finite() {
            return Err(PartClipError::NotFinite {
                track,
                field: "time",
            });
        }
        if time < 0.0 || previous.is_some_and(|p| time <= p) {
            return Err(PartClipError::UnsortedKeys { track });
        }
        previous = Some(time);
    }
    if !any {
        return Err(PartClipError::NoKeys { track });
    }
    Ok(())
}

/// Accumulated motion of one target (a part or the whole model).
#[derive(Clone, Copy)]
struct Motion {
    offset: Vec3,
    rotation: Quat,
}

impl Motion {
    const NONE: Self = Self {
        offset: Vec3::ZERO,
        rotation: Quat::IDENTITY,
    };

    /// `translate(offset) * rotate-about(pivot)`.
    fn matrix(&self, pivot: Vec3) -> Mat4 {
        Mat4::from_translation(self.offset + pivot)
            * Mat4::from_quat(self.rotation)
            * Mat4::from_translation(-pivot)
    }
}

/// One model-space matrix per entry of `parts` at playback `time`. Each matrix
/// is `whole_model_motion * part_motion`, both pivoting about their centres.
/// Tracks naming unknown parts are ignored (call [`PartClip::validate`]
/// first to reject them).
pub fn sample_part_clip(
    clip: &PartClip,
    time: f32,
    parts: &[PartPivot<'_>],
    model_center: Vec3,
) -> Vec<Mat4> {
    let t = clip.clip_time(time);
    let mut model = Motion::NONE;
    let mut per_part = vec![Motion::NONE; parts.len()];
    for track in &clip.tracks {
        let (offset, rotation) = track_motion(track, t);
        let targets: Vec<&mut Motion> = match track.part() {
            None => vec![&mut model],
            Some(name) => parts
                .iter()
                .zip(per_part.iter_mut())
                .filter(|(p, _)| p.name == name)
                .map(|(_, m)| m)
                .collect(),
        };
        for motion in targets {
            motion.offset += offset;
            motion.rotation = (rotation * motion.rotation).normalize();
        }
    }
    let model_matrix = model.matrix(model_center);
    parts
        .iter()
        .zip(per_part)
        .map(|(part, motion)| model_matrix * motion.matrix(part.center))
        .collect()
}

fn track_motion(track: &PartTrack, t: f32) -> (Vec3, Quat) {
    match track {
        PartTrack::Spin {
            axis,
            revolutions_per_second,
            ..
        } => {
            let axis = Vec3::from(*axis).normalize_or_zero();
            if axis == Vec3::ZERO || !revolutions_per_second.is_finite() {
                return (Vec3::ZERO, Quat::IDENTITY);
            }
            let angle = std::f32::consts::TAU * revolutions_per_second * t;
            (Vec3::ZERO, Quat::from_axis_angle(axis, angle))
        }
        PartTrack::Translate { keys, .. } => {
            let offset = interpolate(keys.iter().map(|k| (k.time, Vec3::from(k.offset))), t);
            (offset.unwrap_or(Vec3::ZERO), Quat::IDENTITY)
        }
        PartTrack::Rotate { keys, .. } => {
            let degrees = interpolate(
                keys.iter().map(|k| (k.time, Vec3::from(k.euler_degrees))),
                t,
            )
            .unwrap_or(Vec3::ZERO);
            (Vec3::ZERO, euler_degrees_to_quat(degrees))
        }
    }
}

/// `[x, y, z]` degrees → `Ry * Rx * Rz`.
pub fn euler_degrees_to_quat(degrees: Vec3) -> Quat {
    Quat::from_euler(
        EulerRot::YXZ,
        degrees.y.to_radians(),
        degrees.x.to_radians(),
        degrees.z.to_radians(),
    )
}

/// Piecewise-linear value at `t`, holding the end keys. `None` when empty.
fn interpolate(keys: impl Iterator<Item = (f32, Vec3)>, t: f32) -> Option<Vec3> {
    let mut previous: Option<(f32, Vec3)> = None;
    for (time, value) in keys {
        if t <= time {
            return Some(match previous {
                Some((t0, v0)) if time > t0 => v0.lerp(value, (t - t0) / (time - t0)),
                _ => value,
            });
        }
        previous = Some((time, value));
    }
    previous.map(|(_, v)| v)
}

/// Skin palette for a static model's rigid parts: slot 0 is identity, part
/// `i` is slot `i + 1`. Parts past the 63rd can't move (they use slot 0).
pub fn part_skinning_palette(part_matrices: &[Mat4]) -> SkinningPalette {
    let mut matrices = Vec::with_capacity(MAX_BONES);
    matrices.push(Mat4::IDENTITY);
    matrices.extend(part_matrices.iter().take(MAX_BONES - 1).copied());
    SkinningPalette { matrices }
}

/// Palette slot the loader writes into a static part's `joints[0]`.
pub fn part_palette_slot(part_index: usize) -> u32 {
    if part_index + 1 < MAX_BONES {
        (part_index + 1) as u32
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PARTS: [PartPivot<'static>; 2] = [
        PartPivot {
            name: "body",
            center: Vec3::ZERO,
        },
        PartPivot {
            name: "rotor",
            center: Vec3::new(0.0, 3.0, 0.0),
        },
    ];
    const NAMES: [&str; 2] = ["body", "rotor"];

    fn clip(tracks: Vec<PartTrack>) -> PartClip {
        PartClip {
            id: "c".into(),
            name: "Clip".into(),
            duration_seconds: 2.0,
            looping: true,
            tracks,
        }
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        a.abs_diff_eq(b, 1e-4)
    }

    #[test]
    fn parses_camel_case_json() {
        let parsed: PartClip = serde_json::from_value(json!({
            "id": "fly", "name": "Fly", "durationSeconds": 4.0, "looping": true,
            "tracks": [
                { "kind": "spin", "part": "rotor", "axis": [0, 1, 0], "revolutionsPerSecond": 3.0 },
                { "kind": "translate", "part": null, "keys": [
                    { "time": 0.0, "offset": [0, 0, 0] }, { "time": 4.0, "offset": [0, 0, 10] } ] },
                { "kind": "rotate", "keys": [ { "time": 0.0, "eulerDegrees": [0, 90, 0] } ] }
            ]
        }))
        .unwrap();
        assert_eq!(parsed.tracks.len(), 3);
        assert_eq!(parsed.tracks[0].part(), Some("rotor"));
        assert_eq!(parsed.tracks[1].part(), None);
        assert_eq!(parsed.tracks[2].part(), None);
        assert!(parsed.validate(&NAMES).is_ok());
        let back = serde_json::to_value(&parsed).unwrap();
        assert_eq!(back["durationSeconds"], 4.0);
        assert_eq!(back["tracks"][0]["revolutionsPerSecond"], 3.0);
        assert_eq!(back["tracks"][2]["keys"][0]["eulerDegrees"][1], 90.0);
    }

    #[test]
    fn rejects_unknown_track_fields() {
        let err = serde_json::from_value::<PartTrack>(json!({
            "kind": "spin", "part": "rotor", "axis": [0, 1, 0], "rps": 3.0
        }));
        assert!(err.is_err());
    }

    #[test]
    fn spin_rotates_about_the_part_centre() {
        let c = clip(vec![PartTrack::Spin {
            part: Some("rotor".into()),
            axis: [0.0, 1.0, 0.0],
            revolutions_per_second: 0.25,
        }]);
        // A quarter turn after 1 s.
        let m = sample_part_clip(&c, 1.0, &PARTS, Vec3::ZERO);
        assert!(
            close(m[0].transform_point3(Vec3::X), Vec3::X),
            "body untouched"
        );
        // The centre stays put, a blade tip at +X swings to -Z.
        assert!(close(
            m[1].transform_point3(PARTS[1].center),
            PARTS[1].center
        ));
        let tip = m[1].transform_point3(Vec3::new(1.0, 3.0, 0.0));
        assert!(close(tip, Vec3::new(0.0, 3.0, -1.0)), "{tip}");
    }

    #[test]
    fn translate_interpolates_and_holds_end_keys() {
        let mut c = clip(vec![PartTrack::Translate {
            part: None,
            keys: vec![
                OffsetKey {
                    time: 0.5,
                    offset: [0.0, 0.0, 0.0],
                },
                OffsetKey {
                    time: 1.5,
                    offset: [0.0, 0.0, 10.0],
                },
            ],
        }]);
        c.looping = false;
        let at = |t| sample_part_clip(&c, t, &PARTS, Vec3::ZERO)[1].transform_point3(Vec3::ZERO);
        assert!(close(at(0.0), Vec3::ZERO));
        assert!(close(at(1.0), Vec3::new(0.0, 0.0, 5.0)));
        assert!(close(at(1.9), Vec3::new(0.0, 0.0, 10.0)));
        assert!(close(at(50.0), Vec3::new(0.0, 0.0, 10.0)), "clamped");
    }

    #[test]
    fn looping_wraps_time() {
        let c = clip(vec![PartTrack::Translate {
            part: Some("body".into()),
            keys: vec![
                OffsetKey {
                    time: 0.0,
                    offset: [0.0, 0.0, 0.0],
                },
                OffsetKey {
                    time: 2.0,
                    offset: [2.0, 0.0, 0.0],
                },
            ],
        }]);
        let m = sample_part_clip(&c, 2.5, &PARTS, Vec3::ZERO);
        assert!(close(
            m[0].transform_point3(Vec3::ZERO),
            Vec3::new(0.5, 0.0, 0.0)
        ));
        assert!(close(m[1].transform_point3(Vec3::ZERO), Vec3::ZERO));
    }

    #[test]
    fn rotate_uses_yaw_pitch_roll_about_the_centre() {
        let c = clip(vec![PartTrack::Rotate {
            part: Some("rotor".into()),
            keys: vec![
                EulerKey {
                    time: 0.0,
                    euler_degrees: [0.0, 0.0, 0.0],
                },
                EulerKey {
                    time: 1.0,
                    euler_degrees: [0.0, 180.0, 0.0],
                },
            ],
        }]);
        let m = sample_part_clip(&c, 1.0, &PARTS, Vec3::ZERO);
        let p = m[1].transform_point3(Vec3::new(1.0, 3.0, 0.0));
        assert!(close(p, Vec3::new(-1.0, 3.0, 0.0)), "{p}");
        // Halfway is 90° (linear in degrees, not a shortest-path slerp).
        let m = sample_part_clip(&c, 0.5, &PARTS, Vec3::ZERO);
        let p = m[1].transform_point3(Vec3::new(1.0, 3.0, 0.0));
        assert!(close(p, Vec3::new(0.0, 3.0, -1.0)), "{p}");
    }

    #[test]
    fn whole_model_motion_is_applied_on_top_of_part_motion() {
        let c = clip(vec![
            PartTrack::Spin {
                part: Some("rotor".into()),
                axis: [0.0, 1.0, 0.0],
                revolutions_per_second: 0.25,
            },
            PartTrack::Translate {
                part: None,
                keys: vec![OffsetKey {
                    time: 0.0,
                    offset: [0.0, 0.0, 5.0],
                }],
            },
            PartTrack::Rotate {
                part: None,
                keys: vec![EulerKey {
                    time: 0.0,
                    euler_degrees: [0.0, 90.0, 0.0],
                }],
            },
        ]);
        let model_center = Vec3::new(0.0, 1.0, 0.0);
        let m = sample_part_clip(&c, 1.0, &PARTS, model_center);
        let part_only = Mat4::from_translation(PARTS[1].center)
            * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2)
            * Mat4::from_translation(-PARTS[1].center);
        let model_only = Mat4::from_translation(Vec3::new(0.0, 0.0, 5.0) + model_center)
            * Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2)
            * Mat4::from_translation(-model_center);
        assert!(m[1].abs_diff_eq(model_only * part_only, 1e-4));
        assert!(m[0].abs_diff_eq(model_only, 1e-4));
    }

    #[test]
    fn validation_rejects_bad_clips() {
        let spin = |part: &str, axis: [f32; 3], rps: f32| PartTrack::Spin {
            part: Some(part.into()),
            axis,
            revolutions_per_second: rps,
        };
        let mut c = clip(vec![]);
        c.duration_seconds = 0.0;
        assert_eq!(c.validate(&NAMES), Err(PartClipError::BadDuration(0.0)));
        c.duration_seconds = f32::NAN;
        assert!(matches!(
            c.validate(&NAMES),
            Err(PartClipError::BadDuration(_))
        ));

        let c = clip(vec![spin("tail", [0.0, 1.0, 0.0], 1.0)]);
        assert!(matches!(
            c.validate(&NAMES),
            Err(PartClipError::UnknownPart { track: 0, .. })
        ));
        let c = clip(vec![spin("rotor", [0.0, 0.0, 0.0], 1.0)]);
        assert_eq!(
            c.validate(&NAMES),
            Err(PartClipError::ZeroAxis { track: 0 })
        );
        let c = clip(vec![spin("rotor", [0.0, 1.0, 0.0], f32::INFINITY)]);
        assert!(matches!(
            c.validate(&NAMES),
            Err(PartClipError::NotFinite { track: 0, .. })
        ));

        let key = |time| OffsetKey {
            time,
            offset: [0.0; 3],
        };
        let c = clip(vec![PartTrack::Translate {
            part: None,
            keys: vec![key(1.0), key(0.5)],
        }]);
        assert_eq!(
            c.validate(&NAMES),
            Err(PartClipError::UnsortedKeys { track: 0 })
        );
        let c = clip(vec![PartTrack::Translate {
            part: None,
            keys: vec![],
        }]);
        assert_eq!(c.validate(&NAMES), Err(PartClipError::NoKeys { track: 0 }));
        let c = clip(vec![PartTrack::Rotate {
            part: None,
            keys: vec![EulerKey {
                time: 0.0,
                euler_degrees: [f32::NAN, 0.0, 0.0],
            }],
        }]);
        assert!(matches!(
            c.validate(&NAMES),
            Err(PartClipError::NotFinite { track: 0, .. })
        ));
        let mut c = clip(vec![]);
        c.id = " ".into();
        assert_eq!(c.validate(&NAMES), Err(PartClipError::EmptyId));
    }

    #[test]
    fn palette_puts_identity_in_slot_zero() {
        let moved = Mat4::from_translation(Vec3::X);
        let palette = part_skinning_palette(&vec![moved; 100]);
        assert_eq!(palette.matrices.len(), MAX_BONES);
        assert_eq!(palette.matrices[0], Mat4::IDENTITY);
        assert_eq!(palette.matrices[1], moved);
        assert_eq!(part_palette_slot(0), 1);
        assert_eq!(part_palette_slot(62), 63);
        assert_eq!(part_palette_slot(63), 0);
    }
}
