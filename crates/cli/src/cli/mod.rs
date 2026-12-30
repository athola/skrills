use clap::{ArgAction, Parser, Subcommand};
use std::path::PathBuf;

mod enums;
mod registry;

pub use enums::{
    AgentBackend, CertAction, CreateSkillMethod, DependencyDirection, OutputFormat, Platform,
    SyncEndpoint, ValidationTarget,
};
pub use registry::{InstallArgs, PublishArgs, SearchMarketplaceArgs};

/// Command-line interface for the `skrills` application.
#[derive(Debug, Parser)]
#[command(
    name = "skrills",
    about = "Skills support engine for Claude Code and Codex CLI",
    version
)]
pub struct Cli {
    /// Offline mode: research and GitHub search serve cached results, and
    /// LLM skill generation and subagent HTTP backends are refused. Same as
    /// setting `SKRILLS_OFFLINE=1`.
    #[arg(long, global = true)]
    pub offline: bool,
    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// Parses a number in `0.0..=1.0`. `NaN` and out-of-range values are
/// refused rather than clamped: `-t 5` used to return every skill.
fn parse_unit_interval(raw: &str) -> Result<f64, String> {
    let value: f64 = raw.parse().map_err(|e| format!("{e}"))?;
    if (0.0..=1.0).contains(&value) {
        Ok(value)
    } else {
        Err(format!("{raw} is not between 0.0 and 1.0"))
    }
}

/// Available `skrills` commands.
#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Runs as an MCP server over stdio (default) or HTTP.
    Serve {
        /// Additional skill directories (repeatable).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Cache TTL for skill discovery in milliseconds (overrides `SKRILLS_CACHE_TTL_MS`).
        #[arg(long, value_name = "MILLIS", env = "SKRILLS_CACHE_TTL_MS")]
        cache_ttl_ms: Option<u64>,
        /// Dumps raw MCP initialize traffic (stdin/stdout) as hex+UTF8 for debugging.
        #[arg(long, env = "SKRILLS_TRACE_WIRE", default_value_t = false)]
        trace_wire: bool,
        #[cfg(feature = "watch")]
        /// Watches filesystem for changes and invalidates caches immediately.
        #[arg(long, default_value_t = false)]
        watch: bool,
        /// Bind address for HTTP transport (e.g., "0.0.0.0:3000" or "127.0.0.1:8080").
        /// When specified, serves MCP over HTTP instead of stdio.
        /// Requires the `http-transport` feature (enabled by default).
        #[arg(long, value_name = "BIND_ADDR", env = "SKRILLS_HTTP")]
        http: Option<String>,

        // --- Phase 2 Security Options ---
        /// Bearer token for HTTP authentication. Validates `Authorization: Bearer <token>`.
        /// If not specified, auth is disabled (Phase 1 behavior). Prefer
        /// `SKRILLS_AUTH_TOKEN` or `auth_token` in ~/.skrills/config.toml: a
        /// token on the command line is visible to other users through `ps`.
        #[arg(
            long,
            value_name = "TOKEN",
            env = "SKRILLS_AUTH_TOKEN",
            hide_env_values = true
        )]
        auth_token: Option<String>,
        /// Path to TLS certificate file (PEM format). Requires --tls-key.
        #[arg(
            long,
            value_name = "PATH",
            env = "SKRILLS_TLS_CERT",
            requires = "tls_key"
        )]
        tls_cert: Option<std::path::PathBuf>,
        /// Path to TLS private key file (PEM format). Requires --tls-cert.
        #[arg(
            long,
            value_name = "PATH",
            env = "SKRILLS_TLS_KEY",
            requires = "tls_cert"
        )]
        tls_key: Option<std::path::PathBuf>,
        /// Comma-separated list of allowed CORS origins (e.g., `http://localhost:3000,https://app.example.com`).
        /// Default: no CORS (server-to-server only).
        #[arg(
            long,
            value_name = "ORIGINS",
            env = "SKRILLS_CORS_ORIGINS",
            value_delimiter = ','
        )]
        cors_origins: Vec<String>,
        /// Extra `Host` values the server accepts, on top of localhost,
        /// 127.0.0.1 and ::1. Needed when clients address the server by any
        /// other name: Host validation blocks DNS-rebinding attacks and rejects
        /// the rest. Each entry is a bare authority (`host` or `host:port`).
        #[arg(
            long,
            value_name = "HOSTS",
            env = "SKRILLS_ALLOWED_HOSTS",
            value_delimiter = ','
        )]
        allowed_hosts: Vec<String>,
        /// Auto-generate self-signed TLS certificate for development.
        /// Stores certificate in ~/.skrills/tls/. Overrides --tls-cert and --tls-key.
        #[arg(long, env = "SKRILLS_TLS_AUTO")]
        tls_auto: bool,

        /// List all available MCP tools and exit.
        #[arg(long, default_value_t = false)]
        list_tools: bool,

        /// Automatically open the dashboard in the default browser after starting
        /// the HTTP server. Requires `--http` because there is no browser endpoint
        /// to open in stdio-only mode.
        #[arg(long, default_value_t = false, requires = "http")]
        open: bool,
    },
    /// Mirrors Claude assets (skills, agents, commands, MCP prefs) into Codex defaults and refreshes AGENTS.md.
    Mirror {
        /// Perform dry run (no file writes for commands/prefs; skills still hashed but not copied).
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// Do not overwrite existing prompts under ~/.codex/prompts (only add new ones).
        #[arg(long, default_value_t = false)]
        skip_existing_commands: bool,
        /// Include marketplace content (uninstalled plugins).
        #[arg(long, env = "SKRILLS_INCLUDE_MARKETPLACE", default_value_t = false)]
        include_marketplace: bool,
    },
    /// Runs a discovered agent by name with `codex exec`, sandboxed to the
    /// working directory (`--sandbox workspace-write`).
    Agent {
        /// Agent name or unique substring to launch.
        #[arg(required = true)]
        agent: String,
        /// Additional agent directories (repeatable).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Only print the resolved command without executing it.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// Run Codex with no sandbox and no approvals
        /// (`--dangerously-bypass-approvals-and-sandbox`). Only for agent
        /// files you trust, in an environment that is sandboxed already.
        #[arg(long, default_value_t = false)]
        dangerously_bypass_sandbox: bool,
        /// Kill the agent after this many seconds (0 = no limit).
        #[arg(long, value_name = "SECONDS", default_value_t = 1800)]
        timeout: u64,
    },
    /// Launches an agent with multi-CLI backend routing.
    ///
    /// Tries the primary backend first and falls back to alternatives if
    /// the primary is unavailable. Supports claude, codex, and auto-detect.
    MultiCliAgent {
        /// Agent name or unique substring to launch.
        #[arg(required = true)]
        agent: String,
        /// Primary backend: auto, claude, or codex (default: auto).
        #[arg(long, value_enum, default_value_t = AgentBackend::Auto)]
        backend: AgentBackend,
        /// Additional skill directories (repeatable).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Only print the resolved command without executing it.
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// Codex backend only: run with no sandbox and no approvals
        /// (`--dangerously-bypass-approvals-and-sandbox`). Refused when the
        /// Claude backend is selected.
        #[arg(long, default_value_t = false)]
        dangerously_bypass_sandbox: bool,
        /// Kill the agent after this many seconds (0 = no limit).
        #[arg(long, value_name = "SECONDS", default_value_t = 1800)]
        timeout: u64,
    },
    /// Generates `<available_skills>` section in AGENTS.md for non-MCP agents.
    SyncAgents {
        /// Optional path to AGENTS.md (default: `./AGENTS.md`).
        #[arg(long)]
        path: Option<PathBuf>,
        /// Additional skill directories (repeatable).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
    },
    /// Copies skills from `~/.claude` into `~/.agents/skills`, where Codex loads user skills.
    #[command(alias = "sync-from-claude")]
    Sync {
        /// Include marketplace content (uninstalled plugins).
        #[arg(long, env = "SKRILLS_INCLUDE_MARKETPLACE", default_value_t = false)]
        include_marketplace: bool,
    },
    /// Syncs slash commands between AI CLI tools (Claude, Codex, Copilot, Cursor).
    SyncCommands {
        /// Source CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`.
        #[arg(long, default_value_t = SyncEndpoint::Builtin(Platform::Claude))]
        from: SyncEndpoint,
        /// Target CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`. If not specified, defaults to codex (for claude source) or claude (for others).
        #[arg(long)]
        to: Option<SyncEndpoint>,
        /// Preview changes without writing.
        #[arg(long)]
        dry_run: bool,
        /// Do not overwrite existing commands on target side.
        #[arg(long, default_value_t = false)]
        skip_existing_commands: bool,
        /// Include marketplace content (uninstalled plugins).
        #[arg(long, env = "SKRILLS_INCLUDE_MARKETPLACE", default_value_t = false)]
        include_marketplace: bool,
    },
    /// Syncs MCP server configurations between AI CLI tools.
    SyncMcpServers {
        /// Source CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`.
        #[arg(long, default_value_t = SyncEndpoint::Builtin(Platform::Claude))]
        from: SyncEndpoint,
        /// Target CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`.
        #[arg(long)]
        to: Option<SyncEndpoint>,
        /// Preview changes without writing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Syncs preferences between AI CLI tools.
    SyncPreferences {
        /// Source CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`.
        #[arg(long, default_value_t = SyncEndpoint::Builtin(Platform::Claude))]
        from: SyncEndpoint,
        /// Target CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`.
        #[arg(long)]
        to: Option<SyncEndpoint>,
        /// Preview changes without writing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Syncs all configurations (commands, MCP servers, preferences, skills).
    SyncAll {
        /// Source CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`.
        #[arg(long, default_value_t = SyncEndpoint::Builtin(Platform::Claude))]
        from: SyncEndpoint,
        /// Target CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`. If omitted, syncs to every other built-in
        /// CLI; configured adapters are synced only when named here.
        #[arg(long)]
        to: Option<SyncEndpoint>,
        /// Preview changes without writing.
        #[arg(long)]
        dry_run: bool,
        /// Do not overwrite existing commands on target side.
        #[arg(long, default_value_t = false)]
        skip_existing_commands: bool,
        /// Include marketplace content (uninstalled plugins).
        #[arg(long, env = "SKRILLS_INCLUDE_MARKETPLACE", default_value_t = false)]
        include_marketplace: bool,
        /// Exclude plugins by name (comma-separated). Skills and assets from
        /// these plugins will not be synced to the target.
        #[arg(long, value_delimiter = ',', env = "SKRILLS_EXCLUDE_PLUGINS")]
        exclude_plugins: Vec<String>,
        /// Validate the source skills for the strictest target before
        /// syncing. Any error aborts every target, with nothing written.
        #[arg(long)]
        validate: bool,
        /// Fix the source skills first (add missing frontmatter), then
        /// validate as --validate does. With --dry-run, nothing is rewritten.
        #[arg(long)]
        autofix: bool,
        /// Keep files from older plugin versions and superseded skill copies
        /// in the target. By default sync overwrites with the latest cached
        /// version and removes what that version no longer ships.
        #[arg(long)]
        keep_versions: bool,
        /// Show a diff for each new or changed item and ask whether to write
        /// it; only accepted items are written, and a rejected change leaves
        /// the target's copy alone. Needs a terminal. With --dry-run nothing
        /// is written, so nothing is asked.
        #[arg(long)]
        interactive: bool,
    },
    /// Shows sync status and configuration differences.
    SyncStatus {
        /// Source CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`.
        #[arg(long, default_value_t = SyncEndpoint::Builtin(Platform::Claude))]
        from: SyncEndpoint,
        /// Target CLI: claude, codex, copilot, cursor, or an adapter name from
        /// `~/.skrills/adapters`.
        #[arg(long)]
        to: Option<SyncEndpoint>,
    },
    /// Restores the files a sync or `prune --apply` changed from its
    /// snapshot in `~/.skrills/snapshots` (default: the most recent one).
    SyncRollback {
        /// List snapshots, newest first, instead of restoring one.
        #[arg(long, conflicts_with = "snapshot")]
        list: bool,
        /// Snapshot name from `--list` (default: the most recent).
        snapshot: Option<String>,
        /// Also restore files changed since the sync, discarding those
        /// changes. Without it they are kept and listed.
        #[arg(long, conflicts_with = "list")]
        force: bool,
    },
    /// Diagnoses the Codex MCP registration of this server and the custom
    /// adapter files in `~/.skrills/adapters`; exits non-zero on a problem.
    Doctor,
    /// Validates skills for Claude Code, Codex CLI and Copilot CLI compatibility.
    Validate {
        /// Skills directory to validate (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Validation target: claude, codex, copilot, both (claude and codex), or all.
        #[arg(long, value_enum, default_value = "both")]
        target: ValidationTarget,
        /// Automatically fix validation issues (add frontmatter). Skills that a
        /// plugin owns are reported, not changed.
        #[arg(long)]
        autofix: bool,
        /// Create backup files before autofix.
        #[arg(long)]
        backup: bool,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// Only show skills with errors.
        #[arg(long)]
        errors_only: bool,
        #[cfg(feature = "watch")]
        /// Watch skill directories for changes and auto-revalidate.
        #[arg(long, default_value_t = false)]
        watch: bool,
        #[cfg(feature = "watch")]
        /// Debounce interval in milliseconds for watch mode.
        #[arg(long, default_value_t = 300)]
        debounce_ms: u64,
    },
    /// Analyzes skills for token usage, dependencies, and optimization suggestions.
    Analyze {
        /// Skills directory to analyze (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// Only show skills exceeding this token count.
        #[arg(long)]
        min_tokens: Option<usize>,
        /// Include optimization suggestions.
        #[arg(long, default_value_t = true, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = clap::builder::BoolishValueParser::new(), action = ArgAction::Set)]
        suggestions: bool,
    },
    /// Shows aggregate statistics about discovered skills.
    Metrics {
        /// Skills directory to include (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// Include validation summary (slower).
        #[arg(long)]
        include_validation: bool,
    },
    /// Recommends related skills based on dependency relationships.
    Recommend {
        /// Skill URI to get recommendations for.
        #[arg(required = true)]
        uri: String,
        /// Skills directory to include (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// Maximum number of recommendations.
        #[arg(long, default_value = "10")]
        limit: usize,
        /// Include quality scores in recommendations.
        #[arg(long, default_value_t = true, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = clap::builder::BoolishValueParser::new(), action = ArgAction::Set)]
        include_quality: bool,
    },
    /// Resolve dependencies or dependents for a skill URI.
    ResolveDependencies {
        /// Skill URI to resolve.
        #[arg(required = true)]
        uri: String,
        /// Skills directory to include (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Direction to traverse: dependencies or dependents.
        #[arg(long, value_enum, default_value = "dependencies")]
        direction: DependencyDirection,
        /// Include transitive relationships.
        #[arg(long, default_value_t = true, value_parser = clap::builder::BoolishValueParser::new(), action = ArgAction::Set)]
        transitive: bool,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Smart skill recommendations using dependencies, usage patterns, and project context.
    RecommendSkillsSmart {
        /// Optional skill URI for relationship-based recommendations.
        #[arg(long)]
        uri: Option<String>,
        /// Optional prompt text for semantic matching.
        #[arg(long)]
        prompt: Option<String>,
        /// Project directory for context analysis.
        #[arg(long)]
        project_dir: Option<PathBuf>,
        /// Maximum recommendations to return.
        #[arg(long, default_value = "10")]
        limit: usize,
        /// Include usage pattern analysis.
        #[arg(long, default_value_t = true, value_parser = clap::builder::BoolishValueParser::new(), action = ArgAction::Set)]
        include_usage: bool,
        /// Include project context analysis.
        #[arg(long, default_value_t = true, value_parser = clap::builder::BoolishValueParser::new(), action = ArgAction::Set)]
        include_context: bool,
        /// Auto-persist analytics to cache after building.
        /// Can also be enabled via SKRILLS_AUTO_PERSIST=1 environment variable.
        #[arg(long)]
        auto_persist: bool,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// Skills directory to include (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
    },
    /// Analyze project context for recommendations.
    AnalyzeProjectContext {
        /// Project directory to analyze (defaults to cwd).
        #[arg(long)]
        project_dir: Option<PathBuf>,
        /// Include git commit keyword analysis.
        #[arg(long, default_value_t = true, value_parser = clap::builder::BoolishValueParser::new(), action = ArgAction::Set)]
        include_git: bool,
        /// Number of recent commits to analyze.
        #[arg(long, default_value = "50")]
        commit_limit: usize,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Suggest new skills to create based on project context.
    #[command(alias = "suggest-skills")]
    SuggestNewSkills {
        /// Project directory for context analysis.
        #[arg(long)]
        project_dir: Option<PathBuf>,
        /// Specific areas to focus on (repeatable).
        #[arg(long = "focus-area")]
        focus_areas: Vec<String>,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// Skills directory to include (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
    },
    /// Create a new skill via GitHub search, LLM generation, or both.
    CreateSkill {
        /// Name or topic for the skill.
        #[arg(required_unless_present = "template")]
        name: Option<String>,
        /// Detailed description of what the skill should do (optional with --template).
        #[arg(long, required_unless_present = "template")]
        description: Option<String>,
        /// Creation method: github, llm, or both (empirical is not implemented yet).
        #[arg(long, default_value = "both", value_enum, conflicts_with = "template")]
        method: CreateSkillMethod,
        /// Scaffold from a built-in template without network or LLM access; `list` prints them.
        #[arg(long, value_name = "NAME")]
        template: Option<String>,
        /// CLI the skill is written and validated for (with --template).
        #[arg(long, value_enum, default_value_t = Platform::Claude, requires = "template")]
        target: Platform,
        /// Directory to create the skill in. Defaults to the --target CLI's
        /// skill root with --template, otherwise to the installed client's
        /// (Claude preferred).
        #[arg(long)]
        target_dir: Option<PathBuf>,
        /// Project directory for context analysis.
        #[arg(long, conflicts_with = "template")]
        project_dir: Option<PathBuf>,
        /// Preview without creating files.
        #[arg(long)]
        dry_run: bool,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Search GitHub for existing SKILL.md files.
    SearchSkillsGithub {
        /// Search query for skills.
        #[arg(required = true)]
        query: String,
        /// Maximum results to return.
        #[arg(long, default_value = "10")]
        limit: usize,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Fuzzy search installed skills by name or description.
    SearchSkills {
        /// Search query for skills.
        #[arg(required = true)]
        query: String,
        /// Similarity threshold (0.0-1.0, lower = more results).
        #[arg(long, short = 't', default_value = "0.3", value_parser = parse_unit_interval)]
        threshold: f64,
        /// Maximum results to return.
        #[arg(long, short = 'l', default_value = "10")]
        limit: usize,
        /// Also search descriptions, not just names.
        #[arg(long, default_value_t = true, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = clap::builder::BoolishValueParser::new(), action = ArgAction::Set)]
        include_description: bool,
        /// Skills directory to search (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Export usage analytics to a file for persistence or backup.
    ExportAnalytics {
        /// Output file path (defaults to ~/.skrills/analytics_cache.json).
        #[arg(long)]
        output: Option<PathBuf>,
        /// Rebuild analytics from session data even if cache exists.
        #[arg(long)]
        force_rebuild: bool,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Import usage analytics from a previously exported file.
    ImportAnalytics {
        /// Input file path (required).
        #[arg(required = true)]
        input: PathBuf,
        /// Overwrite existing cache file.
        #[arg(long)]
        overwrite: bool,
    },
    /// Interactive prompts that mirror Claude skills, agents, commands, MCP
    /// servers and preferences into Codex.
    Tui {
        /// Ignored: the TUI always mirrors from the Claude root. Kept so
        /// existing invocations still parse.
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
    },
    /// Real-time terminal dashboard for skills monitoring.
    Dashboard {
        /// Additional skill directories (repeatable).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
    },
    /// Compare a skill across Claude, Codex, Copilot, and Cursor to show differences.
    SkillDiff {
        /// Skill name to compare (e.g., "commit", "review-pr").
        #[arg(required = true)]
        name: String,
        /// Output format: text (unified diff with hunk headers) or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// Show context lines around differences.
        #[arg(long, short = 'C', default_value = "3")]
        context: usize,
    },
    /// Sets up skrills for Claude Code, Codex, Copilot, or Cursor (binary, MCP registration, directories).
    Setup {
        /// Client to set up for (claude, codex, copilot, cursor, both for claude and codex, or all). If not specified, prompts interactively.
        #[arg(long)]
        client: Option<String>,
        /// Binary installation directory. If not specified, uses default or prompts.
        #[arg(long)]
        bin_dir: Option<PathBuf>,
        /// Reinstall/reconfigure existing setup.
        #[arg(long)]
        reinstall: bool,
        /// Uninstall skrills configuration (removes the MCP registration).
        #[arg(long)]
        uninstall: bool,
        /// Add installation for an additional client (preserves existing setup).
        #[arg(long)]
        add: bool,
        /// Skip confirmation prompts (non-interactive mode).
        #[arg(long, short = 'y')]
        yes: bool,
        /// Also sync skills to universal ~/.agents/skills directory for cross-agent reuse.
        #[arg(long)]
        universal: bool,
        /// Source directory for mirroring skills (default: ~/.claude).
        #[arg(long)]
        mirror_source: Option<PathBuf>,
        /// With --universal, also copy marketplace skills (uninstalled plugins).
        #[arg(long, env = "SKRILLS_INCLUDE_MARKETPLACE", default_value_t = false)]
        include_marketplace: bool,
    },
    /// Mark a skill as deprecated with optional migration guidance.
    SkillDeprecate {
        /// Skill name to mark as deprecated.
        #[arg(required = true)]
        name: String,
        /// Deprecation message explaining why.
        #[arg(long)]
        message: Option<String>,
        /// Suggested replacement skill.
        #[arg(long)]
        replacement: Option<String>,
        /// Skills directory to search (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Revert a skill to a previous version.
    SkillRollback {
        /// Skill name to rollback.
        #[arg(required = true)]
        name: String,
        /// Specific version hash to rollback to (if not specified, shows available versions).
        #[arg(long)]
        version: Option<String>,
        /// Skills directory to search (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Not implemented yet: pulling skills from a remote source. Lists the
    /// commands to use instead.
    SyncPull {
        /// Remote source URL. Always refused, as remote sources are not implemented.
        #[arg(long)]
        source: Option<String>,
        /// Specific skill name to pull (if omitted, pulls all from source).
        #[arg(long)]
        skill: Option<String>,
        /// Target CLI to pull skills into.
        #[arg(long, value_enum, default_value_t = Platform::Claude)]
        target: Platform,
        /// Preview changes without applying.
        #[arg(long)]
        dry_run: bool,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// View skill execution statistics and performance metrics.
    ///
    /// Counts skill calls in the analytics cache. Slash commands and skills
    /// Codex reads through a shell are not in it; the dashboard counts those.
    SkillProfile {
        /// Skill name to profile (if omitted, shows overall stats).
        name: Option<String>,
        /// Time period in days to analyze.
        #[arg(long, default_value = "30")]
        period: u32,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Browse and search all available skills across configured sources.
    SkillCatalog {
        /// Search query to filter skills.
        #[arg(long)]
        search: Option<String>,
        /// Filter by source CLI.
        #[arg(long, value_enum)]
        source: Option<Platform>,
        /// Not implemented: skills carry no category, so passing it is an error.
        #[arg(long)]
        category: Option<String>,
        /// Maximum results to return.
        #[arg(long, default_value = "50")]
        limit: usize,
        /// Skills directory to include (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Validate skill files for git pre-commit hook integration.
    PreCommitValidate {
        /// Only validate staged files (auto-detects via git status).
        #[arg(long)]
        staged: bool,
        /// Validation target: claude, codex, copilot, or all.
        #[arg(long, value_enum, default_value = "all")]
        target: ValidationTarget,
        /// Skills directory to validate (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
    },
    /// Import a skill from a local file or directory.
    SkillImport {
        /// Local path: a SKILL.md, a directory holding one, or a markdown file.
        #[arg(required = true)]
        source: String,
        /// Target CLI to import skill into.
        #[arg(long, value_enum, default_value_t = Platform::Claude)]
        target: Platform,
        /// Force overwrite if skill already exists.
        #[arg(long)]
        force: bool,
        /// Preview import without writing files.
        #[arg(long)]
        dry_run: bool,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Search a community skill registry.
    ///
    /// A registry is an `index.json` that pins each skill to a commit and a
    /// content hash. A listing is not a safety check.
    SearchMarketplace(SearchMarketplaceArgs),
    /// Install or update a skill from a community registry.
    ///
    /// Shows every file first and asks. The files must match the registry's
    /// hash and pass validation. A folder that was edited, or did not come
    /// from the registry, is never replaced.
    Install(InstallArgs),
    /// List registry skills that have an update or were withdrawn.
    Outdated {
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Add a skill to a community registry's index.
    ///
    /// The skill must be pushed to a public GitHub repository. Writes the
    /// index file given by `--registry`; sharing it is a pull request.
    Publish(PublishArgs),
    /// Generate detailed usage reports for skills.
    ///
    /// Counts skill calls in the analytics cache. Slash commands and skills
    /// Codex reads through a shell are not in it; the dashboard counts those.
    SkillUsageReport {
        /// Time period in days to analyze.
        #[arg(long, default_value = "30")]
        period: u32,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// Output file path (if not specified, prints to stdout).
        #[arg(long)]
        output: Option<PathBuf>,
        /// Skills directory to include (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
    },
    /// Find skills that session history shows unused: --suggest lists them,
    /// --apply deletes them inside a snapshot that `sync-rollback` restores.
    #[command(group(clap::ArgGroup::new("mode").required(true).args(["suggest", "apply"])))]
    Prune {
        /// List stale skills and when each was last used; changes nothing.
        #[arg(long)]
        suggest: bool,
        /// Delete the stale skills after confirmation, after taking a snapshot
        /// that `sync-rollback` restores.
        #[arg(long)]
        apply: bool,
        /// A skill is stale when last used more than this many days ago, or never.
        #[arg(
            long,
            value_name = "DAYS",
            default_value_t = skrills_discovery::cleanup::DEFAULT_UNUSED_DAYS,
            value_parser = clap::value_parser!(u32).range(1..)
        )]
        older_than_days: u32,
        /// With --apply, skip the confirmation prompt (required without a terminal).
        // `conflicts_with = "suggest"` and not `requires = "apply"`, which let
        // `--suggest --yes` through; the mode group makes the two equivalent.
        #[arg(long, conflicts_with = "suggest")]
        yes: bool,
        /// With --apply, delete even when session history has a gap: it starts
        /// later than the --older-than-days cutoff, an installed CLI has none,
        /// or part of it cannot be read. "Never used" may then be wrong.
        #[arg(long, conflicts_with = "suggest")]
        ignore_short_history: bool,
        /// Skills directory to search (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Output format for --suggest: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text, conflicts_with = "apply")]
        format: OutputFormat,
    },
    /// Calculate quality scores for skills based on validation, completeness, and metrics.
    SkillScore {
        /// Skill name to score (if omitted, scores all discovered skills).
        name: Option<String>,
        /// Skills directory to include (default: all discovered skills).
        #[arg(long = "skill-dir", value_name = "DIR")]
        skill_dirs: Vec<PathBuf>,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
        /// Only show skills below this score threshold.
        #[arg(long)]
        below_threshold: Option<u8>,
    },
    /// Manage TLS certificates for HTTPS transport.
    #[command(subcommand)]
    Cert(CertAction),
    /// Run the cold-window real-time analysis surface (TUI library and browser).
    ///
    /// Continuously re-reads authoritative state on each tick, runs a
    /// 4-tier alert policy, ranks hints, and (with `--browser`)
    /// serves a Server-Sent Events dashboard at
    /// `http://127.0.0.1:<port>/dashboard`. Press Ctrl-C for graceful
    /// shutdown within the 2-second budget.
    #[cfg(feature = "http-transport")]
    ColdWindow(crate::cold_window_cli::ColdWindowArgs),
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    use skrills_test_utils::{env_guard, set_env_var, EnvVarGuard};
    use std::sync::MutexGuard;

    /// Every variable `serve` takes an argument from, unset, so a parse reads
    /// only the command line and what the test itself sets.
    struct NoServeEnv {
        // Restored before the lock is released.
        _vars: Vec<EnvVarGuard>,
        _lock: MutexGuard<'static, ()>,
    }

    fn no_serve_env() -> NoServeEnv {
        let lock = env_guard();
        let vars = [
            "SKRILLS_CACHE_TTL_MS",
            "SKRILLS_TRACE_WIRE",
            "SKRILLS_HTTP",
            "SKRILLS_AUTH_TOKEN",
            "SKRILLS_TLS_CERT",
            "SKRILLS_TLS_KEY",
            "SKRILLS_CORS_ORIGINS",
            "SKRILLS_ALLOWED_HOSTS",
            "SKRILLS_TLS_AUTO",
        ]
        .map(|name| set_env_var(name, None));
        NoServeEnv {
            _vars: vars.into(),
            _lock: lock,
        }
    }

    #[test]
    fn parse_defaults_to_serve_when_no_subcommand() {
        let cli = Cli::try_parse_from(["skrills"]).expect("default parse should succeed");
        assert!(cli.command.is_none());
    }

    #[test]
    fn parse_serve_arguments() {
        let _guard = no_serve_env();
        // Ensure env var is cleared so default (None) is used

        let cli = Cli::try_parse_from([
            "skrills",
            "serve",
            "--skill-dir",
            "/tmp/skills",
            "--cache-ttl-ms",
            "1500",
            "--trace-wire",
        ])
        .expect("serve args should parse");

        match cli.command {
            Some(Commands::Serve {
                skill_dirs,
                cache_ttl_ms,
                trace_wire,
                #[cfg(feature = "watch")]
                watch,
                http,
                list_tools,
                auth_token,
                tls_cert,
                tls_key,
                cors_origins,
                allowed_hosts: _,
                tls_auto,
                open,
            }) => {
                assert_eq!(skill_dirs, vec![PathBuf::from("/tmp/skills")]);
                assert_eq!(cache_ttl_ms, Some(1500));
                assert!(trace_wire);
                #[cfg(feature = "watch")]
                assert!(!watch);
                assert!(http.is_none());
                assert!(!list_tools);
                assert!(auth_token.is_none());
                assert!(tls_cert.is_none());
                assert!(tls_key.is_none());
                assert!(cors_origins.is_empty());
                assert!(!tls_auto);
                assert!(!open);
            }
            _ => unreachable!("expected Serve command"),
        }
    }

    #[test]
    fn parse_serve_with_security_arguments() {
        let _guard = no_serve_env();
        let cli = Cli::try_parse_from([
            "skrills",
            "serve",
            "--http",
            "127.0.0.1:3000",
            "--auth-token",
            "secret-token",
            "--tls-cert",
            "/path/to/cert.pem",
            "--tls-key",
            "/path/to/key.pem",
            "--cors-origins",
            "http://localhost:3000,https://app.example.com",
        ])
        .expect("serve with security args should parse");

        match cli.command {
            Some(Commands::Serve {
                http,
                auth_token,
                tls_cert,
                tls_key,
                cors_origins,
                ..
            }) => {
                assert_eq!(http, Some("127.0.0.1:3000".to_string()));
                assert_eq!(auth_token, Some("secret-token".to_string()));
                assert_eq!(tls_cert, Some(PathBuf::from("/path/to/cert.pem")));
                assert_eq!(tls_key, Some(PathBuf::from("/path/to/key.pem")));
                assert_eq!(
                    cors_origins,
                    vec![
                        "http://localhost:3000".to_string(),
                        "https://app.example.com".to_string()
                    ]
                );
            }
            _ => unreachable!("expected Serve command"),
        }
    }

    #[test]
    fn parse_serve_auth_token_from_env() {
        let _guard = no_serve_env();
        let _env = set_env_var("SKRILLS_AUTH_TOKEN", Some("env-secret-token"));

        let cli = Cli::try_parse_from(["skrills", "serve", "--http", "0.0.0.0:8080"])
            .expect("serve with env auth token should parse");

        match cli.command {
            Some(Commands::Serve { auth_token, .. }) => {
                assert_eq!(auth_token, Some("env-secret-token".to_string()));
            }
            _ => unreachable!("expected Serve command"),
        }
    }

    #[test]
    fn parse_serve_with_tls_auto() {
        let _guard = no_serve_env();
        let cli =
            Cli::try_parse_from(["skrills", "serve", "--http", "127.0.0.1:3000", "--tls-auto"])
                .expect("serve with tls-auto should parse");

        match cli.command {
            Some(Commands::Serve { tls_auto, .. }) => {
                assert!(tls_auto);
            }
            _ => unreachable!("expected Serve command"),
        }
    }

    #[test]
    fn parse_serve_tls_paths_from_env() {
        let _guard = no_serve_env();
        let _cert_env = set_env_var("SKRILLS_TLS_CERT", Some("/env/cert.pem"));
        let _key_env = set_env_var("SKRILLS_TLS_KEY", Some("/env/key.pem"));

        let cli = Cli::try_parse_from(["skrills", "serve", "--http", "0.0.0.0:8080"])
            .expect("serve with env TLS paths should parse");

        match cli.command {
            Some(Commands::Serve {
                tls_cert, tls_key, ..
            }) => {
                assert_eq!(tls_cert, Some(PathBuf::from("/env/cert.pem")));
                assert_eq!(tls_key, Some(PathBuf::from("/env/key.pem")));
            }
            _ => unreachable!("expected Serve command"),
        }
    }

    /// `--allowed-hosts` is how a client reaches the server under a name other
    /// than localhost, 127.0.0.1 or ::1 once `Host` is validated, so it must
    /// arrive from the flag and from the environment the config file writes.
    #[test]
    fn parse_serve_allowed_hosts_from_flag_and_env() {
        let _guard = no_serve_env();

        let cli = Cli::try_parse_from([
            "skrills",
            "serve",
            "--http",
            "0.0.0.0:8080",
            "--allowed-hosts",
            "skrills.internal:8080,10.0.0.5:8080",
        ])
        .expect("serve with --allowed-hosts should parse");
        match cli.command {
            Some(Commands::Serve { allowed_hosts, .. }) => assert_eq!(
                allowed_hosts,
                vec![
                    "skrills.internal:8080".to_string(),
                    "10.0.0.5:8080".to_string()
                ]
            ),
            _ => unreachable!("expected Serve command"),
        }

        let _hosts_env = set_env_var("SKRILLS_ALLOWED_HOSTS", Some("from.env:9000"));
        let cli = Cli::try_parse_from(["skrills", "serve", "--http", "0.0.0.0:8080"])
            .expect("serve with env allowed hosts should parse");
        match cli.command {
            Some(Commands::Serve { allowed_hosts, .. }) => {
                assert_eq!(allowed_hosts, vec!["from.env:9000".to_string()])
            }
            _ => unreachable!("expected Serve command"),
        }
    }

    #[test]
    fn parse_serve_cors_from_env() {
        let _guard = no_serve_env();
        let _cors_env = set_env_var(
            "SKRILLS_CORS_ORIGINS",
            Some("http://localhost:3000,https://example.com"),
        );

        let cli = Cli::try_parse_from(["skrills", "serve", "--http", "0.0.0.0:8080"])
            .expect("serve with env CORS should parse");

        match cli.command {
            Some(Commands::Serve { cors_origins, .. }) => {
                assert_eq!(
                    cors_origins,
                    vec![
                        "http://localhost:3000".to_string(),
                        "https://example.com".to_string()
                    ]
                );
            }
            _ => unreachable!("expected Serve command"),
        }
    }

    #[test]
    fn sync_uses_env_include_marketplace_default() {
        let _guard = env_guard();
        let _env = set_env_var("SKRILLS_INCLUDE_MARKETPLACE", Some("true"));

        let cli = Cli::try_parse_from(["skrills", "sync"]).expect("sync should parse with env");

        match cli.command {
            Some(Commands::Sync {
                include_marketplace,
            }) => assert!(include_marketplace),
            _ => unreachable!("expected Sync command"),
        }
    }

    #[test]
    fn offline_flag_parses_before_and_after_the_subcommand() {
        for argv in [
            ["skrills", "--offline", "validate"],
            ["skrills", "validate", "--offline"],
        ] {
            let cli = Cli::try_parse_from(argv).expect("--offline is global");
            assert!(cli.offline, "{argv:?}");
        }
        let cli = Cli::try_parse_from(["skrills", "validate"]).unwrap();
        assert!(!cli.offline);
    }

    #[test]
    fn sync_from_claude_alias_parses() {
        let _guard = env_guard();
        // Ensure env var is cleared so default is used
        let _env = set_env_var("SKRILLS_INCLUDE_MARKETPLACE", None);

        let cli = Cli::try_parse_from(["skrills", "sync-from-claude"]).expect("alias should parse");

        match cli.command {
            Some(Commands::Sync {
                include_marketplace,
            }) => assert!(!include_marketplace),
            _ => unreachable!("expected Sync command"),
        }
    }

    #[test]
    fn validate_rejects_invalid_target() {
        let _guard = env_guard();
        let err = Cli::try_parse_from(["skrills", "validate", "--target", "invalid"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::InvalidValue);
    }

    #[test]
    fn parse_resolve_dependencies_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "resolve-dependencies",
            "skill://skrills/codex/test-skill",
            "--direction",
            "dependents",
            "--transitive",
            "false",
            "--format",
            "json",
            "--skill-dir",
            "/tmp/skills",
        ])
        .expect("resolve-dependencies args should parse");

        match cli.command {
            Some(Commands::ResolveDependencies {
                uri,
                direction,
                transitive,
                format,
                skill_dirs,
            }) => {
                assert_eq!(uri, "skill://skrills/codex/test-skill");
                assert!(matches!(direction, DependencyDirection::Dependents));
                assert!(!transitive);
                assert_eq!(format, OutputFormat::Json);
                assert_eq!(skill_dirs, vec![PathBuf::from("/tmp/skills")]);
            }
            _ => unreachable!("expected ResolveDependencies command"),
        }
    }

    #[test]
    fn parse_recommend_skills_smart_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "recommend-skills-smart",
            "--uri",
            "skill://skrills/codex/test-skill",
            "--prompt",
            "testing workflow",
            "--project-dir",
            "/tmp/project",
            "--limit",
            "5",
            "--include-usage",
            "false",
            "--include-context",
            "true",
            "--format",
            "json",
            "--skill-dir",
            "/tmp/skills",
        ])
        .expect("recommend-skills-smart args should parse");

        match cli.command {
            Some(Commands::RecommendSkillsSmart {
                uri,
                prompt,
                project_dir,
                limit,
                include_usage,
                include_context,
                auto_persist,
                format,
                skill_dirs,
            }) => {
                assert_eq!(uri.as_deref(), Some("skill://skrills/codex/test-skill"));
                assert_eq!(prompt.as_deref(), Some("testing workflow"));
                assert_eq!(project_dir, Some(PathBuf::from("/tmp/project")));
                assert_eq!(limit, 5);
                assert!(!include_usage);
                assert!(include_context);
                assert!(!auto_persist); // Default is false
                assert_eq!(format, OutputFormat::Json);
                assert_eq!(skill_dirs, vec![PathBuf::from("/tmp/skills")]);
            }
            _ => unreachable!("expected RecommendSkillsSmart command"),
        }
    }

    #[test]
    fn parse_recommend_skills_smart_with_auto_persist() {
        let cli = Cli::try_parse_from([
            "skrills",
            "recommend-skills-smart",
            "--auto-persist",
            "--prompt",
            "test query",
        ])
        .expect("recommend-skills-smart with --auto-persist should parse");

        match cli.command {
            Some(Commands::RecommendSkillsSmart { auto_persist, .. }) => {
                assert!(auto_persist, "--auto-persist flag should be true");
            }
            _ => unreachable!("expected RecommendSkillsSmart command"),
        }
    }

    #[test]
    fn parse_analyze_project_context_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "analyze-project-context",
            "--project-dir",
            "/tmp/project",
            "--include-git",
            "false",
            "--commit-limit",
            "25",
            "--format",
            "json",
        ])
        .expect("analyze-project-context args should parse");

        match cli.command {
            Some(Commands::AnalyzeProjectContext {
                project_dir,
                include_git,
                commit_limit,
                format,
            }) => {
                assert_eq!(project_dir, Some(PathBuf::from("/tmp/project")));
                assert!(!include_git);
                assert_eq!(commit_limit, 25);
                assert_eq!(format, OutputFormat::Json);
            }
            _ => unreachable!("expected AnalyzeProjectContext command"),
        }
    }

    #[test]
    fn parse_suggest_new_skills_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "suggest-new-skills",
            "--project-dir",
            "/tmp/project",
            "--focus-area",
            "testing",
            "--focus-area",
            "deployment",
            "--format",
            "json",
            "--skill-dir",
            "/tmp/skills",
        ])
        .expect("suggest-new-skills args should parse");

        match cli.command {
            Some(Commands::SuggestNewSkills {
                project_dir,
                focus_areas,
                format,
                skill_dirs,
            }) => {
                assert_eq!(project_dir, Some(PathBuf::from("/tmp/project")));
                assert_eq!(
                    focus_areas,
                    vec!["testing".to_string(), "deployment".to_string()]
                );
                assert_eq!(format, OutputFormat::Json);
                assert_eq!(skill_dirs, vec![PathBuf::from("/tmp/skills")]);
            }
            _ => unreachable!("expected SuggestNewSkills command"),
        }
    }

    #[test]
    fn parse_create_skill_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "create-skill",
            "audit-skill",
            "--description",
            "Audit build outputs",
            "--method",
            "github",
            "--target-dir",
            "/tmp/skills",
            "--project-dir",
            "/tmp/project",
            "--dry-run",
            "--format",
            "json",
        ])
        .expect("create-skill args should parse");

        match cli.command {
            Some(Commands::CreateSkill {
                name,
                description,
                method,
                template: _,
                target: _,
                target_dir,
                project_dir,
                dry_run,
                format,
            }) => {
                assert_eq!(name.as_deref(), Some("audit-skill"));
                assert_eq!(description.as_deref(), Some("Audit build outputs"));
                assert!(matches!(method, CreateSkillMethod::Github));
                assert_eq!(target_dir, Some(PathBuf::from("/tmp/skills")));
                assert_eq!(project_dir, Some(PathBuf::from("/tmp/project")));
                assert!(dry_run);
                assert_eq!(format, OutputFormat::Json);
            }
            _ => unreachable!("expected CreateSkill command"),
        }
    }

    #[test]
    fn create_skill_template_needs_no_description_and_takes_a_target() {
        let cli = Cli::try_parse_from([
            "skrills",
            "create-skill",
            "audit-skill",
            "--template",
            "testing",
            "--target",
            "cursor",
        ])
        .expect("template parses without --description");

        match cli.command {
            Some(Commands::CreateSkill {
                template,
                target,
                description,
                ..
            }) => {
                assert_eq!(template.as_deref(), Some("testing"));
                assert_eq!(target, Platform::Cursor);
                assert_eq!(description, None);
            }
            _ => unreachable!("expected CreateSkill command"),
        }
    }

    #[test]
    fn create_skill_template_conflicts_with_method_and_project_dir() {
        for conflicting in [["--method", "llm"], ["--project-dir", "/tmp/project"]] {
            let mut args = vec!["skrills", "create-skill", "x", "--template", "testing"];
            args.extend(conflicting);
            assert!(Cli::try_parse_from(args).is_err(), "{conflicting:?}");
        }
    }

    #[test]
    fn create_skill_rejects_invalid_method() {
        let result = Cli::try_parse_from([
            "skrills",
            "create-skill",
            "audit-skill",
            "--description",
            "Audit build outputs",
            "--method",
            "invalid",
        ]);

        assert!(result.is_err());
    }

    #[test]
    fn parse_search_skills_github_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "search-skills-github",
            "testing skills",
            "--limit",
            "5",
            "--format",
            "json",
        ])
        .expect("search-skills-github args should parse");

        match cli.command {
            Some(Commands::SearchSkillsGithub {
                query,
                limit,
                format,
            }) => {
                assert_eq!(query, "testing skills");
                assert_eq!(limit, 5);
                assert_eq!(format, OutputFormat::Json);
            }
            _ => unreachable!("expected SearchSkillsGithub command"),
        }
    }

    #[test]
    fn unknown_flag_is_rejected() {
        let result = Cli::try_parse_from(["skrills", "--nonexistent"]);
        assert!(result.is_err(), "unknown global flag should be rejected");
    }

    #[test]
    fn unknown_subcommand_is_rejected() {
        let result = Cli::try_parse_from(["skrills", "frobnicate"]);
        assert!(result.is_err(), "unknown subcommand should be rejected");
    }

    #[test]
    fn parse_mirror_arguments() {
        let _guard = env_guard();
        let _env = set_env_var("SKRILLS_INCLUDE_MARKETPLACE", None);

        let cli = Cli::try_parse_from([
            "skrills",
            "mirror",
            "--dry-run",
            "--skip-existing-commands",
            "--include-marketplace",
        ])
        .expect("mirror args should parse");

        match cli.command {
            Some(Commands::Mirror {
                dry_run,
                skip_existing_commands,
                include_marketplace,
            }) => {
                assert!(dry_run);
                assert!(skip_existing_commands);
                assert!(include_marketplace);
            }
            _ => unreachable!("expected Mirror command"),
        }
    }

    #[test]
    fn parse_agent_requires_name() {
        let result = Cli::try_parse_from(["skrills", "agent"]);
        assert!(
            result.is_err(),
            "agent subcommand requires a positional name argument"
        );
    }

    #[test]
    fn parse_agent_with_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "agent",
            "my-agent",
            "--skill-dir",
            "/tmp/agent-skills",
            "--dry-run",
        ])
        .expect("agent args should parse");

        match cli.command {
            Some(Commands::Agent {
                dangerously_bypass_sandbox: false,
                timeout: 1800,
                agent,
                skill_dirs,
                dry_run,
            }) => {
                assert_eq!(agent, "my-agent");
                assert_eq!(skill_dirs, vec![PathBuf::from("/tmp/agent-skills")]);
                assert!(dry_run);
            }
            _ => unreachable!("expected Agent command"),
        }
    }

    #[test]
    fn parse_sync_all_arguments() {
        let _guard = env_guard();
        let _env = set_env_var("SKRILLS_INCLUDE_MARKETPLACE", None);
        let _env2 = set_env_var("SKRILLS_EXCLUDE_PLUGINS", None);

        let cli = Cli::try_parse_from([
            "skrills",
            "sync-all",
            "--from",
            "codex",
            "--to",
            "copilot",
            "--dry-run",
            "--skip-existing-commands",
            "--validate",
            "--autofix",
        ])
        .expect("sync-all args should parse");

        match cli.command {
            Some(Commands::SyncAll {
                from,
                to,
                dry_run,
                skip_existing_commands,
                include_marketplace,
                exclude_plugins,
                validate,
                autofix,
                keep_versions,
                interactive,
            }) => {
                assert!(!interactive);
                assert_eq!(from, SyncEndpoint::Builtin(Platform::Codex));
                assert_eq!(to, Some(SyncEndpoint::Builtin(Platform::Copilot)));
                assert!(dry_run);
                assert!(skip_existing_commands);
                assert!(!include_marketplace);
                assert!(exclude_plugins.is_empty());
                assert!(validate);
                assert!(autofix);
                assert!(!keep_versions);
            }
            _ => unreachable!("expected SyncAll command"),
        }
    }

    #[test]
    fn parse_sync_all_keep_versions() {
        let cli = Cli::try_parse_from(["skrills", "sync-all", "--to", "cursor", "--keep-versions"])
            .expect("--keep-versions should parse");
        match cli.command {
            Some(Commands::SyncAll { keep_versions, .. }) => assert!(keep_versions),
            _ => unreachable!("expected SyncAll command"),
        }
    }

    #[test]
    fn parse_sync_commands_defaults() {
        let cli = Cli::try_parse_from(["skrills", "sync-commands"])
            .expect("sync-commands with defaults should parse");

        match cli.command {
            Some(Commands::SyncCommands {
                from, to, dry_run, ..
            }) => {
                assert_eq!(from, SyncEndpoint::Builtin(Platform::Claude));
                assert!(to.is_none());
                assert!(!dry_run);
            }
            _ => unreachable!("expected SyncCommands command"),
        }
    }

    #[test]
    fn parse_doctor_subcommand() {
        let cli = Cli::try_parse_from(["skrills", "doctor"]).expect("doctor should parse");

        assert!(
            matches!(cli.command, Some(Commands::Doctor)),
            "expected Doctor command"
        );
    }

    #[test]
    fn parse_validate_all_flags() {
        let cli = Cli::try_parse_from([
            "skrills",
            "validate",
            "--skill-dir",
            "/tmp/s",
            "--target",
            "codex",
            "--autofix",
            "--backup",
            "--format",
            "json",
            "--errors-only",
        ])
        .expect("validate with all flags should parse");

        match cli.command {
            Some(Commands::Validate {
                skill_dirs,
                target,
                autofix,
                backup,
                format,
                errors_only,
                ..
            }) => {
                assert_eq!(skill_dirs, vec![PathBuf::from("/tmp/s")]);
                assert!(matches!(target, ValidationTarget::Codex));
                assert!(autofix);
                assert!(backup);
                assert_eq!(format, OutputFormat::Json);
                assert!(errors_only);
            }
            _ => unreachable!("expected Validate command"),
        }
    }

    #[test]
    fn parse_search_skills_with_short_flags() {
        let cli = Cli::try_parse_from([
            "skrills",
            "search-skills",
            "rust testing",
            "-t",
            "0.5",
            "-l",
            "3",
            "--format",
            "json",
        ])
        .expect("search-skills with short flags should parse");

        match cli.command {
            Some(Commands::SearchSkills {
                query,
                threshold,
                limit,
                format,
                ..
            }) => {
                assert_eq!(query, "rust testing");
                assert!((threshold - 0.5).abs() < f64::EPSILON);
                assert_eq!(limit, 3);
                assert_eq!(format, OutputFormat::Json);
            }
            _ => unreachable!("expected SearchSkills command"),
        }
    }

    #[test]
    fn parse_recommend_requires_uri() {
        let result = Cli::try_parse_from(["skrills", "recommend"]);
        assert!(
            result.is_err(),
            "recommend subcommand requires a positional URI"
        );
    }

    #[test]
    fn tls_cert_requires_tls_key() {
        let _guard = no_serve_env();

        let result = Cli::try_parse_from(["skrills", "serve", "--tls-cert", "/path/cert.pem"]);
        assert!(
            result.is_err(),
            "providing --tls-cert without --tls-key should fail"
        );
    }

    #[test]
    fn tls_key_requires_tls_cert() {
        let _guard = no_serve_env();

        let result = Cli::try_parse_from(["skrills", "serve", "--tls-key", "/path/key.pem"]);
        assert!(
            result.is_err(),
            "providing --tls-key without --tls-cert should fail"
        );
    }

    #[test]
    fn parse_cert_status_subcommand() {
        let cli = Cli::try_parse_from(["skrills", "cert", "status", "--format", "json"])
            .expect("cert status should parse");

        match cli.command {
            Some(Commands::Cert(CertAction::Status { format })) => {
                assert_eq!(format, OutputFormat::Json);
            }
            _ => unreachable!("expected Cert Status command"),
        }
    }

    #[test]
    fn parse_cert_renew_force() {
        let cli = Cli::try_parse_from(["skrills", "cert", "renew", "--force"])
            .expect("cert renew --force should parse");

        match cli.command {
            Some(Commands::Cert(CertAction::Renew { force })) => {
                assert!(force);
            }
            _ => unreachable!("expected Cert Renew command"),
        }
    }

    #[test]
    fn parse_setup_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "setup",
            "--client",
            "claude",
            "--bin-dir",
            "/usr/local/bin",
            "--reinstall",
            "--yes",
            "--universal",
        ])
        .expect("setup args should parse");

        match cli.command {
            Some(Commands::Setup {
                client,
                bin_dir,
                reinstall,
                uninstall,
                add,
                yes,
                universal,
                mirror_source,
                include_marketplace: _,
            }) => {
                assert_eq!(client.as_deref(), Some("claude"));
                assert_eq!(bin_dir, Some(PathBuf::from("/usr/local/bin")));
                assert!(reinstall);
                assert!(!uninstall);
                assert!(!add);
                assert!(yes);
                assert!(universal);
                assert!(mirror_source.is_none());
            }
            _ => unreachable!("expected Setup command"),
        }
    }

    /// Marketplace skills belong to plugins that are not installed, so
    /// `setup` copies them only when asked.
    #[test]
    fn setup_include_marketplace_is_opt_in() {
        let _guard = env_guard();
        let _env = set_env_var("SKRILLS_INCLUDE_MARKETPLACE", None);
        let parse = |args: &[&str]| match Cli::try_parse_from(args)
            .expect("setup args should parse")
            .command
        {
            Some(Commands::Setup {
                include_marketplace,
                ..
            }) => include_marketplace,
            _ => unreachable!("expected Setup command"),
        };

        assert!(!parse(&["skrills", "setup"]));
        assert!(parse(&["skrills", "setup", "--include-marketplace"]));
    }

    #[test]
    fn parse_skill_import_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "skill-import",
            "https://github.com/example/skill.git",
            "--target",
            "codex",
            "--force",
            "--dry-run",
            "--format",
            "json",
        ])
        .expect("skill-import args should parse");

        match cli.command {
            Some(Commands::SkillImport {
                source,
                target,
                force,
                dry_run,
                format,
            }) => {
                assert_eq!(source, "https://github.com/example/skill.git");
                assert!(matches!(target, Platform::Codex));
                assert!(force);
                assert!(dry_run);
                assert_eq!(format, OutputFormat::Json);
            }
            _ => unreachable!("expected SkillImport command"),
        }
    }

    #[test]
    fn parse_skill_diff_arguments() {
        let cli = Cli::try_parse_from([
            "skrills",
            "skill-diff",
            "commit",
            "--format",
            "json",
            "-C",
            "5",
        ])
        .expect("skill-diff args should parse");

        match cli.command {
            Some(Commands::SkillDiff {
                name,
                format,
                context,
            }) => {
                assert_eq!(name, "commit");
                assert_eq!(format, OutputFormat::Json);
                assert_eq!(context, 5);
            }
            _ => unreachable!("expected SkillDiff command"),
        }
    }

    #[test]
    fn parse_export_analytics_defaults() {
        let cli = Cli::try_parse_from(["skrills", "export-analytics"])
            .expect("export-analytics with defaults should parse");

        match cli.command {
            Some(Commands::ExportAnalytics {
                output,
                force_rebuild,
                format,
            }) => {
                assert!(output.is_none());
                assert!(!force_rebuild);
                assert_eq!(format, OutputFormat::Text);
            }
            _ => unreachable!("expected ExportAnalytics command"),
        }
    }

    #[test]
    fn import_analytics_requires_input_path() {
        let result = Cli::try_parse_from(["skrills", "import-analytics"]);
        assert!(
            result.is_err(),
            "import-analytics requires a positional input path"
        );
    }

    #[test]
    fn parse_serve_list_tools_flag() {
        let _guard = no_serve_env();

        let cli = Cli::try_parse_from(["skrills", "serve", "--list-tools"])
            .expect("serve --list-tools should parse");

        match cli.command {
            Some(Commands::Serve { list_tools, .. }) => {
                assert!(list_tools);
            }
            _ => unreachable!("expected Serve command"),
        }
    }

    #[test]
    fn parse_serve_with_open_flag() {
        let _guard = no_serve_env();
        let cli = Cli::try_parse_from(["skrills", "serve", "--http", "127.0.0.1:3000", "--open"])
            .expect("serve with --open should parse");

        match cli.command {
            Some(Commands::Serve { open, http, .. }) => {
                assert!(open);
                assert_eq!(http, Some("127.0.0.1:3000".to_string()));
            }
            _ => unreachable!("expected Serve command"),
        }
    }

    /// The help text of `subcommand`: its about plus every argument's help.
    fn help_of(subcommand: &str) -> String {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let sub = cmd.find_subcommand(subcommand).expect("subcommand exists");
        let mut text = sub.get_about().map(|a| a.to_string()).unwrap_or_default();
        for arg in sub.get_arguments() {
            text.push('\n');
            text.push_str(&format!("{}: ", arg.get_id()));
            if let Some(help) = arg.get_help() {
                text.push_str(&help.to_string());
            }
        }
        text
    }

    #[test]
    fn auth_token_help_hides_the_env_value_and_steers_away_from_argv() {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let serve = cmd.find_subcommand("serve").unwrap();
        let arg = serve
            .get_arguments()
            .find(|a| a.get_id() == "auth_token")
            .unwrap();
        assert!(arg.is_hide_env_values_set());
        assert!(help_of("serve").contains("visible to other users"));
    }

    #[test]
    fn search_threshold_must_be_between_zero_and_one() {
        for bad in ["5", "-0.1", "nan", "NaN", "inf"] {
            assert!(
                Cli::try_parse_from(["skrills", "search-skills", "q", "-t", bad]).is_err(),
                "{bad} accepted"
            );
        }
        for good in ["0", "0.5", "1.0"] {
            assert!(
                Cli::try_parse_from(["skrills", "search-skills", "q", "-t", good]).is_ok(),
                "{good} refused"
            );
        }
    }

    #[test]
    fn help_promises_only_formats_and_sources_that_exist() {
        let usage = help_of("skill-usage-report");
        assert!(
            !usage.contains("html") && !usage.contains("markdown"),
            "{usage}"
        );
        let diff = help_of("skill-diff");
        assert!(!diff.contains("summary"), "{diff}");
        let import = help_of("skill-import");
        assert!(
            !import.contains("URL") && !import.contains("git"),
            "{import}"
        );
        let tui = help_of("tui");
        assert!(!tui.contains("pin"), "{tui}");
        let agent = help_of("multi-cli-agent");
        assert!(agent.contains("backend: Primary backend"), "{agent}");
    }

    #[test]
    fn setup_universal_help_names_the_directory_setup_writes() {
        let setup = help_of("setup");
        assert!(setup.contains("~/.agents/skills"), "{setup}");
        assert!(!setup.contains("~/.agent/skills"), "{setup}");
    }

    #[test]
    fn default_true_flags_can_be_turned_off() {
        let cli = Cli::try_parse_from(["skrills", "analyze", "--suggestions=false"])
            .expect("analyze --suggestions false should parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Analyze {
                suggestions: false,
                ..
            })
        ));

        let cli = Cli::try_parse_from([
            "skrills",
            "recommend",
            "skill://x",
            "--include-quality=false",
        ])
        .expect("recommend --include-quality false should parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Recommend {
                include_quality: false,
                ..
            })
        ));

        let cli = Cli::try_parse_from([
            "skrills",
            "search-skills",
            "q",
            "--include-description=false",
        ])
        .expect("search-skills --include-description false should parse");
        assert!(matches!(
            cli.command,
            Some(Commands::SearchSkills {
                include_description: false,
                ..
            })
        ));

        // A bare flag must not swallow the query that follows it.
        let cli = Cli::try_parse_from(["skrills", "search-skills", "--include-description", "q"])
            .expect("a bare flag before the query should parse");
        assert!(matches!(
            cli.command,
            Some(Commands::SearchSkills { ref query, include_description: true, .. }) if query == "q"
        ));

        // The documented bare form still turns it on.
        let cli = Cli::try_parse_from(["skrills", "analyze", "--suggestions"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Analyze {
                suggestions: true,
                ..
            })
        ));

        // The defaults stay on.
        let cli = Cli::try_parse_from(["skrills", "analyze"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Analyze {
                suggestions: true,
                ..
            })
        ));
    }

    #[test]
    fn parse_serve_open_without_http_is_error() {
        let _guard = no_serve_env();
        let result = Cli::try_parse_from(["skrills", "serve", "--open"]);
        assert!(
            result.is_err(),
            "--open without --http should be a parse error"
        );
    }

    #[test]
    fn parse_agent_timeout_zero_means_no_limit() {
        for sub in ["agent", "multi-cli-agent"] {
            let cli = Cli::try_parse_from(["skrills", sub, "a", "--timeout", "0"]).unwrap();
            assert!(
                matches!(
                    cli.command,
                    Some(Commands::Agent { timeout: 0, .. })
                        | Some(Commands::MultiCliAgent { timeout: 0, .. })
                ),
                "{sub}"
            );
        }
    }

    #[test]
    fn parse_multi_cli_agent_defaults() {
        let cli = Cli::try_parse_from(["skrills", "multi-cli-agent", "my-agent"])
            .expect("multi-cli-agent should parse");

        match cli.command {
            Some(Commands::MultiCliAgent {
                dangerously_bypass_sandbox: false,
                timeout: 1800,
                agent,
                backend,
                skill_dirs,
                dry_run,
            }) => {
                assert_eq!(agent, "my-agent");
                assert!(matches!(backend, AgentBackend::Auto));
                assert!(skill_dirs.is_empty());
                assert!(!dry_run);
            }
            _ => unreachable!("expected MultiCliAgent command"),
        }
    }

    #[test]
    fn parse_multi_cli_agent_full_args() {
        let cli = Cli::try_parse_from([
            "skrills",
            "multi-cli-agent",
            "test-agent",
            "--backend",
            "codex",
            "--skill-dir",
            "/tmp/skills",
            "--dry-run",
        ])
        .expect("multi-cli-agent with full args should parse");

        match cli.command {
            Some(Commands::MultiCliAgent {
                dangerously_bypass_sandbox: false,
                timeout: 1800,
                agent,
                backend,
                skill_dirs,
                dry_run,
            }) => {
                assert_eq!(agent, "test-agent");
                assert!(matches!(backend, AgentBackend::Codex));
                assert_eq!(skill_dirs, vec![PathBuf::from("/tmp/skills")]);
                assert!(dry_run);
            }
            _ => unreachable!("expected MultiCliAgent command"),
        }
    }

    #[test]
    fn agent_commands_accept_the_bypass_opt_in() {
        let cli = Cli::try_parse_from([
            "skrills",
            "agent",
            "my-agent",
            "--dangerously-bypass-sandbox",
        ])
        .expect("agent --dangerously-bypass-sandbox should parse");
        assert!(matches!(
            cli.command,
            Some(Commands::Agent {
                dangerously_bypass_sandbox: true,
                ..
            })
        ));
        let cli = Cli::try_parse_from([
            "skrills",
            "multi-cli-agent",
            "my-agent",
            "--dangerously-bypass-sandbox",
        ])
        .expect("multi-cli-agent --dangerously-bypass-sandbox should parse");
        assert!(matches!(
            cli.command,
            Some(Commands::MultiCliAgent {
                dangerously_bypass_sandbox: true,
                ..
            })
        ));
    }

    #[test]
    fn parse_multi_cli_agent_requires_agent_name() {
        let result = Cli::try_parse_from(["skrills", "multi-cli-agent"]);
        assert!(result.is_err(), "multi-cli-agent requires agent argument");
    }

    #[test]
    fn parse_multi_cli_agent_backend_claude() {
        let cli = Cli::try_parse_from([
            "skrills",
            "multi-cli-agent",
            "my-agent",
            "--backend",
            "claude",
        ])
        .expect("multi-cli-agent with claude backend should parse");

        match cli.command {
            Some(Commands::MultiCliAgent { backend, .. }) => {
                assert!(matches!(backend, AgentBackend::Claude));
            }
            _ => unreachable!("expected MultiCliAgent command"),
        }
    }

    #[test]
    fn parse_sync_all_claude_to_cursor_dry_run() {
        let _guard = env_guard();
        let _env = set_env_var("SKRILLS_INCLUDE_MARKETPLACE", None);

        let cli = Cli::try_parse_from([
            "skrills",
            "sync-all",
            "--from",
            "claude",
            "--to",
            "cursor",
            "--dry-run",
        ])
        .expect("sync-all --from claude --to cursor --dry-run should parse");

        match cli.command {
            Some(Commands::SyncAll {
                from, to, dry_run, ..
            }) => {
                assert_eq!(from, SyncEndpoint::Builtin(Platform::Claude));
                assert_eq!(to, Some(SyncEndpoint::Builtin(Platform::Cursor)));
                assert!(dry_run);
            }
            _ => unreachable!("expected SyncAll command"),
        }
    }

    /// The platform and validation-target enums now come from skrills_sync and
    /// skrills-validate; every flag value the CLI accepted before still parses
    /// to the same variant.
    #[test]
    fn platform_and_validation_target_flags_keep_their_spellings() {
        for (name, platform) in [
            ("claude", Platform::Claude),
            ("codex", Platform::Codex),
            ("copilot", Platform::Copilot),
            ("cursor", Platform::Cursor),
        ] {
            let other = if name == "claude" { "codex" } else { "claude" };
            let cli = Cli::try_parse_from(["skrills", "sync-all", "--from", name, "--to", other])
                .unwrap_or_else(|e| panic!("--from {name}: {e}"));
            match cli.command {
                Some(Commands::SyncAll { from, .. }) => {
                    assert_eq!(from, SyncEndpoint::Builtin(platform))
                }
                _ => unreachable!("expected SyncAll command"),
            }
        }
        // An unknown name is a custom adapter's: it is rejected when sync
        // looks it up, with the built-ins and configured names listed.
        match Cli::try_parse_from(["skrills", "sync-all", "--from", "vscode"])
            .unwrap()
            .command
        {
            Some(Commands::SyncAll { from, .. }) => {
                assert_eq!(from, SyncEndpoint::Custom("vscode".to_string()))
            }
            _ => unreachable!("expected SyncAll command"),
        }

        for (name, expected) in [
            ("claude", ValidationTarget::Claude),
            ("codex", ValidationTarget::Codex),
            ("copilot", ValidationTarget::Copilot),
            ("all", ValidationTarget::All),
            ("both", ValidationTarget::Both),
        ] {
            let cli = Cli::try_parse_from(["skrills", "validate", "--target", name])
                .unwrap_or_else(|e| panic!("--target {name}: {e}"));
            match cli.command {
                Some(Commands::Validate { target, .. }) => assert_eq!(target, expected),
                _ => unreachable!("expected Validate command"),
            }
        }
        // The defaults the help text promises.
        match Cli::try_parse_from(["skrills", "validate"])
            .unwrap()
            .command
        {
            Some(Commands::Validate { target, .. }) => assert_eq!(target, ValidationTarget::Both),
            _ => unreachable!("expected Validate command"),
        }
        match Cli::try_parse_from(["skrills", "sync-all"])
            .unwrap()
            .command
        {
            Some(Commands::SyncAll { from, .. }) => {
                assert_eq!(from, SyncEndpoint::Builtin(Platform::Claude))
            }
            _ => unreachable!("expected SyncAll command"),
        }
    }

    // --- Platform enum method tests ---

    #[test]
    fn sync_source_as_str_returns_expected_names() {
        assert_eq!(Platform::Claude.as_str(), "claude");
        assert_eq!(Platform::Codex.as_str(), "codex");
        assert_eq!(Platform::Copilot.as_str(), "copilot");
        assert_eq!(Platform::Cursor.as_str(), "cursor");
    }

    #[test]
    fn sync_source_is_predicates() {
        assert!(Platform::Claude.is_claude());
        assert!(!Platform::Claude.is_codex());

        assert!(Platform::Codex.is_codex());
        assert!(!Platform::Codex.is_claude());

        assert!(Platform::Copilot.is_copilot());
        assert!(!Platform::Copilot.is_cursor());

        assert!(Platform::Cursor.is_cursor());
        assert!(!Platform::Cursor.is_copilot());
    }

    #[test]
    fn sync_source_default_target() {
        assert!(matches!(Platform::Claude.default_target(), Platform::Codex));
        assert!(matches!(Platform::Codex.default_target(), Platform::Claude));
        assert!(matches!(
            Platform::Copilot.default_target(),
            Platform::Claude
        ));
        assert!(matches!(
            Platform::Cursor.default_target(),
            Platform::Claude
        ));
    }

    #[test]
    fn sync_source_other_targets_excludes_self() {
        for source in [
            Platform::Claude,
            Platform::Codex,
            Platform::Copilot,
            Platform::Cursor,
        ] {
            let targets = source.other_targets();
            assert_eq!(targets.len(), 3, "{:?} should have 3 other targets", source);
            assert!(
                !targets.iter().any(|t| t.as_str() == source.as_str()),
                "{:?} should not include itself in other_targets",
                source,
            );
        }
    }

    // --- AgentBackend enum method tests ---

    #[test]
    fn agent_backend_as_str() {
        assert_eq!(AgentBackend::Auto.as_str(), "auto");
        assert_eq!(AgentBackend::Claude.as_str(), "claude");
        assert_eq!(AgentBackend::Codex.as_str(), "codex");
    }

    #[test]
    fn agent_backend_default_is_auto() {
        assert_eq!(AgentBackend::default(), AgentBackend::Auto);
    }

    /// `--from`/`--to` of the sync commands take a configured adapter's name.
    #[test]
    fn sync_commands_accept_a_custom_adapter_name_for_from_and_to() {
        let custom = SyncEndpoint::Custom("windsurf".to_string());
        for command in [
            "sync-commands",
            "sync-mcp-servers",
            "sync-preferences",
            "sync-all",
            "sync-status",
        ] {
            let cli =
                Cli::try_parse_from(["skrills", command, "--from", "windsurf", "--to", "Windsurf"])
                    .unwrap_or_else(|e| panic!("{command}: {e}"));
            let (from, to) = match cli.command {
                Some(Commands::SyncCommands { from, to, .. })
                | Some(Commands::SyncMcpServers { from, to, .. })
                | Some(Commands::SyncPreferences { from, to, .. })
                | Some(Commands::SyncAll { from, to, .. })
                | Some(Commands::SyncStatus { from, to, .. }) => (from, to),
                _ => unreachable!("{command} parsed to another command"),
            };
            assert_eq!(from, custom, "{command}");
            assert_eq!(to, Some(custom.clone()), "{command}");
        }
    }
}
