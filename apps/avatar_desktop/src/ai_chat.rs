//! The assistant's conversations and the tool-calling turn that extends one.
//!
//! * **One conversation per model.** [`AiChat`] holds the conversation of the
//!   model on screen, keyed by [`model_key`] (catalog or library asset id, file
//!   path, generated mesh). Switching models saves the current conversation
//!   and loads the other model's ([`AiChat::switch_to`]). [`ChatStore`] keeps
//!   them in `user_data/chats`, one small JSON file per model; text only, no
//!   images, no tokens.
//! * **A turn** ([`start_turn`]) runs on a worker thread: it sends the history
//!   and the tools (`ai_tools::openai_tools()`) to ChatGPT and executes the
//!   model's function calls. Pure tools (search, download, import) run on the
//!   worker; state tools are queued to the UI thread ([`StateCall`]) because
//!   only it may touch the app.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_tools::{find_tool, run_pure, HttpClient, ToolConfig, ToolKind, ToolOutput};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

// ── Messages ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
}

impl MessageRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiMessage {
    pub role: MessageRole,
    #[serde(rename = "text")]
    pub content: String,
}

/// Longest conversation kept per model, and longest single message.
const MAX_MESSAGES: usize = 200;
const MAX_MESSAGE_CHARS: usize = 20_000;

fn clamp_messages(messages: &mut Vec<AiMessage>) {
    if messages.len() > MAX_MESSAGES {
        messages.drain(..messages.len() - MAX_MESSAGES);
    }
    for m in messages {
        if m.content.chars().count() > MAX_MESSAGE_CHARS {
            m.content = m.content.chars().take(MAX_MESSAGE_CHARS).collect();
        }
    }
}

// ── Which model a conversation belongs to ──────────────────────────────────────

/// The identity of the model on screen, as a stable key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelId<'a> {
    /// Built-in or library asset.
    Asset(&'a str),
    File(&'a Path),
    Generated,
    None,
}

/// Key of a model's conversation: `asset:<id>`, `file:<normalised path>`,
/// `generated`, `none`.
pub fn model_key(id: &ModelId<'_>) -> String {
    match id {
        ModelId::Asset(id) => format!("asset:{id}"),
        ModelId::File(path) => {
            // One file, one conversation, however the path was spelt.
            let text = path.to_string_lossy().replace('\\', "/");
            format!("file:{}", text.to_lowercase())
        }
        ModelId::Generated => "generated".into(),
        ModelId::None => "none".into(),
    }
}

// ── Persistence ────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct ChatFile {
    version: u32,
    key: String,
    label: String,
    messages: Vec<AiMessage>,
}

/// Conversations on disk: `<dir>/<name>.json`, one per model key.
#[derive(Debug, Clone)]
pub struct ChatStore {
    dir: PathBuf,
}

fn fnv1a(text: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

impl ChatStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// A readable, collision-proof file name for `key`.
    fn path_for(&self, key: &str) -> PathBuf {
        let stem: String = key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .take(40)
            .collect();
        self.dir.join(format!("{stem}_{:016x}.json", fnv1a(key)))
    }

    /// The saved conversation (empty when there is none or it is unreadable).
    pub fn load(&self, key: &str) -> Vec<AiMessage> {
        let Ok(text) = std::fs::read_to_string(self.path_for(key)) else {
            return Vec::new();
        };
        match serde_json::from_str::<ChatFile>(&text) {
            Ok(file) if file.key == key => {
                let mut messages = file.messages;
                clamp_messages(&mut messages);
                messages
            }
            _ => Vec::new(),
        }
    }

    /// Save (atomically); an empty conversation removes the file.
    pub fn save(&self, key: &str, label: &str, messages: &[AiMessage]) -> std::io::Result<()> {
        let path = self.path_for(key);
        if messages.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        std::fs::create_dir_all(&self.dir)?;
        let mut messages = messages.to_vec();
        clamp_messages(&mut messages);
        let file = ChatFile {
            version: 1,
            key: key.to_string(),
            label: label.to_string(),
            messages,
        };
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&file)?)?;
        std::fs::rename(&tmp, &path)
    }

    pub fn clear(&self, key: &str) {
        let _ = std::fs::remove_file(self.path_for(key));
    }
}

// ── Chat state ─────────────────────────────────────────────────────────────────

/// The conversation of the model on screen.
#[derive(Default)]
pub struct AiChat {
    /// [`model_key`] of the model this conversation belongs to.
    pub key: String,
    /// Name shown in the panel header.
    pub label: String,
    pub messages: Vec<AiMessage>,
    pub is_loading: bool,
    pub last_error: Option<String>,
    /// What the running turn is doing right now ("Rendering views…").
    pub activity: String,
}

impl AiChat {
    /// Make the conversation the one of model `key`. Saves the current one
    /// first and loads the other's. A running turn pins the conversation (it
    /// is switched when the turn ends). Returns true when it switched.
    pub fn switch_to(&mut self, store: &ChatStore, key: &str, label: &str) -> bool {
        if self.key == key {
            self.label = label.to_string();
            return false;
        }
        if self.is_loading {
            return false;
        }
        self.save(store);
        self.key = key.to_string();
        self.label = label.to_string();
        self.messages = store.load(key);
        self.last_error = None;
        self.activity.clear();
        true
    }

    /// Write the conversation to disk (text only).
    pub fn save(&self, store: &ChatStore) {
        if self.key.is_empty() {
            return;
        }
        if let Err(e) = store.save(&self.key, &self.label, &self.messages) {
            tracing::warn!(error = %e, key = %self.key, "could not save the chat");
        }
    }

    pub fn push(&mut self, role: MessageRole, content: impl Into<String>) {
        self.messages.push(AiMessage {
            role,
            content: content.into(),
        });
        clamp_messages(&mut self.messages);
    }

    /// Forget this model's conversation (and its file).
    pub fn clear(&mut self, store: &ChatStore) {
        self.messages.clear();
        self.last_error = None;
        self.activity.clear();
        store.clear(&self.key);
    }
}

// ── The tool-calling turn ──────────────────────────────────────────────────────

/// At most this many requests per turn (a render, an edit and a check is
/// three; segmenting and animating a model may take a dozen).
pub const MAX_TOOL_STEPS: usize = 24;

/// A state tool the worker wants run on the UI thread.
pub struct StateCall {
    pub name: String,
    pub args: Value,
    pub reply: SyncSender<ToolOutput>,
}

/// Shared between the worker and the UI.
#[derive(Default)]
pub struct TurnShared {
    /// What the worker is doing now.
    pub activity: String,
    /// `Ok(text)` or a message for the user, once the turn is over.
    pub outcome: Option<Result<TurnResult, TurnFailure>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnResult {
    pub text: String,
    pub tool_calls: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFailure {
    pub message: String,
    pub cancelled: bool,
}

/// A running turn, owned by the UI thread.
pub struct TurnHandle {
    pub cancel: chatgpt::CancelToken,
    pub shared: Arc<Mutex<TurnShared>>,
    pub calls: Receiver<StateCall>,
}

/// User-facing text for a ChatGPT error.
pub fn describe_error(error: &chatgpt::Error) -> String {
    if error.is_usage_limit() {
        format!("{error} You've reached your ChatGPT plan's usage limit; see Manage usage.")
    } else if error.needs_sign_in() {
        format!("{error} Use \"Continue with ChatGPT\" to sign in again.")
    } else if error.tools_unsupported() {
        format!(
            "{error}. This sign-in does not allow tools, so the assistant cannot edit the \
             model; the OpenStage MCP server still works from Claude Code or Codex."
        )
    } else {
        error.to_string()
    }
}

/// Short present-tense description of a call for the chat ("Rendering views…").
pub fn describe_call(name: &str) -> String {
    match name {
        "get_scene_info" => "Looking at the scene…".into(),
        "list_parts" => "Reading the parts…".into(),
        "render_views" => "Rendering views of the model…".into(),
        "list_commands" => "Reading the command list…".into(),
        "run_commands" => "Applying edits…".into(),
        "load_model" => "Loading a model…".into(),
        "list_library" => "Looking through the library…".into(),
        "play_clip" => "Playing the clip…".into(),
        "stop_clip" => "Stopping playback…".into(),
        "export_glb" => "Exporting the model…".into(),
        "save_project" => "Saving the project…".into(),
        "undo" => "Undoing…".into(),
        "search_models" => "Searching for models…".into(),
        "download_model" => "Downloading a model…".into(),
        "import_model" => "Importing a model…".into(),
        other => format!("Running {other}…"),
    }
}

/// How long the worker waits for the UI thread to run a state call.
const STATE_CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// Run one function call: pure tools here, state tools on the UI thread via
/// `state`. The result is the call's `output` for the model; a failure is
/// text starting with `Error:` so the model can read it and react.
pub fn execute_call(
    cfg: &ToolConfig,
    http: &HttpClient,
    call: &chatgpt::FunctionCall,
    state: &mut dyn FnMut(&str, Value) -> ToolOutput,
) -> Value {
    let output = run_tool(cfg, http, &call.name, &call.arguments, state);
    if output.is_error {
        Value::String(format!("Error: {}", output.text_content()))
    } else {
        output.to_openai_output()
    }
}

fn run_tool(
    cfg: &ToolConfig,
    http: &HttpClient,
    name: &str,
    arguments: &str,
    state: &mut dyn FnMut(&str, Value) -> ToolOutput,
) -> ToolOutput {
    let Some(tool) = find_tool(name) else {
        return ToolOutput::error(format!("Unknown tool: {name}"));
    };
    let args: Value = if arguments.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str(arguments) {
            Ok(v) => v,
            Err(e) => return ToolOutput::error(format!("The arguments were not valid JSON: {e}")),
        }
    };
    match tool.kind {
        ToolKind::State => state(name, args),
        ToolKind::Pure => match run_pure(cfg, http, name, args) {
            None => ToolOutput::error(format!("Unknown tool: {name}")),
            Some(outcome) => match outcome.load.clone() {
                None => outcome.output,
                Some(req) => {
                    let loaded = state("load_model", json!({ "library_id": req.library_id }));
                    outcome.merge_load(loaded)
                }
            },
        },
    }
}

/// Start a turn on a worker thread. `history` ends with the user's message.
#[allow(clippy::too_many_arguments)]
pub fn start_turn(
    client: Arc<chatgpt::ChatGpt>,
    model: String,
    instructions: String,
    history: &[AiMessage],
    cfg: ToolConfig,
    ctx: egui::Context,
) -> TurnHandle {
    let history: Vec<chatgpt::ChatMessage> = history
        .iter()
        .map(|m| match m.role {
            MessageRole::User => chatgpt::ChatMessage::user(m.content.clone()),
            MessageRole::Assistant => chatgpt::ChatMessage::assistant(m.content.clone()),
        })
        .collect();
    let cancel = chatgpt::CancelToken::new();
    let shared = Arc::new(Mutex::new(TurnShared::default()));
    let (tx, rx) = mpsc::sync_channel::<StateCall>(8);
    let handle = TurnHandle {
        cancel: cancel.clone(),
        shared: shared.clone(),
        calls: rx,
    };
    std::thread::spawn(move || {
        let http = HttpClient::new(cfg.http.clone());
        let tools = ai_tools::openai_tools();
        let set_activity = |text: String| {
            shared.lock().unwrap_or_else(|p| p.into_inner()).activity = text;
            ctx.request_repaint();
        };
        let mut state = |name: &str, args: Value| -> ToolOutput {
            let (reply_tx, reply_rx) = mpsc::sync_channel::<ToolOutput>(1);
            let call = StateCall {
                name: name.to_string(),
                args,
                reply: reply_tx,
            };
            if tx.send(call).is_err() {
                return ToolOutput::error("The editor is closing.");
            }
            ctx.request_repaint();
            let mut waited = Duration::ZERO;
            let step = Duration::from_millis(100);
            loop {
                match reply_rx.recv_timeout(step) {
                    Ok(out) => return out,
                    Err(RecvTimeoutError::Disconnected) => {
                        return ToolOutput::error("The editor did not run the tool.")
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        waited += step;
                        if cancel.is_cancelled() {
                            return ToolOutput::error("Cancelled by the user.");
                        }
                        if waited >= STATE_CALL_TIMEOUT {
                            return ToolOutput::error("The editor took too long to run the tool.");
                        }
                    }
                }
            }
        };
        let mut exec = |call: &chatgpt::FunctionCall| -> Value {
            set_activity(describe_call(&call.name));
            let out = execute_call(&cfg, &http, call, &mut state);
            set_activity("Thinking…".into());
            out
        };
        let result = client.respond_with_tools(
            &model,
            &instructions,
            &history,
            &[],
            &tools,
            MAX_TOOL_STEPS,
            &mut |_| {},
            &mut exec,
            Some(&cancel),
        );
        let outcome = match result {
            Ok(run) => Ok(TurnResult {
                text: run.text,
                tool_calls: run.tool_calls,
            }),
            Err(chatgpt::Error::Cancelled) => Err(TurnFailure {
                message: "Stopped.".into(),
                cancelled: true,
            }),
            Err(chatgpt::Error::ToolStepLimit(n)) => Err(TurnFailure {
                message: format!(
                    "The assistant stopped after {n} tool steps without finishing. Edits it \
                     already made are still applied (use Undo); ask it to continue."
                ),
                cancelled: false,
            }),
            Err(e) => Err(TurnFailure {
                message: describe_error(&e),
                cancelled: false,
            }),
        };
        {
            let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
            s.activity.clear();
            s.outcome = Some(outcome);
        }
        ctx.request_repaint();
    });
    handle
}

// ── One-shot request (mesh generation) ─────────────────────────────────────────

/// Shared slot for a background one-shot response.
pub type PendingSlot = Arc<Mutex<Option<Result<String, String>>>>;

/// Run one plain request (no tools) on a background thread. `images_png` are
/// attached to the last user message. The outcome lands in `result`.
pub fn send_oneshot(
    client: Arc<chatgpt::ChatGpt>,
    model: String,
    instructions: String,
    messages: Vec<AiMessage>,
    result: PendingSlot,
    ctx: egui::Context,
) {
    std::thread::spawn(move || {
        let history: Vec<chatgpt::ChatMessage> = messages
            .iter()
            .map(|m| match m.role {
                MessageRole::User => chatgpt::ChatMessage::user(m.content.clone()),
                MessageRole::Assistant => chatgpt::ChatMessage::assistant(m.content.clone()),
            })
            .collect();
        let outcome = client
            .respond(&model, &instructions, &history, &[])
            .map_err(|e| describe_error(&e));
        *result.lock().unwrap_or_else(|p| p.into_inner()) = Some(outcome);
        ctx.request_repaint();
    });
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "openstage_chat_{name}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn msg(role: MessageRole, text: &str) -> AiMessage {
        AiMessage {
            role,
            content: text.into(),
        }
    }

    #[test]
    fn keys_identify_models() {
        assert_eq!(
            model_key(&ModelId::Asset("body_duck_001")),
            "asset:body_duck_001"
        );
        assert_eq!(model_key(&ModelId::Generated), "generated");
        assert_eq!(model_key(&ModelId::None), "none");
        // Spelling of a path does not matter.
        assert_eq!(
            model_key(&ModelId::File(Path::new("C:\\Models\\Hero.glb"))),
            model_key(&ModelId::File(Path::new("c:/models/hero.GLB")))
        );
        assert_ne!(
            model_key(&ModelId::File(Path::new("a.glb"))),
            model_key(&ModelId::File(Path::new("b.glb")))
        );
    }

    #[test]
    fn each_model_has_its_own_conversation_that_survives_switching() {
        let dir = temp_dir("switch");
        let store = ChatStore::new(&dir);
        let mut chat = AiChat::default();
        assert!(chat.switch_to(&store, "asset:duck", "Duck"));
        chat.push(MessageRole::User, "make it quack");
        chat.push(MessageRole::Assistant, "Done.");
        assert!(!chat.switch_to(&store, "asset:duck", "Duck"), "same model");

        assert!(chat.switch_to(&store, "asset:heli", "Helicopter"));
        assert!(chat.messages.is_empty(), "a new model starts empty");
        assert_eq!(chat.label, "Helicopter");
        chat.push(MessageRole::User, "spin the rotor");

        assert!(chat.switch_to(&store, "asset:duck", "Duck"));
        assert_eq!(
            chat.messages,
            vec![
                msg(MessageRole::User, "make it quack"),
                msg(MessageRole::Assistant, "Done.")
            ]
        );
        assert!(chat.switch_to(&store, "asset:heli", "Helicopter"));
        assert_eq!(
            chat.messages,
            vec![msg(MessageRole::User, "spin the rotor")]
        );
    }

    #[test]
    fn conversations_persist_across_restarts_as_text_only() {
        let dir = temp_dir("persist");
        {
            let store = ChatStore::new(&dir);
            let mut chat = AiChat::default();
            chat.switch_to(&store, "file:c:/models/hero.glb", "hero");
            chat.push(MessageRole::User, "Hello wörld 🙂");
            chat.push(MessageRole::Assistant, "Hi");
            chat.save(&store);
        }
        // A new process: new store and chat objects.
        let store = ChatStore::new(&dir);
        let mut chat = AiChat::default();
        chat.switch_to(&store, "file:c:/models/hero.glb", "hero");
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[0].content, "Hello wörld 🙂");
        // Nothing but role and text is stored.
        let file = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let value: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        assert_eq!(
            value["messages"][0],
            json!({"role": "user", "text": "Hello wörld 🙂"})
        );
        let text = value.to_string().to_lowercase();
        for banned in ["token", "image", "base64", "bearer"] {
            assert!(!text.contains(banned), "{banned}");
        }
    }

    #[test]
    fn clearing_removes_the_conversation_for_good() {
        let dir = temp_dir("clear");
        let store = ChatStore::new(&dir);
        let mut chat = AiChat::default();
        chat.switch_to(&store, "asset:duck", "Duck");
        chat.push(MessageRole::User, "hi");
        chat.save(&store);
        chat.switch_to(&store, "asset:heli", "Heli");
        chat.push(MessageRole::User, "other");
        chat.save(&store);

        chat.switch_to(&store, "asset:duck", "Duck");
        chat.clear(&store);
        assert!(chat.messages.is_empty());
        assert!(store.load("asset:duck").is_empty());
        // The other model's chat is untouched.
        assert_eq!(store.load("asset:heli").len(), 1);
    }

    #[test]
    fn a_running_turn_pins_the_conversation() {
        let dir = temp_dir("pin");
        let store = ChatStore::new(&dir);
        let mut chat = AiChat::default();
        chat.switch_to(&store, "asset:duck", "Duck");
        chat.is_loading = true;
        assert!(!chat.switch_to(&store, "asset:heli", "Heli"));
        assert_eq!(chat.key, "asset:duck");
        chat.is_loading = false;
        assert!(chat.switch_to(&store, "asset:heli", "Heli"));
    }

    #[test]
    fn damaged_files_and_other_keys_give_an_empty_chat() {
        let dir = temp_dir("damaged");
        let store = ChatStore::new(&dir);
        store
            .save("asset:a", "A", &[msg(MessageRole::User, "x")])
            .unwrap();
        // Truncate the file.
        let file = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::write(&file, "{ not json").unwrap();
        assert!(store.load("asset:a").is_empty());
        assert!(store.load("asset:unknown").is_empty());
    }

    #[test]
    fn long_conversations_are_trimmed() {
        let dir = temp_dir("trim");
        let store = ChatStore::new(&dir);
        let many: Vec<AiMessage> = (0..300)
            .map(|i| msg(MessageRole::User, &format!("m{i}")))
            .collect();
        store.save("asset:a", "A", &many).unwrap();
        let loaded = store.load("asset:a");
        assert_eq!(loaded.len(), MAX_MESSAGES);
        assert_eq!(loaded.last().unwrap().content, "m299");
    }

    // ── Tool execution ───────────────────────────────────────────────────────

    fn call(name: &str, args: &str) -> chatgpt::FunctionCall {
        chatgpt::FunctionCall {
            call_id: "c1".into(),
            name: name.into(),
            arguments: args.into(),
        }
    }

    fn cfg() -> (ToolConfig, HttpClient) {
        let cfg = ToolConfig::new(temp_dir("cfg"));
        let http = HttpClient::new(cfg.http.clone());
        (cfg, http)
    }

    #[test]
    fn state_tools_go_to_the_ui_thread_and_errors_are_readable() {
        let (cfg, http) = cfg();
        let mut seen = Vec::new();
        let mut state = |name: &str, args: Value| {
            seen.push((name.to_string(), args));
            ToolOutput::json(json!({"loaded": false}))
        };
        let out = execute_call(&cfg, &http, &call("get_scene_info", ""), &mut state);
        assert!(out.as_str().unwrap().contains("loaded"));
        assert_eq!(seen[0].0, "get_scene_info");
        assert_eq!(seen[0].1, json!({}));

        // A failing state tool: the model sees `Error: ...`.
        let mut failing = |_: &str, _: Value| ToolOutput::error("nothing loaded");
        let out = execute_call(&cfg, &http, &call("list_parts", "{}"), &mut failing);
        assert_eq!(out, json!("Error: nothing loaded"));

        // Images come back as parts.
        let mut images = |_: &str, _: Value| ToolOutput::text("view").image_png(&[1, 2, 3]);
        let out = execute_call(&cfg, &http, &call("render_views", "{}"), &mut images);
        assert_eq!(out[1]["type"], "input_image");
    }

    #[test]
    fn bad_tools_and_bad_arguments_are_errors_for_the_model_not_panics() {
        let (cfg, http) = cfg();
        let mut never = |_: &str, _: Value| -> ToolOutput { panic!("must not run") };
        let out = execute_call(&cfg, &http, &call("format_disk", "{}"), &mut never);
        assert!(out.as_str().unwrap().starts_with("Error: Unknown tool"));
        let out = execute_call(&cfg, &http, &call("undo", "{not json"), &mut never);
        assert!(out.as_str().unwrap().contains("not valid JSON"));
        // Pure tool argument errors are reported by the tool itself.
        let out = execute_call(&cfg, &http, &call("download_model", "{}"), &mut never);
        assert!(out.as_str().unwrap().starts_with("Error:"));
    }

    #[test]
    fn a_pure_download_with_load_asks_the_ui_thread_to_load_it() {
        let (mut cfg, _) = cfg();
        cfg.http.allow_private_network = true;
        let http = HttpClient::new(cfg.http.clone());
        let server = ai_tools::testing::testserver::TestServer::start();
        server.route(
            "/duck.glb",
            ai_tools::testing::testserver::Resp::ok(ai_tools::testing::fixtures::glb()),
        );
        let mut loads = Vec::new();
        let mut state = |name: &str, args: Value| {
            loads.push((name.to_string(), args));
            ToolOutput::json(json!({"loaded": true, "name": "Duck"}))
        };
        let url = format!("{}/duck.glb", server.base);
        let args = json!({"url": url, "name": "Test Duck", "load": true}).to_string();
        let out = execute_call(&cfg, &http, &call("download_model", &args), &mut state);
        let text = out.as_str().expect("text result");
        assert!(text.contains("Opened in the editor"), "{text}");
        assert_eq!(loads.len(), 1);
        assert_eq!(loads[0].0, "load_model");
        assert!(loads[0].1["library_id"]
            .as_str()
            .unwrap()
            .starts_with("lib_"));
    }
}
