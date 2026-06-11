# OpenStage — AI-Native Platform Roadmap (living doc)

Last updated: 2026-06-11 (Claude Fable)

Vision: open-source, local-first, **AI-native** 3D creation studio. Unique
position: every editor capability is a validated, undoable, dry-runnable
command — so the in-app AI is a first-class *operator*, not a chat overlay.

## Done foundation (Stages 1–38)

- Command-first architecture: ~40 commands, undo/redo, dry-run with
  predicted changes, JSON scripting/replay, project files.
- AI layer: in-process chat (Anthropic/OpenAI), strict tool contract,
  proposal → dry-run → approve pipeline, character detection + animation
  playbooks, rigless visual part recognition (Stage 37), AI primitive mesh
  generation (`mesh.generate`), **AI part sculpting** (`mesh.sculpt_region`,
  Stage 38, 2026-06-11).

## Next stages (priority order, each one session-sized and holistic)

### Stage 39 — Richer sculpt verbs
`mesh.sculpt_region` covers translate/scale. Add ops the AI keeps wanting:
- `smooth` (laplacian iterations within region)
- `inflate` (move along vertex normals)
- axis-aligned `flatten`
Either extend the payload with `op` or add `mesh.smooth_region` etc.
Pure fns in `mesh_edit.rs` first (TDD), command wiring after.

### Stage 40 — Image → editable 3D (vision pipeline)
- AI chat accepts an image attachment (Anthropic vision content block).
- `mesh_gen` prompt gains the image: "build primitives matching this photo".
- Reuse the existing iterative refine loop. No external 3D services —
  primitives stay editable/riggable, which is the platform's differentiator.
- Stretch: image → texture projection onto the generated mesh.

### Stage 41 — AI rigging of recognised parts
Stage 37 sees parts; let the AI *rig* them: `skeleton.create {bones: [...]}`
command that builds a skeleton with one bone per visual part + skin weights
by region falloff. Then the existing animation playbooks light up for any
loaded GLB. This is the "load any mesh → animate it in 2 minutes" demo.

### Stage 42 — Animated GLB export
Authored clips → glTF animation samplers in the export crate. Round-trip
proof: export → reload → clips still play.

### Stage 43 — AI operator mode (multi-step plans)
AI proposes a *plan* (list of proposals), executes step-by-step with
per-step dry-run gates and rollback on failure. Builds directly on the
Stage 32 proposal layer.

### Stage 44+ — Open-source launch track
Schema docs for every command (generate from `COMMAND_SPECS`), contributor
guide, demo assets, MCP bridge for external agents, packaging.

## Working agreements (carry between sessions)

- TDD bottom-up: pure fns + tests before wiring. Clippy `-D warnings` clean.
- Every feature: agent-capture JSON output + QA test.
- Update `docs/handover_progress.md` (reverse-chronological) per stage.
- Commit per stage; keep the tree green and shippable at every commit.
