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

// ── Mode-aware command priority ────────────────────────────────────────────────

/// Returns the categories most relevant to `mode` (listed first in the prompt).
fn priority_categories(mode: &str) -> &'static [&'static str] {
    match mode {
        "expression" => &["EXPRESSION", "MATERIAL"],
        "mesh_edit" => &["MESH", "MATERIAL"],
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
}

// ── Prompt assembly ───────────────────────────────────────────────────────────

/// Build the complete structured system prompt from `ctx`.
///
/// Called once per `handle_ai_send`; the result is the `system` field
/// sent to the Anthropic or OpenAI API.
pub fn build_system_prompt(ctx: &LiveContext) -> String {
    let mut out = String::with_capacity(3000);

    // ── Role ──────────────────────────────────────────────────────────────────
    out.push_str(
        "You are an AI assistant embedded in OpenStage Avatar Studio — a desktop \
        3D avatar editor. You help the user design, customise, and sculpt their model.\n\n\
        You can respond in two ways:\n\
        1. **Plain chat** — answer questions, give suggestions, explain controls.\n\
        2. **Command proposal** — when the user asks for a concrete change, include \
        a fenced JSON block with the exact schema below.\n",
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
        propose a mesh.sculpt_region command targeting a detected part (\"make the\n\
        beak longer\" → scale the BEAK region). Prefer the command when the user asks\n\
        for a concrete shape change.\n",
    );

    // ── Proposal format ───────────────────────────────────────────────────────
    out.push_str(
        "\n\
        ════ COMMAND PROPOSAL FORMAT ═══════════════════════════════════════════\n\n\
        Wrap one proposal per reply in a fenced ```json block:\n\n\
        ```json\n\
        {\n  \
          \"type\": \"command_proposal\",\n  \
          \"summary\": \"One-sentence plain-language description.\",\n  \
          \"commands\": [\n    \
            { \"name\": \"<command.name>\", \"payload\": { ...camelCase params } }\n  \
          ],\n  \
          \"confidence\": 0.9,\n  \
          \"requiresUserApproval\": true\n\
        }\n\
        ```\n\n\
        Rules:\n\
        - `name` must be an exact string from the list below — no invented names.\n\
        - `payload` keys must be camelCase and match the schema exactly.\n\
        - `requiresUserApproval: false` only for trivially reversible changes.\n\
        - Do not claim the change happened; you are *proposing* it.\n\
        - If unsure of an id (assetId, poseId, clipId), ask the user instead.\n",
    );

    // ── Command specs (priority categories first) ─────────────────────────────
    out.push_str("\n════ AVAILABLE COMMANDS ═══════════════════════════════════════════════\n");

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

    if ctx.skeleton_bones.is_empty() {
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
                    "\nYou CAN reshape these parts directly: propose mesh.sculpt_region with\n\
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
                No skeleton loaded. Load a rigged GLB to enable animation proposals.\n\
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
            prompt.contains("propose mesh.sculpt_region with"),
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
    fn prompt_has_proposal_schema_block() {
        let prompt = build_system_prompt(&sample_context());
        assert!(
            prompt.contains("command_proposal"),
            "proposal type string must appear"
        );
        assert!(
            prompt.contains("requiresUserApproval"),
            "requiresUserApproval field must appear"
        );
        assert!(
            prompt.contains("```json"),
            "fenced JSON example must appear"
        );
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
