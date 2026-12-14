//! Single source of truth for the AI tools of OpenStage.
//!
//! * [`defs`]: every tool's name, description and JSON input schema, and the
//!   projections to MCP (`tools/list`) and OpenAI Responses (`tools`).
//! * [`result`]: [`ToolOutput`], one result shape that maps onto an MCP
//!   `tools/call` result (text + image content) and an OpenAI
//!   `function_call_output` item.
//! * [`host`]: the [`ToolHost`] trait the application implements for the tools
//!   that need app state (model info, renders, commands, load, export ...).
//! * [`dispatch`]: [`run_pure`] / [`run_state`] and the [`ToolBackend`] trait
//!   the front ends call.
//! * [`sources`], [`download`], [`net`], [`gltf_check`]: the pure tools that
//!   need no app state: search free model libraries, download any http(s)
//!   model with strict validation, import it into the user library.

pub mod config;
pub mod defs;
pub mod dispatch;
pub mod download;
pub mod gltf_check;
pub mod host;
pub mod net;
pub mod result;
pub mod safe_name;
pub mod sources;

#[doc(hidden)]
pub mod testing {
    pub use crate::gltf_check::fixtures;
    pub use crate::net::testserver;
}

pub use config::{ToolConfig, POLY_PIZZA_KEY_ENV};
pub use defs::{
    all_tools, find_tool, mcp_tools, openai_tools, ToolAnnotations, ToolDef, ToolKind, INSTRUCTIONS,
};
pub use dispatch::{
    call_with_host, parse_args, run_pure, run_state, HostBackend, PureOutcome, ToolBackend,
    DEFAULT_VIEWS,
};
pub use host::*;
pub use net::{HttpClient, HttpLimits};
pub use result::{Content, ToolOutput};
