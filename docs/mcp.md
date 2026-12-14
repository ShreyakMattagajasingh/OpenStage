# OpenStage MCP server and AI tools

One tool list serves every AI client: Claude Code, Claude Desktop, Codex /
ChatGPT desktop (over MCP), and the in-app assistant (as OpenAI Responses
function tools). The list lives in one place, `crates/ai_tools`.

```
Claude Code / Claude Desktop / Codex ──stdio──> openstage_mcp ──TCP 127.0.0.1──> running OpenStage app
                                                  │   (token, control.json)       (queues calls, runs them
                                                  └─ pure tools run here:           on the UI thread)
                                                     search / download / import
in-app assistant ── ai_tools::{openai_tools, run_pure, run_state} ── same tool list, same results
```

* `crates/ai_tools`: tool names, descriptions, JSON schemas, `ToolHost` trait,
  result type, search / download / import of models.
* `crates/control`: loopback control channel (server in the app, client and
  launcher for the MCP server).
* `apps/openstage_mcp`: the MCP server binary (stdio).
* `crates/assets` (extended): `library` module, the user model library.

## Build

```
cargo build --release -p openstage_mcp -p avatar_desktop
```

The binary is `target/release/openstage_mcp(.exe)`. It starts
`avatar_desktop(.exe)` from the same folder when the app is not running (or
use `--app <path>` / `OPENSTAGE_APP`). Pure tools (search, download, import)
work even when the app is not running; state tools (render, edit, animate, ...)
start the app on first use and wait up to `--startup-timeout-secs` (default 60)
for it to publish its control port.

Options: `--app <path>`, `--user-data <dir>` (default: `AVATAR_STUDIO_USER_DATA`,
else the folder the app itself picks), `--no-launch`,
`--startup-timeout-secs`, `--call-timeout-secs`.
Environment: `POLY_PIZZA_API_KEY` (optional, see below).

## Register the server

Use absolute paths. On this machine (built with `cargo build --release -p openstage_mcp -p avatar_desktop`):

```
C:\Users\shrey\OneDrive\Desktop\work\khudka\Character_selector\avatar-studio\target\release\openstage_mcp.exe
```

The server starts `avatar_desktop.exe` from the same folder on first use of a
state tool; no other setting is needed (it finds the workspace `assets/` and
`user_data/` from the folder layout). The app opens a window, so tell the user
before the first state call.

**Claude Code** (one line, then `claude mcp list`):

```
claude mcp add --scope user --transport stdio openstage -- "C:\Users\shrey\OneDrive\Desktop\work\khudka\Character_selector\avatar-studio\target\release\openstage_mcp.exe"
```

**Codex** (CLI, IDE extension, ChatGPT desktop): add to `~/.codex/config.toml`
(`C:\Users\shrey\.codex\config.toml`):

```toml
[mcp_servers.openstage]
command = "C:\\Users\\shrey\\OneDrive\\Desktop\\work\\khudka\\Character_selector\\avatar-studio\\target\\release\\openstage_mcp.exe"
args = []
startup_timeout_sec = 20
tool_timeout_sec = 180
```

or `codex mcp add openstage -- "C:\Users\shrey\OneDrive\Desktop\work\khudka\Character_selector\avatar-studio\target\release\openstage_mcp.exe"`, then raise the two timeouts in the file.

Generic examples (any machine) follow.

### Claude Code

```
claude mcp add --transport stdio openstage -- "C:\path\to\avatar-studio\target\release\openstage_mcp.exe"
```

With a Poly Pizza key (put another option between `--env` and the name):

```
claude mcp add --env POLY_PIZZA_API_KEY=YOUR_KEY --transport stdio openstage -- "C:\path\to\openstage_mcp.exe"
```

Options go before the name; `--` separates the command. `--scope user` makes it
available in all projects, `--scope project` writes a shared `.mcp.json`.
Check with `claude mcp list` / `/mcp`. A project `.mcp.json` entry:

```json
{
  "mcpServers": {
    "openstage": {
      "command": "C:\\path\\to\\avatar-studio\\target\\release\\openstage_mcp.exe",
      "args": [],
      "env": { "POLY_PIZZA_API_KEY": "${POLY_PIZZA_API_KEY:-}" }
    }
  }
}
```

### Claude Desktop

Settings > Developer > Edit Config opens `claude_desktop_config.json`
(Windows `%APPDATA%\Claude\claude_desktop_config.json`, macOS
`~/Library/Application Support/Claude/claude_desktop_config.json`, Linux
`~/.config/Claude/claude_desktop_config.json`). Add (backslashes doubled), then
quit and restart Claude Desktop completely:

```json
{
  "mcpServers": {
    "openstage": {
      "command": "C:\\path\\to\\avatar-studio\\target\\release\\openstage_mcp.exe",
      "args": [],
      "env": { "POLY_PIZZA_API_KEY": "optional-key" }
    }
  }
}
```

Logs: `%APPDATA%\Claude\logs\mcp-server-openstage.log` (our stderr).

### Codex (CLI, IDE extension and ChatGPT desktop share the config)

`~/.codex/config.toml` (or a trusted project's `.codex/config.toml`):

```toml
[mcp_servers.openstage]
command = "C:\\path\\to\\avatar-studio\\target\\release\\openstage_mcp.exe"
args = []
startup_timeout_sec = 20      # default 10
tool_timeout_sec = 180        # default 60; starting the app and renders can take longer

[mcp_servers.openstage.env]
POLY_PIZZA_API_KEY = "optional-key"
```

Or: `codex mcp add openstage --env POLY_PIZZA_API_KEY=KEY -- "C:\path\to\openstage_mcp.exe"`,
then raise the two timeouts in the file. `codex mcp list`, `/mcp` in the TUI.
Whether Codex displays image results is not documented; render tools still
return the images.

## Protocol

Latest MCP revision on modelcontextprotocol.io (checked 2026-12-14):
**2026-07-28** (stateless: every request carries `_meta` with
`io.modelcontextprotocol/protocolVersion` and `.../clientCapabilities`; results
carry `resultType: "complete"`; `server/discover`; error `-32022` for an
unsupported version). The server also speaks the handshake era
(`initialize`, versions 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05), which
is what most clients still use. Transport: newline-delimited JSON-RPC on stdio;
stdout carries nothing else. Capability: `tools` only. `tools/call` results
use `content` (`text`, `image` with base64 `data` + `mimeType`),
`structuredContent` (JSON object) and `isError`. Bad arguments and failed
operations are `isError: true` results; unknown tools and malformed requests
are JSON-RPC errors (`-32602`, `-32601`, `-32600`, `-32700`). `notifications/cancelled`
is honoured (the answer is dropped). JSON-RPC batches are not supported.

## Tools

Pure (no app needed):

| Tool | Arguments | Result |
|---|---|---|
| `search_models` | `query`, `source` (`all`/`khronos`/`polypizza`), `limit` | `hits[{source,id,title,author,license,license_url,page_url,thumbnail_url,download_url,tags,...}]`, `notes` |
| `download_model` | `url` **or** `source`+`id`; `name`, `category`, `author`, `license`, `license_url`, `load` | `library_id`, `file`, `license`, `author`, `attribution`, `source_url`, `sha256`, `summary`; `load=true` also opens it in the app |
| `import_model` | `path`, `name`, `category`, `author`, `license`, `load` | same as `download_model` |

State (run in the app, on its UI thread):

| Tool | Arguments | Purpose |
|---|---|---|
| `get_scene_info` | none | loaded model, bounds, up axis, triangles, clips, selection |
| `list_parts` | none | parts with centre, size, triangles |
| `render_views` | `views[]` (front, back, side, left, right, top, bottom, three_quarter, `regions`, `parts`, or `{label,yaw_degrees,pitch_degrees}`), `size` 128..1024 | PNG images, each preceded by its label. Default: front, side, top, three_quarter plus the colour-coded overlays `regions` (candidate regions `part.segment` selectors name; unsplit static models) and `parts` (current split parts) when they apply |
| `list_commands` | `filter`, `include_schemas` | the commands the AI may run, with exact payload JSON schemas and examples (`part.segment` with its guide, `part.place`, `part.set_pivot`, `part.merge`, `animation.create_part_clip`, `animation.delete_part_clip`, sculpting, colours, ...). `part.reset` and anything needing the user (project, history, equipping) is never offered |
| `run_commands` | `commands[]` (`{name, payload}`), `dry_run`, `label` | all-or-nothing, one undo step; use `dry_run` first. Same safety rules as the in-app assistant: only the commands `list_commands` offers; a failing batch is an error naming the step and changes nothing. Applied edits appear in the app's assistant panel with an Undo button |
| `load_model` | `library_id` or `path` | open a built-in/library/local model |
| `list_library` | `query`, `category`, `limit` | built-in assets and the user library |
| `play_clip` / `stop_clip` | `clip_id` / none | preview animation |
| `export_glb` | `file_name` (bare name) | write a GLB into `<user_data>/exports`; an existing name is never overwritten (`_2`, `_3`...) |
| `save_project` | `file_name` (bare name) | save into `<user_data>/projects` (`.openstage.json`), same no-overwrite rule |
| `undo` | `steps` 1..20 | undo |

Segmentation and animation are done through `list_commands` + `run_commands`
(for example `part.place`, `animation.create_part_clip`), then `play_clip`.

## Downloading models

* Any `http`/`https` URL, or a hit from a free library. `file:`, `ftp:`, `data:`,
  credentials in the URL and redirects to other schemes are refused. Addresses
  that are loopback, private, link-local or CGNAT are refused by default (also
  after redirects and DNS), so the AI cannot probe the LAN.
* Limits: 50 MiB per file, 150 MiB total, 64 external files, 5 redirects,
  10 s connect, 90 s total (`ToolConfig`).
* The bytes must parse as GLB or glTF with the `gltf` crate and fully load
  (buffers and images). HTML, images, archives and Draco/meshopt/basisu models are
  refused. Nothing is executed.
* A `.gltf` may reference external files only through relative paths of safe
  segments (no `..`, absolute paths, drive letters, backslashes, `%2f`, reserved
  Windows names), only from the same origin (also after redirects), with a count
  and size limit.
* Files are staged, validated, then moved to
  `<user_data>/library/models/<id>/`; the sidecar
  `<user_data>/library/metadata/<id>.json` is the existing `AssetMeta` format
  plus a `source` object (kind, url, page, author, license, license_url,
  attribution, sha256, bytes, time). Ids look like `lib_<name>_<hash8>`;
  importing the same content again is a no-op. Category defaults to `body`.
* Libraries: **Khronos glTF Sample Assets** (no key; index
  `Models/model-index.json`, per-model README `## Legal` gives copyright holder
  and license) and **Poly Pizza** (free API key in `POLY_PIZZA_API_KEY`;
  `x-auth-token` header; without a key the source is skipped with a note). The
  Poly Pizza response shape is implemented from memory and tolerant; it could
  not be verified without a key.
* Test and mirror settings (not settable by the AI): `OPENSTAGE_KHRONOS_BASE`,
  `OPENSTAGE_POLYPIZZA_BASE`, `OPENSTAGE_ALLOW_PRIVATE_NETWORK=1`.

## Control channel (MCP server <-> app)

`crates/control`. Loopback `127.0.0.1:<random port>`, random 256-bit token per
launch, discovery file `<user_data>/control.json` (`pid`, `port`, `token`;
written atomically, mode 0600 on Unix, owner-only ACL via `icacls` on Windows,
removed on exit). One JSON object per line; requests over 1 MiB are refused
(`too_large`); requests without the exact token get `unauthorized` and the
connection is closed; at most 16 connections and 32 queued calls (`busy`);
a call not run within 120 s answers `timeout`. The launcher removes a stale
`control.json`, starts the app detached with null stdio and environment
`AVATAR_STUDIO_USER_DATA=<dir>` and `OPENSTAGE_CONTROL=1`, and polls until the
file answers a `hello` (clear errors: app missing, exited early, timeout).

## How the app uses it (done)

* `apps/avatar_desktop/src/app_tools.rs`: `impl ai_tools::ToolHost for App`.
  Every method runs on the UI thread. `run_commands` parses each
  `{name, payload}` (`ai_command.rs`), refuses anything outside the assistant's
  safe set (`ai::auto_applicable`; `part.reset` is `forbidden_for_ai`), dry-runs
  the batch (`CommandRouter::dry_run_batch`) and applies it with
  `execute_group` (one undo step). `load_model` re-scans the catalog on every
  call (`assets::ingest_roots`), resolves paths with
  `assets::resolve_model_path`, and loads through the same
  `avatar.equip_asset` command as a click in the Library.
* The control server starts at launch of the interactive editor unless
  `OPENSTAGE_CONTROL=0`; `App::drain_control` runs up to 4 queued calls per
  frame (`wake` = `request_repaint`). The server is kept in `App` and shut down
  on exit (which removes `control.json`).
* Catalog: built-in `assets/processed` plus `<user_data>/library`. The Library
  panel shows library models in a separate **My library** group, and the app
  checks the library folder every 1.5 s, so a model downloaded by the MCP
  server appears without a restart.
* In-app assistant (`ai_chat.rs`, `app_ai.rs`): see below.

## In-app assistant

The assistant uses the same tools as the MCP server. `chatgpt::ChatGpt::respond_with_tools`
sends the Responses `tools` (`ai_tools::openai_tools()`), parses
`function_call` items from the SSE stream (arguments arrive in
`response.function_call_arguments.delta` events and are reassembled; the final
`response.output_item.done` / `response.completed` items are authoritative),
runs each call, sends `function_call_output` items back (with `input_image`
parts for renders), and repeats until the model answers in text. At most 24
requests per turn; Stop cancels between events and calls. Echoed items are
stripped of ids and statuses (`store: false`); reasoning items are sent back
only when they carry `encrypted_content`. Pure tools (search, download,
import) run on the worker thread; state tools are queued to the UI thread.
Edits the assistant makes are applied at once and shown in the chat with an
Undo button (one notice per turn, one click undoes all its steps).

There is no JSON-proposal fallback any more: if the account refuses `tools`
the panel says so (`Error::tools_unsupported`). Mesh generation ("Generate Mesh
from Model", Mesh Edit mode) is unchanged: it is a one-shot plain request
(`ai_chat::send_oneshot`) that produces a `mesh.generate` command.

### One chat per model

Each model has its own conversation, keyed by `asset:<id>` (built-in or
library), `file:<normalised path>`, `generated` or `none`. The assistant panel
header shows "Chat for this model: <name>" and a clear button. The app
switches chats every frame when the model changes (a running turn pins its
chat until it ends; if the assistant loaded another model, the answer is also
shown in that model's chat). Conversations are saved as text only (role and
text, at most 200 messages) in `<user_data>/chats/<key>_<hash>.json`, and a
project file stores the chat of its model as `aiChat` (restored on open unless
the local chat for that model already continues it).
