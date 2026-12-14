//! The MCP server end to end: the real `openstage_mcp` binary over stdio
//! drives the REAL app (it starts it, with a temp user-data folder).
//!
//! Part 1, the built-in duck: initialize, tools/list, load_model
//! (body_duck_001), get_scene_info, list_parts, list_commands, render_views
//! (pictures come back), run_commands (dry run, then `part.segment` plus a
//! quack clip as one undo step), play_clip, export_glb, save_project, undo.
//!
//! Part 2, models from outside: download_model from a LOCAL mock server (no
//! internet) and import_model of a local file, then load_model of the
//! imported model, which then segments and animates like any other.
//!
//! One `#[test]`: it starts one app and one server, and sets no global state.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use ai_tools::testing::testserver::{Resp, TestServer};
use base64::Engine;
use serde_json::{json, Value};

const DUCK: &str = "body_duck_001";
const SOURCE_PART: &str = "LOD3spShape";

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: i64,
}

impl Mcp {
    fn start(bin: &Path, user_data: &Path, env: &[(&str, String)]) -> Self {
        let mut cmd = Command::new(bin);
        cmd.arg("--user-data")
            .arg(user_data)
            .args([
                "--startup-timeout-secs",
                "120",
                "--call-timeout-secs",
                "180",
            ])
            .env_remove("POLY_PIZZA_API_KEY")
            .env_remove("OPENSTAGE_CONTROL")
            .env("AVATAR_STUDIO_USER_DATA", user_data)
            .current_dir(qa::workspace_root())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("spawn openstage_mcp");
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Self {
            child,
            stdin,
            lines: rx,
            next_id: 0,
        }
    }

    fn send(&mut self, v: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(240))
            .unwrap_or_else(|_| panic!("no answer to {method} within 240 s"));
        let v: Value = serde_json::from_str(&line).expect("stdout line is JSON");
        assert_eq!(v["id"], id, "{v}");
        v
    }

    /// `tools/call`; the JSON-RPC level must succeed.
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let v = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        assert!(v.get("error").is_none(), "{name}: protocol error {v}");
        v["result"].clone()
    }

    /// A call that must succeed; returns its `structuredContent`.
    fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let r = self.call(name, arguments);
        assert_eq!(r["isError"], false, "{name} failed: {r}");
        r["structuredContent"].clone()
    }
}

fn images(result: &Value) -> Vec<image::RgbaImage> {
    result["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["type"] == "image")
        .map(|c| {
            assert_eq!(c["mimeType"], "image/png");
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(c["data"].as_str().unwrap())
                .expect("base64 image data");
            image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                .expect("a decodable PNG")
                .to_rgba8()
        })
        .collect()
}

/// Different colours, not a blank or one-colour picture.
fn has_content(img: &image::RgbaImage) -> bool {
    let first = img.get_pixel(0, 0).0;
    img.pixels().filter(|p| p.0 != first).count() > 200
}

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "openstage_qa_mcp_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// head / upper beak / lower beak / body, hinged at the back of the beak.
fn segment_command() -> Value {
    json!({"name": "part.segment", "payload": {
    "part": SOURCE_PART, "blendWidth": 0.02, "into": [
        {"name": "body", "parent": null, "pivot": [0.1, 0.5, -0.05], "select": {}},
        {"name": "head", "parent": "body", "pivot": [0.28, 1.02, -0.05], "blendWidth": 0.1,
         "select": {"include": [{"halfSpace": {"point": [0, 1.02, 0], "normal": [0, 1, 0]}}]}},
        {"name": "upper_beak", "parent": "head", "pivot": [0.62, 1.2, -0.155],
         "select": {"include": [{"region": "BEAK"}],
                    "require": [{"halfSpace": {"point": [0, 1.18, 0], "normal": [0, 1, 0]}}]}},
        {"name": "lower_beak", "parent": "head", "pivot": [0.62, 1.17, -0.155],
         "select": {"include": [{"region": "BEAK"}],
                    "exclude": [{"halfSpace": {"point": [0, 1.18, 0], "normal": [0, 1, 0]}}]}}
    ]}})
}

fn quack_command() -> Value {
    let open_close = |part: &str, degrees: f32| {
        json!({"kind": "rotate", "part": part, "keys": [
            {"time": 0.0, "eulerDegrees": [0, 0, 0]}, {"time": 0.25, "eulerDegrees": [0, 0, degrees]},
            {"time": 0.5, "eulerDegrees": [0, 0, 0]}, {"time": 0.75, "eulerDegrees": [0, 0, degrees]},
            {"time": 1.0, "eulerDegrees": [0, 0, 0]}]})
    };
    json!({"name": "animation.create_part_clip", "payload": {
        "name": "Quack", "durationSeconds": 1.0, "looping": true,
        "tracks": [open_close("lower_beak", -28.0), open_close("head", 5.0)]}})
}

/// Stop the app the server started (its pid is in control.json).
struct AppGuard(PathBuf);

impl Drop for AppGuard {
    fn drop(&mut self) {
        let info = std::fs::read_to_string(self.0.join("control.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        if let Some(pid) = info.and_then(|i| i["pid"].as_u64()) {
            #[cfg(windows)]
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/F"])
                .output();
            #[cfg(not(windows))]
            let _ = Command::new("kill").arg(pid.to_string()).output();
        }
        // Let the app let go of its files, then remove the temp folder.
        std::thread::sleep(Duration::from_millis(800));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn mcp_server_drives_the_real_app_end_to_end() {
    let root = qa::workspace_root();
    let mcp_bin = qa::build_and_locate(&["openstage_mcp", "avatar_desktop"], "openstage_mcp")
        .expect("build the MCP server and the app");
    let user_data = tmp("userdata");
    let _guard = AppGuard(user_data.clone());

    // A local server that "hosts" a model on the internet. The tools refuse
    // private addresses unless the test environment allows them.
    let duck_bytes = std::fs::read(root.join("assets/processed/avatars/bodies/duck.glb")).unwrap();
    let mock = TestServer::start();
    mock.route("/models/mock_duck.glb", Resp::ok(duck_bytes));
    mock.route("/models/notes.html", Resp::ok("<html>not a model</html>"));
    let env = [("OPENSTAGE_ALLOW_PRIVATE_NETWORK", "1".to_string())];
    let mut mcp = Mcp::start(&mcp_bin, &user_data, &env);

    // ── initialize / tools/list ──────────────────────────────────────────────
    let init = mcp.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "qa", "version": "1"}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "openstage", "{init}");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["instructions"].as_str().unwrap().len() > 100);
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let list = mcp.request("tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for needed in [
        "search_models",
        "download_model",
        "import_model",
        "get_scene_info",
        "list_parts",
        "render_views",
        "list_commands",
        "run_commands",
        "load_model",
        "list_library",
        "play_clip",
        "stop_clip",
        "export_glb",
        "save_project",
        "undo",
    ] {
        assert!(names.contains(&needed), "{needed} missing from {names:?}");
    }

    // ── the built-in duck ────────────────────────────────────────────────────
    let library = mcp.ok("list_library", json!({"query": "duck"}));
    assert!(library["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["id"] == DUCK && i["source"] == "builtin"));
    let loaded = mcp.ok("load_model", json!({"library_id": DUCK}));
    assert_eq!(loaded["loaded"], true);
    assert_eq!(loaded["model"]["id"], DUCK);
    let info = mcp.ok("get_scene_info", json!({}));
    assert_eq!(info["loaded"], true);
    assert_eq!(info["up_axis"], "+Y");
    assert!(info["triangle_count"].as_u64().unwrap() > 100);
    let size = info["bounds"]["size"].as_array().unwrap();
    assert!(size.iter().all(|v| v.as_f64().unwrap() > 0.1), "{size:?}");

    let parts = mcp.ok("list_parts", json!({}));
    assert_eq!(parts["parts"][0]["name"], SOURCE_PART);
    assert!(parts["segmentation_analysis"]
        .as_str()
        .unwrap()
        .contains("BEAK"));

    let commands = mcp.ok("list_commands", json!({"filter": "part."}));
    let seg = commands["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "part.segment")
        .expect("part.segment is offered");
    assert_eq!(seg["payload_schema"]["required"][0], "part");
    assert!(commands["commands"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["name"] != "part.reset"));

    // render_views: the plain views plus the region overlays come back as
    // real pictures.
    let rendered = mcp.call("render_views", json!({"size": 256}));
    assert_eq!(rendered["isError"], false, "{rendered}");
    let pictures = images(&rendered);
    assert!(
        pictures.len() >= 5,
        "plain views + regions: {}",
        pictures.len()
    );
    assert!(pictures.iter().all(|p| p.width() == 256 && has_content(p)));
    let labels = rendered["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["type"] == "text")
        .map(|c| c["text"].as_str().unwrap().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(labels.contains("candidate regions"), "{labels}");
    let custom = mcp.call(
        "render_views",
        json!({"views": [{"label": "from the beak", "yaw_degrees": 90, "pitch_degrees": 10}], "size": 128}),
    );
    assert_eq!(images(&custom).len(), 1);

    // A bad command batch is refused as a whole, with the step named.
    let mut bad = quack_command();
    bad["payload"]["tracks"][0]["part"] = json!("no_such_part");
    let refused = mcp.call(
        "run_commands",
        json!({"commands": [segment_command(), bad], "dry_run": false}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(refused["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("\"applied\": false"));
    assert_eq!(
        mcp.ok("list_parts", json!({}))["parts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Commands the AI may not run.
    let forbidden = mcp.call(
        "run_commands",
        json!({"commands": [{"name": "part.reset", "payload": {}}]}),
    );
    assert_eq!(forbidden["isError"], true);

    // Dry run, then apply: segment + quack as ONE undo step.
    let dry = mcp.ok(
        "run_commands",
        json!({"commands": [segment_command(), quack_command()], "dry_run": true}),
    );
    assert_eq!(dry["valid"], true, "{dry}");
    assert_eq!(dry["applied"], false);
    assert_eq!(
        mcp.ok("list_parts", json!({}))["parts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let applied = mcp.ok(
        "run_commands",
        json!({"commands": [segment_command(), quack_command()], "label": "Duck quacks"}),
    );
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(applied["undo_steps"], 1);
    let after = mcp.ok("list_parts", json!({}));
    let names: Vec<&str> = after["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [SOURCE_PART, "body", "head", "upper_beak", "lower_beak"]
    );
    let beak = &after["parts"][4];
    assert_eq!(beak["parent"], "head");
    assert_eq!(beak["segment"], true);

    // The parts overlay exists now and shows the split.
    let overlay = mcp.call("render_views", json!({"views": ["parts"], "size": 256}));
    let overlay = images(&overlay);
    assert_eq!(overlay.len(), 1);
    assert!(has_content(&overlay[0]));

    // play_clip, get_scene_info reports it playing, stop_clip.
    let played = mcp.ok("play_clip", json!({"clip_id": "part_clip_quack"}));
    assert_eq!(played["playing"], "part_clip_quack");
    let info = mcp.ok("get_scene_info", json!({}));
    assert_eq!(info["segmented"], true);
    assert_eq!(info["animations"][0]["id"], "part_clip_quack");
    assert_eq!(info["animations"][0]["playing"], true);
    assert_eq!(
        mcp.call("play_clip", json!({"clip_id": "nope"}))["isError"],
        true
    );
    mcp.ok("stop_clip", json!({}));

    // export_glb: into the exports folder, never outside it.
    let escape = mcp.call("export_glb", json!({"file_name": "../evil.glb"}));
    assert_eq!(escape["isError"], true);
    let exported = mcp.ok("export_glb", json!({"file_name": "quack_duck.glb"}));
    let glb = PathBuf::from(exported["path"].as_str().unwrap());
    assert!(glb.is_file(), "{}", glb.display());
    assert!(
        glb.starts_with(user_data.join("exports").canonicalize().unwrap())
            || glb.starts_with(user_data.join("exports"))
    );
    let (doc, _, _) = gltf::import(&glb).expect("the exported GLB loads");
    assert!(doc.animations().count() >= 1, "the quack clip is exported");
    assert!(doc.skins().count() >= 1, "the split duck is skinned");
    // A second export with the same name does not overwrite the first.
    let again = mcp.ok("export_glb", json!({"file_name": "quack_duck.glb"}));
    assert_ne!(again["path"], exported["path"]);

    // save_project: into the projects folder.
    let saved = mcp.ok("save_project", json!({"file_name": "quack_duck"}));
    let project = PathBuf::from(saved["path"].as_str().unwrap());
    assert!(project.is_file());
    let text = std::fs::read_to_string(&project).unwrap();
    let proj: Value = serde_json::from_str(&text).unwrap();
    assert!(proj["partRig"].is_object(), "the split is saved");
    assert_eq!(proj["partClips"][0]["id"], "part_clip_quack");

    // undo: one step takes back both the split and the clip.
    let undone = mcp.ok("undo", json!({}));
    assert_eq!(undone["undone"], 1);
    let back = mcp.ok("list_parts", json!({}));
    assert_eq!(back["parts"].as_array().unwrap().len(), 1);
    assert_eq!(mcp.ok("get_scene_info", json!({}))["animations"], json!([]));

    // ── models from outside ──────────────────────────────────────────────────
    // A page that is not a model is refused and leaves no trace.
    let html = mcp.call(
        "download_model",
        json!({"url": mock.url("/models/notes.html")}),
    );
    assert_eq!(html["isError"], true, "{html}");

    let downloaded = mcp.ok(
        "download_model",
        json!({"url": mock.url("/models/mock_duck.glb"), "name": "Mock Duck",
               "author": "Test Author", "license": "CC0 1.0"}),
    );
    let downloaded_id = downloaded["library_id"].as_str().unwrap().to_string();
    assert!(downloaded_id.starts_with("lib_"), "{downloaded}");
    assert_eq!(downloaded["license"], "CC0 1.0");
    assert!(PathBuf::from(downloaded["file"].as_str().unwrap()).is_file());

    // import_model of a local file.
    let local = user_data.join("local_triangle.glb");
    std::fs::write(&local, ai_tools::testing::fixtures::glb()).unwrap();
    let imported = mcp.ok(
        "import_model",
        json!({"path": local.to_string_lossy(), "name": "Local Triangle"}),
    );
    let imported_id = imported["library_id"].as_str().unwrap().to_string();
    assert_ne!(imported_id, downloaded_id);

    // Both show up in the library as user models, with provenance.
    let library = mcp.ok("list_library", json!({"query": "mock"}));
    let item = &library["items"][0];
    assert_eq!(item["id"], downloaded_id.as_str(), "{library}");
    assert_eq!(item["source"], "user");
    assert_eq!(item["license"], "CC0 1.0");
    assert_eq!(item["author"], "Test Author");
    let library = mcp.ok("list_library", json!({}));
    let ids: Vec<&str> = library["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&DUCK) && ids.contains(&downloaded_id.as_str()));
    assert!(ids.contains(&imported_id.as_str()));

    // load_model of the imported model: it replaces the duck, and the AI can
    // work on it like on any other model.
    let loaded = mcp.ok("load_model", json!({"library_id": downloaded_id}));
    assert_eq!(loaded["model"]["source"], "library", "{loaded}");
    assert_eq!(loaded["model"]["id"], downloaded_id.as_str());
    let parts = mcp.ok("list_parts", json!({}));
    assert!(!parts["parts"].as_array().unwrap().is_empty());
    let pics = images(&mcp.call("render_views", json!({"views": ["front"], "size": 192})));
    assert_eq!(pics.len(), 1);
    assert!(has_content(&pics[0]));
    let loaded = mcp.ok("load_model", json!({"library_id": imported_id}));
    assert_eq!(loaded["model"]["name"], "Local Triangle");
    // A made-up id is a clear error, not a crash.
    let missing = mcp.call("load_model", json!({"library_id": "lib_nothing_00000000"}));
    assert_eq!(missing["isError"], true);

    // load_model by path.
    let by_path = mcp.ok(
        "load_model",
        json!({"path": root.join("assets/processed/avatars/bodies/duck.glb").to_string_lossy()}),
    );
    assert_eq!(by_path["model"]["source"], "file");

    // The server exits cleanly when the client closes stdin.
    drop(mcp.stdin.take());
    let status = mcp.child.wait().unwrap();
    assert!(status.success(), "server exit: {status}");
}
