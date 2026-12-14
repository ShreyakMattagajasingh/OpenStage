//! The real `openstage_mcp` binary over stdio: pure tools against a local mock
//! server, and state tools through a real control server. No internet.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Duration;

use ai_tools::testing::fixtures;
use ai_tools::testing::testserver::{Resp, TestServer};
use ai_tools::*;
use control::{ControlConfig, ControlServer};
use serde_json::{json, Value};

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "openstage_mcp_bin_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Session {
    fn start(user_data: &PathBuf, extra_env: &[(&str, String)], extra_args: &[&str]) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_openstage_mcp"));
        cmd.args(["--user-data"])
            .arg(user_data)
            .args(extra_args)
            .env_remove("POLY_PIZZA_API_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("spawn openstage_mcp");
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Self {
            child,
            stdin,
            lines: rx,
        }
    }

    fn send(&mut self, v: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    }

    fn recv(&self) -> Value {
        let l = self
            .lines
            .recv_timeout(Duration::from_secs(60))
            .expect("response within 60 s");
        serde_json::from_str(&l).expect("stdout line is JSON")
    }

    fn call(&mut self, id: i64, method: &str, params: Value) -> Value {
        let mut params = params;
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {}
        });
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let v = self.recv();
        assert_eq!(v["id"], id);
        v
    }

    fn finish(mut self) {
        drop(self.stdin.take());
        let status = self.child.wait().unwrap();
        assert!(
            status.success(),
            "server must exit cleanly on stdin EOF: {status}"
        );
    }
}

fn mock_khronos() -> TestServer {
    let srv = TestServer::start();
    srv.route(
        "/Models/model-index.json",
        Resp::ok(
            r#"[{"label":"Duck","name":"Duck","screenshot":"screenshot/screenshot.png","tags":["core"],
              "variants":{"glTF-Binary":"Duck.glb"}}]"#,
        ),
    );
    srv.route(
        "/Models/Duck/README.md",
        Resp::ok(
            "# Duck\n\n## Legal\n\n&copy; 2006, Sony. [SCEA Shared Source License, Version 1.0](../../LICENSES/SCEA.txt)\n\n - Sony for Everything\n",
        ),
    );
    srv.route(
        "/Models/Duck/glTF-Binary/Duck.glb",
        Resp::ok(fixtures::glb()),
    );
    srv
}

#[test]
fn pure_tools_work_without_the_app_and_the_process_exits_on_eof() {
    let ud = tmp("pure");
    let srv = mock_khronos();
    let env = [
        ("OPENSTAGE_KHRONOS_BASE", srv.url("/Models")),
        ("OPENSTAGE_ALLOW_PRIVATE_NETWORK", "1".to_string()),
    ];
    let mut s = Session::start(&ud, &env, &["--no-launch"]);

    let list = s.call(1, "tools/list", json!({}));
    assert_eq!(
        list["result"]["tools"].as_array().unwrap().len(),
        all_tools().len()
    );

    let found = s.call(
        2,
        "tools/call",
        json!({"name": "search_models", "arguments": {"query": "duck", "source": "khronos"}}),
    );
    assert_eq!(found["result"]["isError"], false, "{found}");
    assert_eq!(
        found["result"]["structuredContent"]["hits"][0]["id"],
        "Duck"
    );

    let dl = s.call(
        3,
        "tools/call",
        json!({"name": "download_model", "arguments": {"source": "khronos", "id": "Duck"}}),
    );
    assert_eq!(dl["result"]["isError"], false, "{dl}");
    let sc = &dl["result"]["structuredContent"];
    assert!(sc["library_id"].as_str().unwrap().starts_with("lib_duck_"));
    assert_eq!(sc["license"], "SCEA Shared Source License, Version 1.0");
    assert_eq!(sc["author"], "Sony");
    let file = PathBuf::from(sc["file"].as_str().unwrap());
    assert!(file.is_file());
    assert!(file.starts_with(ud.join("library")));
    let sidecars = std::fs::read_dir(ud.join("library").join("metadata"))
        .unwrap()
        .count();
    assert_eq!(sidecars, 1);

    // A state tool with launching disabled explains itself.
    let st = s.call(
        4,
        "tools/call",
        json!({"name": "get_scene_info", "arguments": {}}),
    );
    assert_eq!(st["result"]["isError"], true);
    let text = st["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("not available") && text.contains("--no-launch"),
        "{text}"
    );

    s.finish();
    let _ = std::fs::remove_dir_all(ud);
}

#[test]
fn missing_app_gives_a_clear_error() {
    let ud = tmp("noapp");
    let mut s = Session::start(
        &ud,
        &[],
        &[
            "--app",
            "Z:/definitely/not/here/app.exe",
            "--startup-timeout-secs",
            "2",
        ],
    );
    let st = s.call(
        1,
        "tools/call",
        json!({"name": "get_scene_info", "arguments": {}}),
    );
    assert_eq!(st["result"]["isError"], true);
    let text = st["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("was not found at") && text.contains("--app"),
        "{text}"
    );
    s.finish();
    let _ = std::fs::remove_dir_all(ud);
}

struct Heli;
impl ToolHost for Heli {
    fn get_scene_info(&mut self) -> HostResult<Value> {
        Ok(json!({"loaded": true, "model": {"name": "Helicopter"}}))
    }
    fn list_parts(&mut self) -> HostResult<Value> {
        Ok(json!({"parts": []}))
    }
    fn render_views(&mut self, req: &RenderRequest) -> HostResult<Vec<RenderedView>> {
        Ok(req
            .views
            .iter()
            .map(|_| RenderedView {
                label: "front".into(),
                width: 8,
                height: 8,
                png: fixtures::png_1x1(),
            })
            .collect())
    }
    fn list_commands(&mut self, _: &ListCommandsRequest) -> HostResult<Value> {
        Ok(json!({"commands": []}))
    }
    fn run_commands(&mut self, r: &RunCommandsRequest) -> HostResult<Value> {
        Ok(json!({"applied": !r.dry_run, "count": r.commands.len()}))
    }
    fn load_model(&mut self, r: &LoadModelRequest) -> HostResult<Value> {
        Ok(json!({"loaded": true, "id": r.library_id}))
    }
    fn list_library(&mut self, _: &ListLibraryRequest) -> HostResult<Value> {
        Ok(json!({"items": []}))
    }
    fn play_clip(&mut self, _: &PlayClipRequest) -> HostResult<Value> {
        Ok(json!({}))
    }
    fn stop_clip(&mut self) -> HostResult<Value> {
        Ok(json!({}))
    }
    fn export_glb(&mut self, _: &ExportRequest) -> HostResult<Value> {
        Ok(json!({}))
    }
    fn save_project(&mut self, _: &SaveProjectRequest) -> HostResult<Value> {
        Ok(json!({}))
    }
    fn undo(&mut self, _: &UndoRequest) -> HostResult<Value> {
        Ok(json!({}))
    }
}

#[test]
fn state_tools_reach_the_running_app_through_the_control_channel() {
    let ud = tmp("e2e");
    let server =
        Arc::new(ControlServer::start(ControlConfig::new(&ud, "openstage-test", "0")).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let (s2, stop2) = (server.clone(), stop.clone());
    let ui = std::thread::spawn(move || {
        let mut host = Heli;
        while !stop2.load(Ordering::SeqCst) {
            s2.drain(&mut host, 4);
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    let khr = mock_khronos();
    let env = [
        ("OPENSTAGE_KHRONOS_BASE", khr.url("/Models")),
        ("OPENSTAGE_ALLOW_PRIVATE_NETWORK", "1".to_string()),
    ];
    let mut s = Session::start(&ud, &env, &["--no-launch"]);

    let info = s.call(
        1,
        "tools/call",
        json!({"name": "get_scene_info", "arguments": {}}),
    );
    assert_eq!(info["result"]["isError"], false, "{info}");
    assert_eq!(
        info["result"]["structuredContent"]["model"]["name"],
        "Helicopter"
    );

    let img = s.call(
        2,
        "tools/call",
        json!({"name": "render_views", "arguments": {"views": ["front"]}}),
    );
    let content = img["result"]["content"].as_array().unwrap();
    assert!(content
        .iter()
        .any(|c| c["type"] == "image" && c["mimeType"] == "image/png"));

    let run = s.call(3, "tools/call", json!({"name": "run_commands", "arguments": {"commands": [{"name": "a"}, {"name": "b"}], "dry_run": true}}));
    assert_eq!(
        run["result"]["structuredContent"],
        json!({"applied": false, "count": 2})
    );

    // download_model with load=true: imported locally, opened through the app.
    let dl = s.call(4, "tools/call", json!({"name": "download_model", "arguments": {"source": "khronos", "id": "Duck", "load": true}}));
    assert_eq!(dl["result"]["isError"], false, "{dl}");
    assert_eq!(dl["result"]["structuredContent"]["loaded"]["loaded"], true);
    let id = dl["result"]["structuredContent"]["library_id"]
        .as_str()
        .unwrap();
    assert_eq!(dl["result"]["structuredContent"]["loaded"]["id"], id);

    s.finish();
    stop.store(true, Ordering::SeqCst);
    ui.join().unwrap();
    drop(server);
    let _ = std::fs::remove_dir_all(ud);
}
