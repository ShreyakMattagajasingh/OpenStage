# OpenStage Post-Stage-31 Roadmap for Codex and Claude Code

**Project:** OpenStage  
**Purpose:** Open-source, local-first, AI-native 3D creation studio for editable avatars, rigs, animations, scenes, and GLB workflows.  
**Current baseline:** Stages 1–31 are complete. The app has command scripting, dry-run validation, project files, AI-friendly asset metadata, animation/pose/expression authoring, and inbuilt AI chat.

---

## 0. Current Baseline Assumptions

This plan assumes the repository already contains:

- Rust/wgpu desktop app.
- Avatar editor with renderer, assets, animation, pose, expression, rig, project, and export systems.
- Command-first architecture.
- Command scripts and replay.
- Dry-run validation with predicted changes.
- `.openstage.json` project file format.
- AI-friendly asset metadata and semantic search.
- Inbuilt AI chat panel that calls Anthropic/OpenAI APIs from inside the app.
- No Unity, Unreal, Godot, Bevy, or full game engine.
- Open-source direction.

The next goal is to turn the AI chat into a real **AI operator** that can inspect the project, create command proposals, dry-run them, ask for human approval, apply them, and export editable assets.

---

## 1. High-Level Roadmap

| Stage | Name | Main Outcome | Human Testing Needed? |
|---:|---|---|---|
| 32 | AI Command Proposal Layer | AI responses become structured command proposals | Yes, light |
| 33 | Structured AI Prompt + Tool Contract | AI gets strict response protocol and live context | Yes, prompt testing |
| 34 | Asset-Aware Prompt Planning | AI chooses real assets instead of hallucinated IDs | Yes, visual/semantic testing |
| 35 | AI Character Generation | Text prompt creates editable avatar | Yes, high |
| 36 | AI Animation Generation | Text prompt creates editable animation clips | Yes, high |
| 37 | Expression and Float Tracks | Expressions/material floats become keyframeable | Yes, medium |
| 38 | Animated GLB Export | Authored clips export to animated GLB | Yes, high |
| 39 | AI Project Operator Mode | AI can plan multi-step project edits with approval | Yes, high |
| 40 | Optional MCP / External Agent Bridge | Claude Code/Codex can control app externally | Yes, security-focused |
| 41 | Reference Image to CharacterSpec | Image traits map to editable avatar specs | Yes, high |
| 42 | Open-Source Platform Polish | Docs, schemas, examples, contributor onboarding | Yes, public beta |
| 43 | Plugin and Extension Packs | Safe local extension loading | Yes, medium |
| 44 | Interactive Scene Mode | Basic scene composition beyond avatars | Yes, medium |
| 45 | Web/Embed Export Prototype | Export lightweight interactive scene/viewer | Yes, high |
| 46 | Human-in-the-Loop Evaluation Harness | Repeatable product-quality test flows | Yes, central |
| 47 | Alpha Release Hardening | Stability, security, UX, packaging | Yes, release blocking |
| 48 | Public Open Source Launch | Repo, docs, demo, first issues | Yes, community |

---

## 2. How to Use This Plan with Codex and Claude Code

### Recommended Division of Labor

Use **Claude Code** for:
- Large architectural refactors.
- Rust module design.
- UI behavior implementation.
- Command/data model consistency.
- Writing long docs.
- Reasoning about product flows.

Use **Codex** for:
- Focused implementation tasks.
- Test fixes.
- Serialization/schema work.
- CLI commands.
- QA tests.
- Refactors with clear acceptance criteria.
- Parallel issue work in branches/worktrees.

Both tools should follow the same rule:

> Never bypass the command router for scene/avatar/project mutations.

### Standard Agent Prompt Prefix

Use this before every stage prompt:

```text
You are working on OpenStage, a local-first open-source AI-native 3D creation studio built in Rust/wgpu.

Do not use Unity, Unreal, Godot, Bevy, or any full game engine.

The project already has command routing, dry-run validation, command scripting, project files, AI-friendly asset metadata, avatar/pose/animation/expression modes, and inbuilt AI chat.

Maintain the command-first architecture:
UI or AI action -> command proposal -> validation/dry-run -> command router -> undoable state mutation where appropriate.

Before coding:
1. Inspect the repo.
2. Identify existing modules to extend.
3. Avoid rewriting working systems.
4. Add tests.
5. Run cargo fmt, cargo clippy, cargo test.
6. Summarize files changed and known limitations.
```

---

## 3. Human Testing Levels

Use these levels throughout the roadmap.

### H0 — No Human Required

Automated checks only:
- `cargo fmt`
- `cargo clippy`
- `cargo test`
- schema round-trip tests
- deterministic capture tests
- CLI validation

### H1 — Developer Smoke Test

A developer opens the app and verifies:
- UI appears.
- No panic/crash.
- Feature is visible.
- Basic happy path works.

### H2 — Product Flow Test

A human performs an end-to-end creative workflow:
- create/edit avatar
- apply AI proposal
- validate changes
- save/load project
- export output

### H3 — Artist/Animator Review

A human with visual/art sense checks:
- character looks right
- animation is believable
- keyframes are editable
- exported result matches intent
- no major clipping or pose weirdness

### H4 — Security/Safety Review

Human review required for:
- API keys
- AI execution permissions
- MCP/external bridge
- file access
- arbitrary paths
- plugin loading
- reference image handling

### H5 — Public Beta Review

Broader users test:
- install
- onboarding
- docs
- samples
- crash recovery
- contribution flow

---

# Stage 32 — AI Command Proposal Layer

## Goal

Turn the inbuilt AI chat from plain conversation into a structured proposal system.

The AI should be able to respond with a JSON command proposal, but the app should not apply it automatically. The user must be able to inspect, dry-run, apply, reject, or save it as a script.

## Why This Stage Matters

The existing command scripting, dry-run validation, and project format become truly useful only when the AI can generate commands that flow through those systems.

## Proposed Modules

```text
crates/ai_planner/
  Cargo.toml
  src/
    lib.rs
    proposal.rs
    prompt_context.rs
    response_parser.rs
    command_builder.rs
    rule_planner.rs
    validation.rs
    error.rs
```

If adding a new crate is too heavy, start with:

```text
apps/avatar_desktop/src/ai_proposal.rs
```

Then move it into a crate later.

## Data Types

```rust
pub struct AiCommandProposal {
    pub id: String,
    pub prompt: String,
    pub summary: String,
    pub commands: Vec<ScriptStepLike>,
    pub predicted_changes: Vec<PredictedChangeSummary>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub confidence: f32,
    pub requires_user_approval: bool,
}

pub enum AiResponseKind {
    Chat,
    CommandProposal,
    ParseError,
}

pub struct ParsedAiResponse {
    pub kind: AiResponseKind,
    pub chat_text: Option<String>,
    pub proposal: Option<AiCommandProposal>,
    pub raw_text: String,
}
```

## JSON Proposal Format

```json
{
  "type": "command_proposal",
  "summary": "Make the avatar cheerful with short black hair, glasses, orange hoodie, and a friendly wave.",
  "commands": [
    {
      "name": "expression.apply_preset",
      "payload": {
        "preset": "happy"
      }
    },
    {
      "name": "avatar.equip_asset",
      "payload": {
        "slot": "hair",
        "asset_id": "hair_short_black_001"
      }
    }
  ]
}
```

## UI Additions

In AI mode, add a proposal panel:

```text
AI Proposal
- Summary
- Command count
- Dry Run button
- Apply button
- Save as Script button
- Reject button
- Predicted changes
- Warnings/errors
- Raw JSON disclosure
```

## Implementation Steps

1. Add parser that extracts JSON from AI response.
2. Validate top-level `type == "command_proposal"`.
3. Convert command objects into existing script/envelope format.
4. Run `CommandRouter::dry_run_batch`.
5. Store last proposal in app state.
6. Render proposal UI.
7. Add Apply button that calls command batch execution.
8. Add Save button that writes proposal as command script.
9. Add tests for valid JSON, invalid JSON, mixed chat+JSON, unknown command.

## Agent Prompt for Claude Code / Codex

```text
Implement Stage 32: AI Command Proposal Layer.

Add a parser and UI flow that lets AI chat responses contain structured command proposals. Do not execute AI commands automatically. Parse the JSON, show the proposal in the AI panel, dry-run it with the existing dry-run batch system, and only apply it when the user clicks Apply.

Use existing CommandScript/ScriptStep/DryRunReport types where possible. Add tests for parsing, validation, dry-run integration, and saving a proposal as script.

Acceptance:
- AI response containing command_proposal JSON is parsed.
- Proposal appears in AI mode.
- Dry-run works.
- Apply executes through CommandRouter.
- Save as Script writes a valid command script.
- Invalid JSON is shown as a safe parse error.
```

## Automated Testing

- Parser unit tests.
- JSON round-trip tests.
- Dry-run integration test.
- UI status population test.
- Agent capture writes `latest_ai_proposal.json`.

## Human Testing Required

**Level: H1/H2**

Human needs to test:
- Paste a valid command proposal manually into AI response path or mock response.
- Confirm proposal is visible.
- Confirm dry-run predictions make sense.
- Confirm Apply changes the avatar.
- Confirm Reject does nothing.
- Confirm invalid JSON never executes.

---

# Stage 33 — Structured AI Prompt + Tool Contract

## Goal

Make the system prompt strict enough that AI knows exactly how to operate OpenStage.

The AI should know:
- current avatar state
- supported commands
- available assets summary
- current mode
- current project
- selected object
- expected response format
- never claim a change was applied unless commands were executed

## Prompt Modes

```text
CHAT
COMMAND_PROPOSAL
ASSET_SEARCH_REQUEST
ANIMATION_REQUEST
PROJECT_ANALYSIS
```

## Prompt Contract

The AI should be instructed:

```text
When the user asks for an edit, return a command_proposal JSON object.
When the user asks a question, respond normally.
Never invent asset IDs.
Prefer available asset IDs from context.
If required asset is missing, explain fallback.
Do not claim changes were applied. Say "I propose..." until the user applies.
```

## Live Context to Include

```text
- app version
- current editor mode
- current project path/name
- active avatar id
- selected object id
- equipped slots
- active expression
- blend weight
- saved poses
- saved clips
- available command names
- top 20 assets or search results relevant to prompt
- recent dry-run warnings
```

## Implementation Steps

1. Replace `build_system_prompt(avatar_context)` with structured builder.
2. Add `AiPromptContext`.
3. Add compact JSON context block.
4. Add supported command catalog.
5. Add response format rules.
6. Add tests that prompt includes command contract.
7. Add toggle: “Prefer command proposals.”

## Agent Prompt

```text
Implement Stage 33: Structured AI Prompt + Tool Contract.

Refactor the AI system prompt builder into a structured prompt context. Include current project, mode, active avatar, selected object, equipped slots, expression, poses, clips, available commands, and safe response rules.

The AI must be instructed to return command_proposal JSON for edit requests and normal text for questions. It must not claim changes were applied before user approval.

Add tests confirming the prompt contains command proposal schema, command list, and current avatar/project context.
```

## Human Testing Required

**Level: H2**

Human needs to test:
- Ask chat-only questions.
- Ask edit requests.
- Confirm AI chooses proposal mode.
- Confirm AI does not hallucinate that it already changed things.
- Confirm prompt is not too huge for typical context.

---

# Stage 34 — Asset-Aware Prompt Planning

## Goal

Make the AI choose real assets by using the existing semantic asset metadata and search.

## New Planner Types

```rust
pub struct CharacterEditIntent {
    pub hair: Option<HairIntent>,
    pub outfit: Option<OutfitIntent>,
    pub accessories: Vec<AccessoryIntent>,
    pub colors: Vec<ColorIntent>,
    pub expression: Option<String>,
}

pub struct AssetRequirement {
    pub category: String,
    pub text: String,
    pub required_tags: Vec<String>,
    pub preferred_color: Option<String>,
}

pub struct AssetCandidate {
    pub asset_id: String,
    pub display_name: String,
    pub score: i32,
    pub reason: String,
    pub compatible: bool,
}

pub struct AssetMatchReport {
    pub requirement: AssetRequirement,
    pub selected: Option<AssetCandidate>,
    pub candidates: Vec<AssetCandidate>,
    pub fallback_notes: Vec<String>,
}
```

## Features

- Prompt phrase extraction.
- Category detection.
- Search by semantic tags/synonyms.
- Compatibility filtering.
- Color fallback using `material.set_color`.
- Match report shown in UI.

## Example

Prompt:

```text
Give the avatar short black hair, glasses, orange hoodie, and white sneakers.
```

Result:
- hair asset selected by `short`, `hair`, `black-compatible`
- glasses asset selected by `glasses`
- top asset selected by `hoodie`
- top material color set to orange
- shoes selected by `sneakers`
- shoes color set to white if supported

## Agent Prompt

```text
Implement Stage 34: Asset-Aware Prompt Planning.

Build a deterministic asset planner that maps prompt requirements to real asset IDs using existing AssetMeta v2 semantic fields, prompt synonyms, compatible slots, color slots, and style tags.

Do not let AI proposals contain hallucinated asset IDs. If the exact asset does not exist, pick the closest compatible asset and add a fallback warning.

Add tests for hair, hoodie, glasses, shoes, color fallback, incompatible assets, and missing asset handling.
```

## Human Testing Required

**Level: H2/H3**

Human needs to test:
- Does the selected asset visually match the prompt?
- Are fallback warnings honest?
- Are color changes visually correct?
- Does the planner avoid incompatible assets?
- Does it choose weird assets because of tag overlap?

This stage needs human visual judgment.

---

# Stage 35 — AI Character Generation Pipeline

## Goal

Generate a complete editable avatar from a text prompt.

## Pipeline

```text
Prompt
→ CharacterSpec
→ Asset requirements
→ Asset match reports
→ Color commands
→ Expression commands
→ Avatar/equip commands
→ Dry-run
→ Proposal
→ User approval
→ Editable avatar
```

## CharacterSpec Schema

```json
{
  "style": "stylized_cartoon",
  "body": {
    "base_body": "body_default",
    "build": "average",
    "proportions": "large_head"
  },
  "face": {
    "skin_tone": "medium_brown",
    "expression": "happy",
    "glasses": true
  },
  "hair": {
    "length": "shoulder_length",
    "style": "curly",
    "color": "black"
  },
  "outfit": {
    "top": "yellow cardigan",
    "bottom": "gray skirt",
    "shoes": "black shoes"
  },
  "accessories": ["hoop earrings"],
  "animation_intent": "idle"
}
```

## Implementation

1. Add `CharacterSpec`.
2. Add deterministic parser for common phrases.
3. Add optional AI JSON extraction into `CharacterSpec`.
4. Add `CharacterSpec -> CommandProposal`.
5. Use asset-aware planner.
6. Save spec inside project AI notes for reproducibility.
7. Add UI: “Generate Character.”

## Agent Prompt

```text
Implement Stage 35: AI Character Generation Pipeline.

Add CharacterSpec and a prompt-to-character proposal flow. A prompt should create a complete editable avatar using real assets, color commands, expression commands, and avatar equip commands.

Use the existing asset search and dry-run systems. The result must be a command proposal, not direct mutation. Missing assets must be explained as fallbacks.

Add tests for CharacterSpec serialization, prompt parsing, command generation, missing asset fallback, and project round-trip.
```

## Human Testing Required

**Level: H3**

Human needs to test:
- Generated character looks close to prompt.
- Skin/hair/clothing colors are reasonable.
- Asset choices feel semantically correct.
- Saved/reloaded project preserves generated character.
- Re-generating does not destroy existing work unexpectedly.

---

# Stage 36 — AI Animation Generation with Templates

## Goal

Prompt generates editable animation clips using templates before raw keyframe generation.

## New Crate

```text
crates/animation_templates/
  Cargo.toml
  src/
    lib.rs
    template.rs
    library.rs
    apply.rs
    parameters.rs
    validation.rs
```

## Template Examples

```text
friendly_wave
excited_wave
nod_yes
shake_no
celebrate
thumbs_up
point_left
point_right
idle_breathing
happy_bounce
turntable
```

## Template Schema

```json
{
  "id": "template_friendly_wave",
  "name": "Friendly Wave",
  "skeleton": "avatar_skeleton_v1",
  "duration_frames": 60,
  "fps": 30,
  "required_bones": ["upperarm_r", "lowerarm_r", "hand_r", "spine", "head"],
  "parameters": {
    "hand": {
      "type": "enum",
      "values": ["left", "right"],
      "default": "right"
    },
    "energy": {
      "type": "float",
      "min": 0.0,
      "max": 1.0,
      "default": 0.7
    },
    "loops": {
      "type": "int",
      "min": 1,
      "max": 5,
      "default": 3
    },
    "smile": {
      "type": "float",
      "min": 0.0,
      "max": 1.0,
      "default": 0.8
    }
  }
}
```

## New Command

```text
animation.apply_template
```

Payload:

```json
{
  "clip_id": "clip_happy_wave",
  "template_id": "template_friendly_wave",
  "parameters": {
    "hand": "right",
    "energy": 0.85,
    "loops": 3,
    "smile": 1.0
  }
}
```

## Agent Prompt

```text
Implement Stage 36: AI Animation Generation with Templates.

Create an animation_templates crate with JSON-loaded templates. Add animation.apply_template command that expands a template into normal editable keyframes on an authored clip.

Add a simple prompt-to-animation planner:
- "wave" -> friendly_wave
- "nod yes" -> nod_yes
- "celebrate" -> celebrate
- "thumbs up" -> thumbs_up

All results must be editable in the existing animation timeline.

Add tests for template loading, parameter validation, command expansion, dry-run, project save/load, and playback.
```

## Human Testing Required

**Level: H3**

Human needs to test:
- Does generated wave look like a wave?
- Does nod yes look natural?
- Are keyframes editable?
- Is timing acceptable?
- Does animation loop correctly?
- Does it break skeleton/skin deformation?

---

# Stage 37 — Expression and Float Tracks

## Goal

Allow animation clips to animate non-bone values such as expression blend weight.

## Track Targets

```rust
pub enum ClipTrackTarget {
    BoneTranslation { bone_id: String },
    BoneRotation { bone_id: String },
    BoneScale { bone_id: String },
    ExpressionBlendWeight,
    ExpressionPreset,
    MaterialColor { material_id: String, color_slot: String },
    MaterialFloat { material_id: String, parameter: String },
    Visibility { object_id: String },
}
```

## Start With

- `ExpressionBlendWeight`
- `MaterialFloat`
- `MaterialColor` if feasible

## UI

Timeline should show:
- bone tracks
- expression tracks
- material tracks

## Commands

```text
animation.insert_float_keyframe
animation.delete_float_keyframe
animation.set_float_interpolation
animation.insert_color_keyframe
animation.delete_color_keyframe
```

## Agent Prompt

```text
Implement Stage 37: Expression and Float Tracks.

Extend authored animation clips to support non-bone tracks, starting with ExpressionBlendWeight. Allow users and AI templates to keyframe smile/blend weight over time.

Update playback to sample expression tracks each frame. Update project save/load. Update timeline UI to show expression tracks.

Add tests for float track serialization, interpolation, playback application, undo/redo, and project round-trip.
```

## Human Testing Required

**Level: H2/H3**

Human needs to test:
- Smile ramps in and out during animation.
- Timeline remains understandable.
- Expression playback feels synced to body movement.
- Project save/load keeps tracks.
- Export warnings are clear if GLB export does not support them yet.

---

# Stage 38 — Animated GLB Export

## Goal

Export authored avatars with skeletons, skinned meshes, materials, and authored animation clips as animated GLB.

## Export Command

```json
{
  "name": "export.animated_glb",
  "payload": {
    "avatar_id": "avatar_001",
    "animations": ["clip_idle", "clip_happy_wave"],
    "include_skeleton": true,
    "include_morph_targets": true,
    "include_textures": true,
    "bake_material_colors": true,
    "output_path": "exports/avatar_happy_wave.glb"
  }
}
```

## Validation

- Avatar exists.
- Skeleton exists.
- Meshes are skinned or exportable.
- Animation tracks target valid bones.
- Inverse bind matrices are valid.
- Textures exist.
- Unsupported track types are warned.
- Output path is valid.

## Implementation Steps

1. Audit existing GLB import/export capabilities.
2. Add export data builder.
3. Convert internal skeleton to glTF skin.
4. Convert authored clips to glTF animation samplers/channels.
5. Bake material color overrides.
6. Optionally embed textures.
7. Add external GLB validation smoke test if possible.
8. Add export report JSON.

## Agent Prompt

```text
Implement Stage 38: Animated GLB Export.

Add export.animated_glb command that exports the selected avatar, skeleton, skinned meshes, materials, textures, and authored bone animation clips to a binary GLB file.

Start with bone animation tracks. Unsupported expression/material tracks must produce warnings, not corrupt output.

Add validation, export report, unit tests for data conversion, and an integration test that exports a simple animated avatar.
```

## Human Testing Required

**Level: H3/H4**

Human needs to test:
- Exported GLB opens in Blender or a GLB viewer.
- Skeleton appears.
- Animation plays.
- Materials look close enough.
- File paths are safe.
- Export failure messages are understandable.

This is a release-critical human test.

---

# Stage 39 — AI Project Operator Mode

## Goal

Let AI perform multi-step project tasks safely with planning and approval.

## Operator Flow

```text
User request
→ AI reads project context
→ AI creates plan
→ AI creates command proposal
→ App dry-runs
→ User sees diff
→ User approves
→ Commands execute
→ Optional export
```

## UI

```text
AI Operator
- Goal
- Plan steps
- Required assets
- Proposed commands
- Dry-run report
- Human approval checkbox
- Apply
- Apply and Export
- Stop / Cancel
```

## Plan Schema

```json
{
  "goal": "Improve avatar and export waving GLB",
  "steps": [
    {
      "kind": "inspect_project",
      "status": "complete"
    },
    {
      "kind": "search_assets",
      "status": "complete"
    },
    {
      "kind": "generate_animation",
      "status": "pending"
    },
    {
      "kind": "export",
      "status": "requires_approval"
    }
  ]
}
```

## Agent Prompt

```text
Implement Stage 39: AI Project Operator Mode.

Add a multi-step AI operator flow where the AI creates a plan, produces a command proposal, dry-runs it, and waits for human approval before applying.

Do not allow destructive commands or export commands to execute without approval.

Add UI for plan, proposed changes, dry-run results, and Apply/Cancel.
```

## Human Testing Required

**Level: H3/H4**

Human must test:
- AI plan is understandable.
- Approval gates work.
- AI does not silently overwrite work.
- Cancel stops execution.
- Export happens only when approved.
- Operator mode logs all actions.

---

# Stage 40 — Optional MCP / External Agent Bridge

## Goal

Expose OpenStage to external agents such as Claude Code, Codex, local LLM tools, or MCP clients.

Although inbuilt AI chat is faster for product UX, open-source users will want external automation.

## Security Defaults

```text
Disabled by default.
Localhost only.
Read-only mode first.
Mutation mode requires explicit user toggle.
Dangerous commands require approval.
All requests logged.
No arbitrary shell.
No arbitrary file read/write outside approved project/export paths.
```

## Tools

```text
get_app_status
get_project_json
get_scene_summary
list_assets
search_assets
list_commands
dry_run_commands
execute_command_batch
load_project
save_project
export_png
export_animated_glb
```

## Protocol Options

Start simple:
- local HTTP JSON-RPC or stdin/stdout JSON tool process

Then add:
- MCP-compatible server wrapper

MCP is an open standard for connecting AI apps to tools, data, and workflows, so this bridge should remain optional and permissioned.

## Agent Prompt

```text
Implement Stage 40: Optional External Agent Bridge.

Add a disabled-by-default localhost bridge that exposes read-only OpenStage tools first:
get_app_status, get_project_json, get_scene_summary, list_assets, search_assets, dry_run_commands.

Then add execute_command_batch behind an explicit user toggle and approval mode.

Do not allow arbitrary file or shell access. All mutations must flow through CommandRouter and appear in history with source=mcp or source=external_agent.
```

## Human Testing Required

**Level: H4**

Human security review required:
- Can external tool mutate without permission?
- Are API keys exposed?
- Can it read arbitrary files?
- Can it write arbitrary paths?
- Are commands logged?
- Can server be fully disabled?

---

# Stage 41 — Reference Image to CharacterSpec

## Goal

Allow users to import a reference image and create an editable avatar from generic visual traits.

Do not do identity recognition.

## Allowed Output Traits

```json
{
  "skin_tone": "medium_warm",
  "hair": {
    "length": "short",
    "style": "side_swept",
    "color": "brown"
  },
  "face": {
    "glasses": true,
    "expression": "smile"
  },
  "clothing": {
    "top_type": "hoodie",
    "top_color": "orange",
    "bottom_type": "shorts"
  },
  "accessories": ["glasses"],
  "pose": "standing_confident"
}
```

## Pipeline

```text
Import image
→ Store reference in project
→ AI extracts generic ReferenceTraitSpec
→ User can edit traits
→ Map traits to CharacterSpec
→ Map CharacterSpec to command proposal
→ User approves
```

## UI

```text
Reference Panel
- Import image
- Show image preview
- Extract traits
- Editable trait form
- Generate Character Proposal
```

## Agent Prompt

```text
Implement Stage 41: Reference Image to CharacterSpec foundation.

Add ReferenceTraitSpec and UI support for importing a reference image into the project. Do not identify people or characters by name. Extract or allow manual entry of generic visual traits only.

Map ReferenceTraitSpec -> CharacterSpec -> command proposal using the existing character generation pipeline.
```

## Human Testing Required

**Level: H3/H4**

Human needs to test:
- It does not identify real people.
- Traits are generic.
- Trait mapping is editable.
- Generated avatar is visually close enough.
- Images are stored safely.
- User understands limitations.

---

# Stage 42 — Open-Source Platform Polish

## Goal

Prepare the project for public open-source usage.

## Required Docs

```text
README.md
CONTRIBUTING.md
ARCHITECTURE.md
COMMAND_PROTOCOL.md
PROJECT_FORMAT.md
ASSET_METADATA.md
AI_PLANNER.md
ANIMATION_TEMPLATES.md
EXPORT_PIPELINE.md
SECURITY.md
ROADMAP.md
CODE_OF_CONDUCT.md
LICENSE.md
```

## Required Schemas

```text
schemas/command.schema.json
schemas/project.schema.json
schemas/asset_metadata.schema.json
schemas/character_spec.schema.json
schemas/animation_template.schema.json
schemas/ai_proposal.schema.json
schemas/reference_trait_spec.schema.json
```

## Required Examples

```text
examples/prompt_to_character/
examples/prompt_to_animation/
examples/command_script_replay/
examples/animated_glb_export/
examples/custom_asset_pack/
examples/reference_image_traits/
```

## README Positioning

```markdown
# OpenStage

OpenStage is a local-first, open-source AI-native 3D authoring environment.

It lets humans and AI agents create editable 3D characters, animations, scenes, and GLB exports through a visual editor and a structured command protocol.

Think Blender-lite + AI command engine + GLB-native asset pipeline.
```

## Agent Prompt

```text
Implement Stage 42: Open-Source Platform Polish.

Create or update documentation, schemas, example command scripts, example projects, and contributor guidance. Focus on making the project understandable to contributors who want to add assets, commands, AI planners, animation templates, or exporters.

Do not change product behavior unless needed for examples/tests.
```

## Human Testing Required

**Level: H5**

Human needs to test:
- New contributor can clone and run.
- New contributor can add an asset.
- New contributor can run an example command script.
- New contributor understands the command protocol.
- Docs match reality.

---

# Stage 43 — Plugin and Extension Packs

## Goal

Allow safe local extension packs without arbitrary code execution.

## Extension Types

```text
animation_template_pack
pose_pack
asset_metadata_pack
command_script_pack
export_preset_pack
ai_rule_pack
```

## Manifest

```json
{
  "extensionVersion": 1,
  "id": "friendly_animation_pack",
  "name": "Friendly Animation Pack",
  "author": "Local",
  "type": "animation_template_pack",
  "files": [
    "templates/friendly_wave.json",
    "templates/thumbs_up.json"
  ]
}
```

## Safety

- Data-only extensions first.
- No arbitrary Rust/dynamic code.
- Validate schema.
- Isolate extension folder.
- Show warnings for invalid packs.

## Agent Prompt

```text
Implement Stage 43: Plugin and Extension Packs.

Add a data-only extension loader for animation templates, poses, command scripts, and asset metadata packs. Do not support arbitrary executable plugins yet.

Add extension manifest validation, UI listing, load errors, and tests.
```

## Human Testing Required

**Level: H2/H4**

Human needs to test:
- Invalid packs fail safely.
- Extension assets/templates show up.
- Removing extension does not corrupt projects.
- No arbitrary code execution path exists.

---

# Stage 44 — Interactive Scene Mode

## Goal

Broaden OpenStage from avatar-only to simple 3D scene composition.

## Features

```text
Add prop
Add background
Add light
Move objects
Parent objects
Apply material
Add camera
Save scene
Export still/GLB
```

## Scene Objects

```text
avatar
prop
camera
light
background
empty
text_label later
trigger later
```

## Agent Prompt

```text
Implement Stage 44: Interactive Scene Mode.

Extend the existing scene graph/editor to support simple props, backgrounds, lights, and cameras as first-class editable scene objects. All mutations must use commands.

Do not build a full game engine. Focus on arranging avatars and props for exportable scenes.
```

## Human Testing Required

**Level: H2/H3**

Human needs to test:
- Scene manipulation feels usable.
- Props render correctly.
- Save/load works.
- Camera/export matches what user sees.
- AI can place objects reasonably.

---

# Stage 45 — Web/Embed Export Prototype

## Goal

Export a lightweight web viewer or interactive scene package.

## Output

```text
exported_scene/
  index.html
  scene.glb
  project.json
  viewer.js
  assets/
```

## Features

- Orbit camera.
- Play animation.
- Switch animations.
- View character/scene.
- No editor UI.
- Simple static web export.

## Agent Prompt

```text
Implement Stage 45: Web/Embed Export Prototype.

Add an export path that packages a selected scene/avatar into a minimal web viewer with GLB and metadata. Keep it simple: orbit camera, play/pause animation, and animation selector.

Do not build a full web app builder yet.
```

## Human Testing Required

**Level: H3**

Human needs to test:
- Export opens in browser.
- Animation plays.
- Assets load from relative paths.
- Visuals match desktop enough.
- Package is understandable.

---

# Stage 46 — Human-in-the-Loop Evaluation Harness

## Goal

Create repeatable human testing flows for AI-generated characters, animations, exports, and open-source onboarding.

## Evaluation Areas

```text
Prompt-to-character accuracy
Prompt-to-animation quality
Asset match quality
Dry-run clarity
Export reliability
Project round-trip reliability
UI discoverability
AI safety/approval flow
Open-source contributor onboarding
```

## Test Script Example

```text
Test: Prompt-to-character

Prompt:
"Create a cheerful stylized avatar with short black hair, glasses, an orange hoodie, gray pants, and white sneakers."

Human rates:
1. Hair correctness: 1-5
2. Clothing correctness: 1-5
3. Color correctness: 1-5
4. Expression correctness: 1-5
5. Editability: pass/fail
6. Save/load: pass/fail
7. Notes
```

## Agent Prompt

```text
Implement Stage 46: Human-in-the-Loop Evaluation Harness.

Add a QA/evaluation folder with repeatable manual test scripts, rating forms, sample prompts, expected outputs, and optional JSON result logging.

Do not automate subjective visual judgment. Make it easy for humans to record ratings.
```

## Human Testing Required

**Level: H5**

This stage is explicitly human-centered.

---

# Stage 47 — Alpha Release Hardening

## Goal

Make the app safe and stable enough for a small public alpha.

## Hardening Checklist

```text
Crash recovery
Autosave
Corrupt project recovery
Clear API key handling
AI error handling
Rate limit handling
Large asset library performance
Export failure handling
Logs folder
Diagnostics bundle
First-run sample project
Settings reset
GPU fallback messaging
Windows installer
macOS/Linux notes if unsupported
```

## Agent Prompt

```text
Implement Stage 47: Alpha Release Hardening.

Focus on stability, crash recovery, diagnostics, API key handling, export error messages, and first-run onboarding. Add a diagnostics bundle command that collects logs, config summary, app version, and recent validation reports without including API keys.
```

## Human Testing Required

**Level: H4/H5**

Human needs to test:
- Fresh install.
- First run.
- Bad API key.
- No internet.
- Corrupt project.
- Missing assets.
- Export failure.
- Crash recovery.
- Uninstall/reinstall.

Release blocker stage.

---

# Stage 48 — Public Open Source Launch

## Goal

Launch OpenStage as an open-source project with a strong demo.

## Launch Demo

Prompt:

```text
Create a cheerful stylized character with short black hair, glasses, an orange hoodie, white sneakers, and a friendly waving animation. Export it as an animated GLB.
```

Demo should show:

```text
1. Prompt entered.
2. AI proposal generated.
3. Command list shown.
4. Dry-run validation passes.
5. User applies proposal.
6. Avatar updates.
7. Timeline shows generated animation.
8. Export animated GLB.
9. GLB opens externally.
```

## Launch Assets

```text
README
short demo video
sample project
sample command script
sample animated GLB
architecture diagram
issue templates
contributor guide
roadmap
license
```

## Agent Prompt

```text
Prepare Stage 48: Public Open Source Launch.

Create launch-ready docs, examples, sample project files, command scripts, and a demo checklist. Add issue templates and a public roadmap. Ensure no private API keys, generated secrets, or proprietary assets are committed.
```

## Human Testing Required

**Level: H5**

Human needs to test:
- Public repo looks professional.
- Demo works on a clean machine.
- License is correct.
- No secrets/assets are accidentally included.
- Contributors can understand how to help.

---

# 4. Cross-Cutting Engineering Rules

## Command-First Rule

All meaningful mutations must use commands:

```text
AI -> proposal -> dry-run -> command router -> state mutation
UI -> command -> command router -> state mutation
Script -> command router -> state mutation
External bridge -> permission -> command router -> state mutation
```

UI-local state can remain direct:
- panel filter text
- collapsed UI sections
- scroll position
- selected tab
- non-project temporary form fields

## Human Approval Rule

These require explicit human approval:

```text
- executing AI command proposal
- deleting project objects
- overwriting files
- exporting to arbitrary paths
- external agent mutations
- reference image analysis
- plugin/extension loading
- network AI requests if API key not set
```

## AI Honesty Rule

AI must never say:
- “I changed the character”
- “I exported the GLB”
- “I saved the project”

unless the app actually executed the relevant command and reported success.

Before execution, AI should say:
- “I propose these changes”
- “This plan would…”
- “Dry-run predicts…”

## Asset ID Rule

AI must never invent asset IDs. It must:
1. search assets,
2. select from existing IDs,
3. explain fallback,
4. use material colors to satisfy color requests when exact asset does not exist.

## Export Rule

Exports must validate before writing.

If unsupported tracks exist:
- warn clearly,
- skip unsupported data if safe,
- never produce silently corrupted output.

---

# 5. Suggested Branching Strategy

Use one branch per stage:

```text
stage-32-ai-command-proposals
stage-33-ai-prompt-contract
stage-34-asset-aware-planning
stage-35-character-generation
stage-36-animation-templates
stage-37-expression-tracks
stage-38-animated-glb-export
stage-39-ai-operator
stage-40-external-agent-bridge
stage-41-reference-image-spec
stage-42-oss-polish
```

For Codex parallel work:
- one worktree per stage or sub-issue
- avoid overlapping files unless necessary
- merge only after cargo checks and human test notes are updated

---

# 6. Standard Completion Report Template

Every agent should end with:

```markdown
## Stage Completed

### What changed
- ...

### Files changed
- ...

### Commands added
- ...

### Tests added
- ...

### How to verify
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Human testing required
- Level:
- Checklist:
  - [ ] ...
  - [ ] ...

### Known limitations
- ...

### Next stage
- ...
```

---

# 7. Immediate Next Prompt to Use

Use this now:

```text
Implement Stage 32: AI Command Proposal Layer.

You are working on OpenStage, a local-first open-source AI-native 3D creation studio built in Rust/wgpu.

The app already has inbuilt AI chat, command scripting, dry-run validation, project files, semantic asset search, and command router execution.

Goal:
AI chat responses can contain structured command proposals. The app parses them, displays them, dry-runs them, and only applies them after user approval.

Do not execute AI commands automatically.

Implementation:
- Add AiCommandProposal data model.
- Add parser for JSON command proposal responses.
- Reuse existing CommandScript/ScriptStep where possible.
- Add proposal state to App.
- Add AI panel UI for proposal summary, command list, dry-run, apply, reject, save as script.
- Add latest_ai_proposal.json deterministic capture.
- Add tests for parsing, invalid JSON, dry-run integration, apply flow, and save-as-script.

Acceptance:
- A response containing command_proposal JSON is parsed.
- Proposal appears in AI mode.
- Dry-run uses existing dry-run batch/report system.
- Apply executes through CommandRouter.
- Reject does nothing.
- Save as Script writes valid command script JSON.
- Invalid/unknown commands are safe and visible.
- cargo fmt, clippy, and tests pass.
```

---

# 8. Summary

The project is ready to move from **AI chat** to **AI-controlled creative editing**.

The most important next sequence is:

```text
Stage 32: AI command proposals
Stage 33: strict AI prompt contract
Stage 34: real asset-aware planning
Stage 35: prompt-to-character
Stage 36: prompt-to-animation
Stage 38: animated GLB export
```

Do not jump straight to reference images or MCP before command proposals work. The command proposal layer is the bridge between everything already built and the open-source Omma-like vision.
