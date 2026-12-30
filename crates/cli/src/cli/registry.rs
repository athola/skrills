//! Arguments of the community registry commands.

use std::path::PathBuf;

use clap::Args;

use super::{OutputFormat, Platform};

/// Arguments of `search-marketplace`.
#[derive(Debug, Args)]
pub struct SearchMarketplaceArgs {
    /// Words to find in names and descriptions (all skills if omitted).
    #[arg(default_value = "")]
    pub query: String,
    /// GitHub `owner/name` that holds the index, or the path of one.
    #[arg(long, value_name = "REPO_OR_PATH", env = "SKRILLS_REGISTRY")]
    pub registry: Option<String>,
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
    /// The skill's exact name, with `@version` to pin one.
    #[arg(value_name = "NAME[@VERSION]")]
    pub skill: String,
    /// GitHub `owner/name` that holds the index, or the path of one.
    #[arg(long, value_name = "REPO_OR_PATH", env = "SKRILLS_REGISTRY")]
    pub registry: Option<String>,
    /// CLI to install the skill for.
    #[arg(long, value_enum, default_value_t = Platform::Claude)]
    pub target: Platform,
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
    /// Path of the index, or of the checkout that holds it. With a GitHub
    /// `owner/name` the release is only checked.
    #[arg(long, value_name = "REPO_OR_PATH", env = "SKRILLS_REGISTRY")]
    pub registry: Option<String>,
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
