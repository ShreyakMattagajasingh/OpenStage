use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use ai_tools::*;
use control::*;
use serde_json::{json, Value};

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "control_it_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// Records on which thread each call ran.
#[derive(Default)]
struct Host {
    threads: Vec<ThreadId>,
    undo_steps: Vec<u32>,
}

impl ToolHost for Host {
    fn get_scene_info(&mut self) -> HostResult<Value> {
        self.threads.push(thread::current().id());
        Ok(json!({"loaded": true, "model": {"name": "Heli"}}))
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
                width: 128,
                height: 128,
                png: vec![1, 2, 3],
            })
            .collect())
    }
    fn list_commands(&mut self, _: &ListCommandsRequest) -> HostResult<Value> {
        Ok(json!({"commands": []}))
    }
    fn run_commands(&mut self, _: &RunCommandsRequest) -> HostResult<Value> {
        Err(ToolError::new("nope"))
    }
    fn load_model(&mut self, _: &LoadModelRequest) -> HostResult<Value> {
        Ok(json!({"loaded": true}))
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
    fn undo(&mut self, req: &UndoRequest) -> HostResult<Value> {
        self.undo_steps.push(req.steps);
        Ok(json!({"undone": req.steps}))
    }
}

fn cfg(dir: &PathBuf) -> ControlConfig {
    ControlConfig::new(dir, "openstage-test", "0.0.1")
}

/// Pump `drain` like a UI frame loop until `stop` is set.
fn pump(server: &ControlServer, host: &mut Host, until: impl Fn() -> bool) {
    while !until() {
        server.drain(host, 4);
        thread::sleep(Duration::from_millis(5));
    }
}

fn raw_exchange(port: u16, payload: &[u8]) -> Value {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(payload).unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn discovery_file_is_published_loopback_only_and_removed_on_drop() {
    let dir = tmp("disc");
    let server = ControlServer::start(cfg(&dir)).unwrap();
    let info = read_discovery(&dir).unwrap();
    assert_eq!(info.port, server.port());
    assert_eq!(info.token, server.token());
    assert_eq!(info.token.len(), 64);
    assert_eq!(info.pid, std::process::id());
    // Bound to loopback only.
    let listener_addr = format!("127.0.0.1:{}", info.port);
    assert!(TcpStream::connect(&listener_addr).is_ok());
    drop(server);
    assert!(!discovery_path(&dir).exists());
    assert!(
        TcpStream::connect(&listener_addr).is_err(),
        "port closed after shutdown"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn tokens_are_random_per_launch() {
    let (a, b) = (tmp("ta"), tmp("tb"));
    let s1 = ControlServer::start(cfg(&a)).unwrap();
    let s2 = ControlServer::start(cfg(&b)).unwrap();
    assert_ne!(s1.token(), s2.token());
    assert_ne!(s1.port(), s2.port());
    drop((s1, s2));
    let _ = std::fs::remove_dir_all(a);
    let _ = std::fs::remove_dir_all(b);
}

#[test]
fn calls_run_on_the_draining_thread_not_the_connection_thread() {
    let dir = tmp("ui");
    let woke = Arc::new(AtomicUsize::new(0));
    let w2 = woke.clone();
    let mut c = cfg(&dir);
    c.wake = Some(Arc::new(move || {
        w2.fetch_add(1, Ordering::SeqCst);
    }));
    let server = ControlServer::start(c).unwrap();
    let client = ControlClient::from_discovery(&dir).unwrap();
    assert_eq!(client.hello().unwrap().app, "openstage-test");

    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d2 = done.clone();
    let t = thread::spawn(move || {
        let out = client.call_tool("get_scene_info", json!({})).unwrap();
        d2.store(true, Ordering::SeqCst);
        out
    });
    let ui_thread = thread::current().id();
    let mut host = Host::default();
    pump(&server, &mut host, || done.load(Ordering::SeqCst));
    let out = t.join().unwrap();
    assert!(!out.is_error);
    assert_eq!(out.structured.unwrap()["model"]["name"], "Heli");
    assert_eq!(host.threads, vec![ui_thread]);
    assert!(woke.load(Ordering::SeqCst) >= 1, "wake callback must fire");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn images_and_tool_errors_travel_through_the_channel() {
    let dir = tmp("img");
    let server = ControlServer::start(cfg(&dir)).unwrap();
    let client = ControlClient::from_discovery(&dir).unwrap();
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d2 = done.clone();
    let t = thread::spawn(move || {
        let a = client
            .call_tool("render_views", json!({"views": ["front"]}))
            .unwrap();
        let b = client
            .call_tool("run_commands", json!({"commands": [{"name": "x"}]}))
            .unwrap();
        d2.store(true, Ordering::SeqCst);
        (a, b)
    });
    let mut host = Host::default();
    pump(&server, &mut host, || done.load(Ordering::SeqCst));
    let (a, b) = t.join().unwrap();
    assert_eq!(a.images().count(), 1);
    assert!(b.is_error);
    assert_eq!(b.text_content(), "nope");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn requests_without_or_with_a_wrong_token_are_rejected_and_never_executed() {
    let dir = tmp("auth");
    let server = ControlServer::start(cfg(&dir)).unwrap();
    let port = server.port();
    let good = server.token().to_string();

    let no_token =
        br#"{"v":1,"id":"1","method":"call_tool","params":{"name":"undo","arguments":{}}}
"#;
    let r = raw_exchange(port, no_token);
    assert_eq!(r["ok"], false);
    assert_eq!(r["error"]["code"], "unauthorized");

    let wrong = format!(
        r#"{{"v":1,"id":"1","token":"{}","method":"call_tool","params":{{"name":"undo","arguments":{{}}}}}}
"#,
        "0".repeat(64)
    );
    let r = raw_exchange(port, wrong.as_bytes());
    assert_eq!(r["error"]["code"], "unauthorized");

    // A token that is a prefix of the real one is also wrong.
    let prefix = format!(
        r#"{{"v":1,"id":"1","token":"{}","method":"hello"}}
"#,
        &good[..32]
    );
    assert_eq!(
        raw_exchange(port, prefix.as_bytes())["error"]["code"],
        "unauthorized"
    );

    // The client with a bad token gets a Remote error.
    let bad = ControlClient::new(port, "nope");
    match bad.hello() {
        Err(ClientError::Remote { code, .. }) => assert_eq!(code, "unauthorized"),
        other => panic!("{other:?}"),
    }

    // Nothing was queued.
    let mut host = Host::default();
    assert_eq!(server.drain(&mut host, 10), 0);
    assert!(host.undo_steps.is_empty());

    // The right token still works.
    assert!(ControlClient::new(port, good).hello().is_ok());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn oversized_requests_are_refused_and_the_server_stays_up() {
    let dir = tmp("big");
    let mut c = cfg(&dir);
    c.max_request_bytes = 4096;
    let server = ControlServer::start(c).unwrap();
    let port = server.port();
    let token = server.token().to_string();

    let huge = format!(
        r#"{{"v":1,"id":"1","token":"{token}","method":"call_tool","params":{{"name":"run_commands","arguments":{{"commands":[{{"name":"{}"}}]}}}}}}
"#,
        "A".repeat(100_000)
    );
    let r = raw_exchange(port, huge.as_bytes());
    assert_eq!(r["error"]["code"], "too_large");

    // Same without any newline at all (endless line).
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let _ = s.write_all(&vec![b'x'; 50_000]);
    let mut line = String::new();
    let _ = BufReader::new(s).read_line(&mut line);
    assert!(line.contains("too_large"), "{line}");

    assert!(ControlClient::new(port, token).hello().is_ok());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn malformed_unknown_and_pure_requests_get_clear_errors() {
    let dir = tmp("bad");
    let server = ControlServer::start(cfg(&dir)).unwrap();
    let port = server.port();
    let token = server.token().to_string();
    let client = ControlClient::new(port, token.clone());

    let r = raw_exchange(port, b"this is not json\n");
    assert_eq!(r["error"]["code"], "bad_request");

    let unknown_method = format!(
        r#"{{"v":1,"id":"9","token":"{token}","method":"format_disk"}}{}"#,
        "\n"
    );
    let r = raw_exchange(port, unknown_method.as_bytes());
    assert_eq!(r["error"]["code"], "unknown_method");
    assert_eq!(r["id"], "9");

    match client.call_tool("no_such_tool", json!({})) {
        Err(ClientError::Remote { code, .. }) => assert_eq!(code, "unknown_tool"),
        other => panic!("{other:?}"),
    }
    // Pure tools never go through the app.
    match client.call_tool("download_model", json!({"url": "http://x/y.glb"})) {
        Err(ClientError::Remote { code, message }) => {
            assert_eq!(code, "unknown_tool");
            assert!(message.contains("client process"));
        }
        other => panic!("{other:?}"),
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn undrained_calls_time_out_and_the_queue_is_bounded() {
    let dir = tmp("q");
    let mut c = cfg(&dir);
    c.call_timeout = Duration::from_millis(300);
    c.max_queue = 2;
    let server = ControlServer::start(c).unwrap();
    let client = ControlClient::from_discovery(&dir).unwrap();

    // Nobody drains: first calls wait then time out.
    let started = Instant::now();
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let cl = client.clone();
            thread::spawn(move || cl.call_tool("get_scene_info", json!({})))
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert!(started.elapsed() < Duration::from_secs(10));
    let codes: Vec<String> = results
        .into_iter()
        .map(|r| match r {
            Err(ClientError::Remote { code, .. }) => code,
            other => panic!("{other:?}"),
        })
        .collect();
    assert!(
        codes.iter().all(|c| c == "timeout" || c == "busy"),
        "{codes:?}"
    );
    assert!(
        codes.iter().any(|c| c == "busy"),
        "queue of 2 must overflow: {codes:?}"
    );
    assert!(codes.iter().any(|c| c == "timeout"), "{codes:?}");
    drop(server);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn queued_calls_run_in_order_one_budget_at_a_time() {
    let dir = tmp("order");
    let server = ControlServer::start(cfg(&dir)).unwrap();
    let client = ControlClient::from_discovery(&dir).unwrap();
    let results = Arc::new(Mutex::new(Vec::new()));
    let mut hs = Vec::new();
    for steps in 1..=3u32 {
        let cl = client.clone();
        let r = results.clone();
        hs.push(thread::spawn(move || {
            let out = cl.call_tool("undo", json!({"steps": steps})).unwrap();
            r.lock()
                .unwrap()
                .push(out.structured.unwrap()["undone"].as_u64().unwrap());
        }));
        // Make arrival order deterministic.
        thread::sleep(Duration::from_millis(80));
    }
    let mut host = Host::default();
    // Budget of one call per "frame".
    let mut frames = 0;
    while host.undo_steps.len() < 3 {
        assert!(server.drain(&mut host, 1) <= 1);
        frames += 1;
        assert!(frames < 2000);
        thread::sleep(Duration::from_millis(5));
    }
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(host.undo_steps, vec![1, 2, 3]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn client_reports_no_discovery_and_stale_discovery() {
    let dir = tmp("nodisc");
    assert!(matches!(
        ControlClient::from_discovery(&dir),
        Err(ClientError::NoDiscovery(_))
    ));
    // Stale file pointing at a closed port.
    let server = ControlServer::start(cfg(&dir)).unwrap();
    let info = read_discovery(&dir).unwrap();
    let stale_dir = tmp("stale");
    write_discovery(&stale_dir, &info).unwrap();
    drop(server);
    let c = ControlClient::from_discovery(&stale_dir).unwrap();
    let err = c.hello().unwrap_err();
    assert!(err.is_unreachable(), "{err}");
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(stale_dir);
}

// ------------------------------------------------------------- launcher --

struct NeverPublishes;
struct Sleeper {
    exit_after: Option<Instant>,
}
impl AppProcess for Sleeper {
    fn id(&self) -> Option<u32> {
        Some(4321)
    }
    fn exited(&mut self) -> Option<String> {
        match self.exit_after {
            Some(t) if Instant::now() >= t => Some("exit status: 1".into()),
            _ => None,
        }
    }
}
impl Spawn for NeverPublishes {
    fn spawn(&self) -> Result<Box<dyn AppProcess>, LaunchError> {
        Ok(Box::new(Sleeper { exit_after: None }))
    }
}
struct Crashes;
impl Spawn for Crashes {
    fn spawn(&self) -> Result<Box<dyn AppProcess>, LaunchError> {
        Ok(Box::new(Sleeper {
            exit_after: Some(Instant::now() + Duration::from_millis(100)),
        }))
    }
}
/// "Starts the app": a thread that brings up a control server after a delay.
struct StartsServer {
    dir: PathBuf,
    holder: Arc<Mutex<Option<ControlServer>>>,
    delay: Duration,
}
impl Spawn for StartsServer {
    fn spawn(&self) -> Result<Box<dyn AppProcess>, LaunchError> {
        let (dir, holder, delay) = (self.dir.clone(), self.holder.clone(), self.delay);
        thread::spawn(move || {
            thread::sleep(delay);
            *holder.lock().unwrap() = Some(ControlServer::start(cfg(&dir)).unwrap());
        });
        Ok(Box::new(Sleeper { exit_after: None }))
    }
}

fn fast(mut l: AppLauncher) -> AppLauncher {
    l.poll_interval = Duration::from_millis(20);
    l
}

#[test]
fn launcher_starts_the_app_and_waits_for_the_discovery_file() {
    let dir = tmp("launch");
    // A stale file from a crashed run must not fool it.
    let stale = DiscoveryInfo {
        v: 1,
        pid: 1,
        port: 1,
        token: "stale".into(),
        app: "x".into(),
        version: "0".into(),
        started_unix: 0,
    };
    write_discovery(&dir, &stale).unwrap();
    let holder = Arc::new(Mutex::new(None));
    let spawner = StartsServer {
        dir: dir.clone(),
        holder: holder.clone(),
        delay: Duration::from_millis(300),
    };
    let mut l = fast(AppLauncher::new(&dir, Some(Box::new(spawner))));
    l.startup_timeout = Duration::from_secs(20);
    let client = l.ensure_running().unwrap();
    assert_eq!(client.hello().unwrap().app, "openstage-test");
    // Second call reuses the running app without spawning again.
    let l2 = fast(AppLauncher::new(&dir, None));
    assert!(l2.ensure_running().is_ok());
    drop(holder.lock().unwrap().take());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn launcher_times_out_with_a_clear_error() {
    let dir = tmp("timeout");
    let mut l = fast(AppLauncher::new(&dir, Some(Box::new(NeverPublishes))));
    l.startup_timeout = Duration::from_millis(300);
    let err = l.ensure_running().unwrap_err();
    let msg = err.to_string();
    assert!(matches!(err, LaunchError::Timeout { .. }), "{msg}");
    assert!(
        msg.contains("pid 4321") && msg.contains("control.json"),
        "{msg}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn launcher_reports_an_app_that_dies_and_a_missing_app_and_disabled_launch() {
    let dir = tmp("dies");
    let mut l = fast(AppLauncher::new(&dir, Some(Box::new(Crashes))));
    l.startup_timeout = Duration::from_secs(10);
    assert!(matches!(
        l.ensure_running(),
        Err(LaunchError::ExitedEarly(..))
    ));

    let missing = ProcessSpawner {
        app_path: dir.join("no_such_app.exe"),
        user_data: dir.clone(),
        args: vec![],
    };
    let l = fast(AppLauncher::new(&dir, Some(Box::new(missing))));
    assert!(matches!(
        l.ensure_running(),
        Err(LaunchError::AppNotFound(_))
    ));

    let l = fast(AppLauncher::new(&dir, None));
    assert!(matches!(
        l.ensure_running(),
        Err(LaunchError::LaunchDisabled)
    ));
    let _ = std::fs::remove_dir_all(dir);
}
