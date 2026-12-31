//! Agent adapters for reading/writing native configuration formats.

mod claude;
mod codex;
mod codex_toml;
mod config_adapter;
mod copilot;
mod cursor;
pub(crate) mod json_config;
pub(crate) mod shared_skills;
#[cfg(test)]
mod tests_common;
pub mod traits;
pub(crate) mod utils;

pub use claude::ClaudeAdapter;
pub use codex::{enable_codex_skills_flag, CodexAdapter};
pub use config_adapter::ConfigAdapter;
pub use copilot::{copilot_mcp_config_path, CopilotAdapter};
pub use cursor::CursorAdapter;
pub use json_config::copilot_server_entry;
pub use traits::{AgentAdapter, FieldSupport, MirrorOptions};
pub use utils::write_private_file;
