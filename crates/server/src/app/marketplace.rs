//! Skill marketplace tools.
//!
//! An MCP client is an agent, and may be following text someone else wrote.
//! So these tools install only from marketplaces the user added, there is no
//! tool to add one, and an install names the hash of what was previewed.
//! That ties the write to the preview; it does not prove that a person
//! agreed, which is for the client to ask.

use std::path::{Path, PathBuf};

use anyhow::Result;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{json, Map as JsonMap, Value};
use skrills_marketplace::{
    apply_previewed, find_skill, list_marketplaces, outdated, plan_install, publish, render,
    search, Marketplaces, Place, Plan, PublishRequest, SearchRequest,
};
use skrills_state::home_dir;
use skrills_sync::SyncEndpoint;

use super::intelligence::clamp_limit;
use super::SkillService;
use crate::handler::{bool_arg, invalid_params, run_blocking};
use crate::mcp_result::tool_ok;

type Args = JsonMap<String, Value>;

/// A string argument. One of another type is refused, not ignored: it may be
/// the one that narrows what is done.
fn text_arg<'a>(args: &'a Args, name: &str) -> Result<Option<&'a str>> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(other) => Err(invalid_params(format!(
            "{name} must be a string, got {other}"
        ))),
    }
}

fn required<'a>(args: &'a Args, name: &str) -> Result<&'a str> {
    text_arg(args, name)?
        .filter(|text| !text.is_empty())
        .ok_or_else(|| invalid_params(format!("Missing required parameter: {name}")))
}

/// Where to install: tools by name only, so that a client cannot pick a
/// folder.
fn places(args: &Args, home: &Path) -> Result<Vec<Place>> {
    let bad = || invalid_params("targets must be a list of tool names, such as [\"claude\"]");
    let names: Vec<&str> = match args.get("targets") {
        None | Some(Value::Null) => vec!["claude"],
        Some(Value::Array(names)) if !names.is_empty() => names
            .iter()
            .map(|name| name.as_str().ok_or_else(bad))
            .collect::<Result<_>>()?,
        Some(_) => return Err(bad()),
    };
    names
        .into_iter()
        .map(|name| {
            let Ok(target) = name.parse::<SyncEndpoint>();
            Place::for_target(home, &target).map_err(|e| invalid_params(format!("{e:#}")))
        })
        .collect()
}

async fn plan(args: &Args) -> Result<Vec<Plan>> {
    let home = home_dir()?;
    let skill = required(args, "skill")?;
    let version = text_arg(args, "version")?;
    let places = places(args, &home)?;
    let found = find_skill(&home, skill).await?;
    plan_install(&found, version, &places).await
}

fn previews(plans: &[Plan]) -> String {
    let texts: Vec<String> = plans
        .iter()
        .map(|plan| {
            if plan.is_needed() {
                render(&plan.report)
            } else {
                format!(
                    "{} {} is already installed in {}\n",
                    plan.report.name,
                    plan.report.version,
                    plan.report.dir.display()
                )
            }
        })
        .collect();
    texts.join("\n")
}

impl SkillService {
    /// `list-marketplaces`.
    pub(crate) async fn list_marketplaces_tool(&self) -> Result<CallToolResult> {
        let all = list_marketplaces(&home_dir()?).await?;
        let mut text = String::new();
        for m in &all {
            let state = match (&m.error, m.skills) {
                (Some(error), _) => format!("could not be read: {error}"),
                (None, count) => format!("{} skill(s)", count.unwrap_or_default()),
            };
            text += &format!("{} ({}): {state}\n", m.name, m.source);
        }
        if all.is_empty() {
            text = "The user has added no marketplace. They can add one with \
                    `skrills marketplace add <owner/name or path>`; no tool here can."
                .to_string();
        }
        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(json!({ "marketplaces": all })),
        ))
    }

    /// `search-marketplace`.
    pub(crate) async fn search_marketplace_tool(&self, args: Args) -> Result<CallToolResult> {
        let request = SearchRequest {
            query: text_arg(&args, "query")?.unwrap_or_default().to_string(),
            marketplace: text_arg(&args, "marketplace")?.map(String::from),
            category: text_arg(&args, "category")?.map(String::from),
            limit: clamp_limit(args.get("limit").and_then(Value::as_u64), 20),
        };
        let result = search(&home_dir()?, &request).await?;
        let mut text = format!("{} skill(s) match\n", result.total);
        for skill in &result.skills {
            let version = skill.latest.as_deref().unwrap_or("(no release)");
            text += &format!(
                "{}@{} {version}: {}\n",
                skill.name, skill.marketplace, skill.description
            );
        }
        for (name, reason) in &result.unavailable {
            text += &format!("{name} was not searched: {reason}\n");
        }
        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(serde_json::to_value(&result)?),
        ))
    }

    /// `preview-skill`.
    pub(crate) async fn preview_skill_tool(&self, args: Args) -> Result<CallToolResult> {
        let plans = plan(&args).await?;
        let mut text = previews(&plans);
        if plans.iter().any(Plan::is_needed) {
            text += "\nNothing was installed. Show this to the user, and only if they agree call \
                     install-skill with this sha256.\n";
        }
        let reports: Vec<_> = plans.into_iter().map(|plan| plan.report).collect();
        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(json!({ "installs": reports })),
        ))
    }

    /// `install-skill`.
    pub(crate) async fn install_skill_tool(&self, args: Args) -> Result<CallToolResult> {
        let sha256 = required(&args, "sha256")?;
        let plans = plan(&args).await?;
        let reports = run_blocking(|| apply_previewed(plans, sha256))?;
        self.cache.lock().invalidate();
        let text: String = reports
            .iter()
            .map(|r| format!("{} {} is in {}\n", r.name, r.version, r.dir.display()))
            .collect();
        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(json!({ "installs": reports })),
        ))
    }

    /// `outdated-skills`.
    pub(crate) async fn outdated_skills_tool(&self) -> Result<CallToolResult> {
        let statuses = outdated(&home_dir()?).await?;
        let mut text = String::new();
        for s in &statuses {
            let status = serde_json::to_value(s.status)?;
            text += &format!(
                "{}@{} {} in {}: {}",
                s.name,
                s.marketplace,
                s.installed,
                s.dir.display(),
                status.as_str().unwrap_or_default()
            );
            if let Some(latest) = s.latest.as_ref().filter(|l| **l != s.installed) {
                text += &format!(", latest {latest}");
            }
            if let Some(detail) = &s.detail {
                text += &format!(" ({detail})");
            }
            text.push('\n');
        }
        if statuses.is_empty() {
            text = "No skill was installed from a marketplace.".to_string();
        }
        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(json!({ "skills": statuses })),
        ))
    }

    /// `publish-skill`. It writes only to an index the user added as a file
    /// on this machine, and lists no skill from a source they did not choose.
    pub(crate) async fn publish_skill_tool(&self, args: Args) -> Result<CallToolResult> {
        let marketplace = required(&args, "marketplace")?;
        let skill_dir = self.allowed_dir(required(&args, "skill_dir")?)?;
        let index = Marketplaces::load(&home_dir()?)?
            .get(marketplace)
            .map_err(|e| invalid_params(e.to_string()))?
            .clone();
        let report = publish(PublishRequest {
            skill_dir,
            index,
            repo: text_arg(&args, "repo")?.map(String::from),
            version: text_arg(&args, "version")?.map(String::from),
            dry_run: bool_arg(Some(&args), "dry_run")?,
            known_sources_only: true,
        })
        .await?;
        let done = if report.written {
            format!(
                "Added to {}. Nothing was committed or pushed.",
                report.index
            )
        } else {
            "It can be added. The index was not changed.".to_string()
        };
        let text = format!(
            "{} {} from {} at {}\nsha256 {}\n{done}\n",
            report.name, report.version, report.repo, report.commit, report.sha256
        );
        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(serde_json::to_value(&report)?),
        ))
    }

    /// `dir`, when `[serve] project_roots` allows it.
    fn allowed_dir(&self, dir: &str) -> Result<PathBuf> {
        let dir = PathBuf::from(shellexpand::tilde(dir).as_ref());
        match self.project_roots.as_deref() {
            Some(roots) => {
                super::intelligence::ensure_within_project_roots("skill_dir", &dir, roots)
            }
            None => Ok(dir),
        }
    }
}
