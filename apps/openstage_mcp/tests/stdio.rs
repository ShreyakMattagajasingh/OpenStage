//! MCP protocol round trips against a fake host (in process, no sockets).

use std::collections::HashMap;
use std::io::{Cursor, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_tools::*;
use openstage_mcp::{McpServer, LEGACY_VERSIONS, MODERN_VERSION};
use serde_json::{json, Value};

#[derive(Clone, Default)]
struct Out(Arc<Mutex<Vec<u8>>>);
impl Write for Out {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct FakeHost;
impl ToolHost for FakeHost {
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
                width: 128,
                height: 128,
                png: vec![0x89, b'P', b'N', b'G'],
            })
            .collect())
    }
    fn list_commands(&mut self, _: &ListCommandsRequest) -> HostResult<Value> {
        Ok(json!({"commands": [{"name": "part.place"}]}))
    }
    fn run_commands(&mut self, _: &RunCommandsRequest) -> HostResult<Value> {
        Err(ToolError::new("step 0: unknown part \"wing\""))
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
    fn undo(&mut self, _: &UndoRequest) -> HostResult<Value> {
        Ok(json!({}))
    }
}

fn server() -> Arc<McpServer> {
    let cfg = ToolConfig::new(std::env::temp_dir().join("openstage_mcp_stdio_test"));
    McpServer::with_grace(
        Arc::new(HostBackend::new(cfg, FakeHost)),
        "openstage",
        "0.0.0-test",
        Duration::from_secs(10),
    )
}

/// Feed `lines` and return responses by id (`null` id under "null").
fn run_on(server: &Arc<McpServer>, lines: &[Value]) -> (HashMap<String, Value>, Vec<String>) {
    let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let out = Out::default();
    server.serve(Cursor::new(input), out.clone()).unwrap();
    let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
    let raw: Vec<String> = text.lines().map(String::from).collect();
    let mut by_id = HashMap::new();
    for l in &raw {
        let v: Value = serde_json::from_str(l).expect("every stdout line is JSON");
        assert_eq!(v["jsonrpc"], "2.0");
        by_id.insert(v["id"].to_string(), v);
    }
    (by_id, raw)
}

fn modern_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

fn req(id: i64, method: &str, mut params: Value) -> Value {
    if params.is_null() {
        params = json!({});
    }
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn modern(id: i64, method: &str, mut params: Value) -> Value {
    params["_meta"] = modern_meta();
    req(id, method, params)
}

#[test]
fn modern_discover_and_tools_list() {
    let (r, raw) = run_on(
        &server(),
        &[
            modern(1, "server/discover", json!({})),
            modern(2, "tools/list", json!({})),
        ],
    );
    let d = &r["1"]["result"];
    assert_eq!(d["resultType"], "complete");
    assert_eq!(d["supportedVersions"][0], MODERN_VERSION);
    assert!(d["capabilities"]["tools"].is_object());
    assert_eq!(
        d["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "openstage"
    );
    assert!(d["instructions"].as_str().unwrap().contains("OpenStage"));

    let t = &r["2"]["result"];
    assert_eq!(t["resultType"], "complete");
    let tools = t["tools"].as_array().unwrap();
    assert_eq!(tools.len(), all_tools().len());
    for tool in tools {
        assert!(tool["name"].is_string());
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert!(tool["description"].as_str().unwrap().len() > 20);
    }
    // No stray bytes: exactly two lines, no embedded newlines.
    assert_eq!(raw.len(), 2);
}

#[test]
fn modern_tool_call_with_text_and_structured_content() {
    let (r, _) = run_on(
        &server(),
        &[modern(
            1,
            "tools/call",
            json!({"name": "get_scene_info", "arguments": {}}),
        )],
    );
    let res = &r["1"]["result"];
    assert_eq!(res["resultType"], "complete");
    assert_eq!(res["isError"], false);
    assert_eq!(res["content"][0]["type"], "text");
    assert!(res["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Helicopter"));
    assert_eq!(res["structuredContent"]["model"]["name"], "Helicopter");
}

#[test]
fn tool_call_returns_image_content() {
    let (r, _) = run_on(
        &server(),
        &[modern(
            1,
            "tools/call",
            json!({"name": "render_views", "arguments": {"views": ["front", "top"]}}),
        )],
    );
    let content = r["1"]["result"]["content"].as_array().unwrap();
    let images: Vec<_> = content.iter().filter(|c| c["type"] == "image").collect();
    assert_eq!(images.len(), 2);
    assert_eq!(images[0]["mimeType"], "image/png");
    assert_eq!(images[0]["data"], "iVBORw=="); // base64 of the 4 PNG magic bytes
}

#[test]
fn tool_execution_errors_are_results_with_is_error() {
    let (r, _) = run_on(
        &server(),
        &[
            modern(
                1,
                "tools/call",
                json!({"name": "run_commands", "arguments": {"commands": [{"name": "x"}]}}),
            ),
            modern(
                2,
                "tools/call",
                json!({"name": "play_clip", "arguments": {"clip_id": 7}}),
            ),
            modern(
                3,
                "tools/call",
                json!({"name": "download_model", "arguments": {}}),
            ),
        ],
    );
    for id in ["1", "2", "3"] {
        assert!(
            r[id].get("error").is_none(),
            "{id} must not be a protocol error"
        );
        assert_eq!(r[id]["result"]["isError"], true, "{id}");
        assert_eq!(r[id]["result"]["resultType"], "complete");
    }
    assert!(r["1"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("unknown part"));
}

#[test]
fn protocol_errors() {
    let (r, _) = run_on(
        &server(),
        &[
            modern(
                1,
                "tools/call",
                json!({"name": "no_such_tool", "arguments": {}}),
            ),
            modern(2, "tools/call", json!({"arguments": {}})),
            modern(3, "tools/call", json!({"name": "undo", "arguments": [1]})),
            modern(4, "resources/list", json!({})),
            // Missing required capability metadata.
            req(
                5,
                "tools/list",
                json!({"_meta": {"io.modelcontextprotocol/protocolVersion": MODERN_VERSION}}),
            ),
            // Unsupported version.
            req(
                6,
                "tools/list",
                json!({"_meta": {
                "io.modelcontextprotocol/protocolVersion": "1900-01-01",
                "io.modelcontextprotocol/clientCapabilities": {}}}),
            ),
            // No metadata and no handshake.
            req(7, "tools/list", json!({})),
        ],
    );
    assert_eq!(r["1"]["error"]["code"], -32602);
    assert!(r["1"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("no_such_tool"));
    assert_eq!(r["2"]["error"]["code"], -32602);
    assert_eq!(r["3"]["error"]["code"], -32602);
    assert_eq!(r["4"]["error"]["code"], -32601);
    assert_eq!(r["5"]["error"]["code"], -32602);
    assert_eq!(r["6"]["error"]["code"], -32022);
    assert_eq!(r["6"]["error"]["data"]["requested"], "1900-01-01");
    assert_eq!(r["6"]["error"]["data"]["supported"][0], MODERN_VERSION);
    assert_eq!(r["7"]["error"]["code"], -32602);
}

#[test]
fn malformed_input_gets_json_rpc_errors_and_the_loop_survives() {
    let out = Out::default();
    let input =
        "this is not json\n[1,2]\n42\n{\"jsonrpc\":\"2.0\",\"id\":true,\"method\":\"ping\"}\n\n";
    let s = server();
    s.serve(
        Cursor::new(format!("{input}{}\n", modern(9, "tools/list", json!({})))),
        out.clone(),
    )
    .unwrap();
    let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines[0]["error"]["code"], -32700);
    assert_eq!(lines[0]["id"], Value::Null);
    assert_eq!(lines[1]["error"]["code"], -32600); // batch
    assert_eq!(lines[2]["error"]["code"], -32600); // not an object
    assert_eq!(lines[3]["error"]["code"], -32600); // bad id type
    assert_eq!(lines[4]["id"], 9);
    assert!(lines[4]["result"]["tools"].is_array());
}

#[test]
fn legacy_handshake_and_calls() {
    let (r, _) = run_on(
        &server(),
        &[
            // Before initialize: refused with a hint.
            req(1, "tools/list", json!({})),
            req(
                2,
                "initialize",
                json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "old", "version": "1"}}),
            ),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            req(3, "tools/list", json!({})),
            req(
                4,
                "tools/call",
                json!({"name": "get_scene_info", "arguments": {}}),
            ),
            req(5, "ping", json!({})),
        ],
    );
    assert_eq!(r["1"]["error"]["code"], -32602);
    assert!(r["1"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("initialize"));
    let init = &r["2"]["result"];
    assert_eq!(init["protocolVersion"], "2025-06-18");
    assert!(init["capabilities"]["tools"].is_object());
    assert_eq!(init["serverInfo"]["name"], "openstage");
    assert!(init["instructions"].is_string());
    // Legacy results have no resultType.
    assert!(r["3"]["result"].get("resultType").is_none());
    assert_eq!(
        r["3"]["result"]["tools"].as_array().unwrap().len(),
        all_tools().len()
    );
    assert_eq!(r["4"]["result"]["isError"], false);
    assert!(r["4"]["result"].get("resultType").is_none());
    assert_eq!(r["5"]["result"], json!({}));
}

#[test]
fn initialize_negotiates_down_to_a_supported_version() {
    for (asked, expect) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-03-26", "2025-03-26"),
        ("2024-11-05", "2024-11-05"),
        ("2099-01-01", LEGACY_VERSIONS[0]),
        (MODERN_VERSION, LEGACY_VERSIONS[0]),
    ] {
        let (r, _) = run_on(
            &server(),
            &[req(
                1,
                "initialize",
                json!({"protocolVersion": asked, "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}}),
            )],
        );
        assert_eq!(r["1"]["result"]["protocolVersion"], expect, "asked {asked}");
    }
    let (r, _) = run_on(&server(), &[req(1, "initialize", json!({}))]);
    assert_eq!(r["1"]["error"]["code"], -32602);
}

#[test]
fn ping_in_both_eras() {
    let (r, _) = run_on(
        &server(),
        &[modern(1, "ping", json!({})), req(2, "ping", json!({}))],
    );
    assert_eq!(r["1"]["result"]["resultType"], "complete");
    assert!(r["2"]["result"].is_object());
}

#[test]
fn notifications_never_get_a_response() {
    let (r, raw) = run_on(
        &server(),
        &[
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 99}}),
            json!({"jsonrpc": "2.0", "method": "something/else"}),
        ],
    );
    assert!(r.is_empty() && raw.is_empty());
}

struct Slow;
impl ToolBackend for Slow {
    fn call_tool(&self, _name: &str, _args: Value) -> ToolOutput {
        std::thread::sleep(Duration::from_millis(400));
        ToolOutput::text("late")
    }
}

#[test]
fn cancelled_calls_are_not_answered_and_slow_calls_do_not_block_ping() {
    let s = McpServer::with_grace(Arc::new(Slow), "openstage", "t", Duration::from_secs(10));
    let (r, _) = run_on(
        &s,
        &[
            modern(
                1,
                "tools/call",
                json!({"name": "get_scene_info", "arguments": {}}),
            ),
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}}),
            modern(
                2,
                "tools/call",
                json!({"name": "get_scene_info", "arguments": {}}),
            ),
            modern(3, "ping", json!({})),
        ],
    );
    assert!(!r.contains_key("1"), "cancelled request must stay silent");
    assert_eq!(r["2"]["result"]["content"][0]["text"], "late");
    assert!(r.contains_key("3"));
}
