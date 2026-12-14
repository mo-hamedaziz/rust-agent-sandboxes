//! Dispatcher: gives each agent session its own gVisor sandbox and carries tool calls to it.
//!
//! - Control side (port 8081): the agent loop creates sessions and calls tools over MCP.
//! - Sandbox side (port 8080): each sandbox's relay long-polls for its session's calls and posts
//!   results.
//!
//! Both sides authenticate with projected service-account tokens (audience `agent-dispatcher`),
//! checked through TokenReview.

pub mod api;
pub mod auth;
pub mod client;
pub mod mcp;
pub mod profiles;
pub mod sandboxes;
pub mod sessions;
pub mod tls;
