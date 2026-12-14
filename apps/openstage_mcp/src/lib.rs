//! OpenStage MCP server: protocol layer ([`mcp`]) and the backend that mixes
//! local pure tools with the running app ([`remote`]).

pub mod mcp;
pub mod remote;

pub use mcp::{McpServer, LEGACY_VERSIONS, MODERN_VERSION};
pub use remote::{RemoteBackend, RemoteOptions};
