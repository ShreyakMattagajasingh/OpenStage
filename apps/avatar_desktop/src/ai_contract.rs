//! Stage 33: Structured AI prompt + tool contract.
//!
//! Replaces the ad-hoc Stage 31/32 system prompt with a machine-precise
//! contract that gives the model:
//!   - Exact payload schemas for every scriptable command the AI may propose
//!   - Inline validation constraints (enum values, numeric ranges)
//!   - Live asset, pose, and clip IDs the AI can reference by name
//!   - Mode-aware command priority so the most relevant commands appear first
//!
//! The `LiveContext` struct is cheaply built from app state each time
//! `handle_ai_send` is called; `build_system_prompt` converts it to a
//! token-efficient system prompt string.

// ── Command spec catalogue ─────────────────────────────────────────────────────

struct CommandSpec {
    name: &'static str,
    description: &'static str,
    /// One-line camelCase JSON example (single-command payload object).
    payload_example: &'static str,
    /// Optional extra constraint note shown below the payload line.
    constraints: Option<&'static str>,
}

/// All commands the AI is permitted to propose, grouped by category.
/// Order within a group = display order in the prompt.
static COMMAND_SPECS: &[(&str, &[CommandSpec])] = &[
    (
        "EXPRESSION",
        &[
            CommandSpec {
                name: "expression.apply_preset",
                description: "Set the avatar's facial expression.",
                payload_example: r#"{"preset": "happy"}"#,
                constraints: Some(
                    "preset: \"neutral\" | \"happy\" | \"sad\" | \"surprised\" | \"angry\"",
                ),
            },
            CommandSpec {
                name: "expression.set_blend_weight",
                description: "Blend strength of the active expression (0 = neutral, 1 = full).",
                payload_example: r#"{"weight": 0.5}"#,
                constraints: Some("weight: float 0.0 – 1.0"),
            },
        ],
    ),
    (
        "AVATAR",
        &[CommandSpec {
            name: "avatar.equip_asset",
            description: "Equip a catalog asset into a slot.",
            payload_example: r#"{"avatarId": "current", "slot": "hair", "assetId": "<id>"}"#,
            constraints: Some(
                "slot: \"body\" | \"head\" | \"hair\" | \"top\" | \"bottom\" \
                 | \"shoes\" | \"hat\" | \"glasses\" | \"accessory\"",
            ),
        }],
    ),
    (
        "MATERIAL",
        &[CommandSpec {
            name: "material.set_color",
            description: "Recolour an equipped slot.",
            payload_example: r#"{"target": {"kind": "avatar_slot", "avatarId": "current", "slot": "hair"}, "colorSrgb": [0.2, 0.1, 0.05]}"#,
            constraints: Some("colorSrgb: three floats 0.0 – 1.0 (sRGB)"),
        }],
    ),
    (
        "POSE",
        &[
            CommandSpec {
                name: "pose.apply",
                description: "Apply a saved pose.",
                payload_example: r#"{"poseId": "<id>"}"#,
                constraints: None,
            },
            CommandSpec {
                name: "pose.reset",
                description: "Reset all bones to bind pose.",
                payload_example: r#"{}"#,
                constraints: None,
            },
        ],
    ),
    (
        "ANIMATION",
        &[
            CommandSpec {
                name: "animation.create_clip",
                description: "Create a new authored animation clip.",
                payload_example: r#"{"name": "Walk Cycle", "fps": 30, "durationFrames": 60, "looping": true}"#,
                constraints: None,
            },
            CommandSpec {
                name: "animation.delete_clip",
                description: "Delete a clip by id.",
                payload_example: r#"{"clipId": "<id>"}"#,
                constraints: None,
            },
            CommandSpec {
                name: "animation.insert_keyframe",
                description: "Write a keyframe for a bone at a frame index.",
                payload_example: r#"{"clipId": "<id>", "boneId": "<id>", "frame": 0, "rotation": [0,0,0,1]}"#,
                constraints: Some("rotation: unit quaternion [x, y, z, w]"),
            },
        ],
    ),
    (
        "MESH",
        &[CommandSpec {
            name: "mesh.sculpt_region",
            description: "Sculpt a region of the LOADED mesh: tapered translate + per-axis \
                          scale about the region centre (make the beak longer, the head \
                          bigger, the belly flatter…). Fully undoable.",
            payload_example: r#"{"part": "BEAK", "translation": [0, 0, 0], "scale": [1.0, 1.0, 1.4]}"#,
            constraints: Some(
                "part: a detected VISUAL MESH PART role (see CHARACTER ANALYSIS) — or pass \
                 \"center\": [x, y, z] (world coords) instead. scale: per-axis about the \
                 region centre, must be > 0 (1.0 = unchanged). translation: world units — \
                 read part centres for scale, keep deltas small. Optional radiusFrac: \
                 0–1 fraction of model size (omit for auto from the part's bounds).",
            ),
        }],
    ),
    (
        "PARTS",
        &[
            CommandSpec {
                name: "part.place",
                description: "Move / rotate / uniformly scale ONE rigid part of the loaded model \
                              (edits its vertices; undoable). Use it to put a misplaced part back.",
                payload_example: r#"{"part": "<part name>", "center": [0.0, 3.3, -0.7], "rotationDegrees": [90, 0, 0], "scale": 1.0}"#,
                constraints: Some(
                    "JSON schema: {\"type\":\"object\",\"required\":[\"part\"],\
                     \"additionalProperties\":false,\"properties\":{\
                     \"part\":{\"type\":\"string\"},\
                     \"center\":{\"type\":\"array\",\"items\":{\"type\":\"number\"},\"minItems\":3,\"maxItems\":3},\
                     \"rotationDegrees\":{\"type\":\"array\",\"items\":{\"type\":\"number\"},\"minItems\":3,\"maxItems\":3},\
                     \"scale\":{\"type\":\"number\",\"minimum\":0.01,\"maximum\":100}}}\n\
                     \x20     Give at least one of center / rotationDegrees / scale. Order of operations: \
                     rotate by rotationDegrees ([x, y, z] degrees, composed Ry·Rx·Rz) and scale \
                     about the part's CURRENT bounding-box centre — relative to how it sits NOW — \
                     then move it so its bounding-box centre lands exactly on center (model space).",
                ),
            },
            CommandSpec {
                name: "animation.create_part_clip",
                description: "Create a rigid-part motion clip (spin a rotor, move the whole model) \
                              and start playing it. Undoable; saved with the project; exported to GLB.",
                payload_example: r#"{"name": "Flying", "durationSeconds": 2.0, "looping": true, "tracks": [{"kind": "spin", "part": "<part>", "axis": [0, 1, 0], "revolutionsPerSecond": 4.0}, {"kind": "translate", "part": null, "keys": [{"time": 0.0, "offset": [0, 0, 0]}, {"time": 2.0, "offset": [0, 0, 2.5]}]}, {"kind": "rotate", "part": null, "keys": [{"time": 0.0, "eulerDegrees": [0, 0, 0]}, {"time": 2.0, "eulerDegrees": [5, 0, 0]}]}]}"#,
                constraints: Some(
                    "JSON schema: {\"type\":\"object\",\"required\":[\"name\",\"durationSeconds\",\"tracks\"],\
                     \"additionalProperties\":false,\"properties\":{\"name\":{\"type\":\"string\"},\
                     \"durationSeconds\":{\"type\":\"number\",\"exclusiveMinimum\":0},\
                     \"looping\":{\"type\":\"boolean\"},\"tracks\":{\"type\":\"array\",\"minItems\":1,\"items\":{\"oneOf\":[\
                     {\"required\":[\"kind\",\"axis\",\"revolutionsPerSecond\"],\"properties\":{\"kind\":{\"const\":\"spin\"},\"part\":{\"type\":[\"string\",\"null\"]},\"axis\":{\"type\":\"array\",\"items\":{\"type\":\"number\"},\"minItems\":3,\"maxItems\":3},\"revolutionsPerSecond\":{\"type\":\"number\"},\"pivot\":{\"type\":\"array\",\"minItems\":3,\"maxItems\":3}}},\
                     {\"required\":[\"kind\",\"keys\"],\"properties\":{\"kind\":{\"const\":\"translate\"},\"part\":{\"type\":[\"string\",\"null\"]},\"keys\":{\"type\":\"array\",\"minItems\":1,\"items\":{\"required\":[\"time\",\"offset\"],\"properties\":{\"time\":{\"type\":\"number\",\"minimum\":0},\"offset\":{\"type\":\"array\",\"minItems\":3,\"maxItems\":3}}}}}},\
                     {\"required\":[\"kind\",\"keys\"],\"properties\":{\"kind\":{\"const\":\"rotate\"},\"part\":{\"type\":[\"string\",\"null\"]},\"keys\":{\"type\":\"array\",\"minItems\":1,\"items\":{\"required\":[\"time\",\"eulerDegrees\"],\"properties\":{\"time\":{\"type\":\"number\",\"minimum\":0},\"eulerDegrees\":{\"type\":\"array\",\"minItems\":3,\"maxItems\":3}}}},\"pivot\":{\"type\":\"array\",\"minItems\":3,\"maxItems\":3}}}]}}}}\n\
                     \x20     No other keys anywhere. part: a part name, or null = the WHOLE model. The clip id \
                     becomes \"part_clip_<snake_case name>\" (names must be unique). Spins and rotations \
                     turn about the part's PIVOT from the part table (a segmented part's hinge; else its \
                     bounding-box centre; whole model: the model's centre) unless the track gives its \
                     own \"pivot\" [x, y, z]; a part RIDES ON ITS PARENT (a lower beak moves with the \
                     head). eulerDegrees [x, y, z] compose Ry·Rx·Rz; axis is in model space; offsets are model units; key times strictly increase; \
                     values interpolate linearly and hold before the first / after the last key.",
                ),
            },
            CommandSpec {
                name: "part.segment",
                description: "Split a part into new named, animatable parts (beak, head, wing…) by \
                              selecting its vertices; seams blend smoothly. Undoable; saved; exported \
                              as a skinned GLB. Needed before animating a piece of a one-mesh model.",
                payload_example: r#"{"part": "<part>", "blendWidth": 0.01, "into": [{"name": "head", "pivot": [0, 1.0, 0], "select": {"include": [{"sphere": {"center": [0.2, 1.3, 0], "radius": 0.35}}]}}, {"name": "lower_beak", "parent": "head", "pivot": [0.45, 1.2, 0], "select": {"include": [{"region": "BEAK"}], "exclude": [{"halfSpace": {"point": [0, 1.22, 0], "normal": [0, 1, 0]}}]}}]}"#,
                constraints: Some(
                    "exact JSON schema and how to choose selectors, pivots and parents: see \
                     PART SEGMENTATION below.",
                ),
            },
            CommandSpec {
                name: "part.set_pivot",
                description: "Move the point a part rotates about (its hinge / joint). Undoable.",
                payload_example: r#"{"part": "lower_beak", "pivot": [0.45, 1.2, 0.0]}"#,
                constraints: Some("JSON schema: {\"type\":\"object\",\"required\":[\"part\",\"pivot\"],\"additionalProperties\":false,\"properties\":{\"part\":{\"type\":\"string\"},\"pivot\":{\"type\":\"array\",\"items\":{\"type\":\"number\"},\"minItems\":3,\"maxItems\":3}}}"),
            },
            CommandSpec {
                name: "part.merge",
                description: "Fold a segmented part (and the parts riding on it) back into the part it \
                              was cut from, e.g. to segment it again differently. Undoable.",
                payload_example: r#"{"part": "lower_beak"}"#,
                constraints: Some("JSON schema: {\"type\":\"object\",\"required\":[\"part\"],\"additionalProperties\":false,\"properties\":{\"part\":{\"type\":\"string\"}}}. Delete clips that animate it first."),
            },
            CommandSpec {
                name: "animation.delete_part_clip",
                description: "Delete a part clip by id (e.g. to replace it: delete then create, in one run_commands call).",
                payload_example: r#"{"clipId": "part_clip_flying"}"#,
                constraints: Some("JSON schema: {\"type\":\"object\",\"required\":[\"clipId\"],\"additionalProperties\":false,\"properties\":{\"clipId\":{\"type\":\"string\"}}}"),
            },
        ],
    ),
    (
        "SCENE",
        &[
            CommandSpec {
                name: "scene.set_visible",
                description: "Show or hide a scene object.",
                payload_example: r#"{"objectId": "<id>", "visible": true}"#,
                constraints: None,
            },
            CommandSpec {
                name: "scene.set_locked",
                description: "Lock or unlock a scene object.",
                payload_example: r#"{"objectId": "<id>", "locked": false}"#,
                constraints: None,
            },
        ],
    ),
];

// ── Command catalogue for the tools ────────────────────────────────────────────

/// One command as the `list_commands` tool reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandDoc {
    pub category: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// Example payload (camelCase JSON object as text).
    pub payload_example: &'static str,
    /// Extra constraints in prose (the exact schema is in `payload_schema`).
    pub notes: Option<String>,
    /// The exact JSON schema of the payload, where the command has one.
    pub payload_schema: Option<serde_json::Value>,
    /// Longer guidance (how to choose selectors and pivots for part.segment).
    pub guide: Option<&'static str>,
}

/// The first JSON value inside `text` after `marker`.
fn json_after(text: &str, marker: &str) -> Option<serde_json::Value> {
    let rest = &text[text.find(marker)? + marker.len()..];
    serde_json::Deserializer::from_str(rest.trim_start())
        .into_iter::<serde_json::Value>()
        .next()?
        .ok()
}

/// Every command in the contract, with the exact payload schemas the
/// prompt shows (`part.segment` from `segment_analysis`, the others from
/// their `JSON schema:` notes).
pub fn command_docs() -> Vec<CommandDoc> {
    let mut out = Vec::new();
    for (category, specs) in COMMAND_SPECS {
        for spec in *specs {
            let payload_schema = match spec.name {
                "part.segment" => {
                    serde_json::from_str(crate::segment_analysis::SEGMENT_SCHEMA).ok()
                }
                _ => spec.constraints.and_then(|c| json_after(c, "JSON schema:")),
            };
            out.push(CommandDoc {
                category,
                name: spec.name,
                description: spec.description,
                payload_example: spec.payload_example,
                notes: spec.constraints.map(str::to_string),
                payload_schema,
                guide: (spec.name == "part.segment")
                    .then_some(crate::segment_analysis::SEGMENT_GUIDE),
            });
        }
    }
    out
}

// ── Mode-aware command priority ────────────────────────────────────────────────

/// Returns the categories most relevant to `mode` (listed first in the prompt).
fn priority_categories(mode: &str) -> &'static [&'static str] {
    match mode {
        "expression" => &["EXPRESSION", "MATERIAL"],
        "mesh_edit" => &["PARTS", "MESH", "MATERIAL"],
        "ai" => &["PARTS", "MESH", "EXPRESSION", "MATERIAL"],
        "pose" => &["POSE", "EXPRESSION"],
        "animation" => &["ANIMATION", "POSE", "EXPRESSION"],
        "material" => &["MATERIAL", "EXPRESSION"],
        "customize" => &["EXPRESSION", "MATERIAL", "AVATAR"],
        _ => &["EXPRESSION", "AVATAR", "MATERIAL", "POSE"],
    }
}

// ── Skeleton / rig types ───────────────────────────────────────────────────────

/// One bone exposed to the AI.
#[derive(Debug, Default, Clone)]
pub struct BoneInfo {
    /// Scene ID used in `boneId` payloads, e.g. `"bone_head"`.
    pub scene_id: String,
    /// Human-readable display name (override or derived from scene_id).
    pub display_name: String,
    /// Parent bone scene ID, or empty for root bones.
    pub parent_scene_id: String,
}

// ── Character recognition ──────────────────────────────────────────────────────

/// Specific character archetype inferred from all available names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CharacterType {
    Humanoid,
    Bird,      // duck, parrot, owl, chicken, …
    Quadruped, // dog, cat, horse, wolf, …
    Fish,
    Vehicle,
    Robot,
    Generic,
}

impl CharacterType {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Humanoid => "humanoid",
            Self::Bird => "bird / duck",
            Self::Quadruped => "quadruped (dog / cat / horse / …)",
            Self::Fish => "fish / aquatic",
            Self::Vehicle => "vehicle",
            Self::Robot => "robot / mechanical",
            Self::Generic => "generic",
        }
    }
}

/// Infer character type from ALL available text: bone IDs, display names,
/// asset name, scene node names.
pub fn detect_character(all_text: &[&str]) -> CharacterType {
    let joined = all_text.join(" ").to_lowercase();
    let has = |needle: &str| joined.contains(needle);

    if has("beak")
        || has("bill")
        || has("quack")
        || has("duck")
        || has("bird")
        || has("parrot")
        || has("chicken")
        || has("owl")
        || (has("wing") && (has("feather") || has("beak") || has("bird")))
    {
        CharacterType::Bird
    } else if has("wheel")
        || has("axle")
        || has("chassis")
        || has("bumper")
        || has("door_frame")
        || has("truck")
        || has("vehicle")
        || has("helicopter")
        || has("chopper")
        || has("aircraft")
        || has("airplane")
        || has("rotor")
        || has("cockpit")
        || has("fuselage")
    {
        CharacterType::Vehicle
    } else if has("servo")
        || has("actuator")
        || has("gear_")
        || has("motor")
        || (has("robot") || has("mech"))
    {
        CharacterType::Robot
    } else if has("fin") && (has("fish") || has("tail") || has("gill")) {
        CharacterType::Fish
    } else if ((has("leg_front") || has("foreleg") || has("front_leg"))
        && (has("leg_back") || has("hindleg") || has("back_leg")))
        || has("hoof")
        || has("paw")
        || has("muzzle")
        || has("snout")
    {
        CharacterType::Quadruped
    } else if has("spine") || has("chest") || has("upper_arm") || has("thigh") || has("neck") {
        CharacterType::Humanoid
    } else {
        CharacterType::Generic
    }
}

/// Broad structural type (kept for backward-compat with Stage 34 tests).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RigType {
    Humanoid,
    Quadruped,
    Generic,
}

impl RigType {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Humanoid => "humanoid",
            Self::Quadruped => "quadruped",
            Self::Generic => "generic",
        }
    }
}

/// Infer broad rig type from bone scene IDs only (used when no asset name available).
#[allow(dead_code)]
pub fn detect_rig_type(bones: &[BoneInfo]) -> RigType {
    let ids: Vec<&str> = bones.iter().map(|b| b.scene_id.as_str()).collect();
    let has = |needle: &str| ids.iter().any(|id| id.contains(needle));
    if has("spine") || has("chest") || has("upper_arm") || has("thigh") || has("neck") {
        RigType::Humanoid
    } else if has("leg_front") || has("leg_back") || has("hindleg") || has("foreleg") {
        RigType::Quadruped
    } else {
        RigType::Generic
    }
}

/// Map bones to semantic body-part roles for the detected character type.
/// Returns `(ROLE_LABEL, bone_scene_id)` pairs for best-matching bones.
pub fn identify_body_part_roles(
    character: CharacterType,
    bones: &[BoneInfo],
) -> Vec<(String, String)> {
    let patterns: &[(&str, &[&str])] = match character {
        CharacterType::Bird => &[
            ("BEAK", &["beak", "bill", "jaw", "mouth", "mandible"]),
            ("HEAD", &["head", "skull", "cranium"]),
            ("NECK", &["neck"]),
            ("BODY", &["body", "torso", "chest", "trunk", "spine"]),
            (
                "WING_L",
                &["wing_l", "wing.l", "wing_left", "arm_l", "left_wing"],
            ),
            (
                "WING_R",
                &["wing_r", "wing.r", "wing_right", "arm_r", "right_wing"],
            ),
            ("TAIL", &["tail", "feather"]),
            (
                "FOOT_L",
                &[
                    "foot_l",
                    "foot.l",
                    "leg_l",
                    "toe_l",
                    "left_foot",
                    "left_leg",
                ],
            ),
            (
                "FOOT_R",
                &[
                    "foot_r",
                    "foot.r",
                    "leg_r",
                    "toe_r",
                    "right_foot",
                    "right_leg",
                ],
            ),
        ],
        CharacterType::Humanoid => &[
            ("HEAD", &["head"]),
            ("NECK", &["neck"]),
            ("SPINE", &["spine", "chest", "upper_chest"]),
            ("HIPS", &["hips", "pelvis", "root"]),
            ("UPPER_ARM_L", &["upper_arm_l", "shoulder_l", "arm_l"]),
            ("UPPER_ARM_R", &["upper_arm_r", "shoulder_r", "arm_r"]),
            ("LOWER_ARM_L", &["lower_arm_l", "forearm_l"]),
            ("LOWER_ARM_R", &["lower_arm_r", "forearm_r"]),
            ("THIGH_L", &["thigh_l", "leg_l", "upper_leg_l"]),
            ("THIGH_R", &["thigh_r", "leg_r", "upper_leg_r"]),
        ],
        CharacterType::Quadruped => &[
            ("HEAD", &["head"]),
            ("NECK", &["neck"]),
            ("SPINE", &["spine", "back", "body"]),
            (
                "LEG_FL",
                &["leg_front_l", "foreleg_l", "fl_leg", "front_left"],
            ),
            (
                "LEG_FR",
                &["leg_front_r", "foreleg_r", "fr_leg", "front_right"],
            ),
            (
                "LEG_BL",
                &["leg_back_l", "hindleg_l", "bl_leg", "back_left"],
            ),
            (
                "LEG_BR",
                &["leg_back_r", "hindleg_r", "br_leg", "back_right"],
            ),
            ("TAIL", &["tail"]),
        ],
        CharacterType::Fish => &[
            ("BODY", &["body", "spine", "torso"]),
            ("TAIL", &["tail", "caudal"]),
            ("FIN_TOP", &["dorsal", "fin_top", "fin_back"]),
            ("FIN_L", &["fin_l", "pectoral_l", "left_fin"]),
            ("FIN_R", &["fin_r", "pectoral_r", "right_fin"]),
        ],
        _ => &[],
    };

    let mut out = Vec::new();
    for (role, keywords) in patterns {
        if let Some(bone) = bones.iter().find(|b| {
            let id = b.scene_id.to_lowercase();
            let dn = b.display_name.to_lowercase();
            keywords.iter().any(|kw| id.contains(kw) || dn.contains(kw))
        }) {
            out.push((role.to_string(), bone.scene_id.clone()));
        }
    }
    out
}

/// Return a ready-to-use animation playbook for the character type.
/// Values use concrete quaternion numbers the AI can copy directly.
pub fn animation_playbook(character: CharacterType) -> &'static str {
    match character {
        CharacterType::Bird => {
            "
  QUACK — beak open/close (24fps · 24 frames · loop)
    frame  0  BEAK  [0, 0, 0, 1]           (closed)
    frame  6  BEAK  [0.259, 0, 0, 0.966]   (+30° X — open)
    frame 12  BEAK  [0, 0, 0, 1]            (closed)
    frame 18  BEAK  [0.259, 0, 0, 0.966]   (+30° X — open)
    frame 24  BEAK  [0, 0, 0, 1]            (closed / loop back)

  WADDLE — side-to-side body tilt (24fps · 48 frames · loop)
    frame  0  BODY  [0, 0, 0, 1]
    frame 12  BODY  [0, 0, 0.130, 0.991]   (tilt right +15° Z)
    frame 24  BODY  [0, 0, 0, 1]
    frame 36  BODY  [0, 0, -0.130, 0.991]  (tilt left -15° Z)
    frame 48  BODY  [0, 0, 0, 1]
    Also: alternate FOOT_L/FOOT_R +20° X forward per half-cycle.

  WING FLAP (24fps · 24 frames · loop)
    frame  0  WING_L  [0, 0, 0, 1]
    frame  6  WING_L  [0, 0, -0.383, 0.924]  (raise +45° Z)
    frame 12  WING_L  [0, 0, 0, 1]
    Mirror for WING_R (same values — wings sync).

  HEAD LOOK (24fps · 24 frames)
    frame  0  HEAD  [0, 0, 0, 1]
    frame 12  HEAD  [0, 0.130, 0, 0.991]    (turn left +15° Y)
    frame 24  HEAD  [0, 0, 0, 1]"
        }

        CharacterType::Humanoid => {
            "
  IDLE BREATH (30fps · 30 frames · loop)
    frame  0  SPINE  [0, 0, 0, 1]
    frame 15  SPINE  [0.087, 0, 0, 0.996]  (+10° X inhale)
    frame 30  SPINE  [0, 0, 0, 1]

  HEAD NOD (30fps · 20 frames)
    frame  0  HEAD  [0, 0, 0, 1]
    frame 10  HEAD  [0.259, 0, 0, 0.966]   (+30° X nod)
    frame 20  HEAD  [0, 0, 0, 1]

  WAVE (30fps · 30 frames · loop)
    frame  0  UPPER_ARM_R  [0, 0, 0, 1]
    frame 10  UPPER_ARM_R  [0, 0, -0.383, 0.924]  (raise arm +45°)
    frame 20  UPPER_ARM_R  [0, 0, -0.383, 0.924]
    frame 30  UPPER_ARM_R  [0, 0, 0, 1]"
        }

        CharacterType::Quadruped => {
            "
  HEAD BOB (24fps · 24 frames · loop)
    frame  0  HEAD  [0, 0, 0, 1]
    frame 12  HEAD  [0.130, 0, 0, 0.991]   (+15° X nod)
    frame 24  HEAD  [0, 0, 0, 1]

  WALK CYCLE (24fps · 24 frames · loop)
    frame  0  LEG_FL  [0.259, 0, 0, 0.966]   (forward +30°)
              LEG_BR  [0.259, 0, 0, 0.966]   (forward +30°)
              LEG_FR  [-0.259, 0, 0, 0.966]  (back -30°)
              LEG_BL  [-0.259, 0, 0, 0.966]  (back -30°)
    frame 12  (swap: FL/BR back, FR/BL forward)
    frame 24  back to frame 0

  TAIL WAG (24fps · 24 frames · loop)
    frame  0  TAIL  [0, 0, 0, 1]
    frame  6  TAIL  [0, 0.259, 0, 0.966]   (wag right +30° Y)
    frame 18  TAIL  [0, -0.259, 0, 0.966]  (wag left -30° Y)
    frame 24  TAIL  [0, 0, 0, 1]"
        }

        CharacterType::Fish => {
            "
  SWIM (24fps · 24 frames · loop)
    frame  0  BODY  [0, 0, 0, 1]  TAIL  [0, 0, 0, 1]
    frame  6  BODY  [0, 0.087, 0, 0.996]  TAIL  [0, 0.259, 0, 0.966]
    frame 12  BODY  [0, 0, 0, 1]           TAIL  [0, 0, 0, 1]
    frame 18  BODY  [0, -0.087, 0, 0.996]  TAIL  [0, -0.259, 0, 0.966]
    frame 24  BODY  [0, 0, 0, 1]           TAIL  [0, 0, 0, 1]"
        }

        _ => {
            "
  Inspect the bone list above. Apply ±15°–30° rotations on the joints most
  likely to produce movement. Start with a 30-frame looping clip at 30fps."
        }
    }
}

// ── Live context ───────────────────────────────────────────────────────────────

/// Dynamic context built from the app's live state.
#[derive(Debug, Default)]
pub struct LiveContext {
    pub current_mode: String,
    pub expression_preset: String,
    pub expression_blend_weight: f32,
    /// `(slot_name, asset_id, display_name)` — only equipped slots.
    pub equipped_slots: Vec<(String, String, String)>,
    /// `(pose_id, pose_name)` — all saved poses.
    pub saved_poses: Vec<(String, String)>,
    /// `(clip_id, clip_name)` — all saved clips.
    pub saved_clips: Vec<(String, String)>,
    /// `(slot_name, asset_id, display_name)` — top catalog assets (capped ~20).
    pub catalog_sample: Vec<(String, String, String)>,
    /// All bones in the loaded skeleton (empty when no rig is loaded).
    pub skeleton_bones: Vec<BoneInfo>,
    /// Display name of the currently loaded asset or character (e.g. "Duck", "Phase 4 Rig").
    pub loaded_asset_name: String,
    /// Stage 37 — visual parts recognised on an *unrigged* mesh (BEAK/BODY/EYE…),
    /// so the AI can reason about a rigless character (e.g. the rubber duck).
    pub mesh_parts: Vec<crate::mesh_parts::VisualPart>,
    /// Rigid parts of the loaded model (mesh nodes), current placement.
    pub model_parts: Vec<ModelPartInfo>,
    /// Whole model's bounding box `(min, max)` in model space.
    pub model_bounds: Option<([f32; 3], [f32; 3])>,
    /// Existing part clips.
    pub part_clips: Vec<PartClipInfo>,
    /// Segmentation analysis of the model (candidate regions, components,
    /// extremities) as prompt text; empty when there is nothing to split.
    pub segmentation: String,
}

/// An animatable part as the assistant sees it (model space, as it sits
/// now).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ModelPartInfo {
    pub name: String,
    pub center: [f32; 3],
    pub size: [f32; 3],
    pub vertex_count: usize,
    /// The part it rides on.
    pub parent: Option<String>,
    /// Where it rotates.
    pub pivot: [f32; 3],
    /// Carved out with part.segment.
    pub segment: bool,
}

/// An existing part clip, summarised for the prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct PartClipInfo {
    pub id: String,
    pub name: String,
    pub duration_seconds: f32,
    pub looping: bool,
    /// Tracks as compact JSON.
    pub tracks_json: String,
}

// ── Prompt assembly ───────────────────────────────────────────────────────────

/// Build the complete structured system prompt from `ctx`.
///
/// Called once per `handle_ai_send`; the result is the `system` field
/// sent to the OpenAI API.
pub fn build_system_prompt(ctx: &LiveContext) -> String {
    let mut out = String::with_capacity(3000);

    // ── Role ──────────────────────────────────────────────────────────────────
    out.push_str(
        "You are an AI assistant embedded in OpenStage Avatar Studio — a desktop \
        3D model editor. You help the user design, customise, sculpt and animate their \
        model, and you act through TOOLS (function calls): you can look at the model, \
        edit it, play animations, find and download models, and export. You may answer \
        with plain chat (questions, suggestions, explanations) when no change is wanted.\n\n\
        Each conversation belongs to ONE model (named under Loaded model below).\n",
    );

    // ── App guide (so guidance is accurate, not hallucinated) ──────────────────
    out.push_str(
        "\n════ APP GUIDE — modes & controls (tell the user the exact mode + control) ═\n\
        The top bar switches modes:\n\
        • Character / Customize — equip & recolour body, hair, clothing, accessories.\n\
        • Object — select scene objects and move/rotate/scale them with the gizmo.\n\
        • Mesh Edit — directly sculpt the LOADED model's geometry. Click a vertex dot\n\
          and drag it; raise the \"Brush radius\" slider to move a whole REGION together\n\
          (push a cheek out to make a face fatter, pull in for thinner). Ctrl+Z undoes.\n\
          \"Generate Mesh from Model\" builds a rough low-poly proxy and REPLACES the model.\n\
        • Rig — inspect/edit the skeleton (bone names, locks, attachment points).\n\
        • Pose — apply saved poses or reset to bind pose.\n\
        • Animation — author keyframe clips and play them back.\n\
        • Expression — set a facial expression preset and blend weight.\n\
        • Material — recolour equipped slots.   • Asset — search the catalogue.\n\
        • Export — render a PNG or GIF.\n\
        When the user asks \"how do I X\", name the mode AND the concrete control.\n\
        Mesh sculpting works two ways: the user drags vertices with the mouse, OR you\n\
        run a mesh.sculpt_region command targeting a detected part (\"make the\n\
        beak longer\" → scale the BEAK region). Prefer the command when the user asks\n\
        for a concrete shape change.\n",
    );

    // ── Tools ─────────────────────────────────────────────────────────────────
    out.push_str(
        "\n\
        ════ TOOLS ═════════════════════════════════════════════════════════════\n\n\
        Look first, then change, then check:\n\
        - get_scene_info, list_parts: what is loaded, its parts, pivots, parents, clips.\n\
        - render_views: pictures of the model NOW (front, side, top, three-quarter, and\n\
          colour-coded region / part overlays). You get no pictures unless you call it;\n\
          call it before judging a shape or placement, and again after changing it.\n\
        - list_commands: the edit commands with exact payload schemas (also listed below).\n\
        - run_commands {commands: [{name, payload}], dry_run}: apply commands. The \"payload\" \
          is the camelCase object shown for each command below. Run with dry_run=true when \
          unsure; a batch is applied all or nothing as ONE undo step the user can undo, so \
          put everything that belongs together in one call. Only the commands listed below \
          are allowed.\n\
        - play_clip / stop_clip to preview an animation; undo to take back your last steps.\n\
        - search_models, download_model, import_model, load_model, list_library: find, \
          download (license and author are reported — tell the user) and open other models. \
          Loading a model switches this chat to that model's conversation.\n\
        - export_glb, save_project: write the result to the exports / projects folder.\n\
        Edits you run are applied immediately and shown to the user with an Undo button, so \
        run only what you mean. After editing, say in one or two sentences what changed. If \
        a tool fails, read the message, fix the arguments and retry, or explain.\n\
        - If unsure of an id (assetId, poseId, clipId), look it up with a tool or ask.\n",
    );

    // ── Command specs (priority categories first) ─────────────────────────────
    out.push_str("\n════ AVAILABLE COMMANDS (for run_commands) ═══════════════════════════════\n");

    let priority = priority_categories(&ctx.current_mode);
    let mut printed: Vec<&str> = Vec::new();

    // Priority categories first, then the rest.
    let ordered: Vec<&str> = priority
        .iter()
        .copied()
        .chain(
            COMMAND_SPECS
                .iter()
                .map(|(cat, _)| *cat)
                .filter(|cat| !priority.contains(cat)),
        )
        .collect();

    for category in ordered {
        if printed.contains(&category) {
            continue;
        }
        printed.push(category);
        if let Some((_, specs)) = COMMAND_SPECS.iter().find(|(c, _)| *c == category) {
            out.push('\n');
            out.push_str(category);
            out.push('\n');
            for spec in *specs {
                out.push_str(&format!("  {}  — {}\n", spec.name, spec.description));
                out.push_str(&format!("    payload: {}\n", spec.payload_example));
                if let Some(note) = spec.constraints {
                    out.push_str(&format!("    ↳ {}\n", note));
                }
            }
        }
    }

    // ── Current state ─────────────────────────────────────────────────────────
    out.push_str("\n════ CURRENT AVATAR STATE ══════════════════════════════════════════════\n\n");
    out.push_str(&format!("Mode:       {}\n", ctx.current_mode));
    if !ctx.loaded_asset_name.is_empty() {
        out.push_str(&format!(
            "Loaded model: \"{}\" — this is the model CURRENTLY on screen that the \
             user is asking about (not a catalog suggestion to equip).\n",
            ctx.loaded_asset_name
        ));
    }
    out.push_str(&format!(
        "Expression: {} (blend {:.2})\n",
        ctx.expression_preset, ctx.expression_blend_weight
    ));

    if ctx.equipped_slots.is_empty() {
        out.push_str("Equipped:   none\n");
    } else {
        out.push_str("Equipped:\n");
        for (slot, id, name) in &ctx.equipped_slots {
            out.push_str(&format!("  {slot:<11} {id}  \"{name}\"\n"));
        }
    }

    if ctx.saved_poses.is_empty() {
        out.push_str("Poses:      none saved\n");
    } else {
        out.push_str("Poses:\n");
        for (id, name) in &ctx.saved_poses {
            out.push_str(&format!("  {id}  \"{name}\"\n"));
        }
    }

    if ctx.saved_clips.is_empty() {
        out.push_str("Clips:      none saved\n");
    } else {
        out.push_str("Clips:\n");
        for (id, name) in &ctx.saved_clips {
            out.push_str(&format!("  {id}  \"{name}\"\n"));
        }
    }

    // ── Catalog sample ────────────────────────────────────────────────────────
    if !ctx.catalog_sample.is_empty() {
        out.push_str(
            "\n════ CATALOG SAMPLE (use these assetIds) ═══════════════════════════════\n\n",
        );
        let mut last_slot = "";
        for (slot, id, name) in &ctx.catalog_sample {
            if slot.as_str() != last_slot {
                out.push_str(&format!("{slot}:\n"));
                last_slot = slot.as_str();
            }
            out.push_str(&format!("  {id}  \"{name}\"\n"));
        }
    }

    // ── Skeleton + character analysis ────────────────────────────────────────
    // Always gather text for character recognition — asset name works even without bones.
    let all_text: Vec<&str> = ctx
        .skeleton_bones
        .iter()
        .flat_map(|b| [b.scene_id.as_str(), b.display_name.as_str()])
        .chain(
            ctx.equipped_slots
                .iter()
                .flat_map(|(_, id, name)| [id.as_str(), name.as_str()]),
        )
        .chain(std::iter::once(ctx.loaded_asset_name.as_str()))
        .collect();

    let character = detect_character(&all_text);

    if !ctx.model_parts.is_empty() && ctx.skeleton_bones.is_empty() {
        out.push_str(&format!(
            "\nCharacter type detected: {} (from the asset name)\n",
            character.label()
        ));
        push_model_parts(&mut out, ctx);
    } else if ctx.skeleton_bones.is_empty() {
        let has_parts = !ctx.mesh_parts.is_empty();
        if character != CharacterType::Generic || has_parts {
            // Recognised character and/or visual parts — show what we can see.
            out.push_str(&format!(
                "\n════ CHARACTER ANALYSIS (no skeleton loaded) ═══════════════════════\n\n\
                Character type detected: {} (inferred from asset name — no bone data available)\n",
                character.label()
            ));

            // Stage 37 — visual parts recognised from the texture (rigless mesh).
            if has_parts {
                out.push_str(
                    "\nVISUAL MESH PARTS DETECTED (clustered from the base-colour texture —\n\
                    these are VERTEX REGIONS, not bones; a rig would attach one bone per part):\n",
                );
                for part in &ctx.mesh_parts {
                    let c = [
                        (part.bbox_min[0] + part.bbox_max[0]) * 0.5,
                        (part.bbox_min[1] + part.bbox_max[1]) * 0.5,
                        (part.bbox_min[2] + part.bbox_max[2]) * 0.5,
                    ];
                    out.push_str(&format!(
                        "  {:<8} {:<7} ~{} verts   center ({:.2}, {:.2}, {:.2})\n",
                        part.role, part.color, part.vertex_count, c[0], c[1], c[2]
                    ));
                }
                out.push_str(
                    "\nYou CAN reshape these parts directly: run mesh.sculpt_region with\n\
                    the part role above (e.g. {\"part\": \"BEAK\", \"scale\": [1, 1, 1.5]} to\n\
                    lengthen the beak along Z). Use the part centres for translation deltas.\n\
                    \nThis model has NO embedded skeleton, so animation commands cannot run\n\
                    yet. You CAN describe a bone layout that attaches to the parts above\n\
                    (e.g. a BEAK bone at the beak region) so it could be rigged + animated.\n",
                );
            } else {
                out.push_str(
                    "\nThis model has NO embedded skeleton and no distinct textured parts were\n\
                    found. To animate it, it must be rigged (add an Armature in Blender, or\n\
                    ask me to describe a suitable bone layout).\n",
                );
            }

            // Still show the quaternion reference and playbook so the AI can suggest a rig
            out.push_str(
                "\n── QUATERNION REFERENCE [x, y, z, w] ──────────────────────────────────\n\
                identity         [0, 0, 0, 1]\n\
                +15° X (nod)     [0.130, 0, 0, 0.991]   −15° X  [-0.130, 0, 0, 0.991]\n\
                +30° X           [0.259, 0, 0, 0.966]   −30° X  [-0.259, 0, 0, 0.966]\n\
                +45° X           [0.383, 0, 0, 0.924]   +90° X  [0.707, 0, 0, 0.707]\n\
                +15° Y (turn)    [0, 0.130, 0, 0.991]   −15° Y  [0, -0.130, 0, 0.991]\n\
                +30° Y           [0, 0.259, 0, 0.966]   +90° Y  [0, 0.707, 0, 0.707]\n\
                +15° Z (tilt)    [0, 0, 0.130, 0.991]   −15° Z  [0, 0, -0.130, 0.991]\n\
                Rotations are local to each bone's bind pose. Y-up, Z-forward.\n",
            );

            out.push_str(&format!(
                "\n── SUGGESTED ANIMATIONS FOR {} (once rigged) ──────────────────────\n{}",
                character.label().to_uppercase(),
                animation_playbook(character)
            ));
        } else {
            out.push_str(
                "\n════ SKELETON ══════════════════════════════════════════════════════════\n\n\
                No skeleton loaded. Load a rigged GLB to enable skeleton animation.\n\
                If the GLB has no rig, describe what you see and the AI will explain\n\
                what skeleton structure would be needed to animate it.\n",
            );
        }
    } else {
        let body_parts = identify_body_part_roles(character, &ctx.skeleton_bones);

        out.push_str(&format!(
            "\n════ SKELETON + CHARACTER ANALYSIS ({} bones) ══════════════════════\n\n\
            Character type detected: {}\n",
            ctx.skeleton_bones.len(),
            character.label()
        ));

        // Identified semantic body parts
        if !body_parts.is_empty() {
            out.push_str("\nSemantic body parts → bone IDs:\n");
            for (role, bone_id) in &body_parts {
                out.push_str(&format!("  {role:<14} {bone_id}\n"));
            }
        }

        // Full bone list for reference
        out.push_str("\nAll bones (use exact scene_id as \"boneId\" in keyframe commands):\n");
        for bone in &ctx.skeleton_bones {
            if bone.parent_scene_id.is_empty() {
                out.push_str(&format!("  {} [root]\n", bone.scene_id));
            } else {
                out.push_str(&format!(
                    "  {}  (parent: {})\n",
                    bone.scene_id, bone.parent_scene_id
                ));
            }
        }

        // Quaternion cheat-sheet
        out.push_str(
            "\n── QUATERNION REFERENCE [x, y, z, w] ──────────────────────────────────\n\
            identity         [0, 0, 0, 1]\n\
            +15° X (nod)     [0.130, 0, 0, 0.991]   −15° X  [-0.130, 0, 0, 0.991]\n\
            +30° X           [0.259, 0, 0, 0.966]   −30° X  [-0.259, 0, 0, 0.966]\n\
            +45° X           [0.383, 0, 0, 0.924]   +90° X  [0.707, 0, 0, 0.707]\n\
            +15° Y (turn)    [0, 0.130, 0, 0.991]   −15° Y  [0, -0.130, 0, 0.991]\n\
            +30° Y           [0, 0.259, 0, 0.966]   +90° Y  [0, 0.707, 0, 0.707]\n\
            +15° Z (tilt)    [0, 0, 0.130, 0.991]   −15° Z  [0, 0, -0.130, 0.991]\n\
            Rotations are local to each bone's bind pose. Y-up, Z-forward.\n",
        );

        // Character-specific animation playbook
        out.push_str(&format!(
            "\n── ANIMATION PLAYBOOK FOR {} ─────────────────────────────────────\n{}",
            character.label().to_uppercase(),
            animation_playbook(character)
        ));

        out.push_str(
            "\n\n── HOW TO IMPLEMENT ──────────────────────────────────────────────────\n\
            Propose a sequence of commands:\n\
            1. animation.create_clip  — one clip with name, fps, durationFrames, looping\n\
            2. animation.insert_keyframe (per bone, per key frame) — use the bone IDs above\n\
            The clipId for keyframes is generated as \"clip_<snake_case_name>\" by the app,\n\
            e.g. create_clip name=\"Quack\" → clipId=\"clip_quack\".\n\
            Use frame 0 = identity on every bone for a clean loop start.\n",
        );
    }

    out
}

/// The rigid-part section: what the parts are, how to judge and fix them
/// from the pictures, and how to animate them.
fn push_model_parts(out: &mut String, ctx: &LiveContext) {
    let v = |a: [f32; 3]| format!("({:.3}, {:.3}, {:.3})", a[0], a[1], a[2]);
    out.push_str(
        "\n════ MODEL PARTS (rigid parts you can place and animate) ══════════════════\n\n\
        Axes: model space, +Y is UP. Units are the model's own. The app does NOT know which\n\
        way the model faces: judge its front (nose, cockpit, headlights…) from render_views pictures.\n\
        Each part is one rigid mesh; centre and size are its CURRENT axis-aligned bounding box\n\
        (it may have been knocked out of place — that is what the user may ask you to fix).\n\n",
    );
    if let Some((lo, hi)) = ctx.model_bounds {
        out.push_str(&format!(
            "Whole model now: min {} max {}  (size {})\n",
            v(lo),
            v(hi),
            v([hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]])
        ));
    }
    out.push_str(
        "  part                   centre                        size                          verts  pivot                         parent\n",
    );
    for part in &ctx.model_parts {
        out.push_str(&format!(
            "  {:<22} {:<29} {:<29} {:<6} {:<29} {}{}\n",
            part.name,
            v(part.center),
            v(part.size),
            part.vertex_count,
            v(part.pivot),
            part.parent.as_deref().unwrap_or("-"),
            if part.segment { "  (segment)" } else { "" }
        ));
    }
    if ctx.part_clips.is_empty() {
        out.push_str("\nPart clips: none yet.\n");
    } else {
        out.push_str("\nPart clips:\n");
        for clip in &ctx.part_clips {
            out.push_str(&format!(
                "  {}  \"{}\"  {:.2}s{}  tracks {}\n",
                clip.id,
                clip.name,
                clip.duration_seconds,
                if clip.looping { " looping" } else { "" },
                clip.tracks_json
            ));
        }
    }
    if !ctx.segmentation.is_empty() {
        out.push_str(
            "\n════ PART SEGMENTATION ════════════════════════════════════════════════════\n\n",
        );
        out.push_str(&ctx.segmentation);
        out.push_str("\npart.segment JSON schema (exact; no other keys):\n  ");
        out.push_str(crate::segment_analysis::SEGMENT_SCHEMA);
        out.push_str("\npart.set_pivot JSON schema:\n  ");
        out.push_str(crate::segment_analysis::SET_PIVOT_SCHEMA);
        out.push_str("\npart.merge JSON schema:\n  ");
        out.push_str(crate::segment_analysis::MERGE_SCHEMA);
        out.push('\n');
        out.push_str(crate::segment_analysis::SEGMENT_GUIDE);
    }
    out.push_str(
        "\n── FIXING A MISPLACED PART ─────────────────────────────────────────────\n\
        Look at render_views pictures and the part table together. A part that sits somewhere it\n\
        can't belong (a rotor lying under or inside the body, a wheel floating above the\n\
        roof, a part turned on its side) is out of place. Work out from the model's shape\n\
        where and how it should sit, then run part.place for it: rotationDegrees turns it\n\
        about its own centre RELATIVE TO HOW IT SITS NOW; center is where its bounding-box\n\
        centre must end up. You are not given the file's original positions — reason from\n\
        the geometry (e.g. a main-rotor hub sits on top of the cabin, centred over the mast;\n\
        a tail rotor sits at the side of the end of the tail boom). Use the other parts'\n\
        boxes for numbers: e.g. the main rotor's centre Y ≈ top of the body + half the\n\
        rotor's thickness.\n\
        Bounding boxes of two-blade rotors mislead: the box is long along the blades and thin\n\
        in BOTH other directions, so its size alone doesn't show which plane the blades sweep\n\
        or which way it faces. Decide orientation from the render_views pictures and the hub: a main\n\
        rotor's hub/mast points down at the cabin and its blades' flat faces point up. If the\n\
        blades' long axis is vertical, turn it horizontal by rotating about the horizontal\n\
        axis perpendicular to it; if the long axis is horizontal but the blades stand on edge\n\
        (flat faces / hub pointing sideways), rotate about the blades' own long axis.\n\
        Only move parts that are wrong; leave correct parts alone.\n\
        \n── ANIMATING ───────────────────────────────────────────────────────────\n\
        A rotor spins about the axis through its hub perpendicular to the plane its blades\n\
        sweep: main rotor → axis [0, 1, 0] (up); tail rotor → the sideways horizontal axis,\n\
        perpendicular to the tail boom (boom along Z → axis [1, 0, 0]).\n\
        \"Flying\": spin every rotor, 3–6 revolutions per second (at 60 fps that is 18°–36°\n\
        per frame; much faster and a two-blade rotor strobes or seems to turn backwards).\n\
        Make revolutionsPerSecond × durationSeconds a whole number so the loop is seamless.\n\
        \"Going forward\": a translate track on the WHOLE model (part: null) along the front\n\
        direction you judged from the render_views pictures; keep the total distance modest (at most about\n\
        half the model's length — the view has room for that) so it stays in view; keep the\n\
        rotors spinning in that clip\n\
        too. Use separate clips for separate requests (e.g. \"Flying\" and \"Fly forward\").\n\
        To change a clip, delete it and create it again in the same run_commands call.\n",
    );
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_context() -> LiveContext {
        LiveContext {
            current_mode: "character".to_string(),
            expression_preset: "neutral".to_string(),
            expression_blend_weight: 1.0,
            equipped_slots: vec![
                (
                    "body".to_string(),
                    "body_phase4_rig_001".to_string(),
                    "Phase 4 Rig Body".to_string(),
                ),
                (
                    "hair".to_string(),
                    "hair_short_001".to_string(),
                    "Short Hair".to_string(),
                ),
            ],
            saved_poses: vec![("pose_wave".to_string(), "Wave".to_string())],
            saved_clips: vec![],
            catalog_sample: vec![
                (
                    "body".to_string(),
                    "body_phase4_rig_001".to_string(),
                    "Phase 4 Rig Body".to_string(),
                ),
                (
                    "hair".to_string(),
                    "hair_short_001".to_string(),
                    "Short Hair".to_string(),
                ),
            ],
            loaded_asset_name: "Phase 4 Rig Body".to_string(),
            skeleton_bones: vec![
                BoneInfo {
                    scene_id: "bone_hips".to_string(),
                    display_name: "Hips".to_string(),
                    parent_scene_id: String::new(),
                },
                BoneInfo {
                    scene_id: "bone_spine".to_string(),
                    display_name: "Spine".to_string(),
                    parent_scene_id: "bone_hips".to_string(),
                },
                BoneInfo {
                    scene_id: "bone_chest".to_string(),
                    display_name: "Chest".to_string(),
                    parent_scene_id: "bone_spine".to_string(),
                },
                BoneInfo {
                    scene_id: "bone_head".to_string(),
                    display_name: "Head".to_string(),
                    parent_scene_id: "bone_spine".to_string(),
                },
                BoneInfo {
                    scene_id: "bone_upper_arm_l".to_string(),
                    display_name: "UpperArmLeft".to_string(),
                    parent_scene_id: "bone_chest".to_string(),
                },
                BoneInfo {
                    scene_id: "bone_thigh_l".to_string(),
                    display_name: "ThighLeft".to_string(),
                    parent_scene_id: "bone_hips".to_string(),
                },
            ],
            mesh_parts: Vec::new(),
            ..LiveContext::default()
        }
    }

    /// A rigless duck context: no bones, but recognised visual mesh parts.
    fn rigless_duck_context() -> LiveContext {
        use crate::mesh_parts::VisualPart;
        LiveContext {
            current_mode: "ai".to_string(),
            loaded_asset_name: "Rubber Duck".to_string(),
            skeleton_bones: Vec::new(),
            mesh_parts: vec![
                VisualPart {
                    role: "BODY".to_string(),
                    color: "yellow".to_string(),
                    bbox_min: [-0.7, 0.0, -0.6],
                    bbox_max: [0.9, 1.6, 0.5],
                    vertex_count: 2000,
                },
                VisualPart {
                    role: "BEAK".to_string(),
                    color: "orange".to_string(),
                    bbox_min: [0.4, 1.0, -0.1],
                    bbox_max: [0.9, 1.3, 0.1],
                    vertex_count: 280,
                },
            ],
            ..LiveContext::default()
        }
    }

    #[test]
    fn rigless_duck_prompt_lists_visual_parts() {
        let prompt = build_system_prompt(&rigless_duck_context());
        assert!(
            prompt.contains("VISUAL MESH PARTS DETECTED"),
            "rigless prompt should list visual parts"
        );
        assert!(prompt.contains("BEAK"), "beak part should appear");
        assert!(prompt.contains("BODY"), "body part should appear");
        // Character recognised from the asset name even without bones.
        assert!(
            prompt.contains("bird") || prompt.contains("duck"),
            "duck should be recognised as a bird"
        );
    }

    fn helicopter_context() -> LiveContext {
        LiveContext {
            current_mode: "ai".to_string(),
            loaded_asset_name: "Helicopter".to_string(),
            model_parts: vec![
                ModelPartInfo {
                    name: "Object_4".into(),
                    center: [0.0, 1.6, -3.2],
                    size: [2.5, 3.3, 10.8],
                    vertex_count: 918,
                    ..Default::default()
                },
                ModelPartInfo {
                    name: "blades_0".into(),
                    center: [0.0, 0.35, -0.69],
                    size: [11.5, 0.35, 0.7],
                    vertex_count: 336,
                    ..Default::default()
                },
            ],
            model_bounds: Some(([-5.7, 0.0, -8.6], [5.7, 3.3, 2.2])),
            part_clips: vec![PartClipInfo {
                id: "part_clip_flying".into(),
                name: "Flying".into(),
                duration_seconds: 2.0,
                looping: true,
                tracks_json: "[]".into(),
            }],
            ..LiveContext::default()
        }
    }

    #[test]
    fn helicopter_prompt_gives_parts_axes_and_schemas() {
        let prompt = build_system_prompt(&helicopter_context());
        for needle in [
            "part.place",
            "animation.create_part_clip",
            "animation.delete_part_clip",
            "\"rotationDegrees\"",
            "\"additionalProperties\":false",
            "+Y is UP",
            "judge its front",
            "blades_0",
            "(0.000, 0.350, -0.690)",
            "part_clip_flying",
            "render_views",
            "perpendicular to the plane its blades",
            "two-blade rotors mislead",
            "revolutions per second",
            "whole model",
        ] {
            assert!(prompt.contains(needle), "missing {needle:?}");
        }
        // The assistant must not be offered a way to restore the file.
        assert!(!prompt.contains("part.reset"));
        assert!(!prompt.contains("cannot run"));
        assert!(prompt.find("PARTS\n").unwrap() < prompt.find("EXPRESSION\n").unwrap());
    }

    #[test]
    fn prompt_includes_mesh_sculpt_command() {
        let prompt = build_system_prompt(&sample_context());
        assert!(
            prompt.contains("mesh.sculpt_region"),
            "sculpt command must be in the contract"
        );
        assert!(
            prompt.contains("radiusFrac"),
            "sculpt constraints must name the optional radius field"
        );
    }

    #[test]
    fn mesh_edit_mode_prioritises_mesh_commands() {
        let mut ctx = sample_context();
        ctx.current_mode = "mesh_edit".to_string();
        let prompt = build_system_prompt(&ctx);
        let mesh_pos = prompt.find("mesh.sculpt_region").expect("sculpt listed");
        let expr_pos = prompt
            .find("expression.apply_preset")
            .expect("expression listed");
        assert!(
            mesh_pos < expr_pos,
            "MESH category must be listed before EXPRESSION in mesh_edit mode"
        );
    }

    #[test]
    fn rigless_parts_prompt_offers_part_sculpting() {
        let prompt = build_system_prompt(&rigless_duck_context());
        assert!(
            prompt.contains("run mesh.sculpt_region with"),
            "rigless parts section must tell the AI it can sculpt detected parts"
        );
    }

    #[test]
    fn prompt_includes_all_expression_preset_values() {
        let prompt = build_system_prompt(&sample_context());
        for preset in &["neutral", "happy", "sad", "surprised", "angry"] {
            assert!(
                prompt.contains(preset),
                "prompt must mention preset \"{preset}\""
            );
        }
    }

    #[test]
    fn prompt_includes_key_command_names() {
        let prompt = build_system_prompt(&sample_context());
        for name in &[
            "expression.apply_preset",
            "expression.set_blend_weight",
            "avatar.equip_asset",
            "material.set_color",
            "pose.apply",
            "pose.reset",
            "animation.create_clip",
            "scene.set_visible",
        ] {
            assert!(
                prompt.contains(name),
                "prompt must mention command \"{name}\""
            );
        }
    }

    #[test]
    fn prompt_includes_live_asset_and_pose_ids() {
        let prompt = build_system_prompt(&sample_context());
        assert!(
            prompt.contains("body_phase4_rig_001"),
            "equipped body asset id must appear"
        );
        assert!(
            prompt.contains("hair_short_001"),
            "equipped hair asset id must appear"
        );
        assert!(prompt.contains("pose_wave"), "saved pose id must appear");
        assert!(
            prompt.contains("Phase 4 Rig Body"),
            "equipped asset display name must appear"
        );
    }

    #[test]
    fn prompt_app_guide_describes_modes_and_sculpting() {
        let prompt = build_system_prompt(&sample_context());
        assert!(prompt.contains("APP GUIDE"), "app guide section present");
        assert!(prompt.contains("Mesh Edit"), "mesh edit mode described");
        assert!(
            prompt.contains("Brush radius"),
            "sculpt brush control described so the AI can guide 'make it fatter'"
        );
        for mode in &["Pose", "Animation", "Expression", "Export", "Rig"] {
            assert!(
                prompt.contains(mode),
                "mode {mode} should appear in the guide"
            );
        }
    }

    #[test]
    fn command_docs_carry_exact_schemas() {
        let docs = command_docs();
        let doc = |n: &str| {
            docs.iter()
                .find(|d| d.name == n)
                .unwrap_or_else(|| panic!("{n}"))
        };
        for name in [
            "part.segment",
            "part.place",
            "part.set_pivot",
            "part.merge",
            "animation.create_part_clip",
            "animation.delete_part_clip",
        ] {
            let schema = doc(name)
                .payload_schema
                .as_ref()
                .unwrap_or_else(|| panic!("{name} has no schema"));
            assert_eq!(schema["type"], "object", "{name}");
            assert!(jsonschema_like_has_properties(schema), "{name}");
        }
        assert!(doc("part.segment").guide.is_some());
        assert!(!docs.iter().any(|d| d.name == "part.reset"));
        // The example payload of a command that has a schema parses as JSON.
        for d in &docs {
            serde_json::from_str::<serde_json::Value>(d.payload_example)
                .unwrap_or_else(|e| panic!("{}: {e}", d.name));
        }
    }

    fn jsonschema_like_has_properties(schema: &serde_json::Value) -> bool {
        schema.get("properties").is_some()
    }

    #[test]
    fn prompt_describes_the_tools_not_a_json_proposal() {
        let prompt = build_system_prompt(&sample_context());
        for needle in ["run_commands", "render_views", "dry_run", "ONE undo step"] {
            assert!(prompt.contains(needle), "{needle} must appear");
        }
        assert!(!prompt.contains("command_proposal"));
        assert!(!prompt.contains("requiresUserApproval"));
        assert!(!prompt.contains("part.reset"));
    }

    #[test]
    fn expression_mode_prioritises_expression_commands() {
        let mut ctx = sample_context();
        ctx.current_mode = "expression".to_string();
        let prompt = build_system_prompt(&ctx);
        // EXPRESSION section should appear before AVATAR section
        let expr_pos = prompt.find("EXPRESSION").unwrap_or(usize::MAX);
        let avatar_pos = prompt.find("AVATAR").unwrap_or(usize::MAX);
        assert!(
            expr_pos < avatar_pos,
            "EXPRESSION commands should appear before AVATAR in expression mode"
        );
    }

    // ── Stage 34 skeleton / animation tests ────────────────────────────────────

    #[test]
    fn prompt_includes_bone_scene_ids_when_skeleton_present() {
        let ctx = sample_context();
        let prompt = build_system_prompt(&ctx);
        for bone in &ctx.skeleton_bones {
            assert!(
                prompt.contains(&bone.scene_id),
                "bone scene id '{}' must appear in prompt",
                bone.scene_id
            );
        }
        assert!(prompt.contains("humanoid"), "rig type label must appear");
    }

    #[test]
    fn prompt_includes_quaternion_reference_table() {
        let prompt = build_system_prompt(&sample_context());
        assert!(
            prompt.contains("[0, 0, 0, 1]"),
            "identity quaternion must be listed"
        );
        assert!(prompt.contains("0.707"), "90-degree value must appear");
        assert!(
            prompt.contains("boneId"),
            "boneId field name must be explained"
        );
    }

    #[test]
    fn prompt_suggests_humanoid_animations() {
        let prompt = build_system_prompt(&sample_context());
        assert!(
            prompt.contains("Head nod") || prompt.contains("head"),
            "head animation suggested"
        );
        assert!(
            prompt.contains("Idle") || prompt.contains("idle") || prompt.contains("IDLE"),
            "idle animation suggested"
        );
        assert!(
            prompt.contains("Wave") || prompt.contains("wave"),
            "wave animation suggested"
        );
    }

    #[test]
    fn prompt_gracefully_handles_no_skeleton() {
        let mut ctx = sample_context();
        ctx.skeleton_bones.clear();
        let prompt = build_system_prompt(&ctx);
        assert!(
            prompt.contains("No skeleton") || prompt.contains("no rig"),
            "no-skeleton message must appear"
        );
    }

    #[test]
    fn duck_without_skeleton_still_shows_playbook() {
        // Static duck GLB has no skeleton — but the AI should still see the bird playbook
        // so it can advise the user on what rig to add.
        let mut ctx = duck_context();
        ctx.skeleton_bones.clear();
        let prompt = build_system_prompt(&ctx);
        assert!(
            prompt.contains("bird") || prompt.contains("Bird") || prompt.contains("BIRD"),
            "bird character type must be detected from asset name alone"
        );
        assert!(
            prompt.contains("QUACK") || prompt.contains("quack"),
            "quack animation must appear in playbook even without skeleton"
        );
        assert!(
            prompt.contains("no skeleton") || prompt.contains("no bone") || prompt.contains("NO"),
            "must note that no skeleton is loaded"
        );
    }

    #[test]
    fn rig_type_detection_identifies_humanoid() {
        let bones = vec![
            BoneInfo {
                scene_id: "bone_spine".to_string(),
                ..Default::default()
            },
            BoneInfo {
                scene_id: "bone_head".to_string(),
                ..Default::default()
            },
            BoneInfo {
                scene_id: "bone_upper_arm_l".to_string(),
                ..Default::default()
            },
        ];
        assert_eq!(detect_rig_type(&bones), RigType::Humanoid);
    }

    #[test]
    fn rig_type_detection_identifies_quadruped() {
        let bones = vec![
            BoneInfo {
                scene_id: "bone_leg_front_l".to_string(),
                ..Default::default()
            },
            BoneInfo {
                scene_id: "bone_leg_back_r".to_string(),
                ..Default::default()
            },
        ];
        assert_eq!(detect_rig_type(&bones), RigType::Quadruped);
    }

    #[test]
    fn rig_type_detection_falls_back_to_generic() {
        let bones = vec![
            BoneInfo {
                scene_id: "bone_wing_l".to_string(),
                ..Default::default()
            },
            BoneInfo {
                scene_id: "bone_tail_tip".to_string(),
                ..Default::default()
            },
        ];
        assert_eq!(detect_rig_type(&bones), RigType::Generic);
    }

    // ── Stage 35 character recognition tests ────────────────────────────────

    fn duck_context() -> LiveContext {
        LiveContext {
            current_mode: "animation".to_string(),
            loaded_asset_name: "Duck".to_string(),
            skeleton_bones: vec![
                BoneInfo {
                    scene_id: "bone_duck_body".to_string(),
                    display_name: "DuckBody".to_string(),
                    parent_scene_id: String::new(),
                },
                BoneInfo {
                    scene_id: "bone_duck_beak".to_string(),
                    display_name: "DuckBeak".to_string(),
                    parent_scene_id: "bone_duck_body".to_string(),
                },
                BoneInfo {
                    scene_id: "bone_duck_wing_l".to_string(),
                    display_name: "DuckWingLeft".to_string(),
                    parent_scene_id: "bone_duck_body".to_string(),
                },
                BoneInfo {
                    scene_id: "bone_duck_wing_r".to_string(),
                    display_name: "DuckWingRight".to_string(),
                    parent_scene_id: "bone_duck_body".to_string(),
                },
                BoneInfo {
                    scene_id: "bone_duck_foot_l".to_string(),
                    display_name: "DuckFootLeft".to_string(),
                    parent_scene_id: "bone_duck_body".to_string(),
                },
                BoneInfo {
                    scene_id: "bone_duck_foot_r".to_string(),
                    display_name: "DuckFootRight".to_string(),
                    parent_scene_id: "bone_duck_body".to_string(),
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn duck_detected_as_bird_from_asset_name() {
        let texts = ["Duck", "bone_duck_body", "bone_duck_beak"];
        assert_eq!(detect_character(&texts), CharacterType::Bird);
    }

    #[test]
    fn duck_detected_as_bird_from_beak_bone() {
        let texts = ["bone_body", "bone_beak_lower", "bone_wing_l", "bone_foot_r"];
        assert_eq!(detect_character(&texts), CharacterType::Bird);
    }

    #[test]
    fn helicopter_detected_as_vehicle() {
        assert_eq!(detect_character(&["Helicopter"]), CharacterType::Vehicle);
        assert_eq!(
            detect_character(&["mesh_rotor", "fuselage", "cockpit"]),
            CharacterType::Vehicle
        );
    }

    #[test]
    fn clothing_names_do_not_false_positive_as_vehicle() {
        // Guard against risky substrings ("car" in scarf, etc.).
        assert_ne!(detect_character(&["Scarf"]), CharacterType::Vehicle);
        assert_ne!(detect_character(&["Cardigan"]), CharacterType::Vehicle);
    }

    #[test]
    fn body_parts_identified_for_duck_rig() {
        let ctx = duck_context();
        let parts = identify_body_part_roles(CharacterType::Bird, &ctx.skeleton_bones);
        let map: std::collections::HashMap<_, _> = parts.into_iter().collect();
        assert_eq!(map.get("BEAK").map(String::as_str), Some("bone_duck_beak"));
        assert_eq!(
            map.get("WING_L").map(String::as_str),
            Some("bone_duck_wing_l")
        );
        assert_eq!(
            map.get("WING_R").map(String::as_str),
            Some("bone_duck_wing_r")
        );
        assert_eq!(map.get("BODY").map(String::as_str), Some("bone_duck_body"));
    }

    #[test]
    fn prompt_contains_quack_keyframes_for_duck() {
        let prompt = build_system_prompt(&duck_context());
        assert!(
            prompt.contains("QUACK"),
            "quack animation must be in prompt"
        );
        assert!(prompt.contains("bone_duck_beak"), "beak bone ID in prompt");
        assert!(
            prompt.contains("0.259"),
            "30-degree quaternion value in quack"
        );
    }

    #[test]
    fn prompt_contains_waddle_for_duck() {
        let prompt = build_system_prompt(&duck_context());
        assert!(
            prompt.contains("WADDLE") || prompt.contains("waddle"),
            "waddle in prompt"
        );
    }

    #[test]
    fn prompt_contains_wing_flap_for_duck() {
        let prompt = build_system_prompt(&duck_context());
        assert!(
            prompt.contains("WING FLAP") || prompt.contains("wing"),
            "wing flap in prompt"
        );
        assert!(prompt.contains("bone_duck_wing_l"), "wing bone ID listed");
    }

    #[test]
    fn prompt_shows_how_to_implement_animation() {
        let prompt = build_system_prompt(&duck_context());
        assert!(
            prompt.contains("animation.create_clip"),
            "create_clip instruction present"
        );
        assert!(
            prompt.contains("animation.insert_keyframe"),
            "insert_keyframe instruction present"
        );
        assert!(
            prompt.contains("clip_"),
            "clipId naming convention explained"
        );
    }
}
