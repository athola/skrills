//! Arguments of the skill marketplace commands.

use std::path::PathBuf;

use clap::{Args, Subcommand};
use skrills_sync::SyncEndpoint;

use super::OutputFormat;

/// Subcommands of `marketplace`.
#[derive(Debug, Subcommand)]
pub enum MarketplaceAction {
    /// Add a marketplace, under the name its index gives.
    Add {
        /// GitHub `owner/name`, or the path of a `skills.toml` or its folder.
        #[arg(value_name = "REPO_OR_PATH")]
        source: String,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// List the marketplaces you added, with their categories.
    List {
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Forget a marketplace. Skills installed from it stay.
    Remove {
        /// Its name, as `marketplace list` shows it.
        name: String,
        /// Output format: text or json.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        format: OutputFormat,
    },
    /// Pin a skill your index lists to a commit and a hash of its files.
    ///
    /// Until then it can be found and not installed. Run it again for each
    /// new release.
    Pin(PinArgs),
}

/// Arguments of `marketplace pin`.
#[derive(Debug, Args)]
pub struct PinArgs {
    /// The skill's name in the index.
    pub skill: String,
    /// The index: a marketplace you added, or a path. One on GitHub is only
    /// checked against.
    #[arg(long, value_name = "NAME_OR_PATH")]
    pub marketplace: String,
    /// Full commit SHA to pin (default: the newest on the default branch).
    #[arg(long, value_name = "SHA")]
    pub commit: Option<String>,
    /// Version of the release (default: `version` in the frontmatter,
    /// else the short commit).
    #[arg(long, value_name = "VERSION")]
    pub release_version: Option<String>,
    /// Check the release without changing the index.
    #[arg(long)]
    pub dry_run: bool,
    /// Output format: text or json.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments of `search-marketplace`.
#[derive(Debug, Args)]
pub struct SearchMarketplaceArgs {
    /// Words to find in names, descriptions, categories and tags (all skills
    /// if omitted).
    #[arg(default_value = "")]
    pub query: String,
    /// Look only in this marketplace.
    #[arg(long, value_name = "NAME")]
    pub marketplace: Option<String>,
    /// Look only in this category.
    #[arg(long)]
    pub category: Option<String>,
    /// Most skills to show.
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
    /// Output format: text or json.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments of `install`.
#[derive(Debug, Args)]
pub struct InstallArgs {
    /// The skill's exact name; `@MARKETPLACE` is needed when several have it.
    #[arg(value_name = "NAME[@MARKETPLACE]")]
    pub skill: String,
    /// Version to install (default: the newest that was not withdrawn).
    #[arg(long, value_name = "VERSION")]
    pub release_version: Option<String>,
    /// Tool to install for: claude, codex, copilot, cursor, or an adapter in
    /// ~/.skrills/adapters/. Repeat it, or separate names with commas.
    #[arg(
        long,
        value_name = "TOOL",
        value_delimiter = ',',
        default_value = "claude"
    )]
    pub target: Vec<SyncEndpoint>,
    /// Install in this folder of skills instead, for a tool with no adapter.
    #[arg(long, value_name = "PATH", conflicts_with = "target")]
    pub dir: Option<PathBuf>,
    /// Install without asking.
    #[arg(long)]
    pub yes: bool,
    /// Show what would be installed, and write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Output format: text or json.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

/// Arguments of `publish`.
#[derive(Debug, Args)]
pub struct PublishArgs {
    /// The skill's folder, inside a git checkout.
    #[arg(value_name = "SKILL_DIR")]
    pub skill_dir: PathBuf,
    /// The index: a marketplace you added, or a path. One on GitHub is only
    /// checked against.
    #[arg(long, value_name = "NAME_OR_PATH")]
    pub marketplace: String,
    /// The skill's GitHub `owner/name` (default: the `origin` remote).
    #[arg(long, value_name = "OWNER/NAME")]
    pub repo: Option<String>,
    /// Version of the release (default: `version` in the frontmatter,
    /// else the short commit).
    #[arg(long, value_name = "VERSION")]
    pub release_version: Option<String>,
    /// Check the release without changing the index.
    #[arg(long)]
    pub dry_run: bool,
    /// Output format: text or json.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}
