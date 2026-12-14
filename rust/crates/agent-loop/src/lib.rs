//! Agent loop: runs the conversation with the local model and sends its tool calls to the session's
//! gVisor sandbox through the dispatcher (MCP). It never runs model-written commands itself.

pub mod agent;
pub mod api;
pub mod ollama;
pub mod store;
pub mod ui;
