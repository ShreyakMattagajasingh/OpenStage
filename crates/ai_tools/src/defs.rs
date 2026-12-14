//! Tool definitions: the single list every front end (MCP, OpenAI Responses,
//! the in-app assistant) is generated from.

use std::sync::OnceLock;

use serde::Serialize;
use serde_json::{json, Value};

/// Where a tool runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// Needs no app state: runs in whatever process receives the call (the MCP
    /// server works without the app).
    Pure,
    /// Needs the running application: goes through [`crate::ToolHost`].
    State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ToolAnnotations {
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
    /// Talks to the internet.
    pub open_world: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolDef {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub kind: ToolKind,
    /// JSON Schema (draft 2020-12), always `{"type":"object", ...}`.
    pub input_schema: Value,
    pub annotations: ToolAnnotations,
}

impl ToolDef {
    /// MCP `Tool` object for `tools/list`.
    pub fn to_mcp(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": {
                "title": self.title,
                "readOnlyHint": self.annotations.read_only,
                "destructiveHint": self.annotations.destructive,
                "idempotentHint": self.annotations.idempotent,
                "openWorldHint": self.annotations.open_world,
            },
        })
    }

    /// OpenAI Responses API function tool (`strict` is off: many arguments are
    /// optional).
    pub fn to_openai(&self) -> Value {
        json!({
            "type": "function",
            "name": self.name,
            "description": self.description,
            "parameters": self.input_schema,
            "strict": false,
        })
    }
}

/// Text the MCP server returns as `instructions`.
pub const INSTRUCTIONS: &str = "OpenStage is a 3D model editor. Typical flow: get_scene_info, then \
list_parts and render_views to see the model; list_commands to learn the editing and animation \
commands; run_commands with dry_run=true first, then dry_run=false to apply; play_clip to preview an \
animation; export_glb or save_project to keep the result. To get a model: search_models (free \
libraries: Khronos glTF samples, Poly Pizza with a key), download_model with a library id or any \
http(s) URL, or import_model for a local file, then load_model. Always tell the user the license and \
author that download_model reports.";

pub const VIEW_NAMES: &[&str] = &[
    "front",
    "back",
    "side",
    "left",
    "right",
    "top",
    "bottom",
    "three_quarter",
    "regions",
    "parts",
];

pub const CATEGORIES: &[&str] = &[
    "body",
    "head",
    "hair",
    "top",
    "bottom",
    "shoes",
    "hat",
    "glasses",
    "accessory",
    "animation",
    "pose",
    "background",
    "material",
];

fn obj(properties: Value, required: &[&str]) -> Value {
    let mut v = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    });
    if !required.is_empty() {
        v["required"] = json!(required);
    }
    v
}

fn ann(read_only: bool, destructive: bool, idempotent: bool, open_world: bool) -> ToolAnnotations {
    ToolAnnotations {
        read_only,
        destructive,
        idempotent,
        open_world,
    }
}

fn build() -> Vec<ToolDef> {
    use ToolKind::{Pure, State};
    vec![
        ToolDef {
            name: "search_models",
            title: "Search online 3D model libraries",
            description: "Search free 3D model libraries with an open API and return ids, license, author, \
                thumbnail and download URL. Sources: 'khronos' (Khronos glTF Sample Assets, no key) and \
                'polypizza' (Poly Pizza, needs the POLY_PIZZA_API_KEY environment variable). Use the \
                returned source and id with download_model. Works without the app running.",
            kind: Pure,
            input_schema: obj(json!({
                "query": {"type": "string", "description": "Words to search for, e.g. 'helicopter'. Empty lists models."},
                "source": {"type": "string", "enum": ["all", "khronos", "polypizza"], "default": "all"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 50, "default": 10}
            }), &["query"]),
            annotations: ann(true, false, true, true),
        },
        ToolDef {
            name: "download_model",
            title: "Download a model into the user library",
            description: "Download a glTF/GLB model and add it to the user library with its license and author \
                recorded. Give either {source, id} from search_models, or any http(s) url. The content is \
                validated as glTF/GLB (HTML, images, archives are refused); .gltf files may pull external \
                files only from the same origin; size and time limits apply; nothing is executed. Returns \
                the library id; pass load=true (or call load_model) to open it in the app. Tell the user \
                the reported license and author.",
            kind: Pure,
            input_schema: obj(json!({
                "url": {"type": "string", "description": "Direct http(s) link to a .glb or .gltf file."},
                "source": {"type": "string", "enum": ["khronos", "polypizza"], "description": "Library of a search hit."},
                "id": {"type": "string", "description": "Id of a search hit (with source)."},
                "name": {"type": "string", "description": "Display name in the library."},
                "category": {"type": "string", "enum": CATEGORIES, "default": "body"},
                "author": {"type": "string", "description": "Author, when downloading by url and known."},
                "license": {"type": "string", "description": "License, when downloading by url and known."},
                "license_url": {"type": "string"},
                "load": {"type": "boolean", "default": false, "description": "Open the model in the app after importing."}
            }), &[]),
            annotations: ann(false, false, true, true),
        },
        ToolDef {
            name: "import_model",
            title: "Import a local model file into the user library",
            description: "Copy a local .glb or .gltf file (and, for .gltf, the files it references from the same \
                folder) into the user library after validating it. Does not need the app.",
            kind: Pure,
            input_schema: obj(json!({
                "path": {"type": "string", "description": "Absolute path of the .glb/.gltf file."},
                "name": {"type": "string"},
                "category": {"type": "string", "enum": CATEGORIES, "default": "body"},
                "author": {"type": "string"},
                "license": {"type": "string"},
                "load": {"type": "boolean", "default": false}
            }), &["path"]),
            annotations: ann(false, false, true, false),
        },
        ToolDef {
            name: "get_scene_info",
            title: "Describe the loaded model and scene",
            description: "Name, bounds, up axis, triangle count, animation clips, selection and project state of \
                what is loaded in the editor.",
            kind: State,
            input_schema: obj(json!({}), &[]),
            annotations: ann(true, false, true, false),
        },
        ToolDef {
            name: "list_parts",
            title: "List the parts of the loaded model",
            description: "Named parts (meshes) with centre, size and triangle count, in model units (+Y up). Use \
                the part names in commands.",
            kind: State,
            input_schema: obj(json!({}), &[]),
            annotations: ann(true, false, true, false),
        },
        ToolDef {
            name: "render_views",
            title: "Render pictures of the model",
            description: "Render the current model from several cameras and return PNG images, each preceded by \
                its label. Default views: front (+Z), side (+X), top, three_quarter, plus two colour-coded, labelled \
                overlays when they apply: 'regions' (candidate regions of an unsplit model, the names part.segment \
                selectors use) and 'parts' (the current split parts, blended colours = soft seams). Use it to see \
                the model before and after edits.",
            kind: State,
            input_schema: obj(json!({
                "views": {
                    "type": "array",
                    "maxItems": 8,
                    "items": {"anyOf": [
                        {"type": "string", "enum": VIEW_NAMES},
                        obj(json!({
                            "label": {"type": "string"},
                            "yaw_degrees": {"type": "number"},
                            "pitch_degrees": {"type": "number"}
                        }), &[])
                    ]},
                    "description": "Cameras; default [front, side, top, three_quarter, regions, parts]."
                },
                "size": {"type": "integer", "minimum": 128, "maximum": 1024, "default": 512, "description": "Square image size in pixels."}
            }), &[]),
            annotations: ann(true, false, true, false),
        },
        ToolDef {
            name: "list_commands",
            title: "List editing and animation commands",
            description: "The commands the editor accepts (segmentation, part placement, animation clips, ...) \
                with descriptions and payload JSON schemas. Call this before run_commands; the editor owns the \
                exact shapes.",
            kind: State,
            input_schema: obj(json!({
                "filter": {"type": "string", "description": "Substring of the command name, e.g. 'part.' or 'animation'."},
                "include_schemas": {"type": "boolean", "default": true}
            }), &[]),
            annotations: ann(true, false, true, false),
        },
        ToolDef {
            name: "run_commands",
            title: "Run editor commands (segment, edit, animate)",
            description: "Run a list of commands as ONE undoable step, all or nothing. Each command is \
                {\"name\": \"<command>\", \"payload\": {...}} as described by list_commands. Use dry_run=true \
                first to validate without changing anything; then repeat with dry_run=false. Animation is done \
                with the animation.* commands (for example animation.create_part_clip), then play_clip.",
            kind: State,
            input_schema: obj(json!({
                "commands": {
                    "type": "array", "minItems": 1, "maxItems": 100,
                    "items": {"type": "object"},
                    "description": "Commands in execution order."
                },
                "dry_run": {"type": "boolean", "default": false, "description": "Validate only; change nothing."},
                "label": {"type": "string", "description": "Short name for the undo history."}
            }), &["commands"]),
            annotations: ann(false, true, false, false),
        },
        ToolDef {
            name: "load_model",
            title: "Load a model into the editor",
            description: "Open a model: by library_id (built-in or user library, see list_library and \
                download_model) or by absolute local path to a .glb/.gltf. Replaces the current model.",
            kind: State,
            input_schema: obj(json!({
                "library_id": {"type": "string"},
                "path": {"type": "string", "description": "Absolute path to a .glb/.gltf file."}
            }), &[]),
            annotations: ann(false, true, true, false),
        },
        ToolDef {
            name: "list_library",
            title: "List models in the library",
            description: "Built-in assets and the user library (downloaded or imported models) with ids, \
                categories, tags, license and author where known.",
            kind: State,
            input_schema: obj(json!({
                "query": {"type": "string"},
                "category": {"type": "string", "enum": CATEGORIES},
                "limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": 50}
            }), &[]),
            annotations: ann(true, false, true, false),
        },
        ToolDef {
            name: "play_clip",
            title: "Play an animation clip",
            description: "Start playing an animation clip of the loaded model (ids from get_scene_info), looping \
                if the clip loops.",
            kind: State,
            input_schema: obj(json!({
                "clip_id": {"type": "string"}
            }), &["clip_id"]),
            annotations: ann(false, false, true, false),
        },
        ToolDef {
            name: "stop_clip",
            title: "Stop animation playback",
            description: "Stop the playing animation clip.",
            kind: State,
            input_schema: obj(json!({}), &[]),
            annotations: ann(false, false, true, false),
        },
        ToolDef {
            name: "export_glb",
            title: "Export the model as GLB",
            description: "Write the current model, including edits and animation clips, as a .glb into the \
                editor's exports folder and return its path. file_name is a bare name without folders.",
            kind: State,
            input_schema: obj(json!({
                "file_name": {"type": "string", "description": "Bare file name, e.g. 'helicopter.glb'."}
            }), &[]),
            annotations: ann(false, false, true, false),
        },
        ToolDef {
            name: "save_project",
            title: "Save the project",
            description: "Save the current project (model edits, clips) into the editor's projects folder and \
                return the path. file_name is a bare name without folders.",
            kind: State,
            input_schema: obj(json!({
                "file_name": {"type": "string"}
            }), &[]),
            annotations: ann(false, false, true, false),
        },
        ToolDef {
            name: "undo",
            title: "Undo the last editing steps",
            description: "Undo the last N undo steps (a run_commands batch is one step).",
            kind: State,
            input_schema: obj(json!({
                "steps": {"type": "integer", "minimum": 1, "maximum": 20, "default": 1}
            }), &[]),
            annotations: ann(false, true, false, false),
        },
    ]
}

/// All tools, in a stable order.
pub fn all_tools() -> &'static [ToolDef] {
    static TOOLS: OnceLock<Vec<ToolDef>> = OnceLock::new();
    TOOLS.get_or_init(build)
}

pub fn find_tool(name: &str) -> Option<&'static ToolDef> {
    all_tools().iter().find(|t| t.name == name)
}

/// OpenAI Responses `tools` array.
pub fn openai_tools() -> Vec<Value> {
    all_tools().iter().map(ToolDef::to_openai).collect()
}

/// MCP `tools/list` entries.
pub fn mcp_tools() -> Vec<Value> {
    all_tools().iter().map(ToolDef::to_mcp).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_valid_and_ordered() {
        let tools = all_tools();
        let mut seen = std::collections::HashSet::new();
        for t in tools {
            assert!(seen.insert(t.name), "duplicate {}", t.name);
            assert!(
                (1..=64).contains(&t.name.len())
                    && t.name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "bad name {}",
                t.name
            );
            assert!(!t.description.is_empty() && !t.title.is_empty());
        }
        assert_eq!(tools.len(), 15);
        assert_eq!(tools[0].name, "search_models");
    }

    #[test]
    fn schemas_are_valid_json_schema_2020_12() {
        for t in all_tools() {
            assert_eq!(t.input_schema["type"], "object", "{}", t.name);
            assert!(
                jsonschema::meta::is_valid(&t.input_schema),
                "{} has an invalid schema: {}",
                t.name,
                t.input_schema
            );
            // And it compiles into a working validator.
            jsonschema::validator_for(&t.input_schema)
                .unwrap_or_else(|e| panic!("{} does not compile: {e}", t.name));
        }
    }

    #[test]
    fn schemas_accept_good_and_reject_bad_arguments() {
        let v =
            |name: &str| jsonschema::validator_for(&find_tool(name).unwrap().input_schema).unwrap();
        assert!(v("search_models").is_valid(&json!({"query": "duck"})));
        assert!(!v("search_models").is_valid(&json!({})));
        assert!(!v("search_models").is_valid(&json!({"query": "x", "limit": 0})));
        assert!(!v("search_models").is_valid(&json!({"query": "x", "source": "nowhere"})));
        assert!(v("download_model").is_valid(&json!({"url": "https://x/y.glb", "load": true})));
        assert!(!v("download_model").is_valid(&json!({"category": "dragon"})));
        assert!(v("render_views")
            .is_valid(&json!({"views": ["front", {"yaw_degrees": 30}], "size": 256})));
        assert!(!v("render_views").is_valid(&json!({"views": ["upside_down"]})));
        assert!(v("run_commands").is_valid(&json!({"commands": [{"name": "part.reset"}]})));
        assert!(!v("run_commands").is_valid(&json!({"commands": []})));
        assert!(v("undo").is_valid(&json!({})));
        assert!(!v("undo").is_valid(&json!({"steps": 21})));
        assert!(v("play_clip").is_valid(&json!({"clip_id": "c"})));
        assert!(!v("play_clip").is_valid(&json!({})));
    }

    #[test]
    fn pure_and_state_split() {
        let pure: Vec<_> = all_tools()
            .iter()
            .filter(|t| t.kind == ToolKind::Pure)
            .map(|t| t.name)
            .collect();
        assert_eq!(pure, ["search_models", "download_model", "import_model"]);
    }

    #[test]
    fn mcp_and_openai_projections() {
        let m = mcp_tools();
        assert_eq!(m.len(), all_tools().len());
        assert_eq!(m[0]["inputSchema"]["type"], "object");
        assert_eq!(m[0]["annotations"]["readOnlyHint"], true);
        let o = openai_tools();
        assert_eq!(o[0]["type"], "function");
        assert_eq!(o[0]["parameters"]["type"], "object");
        assert_eq!(o[0]["strict"], false);
    }
}
