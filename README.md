# OpenStage

A desktop 3D editor where you load any glTF/GLB model and tell an AI what to
change. It finds the model's parts, fixes them, and animates only the parts
that should move. Written in Rust with its own renderer (no Unity, Unreal or
Godot).

![OpenStage with the helicopter sample loaded and the assistant panel open](docs/images/openstage.png)

> **Status:** early and under active development. Built and tested on
> Windows 10/11.

## What you can do

- **Load any GLB or glTF model** and view, sculpt and save it. Sculpted
  vertices are kept in the project file.
- **Work with parts.** Every mesh in the file is a part you can move, rotate
  or scale. A single-mesh model, such as a rubber duck, can be split into
  named parts like head, upper beak and lower beak, with pivots and smooth
  seams so the mesh does not tear.
- **Animate parts.** Spin a helicopter's rotors, fly it forward, or open and
  close a duck's beak. Clips play in the viewport and are saved with the
  project.
- **Ask the assistant.** It looks at renders of your model, then fixes it or
  creates animations. Its changes are applied straight away and can be undone
  in one step. Each model keeps its own chat history.
- **Export** the edited model back to GLB with its animations, or to PNG and
  GIF.
- **Download models** from a link or the Khronos glTF sample library into
  your own library, with their license and author recorded.

## Quick start

You need Windows 10 or 11 and a current stable
[Rust toolchain](https://rustup.rs).

```powershell
git clone https://github.com/ShreyakMattagajasingh/OpenStage.git
cd OpenStage
cargo run --release --bin avatar_desktop
```

Then pick **Helicopter** or **Rubber Duck** under **Library**, or press
**Open GLB** to load your own file.

### Using the assistant

Press **Continue with ChatGPT** in the right-hand panel and sign in in your
browser. Requests use your ChatGPT Plus or Pro plan, so no API key is needed.

Try:

- "The helicopter looks broken, fix it."
- "Make an animation of the helicopter flying with the blades rotating."
- "Split the duck into parts and make it quack."

### Using it from Claude Code or Codex

OpenStage includes an MCP server, `openstage_mcp`, that gives Claude Code,
Claude Desktop and Codex the same tools as the in-app assistant. Build it with
the app:

```powershell
cargo build --release -p openstage_mcp -p avatar_desktop
claude mcp add --scope user --transport stdio openstage -- "<repo>\target\release\openstage_mcp.exe"
```

`<repo>` is the folder you cloned into. The server starts the app on first
use. See [docs/mcp.md](docs/mcp.md) for Claude Desktop, Codex and the full
tool list.

## Project layout

| Path | What it is |
| --- | --- |
| `apps/avatar_desktop` | The OpenStage desktop app. |
| `apps/openstage_mcp` | MCP server for Claude and Codex. |
| `apps/asset_builder` | Command-line tool to validate and package GLB assets. |
| `crates/renderer` | wgpu rendering and glTF loading. |
| `crates/animation` | Skeletons, clips, model parts and segmentation. |
| `crates/commands` | Every edit as an undoable, dry-runnable command. |
| `crates/ai_tools` | The tool set shared by all AI clients, plus model download. |
| `crates/chatgpt` | Sign in with ChatGPT and requests on the user's plan. |
| `crates/control` | Local, token-protected channel the MCP server uses to drive the app. |
| `crates/scene` | Scene graph and selection. |
| `crates/assets` | Asset metadata, catalog and the user model library. |
| `crates/avatar` | Character slots and save files. |
| `crates/ui` | The egui interface. |
| `crates/export` | GLB, PNG and GIF export. |
| `crates/engine_core` | Settings, paths and frame timing. |
| `crates/qa` | End-to-end tests that drive the real app. |
| `assets/` | Sample models shipped with the app. |
| `docs/` | Design notes and guides. |

## Development

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --exclude qa
```

The tests in `crates/qa` launch the real app and open a window; run them with
`cargo test -p qa`. See [docs/testing.md](docs/testing.md).

Useful docs:

- [docs/mcp.md](docs/mcp.md): MCP server, AI tools and model download
- [docs/ai_native_roadmap.md](docs/ai_native_roadmap.md): where the project is going
- [docs/handover_progress.md](docs/handover_progress.md): detailed change log
- [docs/packaging.md](docs/packaging.md): building the Windows installer

## Credits

- Helicopter model by [linus1178](https://sketchfab.com/linus1178) on
  [Sketchfab](https://sketchfab.com/3d-models/helicopter-dec45a28e6f346648c3d6585426157b8),
  licensed under [CC BY 4.0](http://creativecommons.org/licenses/by/4.0/).

## License

Proprietary. All rights reserved.
