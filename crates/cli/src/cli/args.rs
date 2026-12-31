//! Arguments of the commands that have many.

use std::path::PathBuf;

use clap::{ArgAction, Args};

use super::{CreateSkillMethod, OutputFormat, Platform, SyncEndpoint};

/// Arguments of `create-skill`.
#[derive(Debug, Args)]
pub struct CreateSkillArgs {
    /// Name or topic for the skill.
    #[arg(required_unless_present = "template")]
    pub name: Option<String>,
    /// Detailed description of what the skill should do (optional with --template).
    #[arg(long, required_unless_present = "template")]
    pub description: Option<String>,
    /// Creation method: github, llm, or both (empirical is not implemented yet).
    #[arg(long, default_value = "both", value_enum, conflicts_with = "template")]
    pub method: CreateSkillMethod,
    /// Scaffold from a built-in template without network or LLM access; `list` prints them.
    #[arg(long, value_name = "NAME")]
    pub template: Option<String>,
    /// CLI the skill is written and validated for (with --template).
    #[arg(long, value_enum, default_value_t = Platform::Claude, requires = "template")]
    pub target: Platform,
    /// Directory to create the skill in. Defaults to the --target CLI's
    /// skill root with --template, otherwise to the installed client's
    /// (Claude preferred).
    #[arg(long)]
    pub target_dir: Option<PathBuf>,
    /// Project directory for context analysis.
    #[arg(long, conflicts_with = "template")]
    pub project_dir: Option<PathBuf>,
    /// Preview without creating files.
    #[arg(long)]
    pub dry_run: bool,
    /// Output format: text or json.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments of `setup`.
#[derive(Debug, Args)]
pub struct SetupArgs {
    /// Client to set up for (claude, codex, copilot, cursor, both for claude and codex, or all). If not specified, prompts interactively.
    #[arg(long)]
    pub client: Option<String>,
    /// Binary installation directory. If not specified, uses default or prompts.
    #[arg(long)]
    pub bin_dir: Option<PathBuf>,
    /// Reinstall/reconfigure existing setup.
    #[arg(long)]
    pub reinstall: bool,
    /// Uninstall skrills configuration (removes the MCP registration).
    #[arg(long)]
    pub uninstall: bool,
    /// Add installation for an additional client (preserves existing setup).
    #[arg(long)]
    pub add: bool,
    /// Skip confirmation prompts (non-interactive mode).
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// Also sync skills to universal ~/.agents/skills directory for cross-agent reuse.
    #[arg(long)]
    pub universal: bool,
    /// Source directory for mirroring skills (default: ~/.claude).
    #[arg(long)]
    pub mirror_source: Option<PathBuf>,
    /// With --universal, also copy marketplace skills (uninstalled plugins).
    #[arg(long, env = "SKRILLS_INCLUDE_MARKETPLACE", default_value_t = false)]
    pub include_marketplace: bool,
}

/// Arguments of `recommend-skills-smart`.
#[derive(Debug, Args)]
pub struct RecommendSkillsSmartArgs {
    /// Optional skill URI for relationship-based recommendations.
    #[arg(long)]
    pub uri: Option<String>,
    /// Optional prompt text for semantic matching.
    #[arg(long)]
    pub prompt: Option<String>,
    /// Project directory for context analysis.
    #[arg(long)]
    pub project_dir: Option<PathBuf>,
    /// Maximum recommendations to return.
    #[arg(long, default_value = "10")]
    pub limit: usize,
    /// Include usage pattern analysis.
    #[arg(long, default_value_t = true, value_parser = clap::builder::BoolishValueParser::new(), action = ArgAction::Set)]
    pub include_usage: bool,
    /// Include project context analysis.
    #[arg(long, default_value_t = true, value_parser = clap::builder::BoolishValueParser::new(), action = ArgAction::Set)]
    pub include_context: bool,
    /// Auto-persist analytics to cache after building.
    /// Can also be enabled via SKRILLS_AUTO_PERSIST=1 environment variable.
    #[arg(long)]
    pub auto_persist: bool,
    /// Output format: text or json.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
    /// Skills directory to include (default: all discovered skills).
    #[arg(long = "skill-dir", value_name = "DIR")]
    pub skill_dirs: Vec<PathBuf>,
}

/// Arguments of `outdated`.
#[derive(Debug, Args)]
pub struct OutdatedArgs {
    /// Output format: text or json.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments of `sync-all`.
#[derive(Debug, Clone, Args)]
pub struct SyncAllArgs {
    /// Source CLI: claude, codex, copilot, cursor, or an adapter name from
    /// `~/.skrills/adapters`.
    #[arg(long, default_value_t = SyncEndpoint::Builtin(Platform::Claude))]
    pub from: SyncEndpoint,
    /// Target CLI: claude, codex, copilot, cursor, or an adapter name from
    /// `~/.skrills/adapters`. If omitted, syncs to every other built-in
    /// CLI; configured adapters are synced only when named here.
    #[arg(long)]
    pub to: Option<SyncEndpoint>,
    /// Preview changes without writing.
    #[arg(long)]
    pub dry_run: bool,
    /// Do not overwrite existing commands on target side.
    #[arg(long, default_value_t = false)]
    pub skip_existing_commands: bool,
    /// Include marketplace content (uninstalled plugins).
    #[arg(long, env = "SKRILLS_INCLUDE_MARKETPLACE", default_value_t = false)]
    pub include_marketplace: bool,
    /// Exclude plugins by name (comma-separated). Skills and assets from
    /// these plugins will not be synced to the target.
    #[arg(long, value_delimiter = ',', env = "SKRILLS_EXCLUDE_PLUGINS")]
    pub exclude_plugins: Vec<String>,
    /// Validate the source skills for the strictest target before
    /// syncing. Any error aborts every target, with nothing written.
    #[arg(long)]
    pub validate: bool,
    /// Fix the source skills first (add missing frontmatter), then
    /// validate as --validate does. With --dry-run, nothing is rewritten.
    #[arg(long)]
    pub autofix: bool,
    /// Keep files from older plugin versions and superseded skill copies
    /// in the target. By default sync overwrites with the latest cached
    /// version and removes what that version no longer ships.
    #[arg(long)]
    pub keep_versions: bool,
    /// Show a diff for each new or changed item and ask whether to write
    /// it; only accepted items are written, and a rejected change leaves
    /// the target's copy alone. Needs a terminal. With --dry-run nothing
    /// is written, so nothing is asked.
    #[arg(long)]
    pub interactive: bool,
}
