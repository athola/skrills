//! Cross-agent configuration sync for skrills.
//!
//! Syncs commands, skills, MCP servers, preferences, hooks, agents,
//! and instructions between Claude Code, Codex, Copilot, Cursor, and any
//! tool described by a custom adapter file (`~/.skrills/adapters/<name>.toml`,
//! see [`SyncEndpoint`]) using a pluggable adapter architecture.
//!
//! Includes validation to ensure skills are compatible with their
//! target CLI before syncing.
//!
//! # Examples
//!
//! ```
//! use skrills_sync::{
//!     AgentAdapter, Command, FieldSupport, McpServer, Preferences, Result, SyncOrchestrator,
//!     SyncParams, WriteReport,
//! };
//! use std::collections::HashMap;
//! use std::path::PathBuf;
//!
//! #[derive(Default)]
//! struct MemoryAdapter {
//!     name: &'static str,
//! }
//!
//! impl AgentAdapter for MemoryAdapter {
//!     fn name(&self) -> &str {
//!         self.name
//!     }
//!
//!     fn config_root(&self) -> PathBuf {
//!         PathBuf::new()
//!     }
//!
//!     fn read_support(&self) -> FieldSupport {
//!         FieldSupport {
//!             commands: true,
//!             mcp_servers: true,
//!             preferences: true,
//!             skills: true,
//!             hooks: false,
//!             agents: false,
//!             instructions: false,
//!             plugin_assets: false,
//!         }
//!     }
//!
//!     fn write_support(&self) -> FieldSupport {
//!         self.read_support()
//!     }
//!
//!     fn read_commands(&self, _include_marketplace: bool) -> Result<Vec<Command>> {
//!         Ok(Vec::new())
//!     }
//!
//!     fn read_mcp_servers(&self) -> Result<HashMap<String, McpServer>> {
//!         Ok(HashMap::new())
//!     }
//!
//!     fn read_preferences(&self) -> Result<Preferences> {
//!         Ok(Preferences::default())
//!     }
//!
//!     fn read_skills(&self) -> Result<Vec<Command>> {
//!         Ok(Vec::new())
//!     }
//!
//!     fn write_commands(&self, commands: &[Command]) -> Result<WriteReport> {
//!         Ok(WriteReport {
//!             written: commands.len(),
//!             ..WriteReport::default()
//!         })
//!     }
//!
//!     fn write_mcp_servers(
//!         &self,
//!         servers: &HashMap<String, McpServer>,
//!     ) -> Result<WriteReport> {
//!         Ok(WriteReport {
//!             written: servers.len(),
//!             ..WriteReport::default()
//!         })
//!     }
//!
//!     fn write_preferences(&self, _prefs: &Preferences) -> Result<WriteReport> {
//!         Ok(WriteReport::default())
//!     }
//!
//!     fn write_skills(&self, skills: &[Command]) -> Result<WriteReport> {
//!         Ok(WriteReport {
//!             written: skills.len(),
//!             ..WriteReport::default()
//!         })
//!     }
//!
//!     fn read_hooks(&self) -> Result<Vec<Command>> {
//!         Ok(Vec::new())
//!     }
//!
//!     fn read_agents(&self) -> Result<Vec<Command>> {
//!         Ok(Vec::new())
//!     }
//!
//!     fn write_hooks(&self, _hooks: &[Command]) -> Result<WriteReport> {
//!         Ok(WriteReport::default())
//!     }
//!
//!     fn write_agents(&self, _agents: &[Command]) -> Result<WriteReport> {
//!         Ok(WriteReport::default())
//!     }
//!
//!     fn read_instructions(&self) -> Result<Vec<Command>> {
//!         Ok(Vec::new())
//!     }
//!
//!     fn write_instructions(&self, _instructions: &[Command]) -> Result<WriteReport> {
//!         Ok(WriteReport::default())
//!     }
//! }
//!
//! let orchestrator =
//!     SyncOrchestrator::new(MemoryAdapter { name: "source" }, MemoryAdapter { name: "target" });
//! let report = orchestrator
//!     .sync(&SyncParams {
//!         dry_run: true,
//!         ..Default::default()
//!     })
//!     .unwrap();
//! assert!(report.success);
//! ```

#![deny(unsafe_code)]

pub type Error = anyhow::Error;
pub type Result<T> = std::result::Result<T, Error>;

pub mod adapter_config;
pub mod adapters;
pub mod agents_md;
pub mod common;
pub(crate) mod conflict;
pub mod decision;
pub mod endpoint;
pub mod error;
pub(crate) mod interactive;
pub mod kill_switch_marker;
pub mod models;
pub mod orchestrator;
pub mod platform;
pub mod platform_routing;
pub mod redact;
pub mod report;
pub mod snapshot;
pub mod text_diff;
pub mod validation;
pub mod write_session;

pub use agents_md::{
    mirror_source_root, sync_agents, sync_agents_only_from_claude, MirrorReport,
    AGENTS_AGENT_SECTION_END, AGENTS_AGENT_SECTION_START, AGENTS_SECTION_END, AGENTS_SECTION_START,
    AGENTS_TEXT,
};
pub use decision::{
    ChangeKind, ConflictSides, Decision, DecisionScope, ItemChange, ItemDecider, ItemKind,
};
pub use error::SyncError;
pub use skrills_snapshot::KillSwitch;

pub use adapter_config::{
    adapters_dir, load_adapter, load_adapter_files, AdapterConfig, AdapterFile, ConfigProblem,
    McpLocation,
};
pub use adapters::{
    copilot_mcp_config_path, copilot_server_entry, write_private_file, AgentAdapter, ClaudeAdapter,
    CodexAdapter, ConfigAdapter, CopilotAdapter, CursorAdapter, FieldSupport, MirrorOptions,
};
pub use common::{
    Artifact, Command, CommonConfig, ContentFormat, McpServer, PluginAsset, Preferences,
};
pub use endpoint::SyncEndpoint;
pub use models::transform_model;
pub use orchestrator::{
    create_adapter, create_endpoint_adapter, create_endpoint_source_adapter, create_source_adapter,
    excluded_plugins, sync_between, sync_between_endpoints, sync_between_endpoints_with_decider,
    sync_between_with_decider, sync_claude_skills_to_codex, SyncOrchestrator, SyncParams,
};
pub use platform::{Platform, UnknownPlatform};
pub use platform_routing::{skill_delivery, skill_delivery_for, SkillDelivery};
pub use report::{SkipReason, SyncReport, WriteReport};
pub use validation::{
    apply_autofix_to_skill, skill_is_codex_compatible, skill_is_copilot_compatible,
    validate_skill_for_sync, validate_skills_for_sync, SkillValidationResult,
    SyncValidationOptions, ValidationReport,
};
