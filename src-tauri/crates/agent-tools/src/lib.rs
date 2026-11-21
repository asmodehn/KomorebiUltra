//! Small, standalone MCP server for the ACP agent.
//!
//! It must not depend on the Tauri process: Goose spawns it as a child, talks
//! JSON-RPC 2.0 over stdin/stdout, and kills it with the session.

pub mod server;
pub mod window;

pub use server::handle;
pub use window::FocusedWindow;
