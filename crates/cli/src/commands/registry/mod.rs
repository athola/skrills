//! The community registry commands: `search-marketplace`, `install`,
//! `outdated` and `publish`. The work is in [`skrills_marketplace`];
//! this asks and prints.

use anyhow::{bail, Result};
use serde::Serialize;
use skrills_marketplace::{
    plan_install, publish, render, required_source, Outcome, Place, PublishRequest, Source, Status,
};

use crate::cli::{InstallArgs, OutputFormat, PublishArgs, SearchMarketplaceArgs};

fn block_on<T>(work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(work)
}

#[derive(Serialize)]
struct FoundSkill<'a> {
    name: &'a str,
    description: &'a str,
    repo: &'a str,
    path: &'a str,
    /// Absent when every release was withdrawn.
    latest: Option<&'a str>,
}

/// Handle the `search-marketplace` command.
pub(crate) fn handle_search_marketplace_command(
    SearchMarketplaceArgs {
        query,
        registry,
        limit,
        format,
    }: SearchMarketplaceArgs,
) -> Result<()> {
    let source = required_source(registry)?;
    let index = block_on(source.load())?;
    let matches = index.search(&query);
    let total = matches.len();
    let found: Vec<FoundSkill> = matches
        .into_iter()
        .take(limit)
        .map(|(name, entry)| FoundSkill {
            name,
            description: &entry.description,
            repo: &entry.repo,
            path: &entry.path,
            latest: entry.latest().map(|r| r.version.as_str()),
        })
        .collect();

    if format.is_json() {
        println!("{}", serde_json::to_string_pretty(&found)?);
        return Ok(());
    }
    if found.is_empty() {
        println!("No skill in {} matches '{query}'.", source.spec());
        return Ok(());
    }
    for skill in &found {
        let version = skill.latest.unwrap_or("withdrawn");
        println!("{} {version}  ({})", skill.name, skill.repo);
        println!("    {}", skill.description);
    }
    if total > found.len() {
        println!("{} of {total} shown; raise --limit for more.", found.len());
    }
    println!("\nInstall one with `skrills install <name>`. Read it first: a listing is not a safety check.");
    Ok(())
}

/// Handle the `outdated` command. It changes nothing.
pub(crate) fn handle_outdated_command(format: OutputFormat) -> Result<()> {
    let statuses = block_on(skrills_marketplace::outdated(&skrills_state::home_dir()?))?;

    if format.is_json() {
        println!("{}", serde_json::to_string_pretty(&statuses)?);
        return Ok(());
    }
    if statuses.is_empty() {
        println!("No skill was installed from a registry.");
    }
    for s in &statuses {
        let detail = s.detail.as_deref().unwrap_or("no reason given");
        let note = match (s.status, &s.latest) {
            (Status::Current, _) => "up to date".to_string(),
            (Status::UpdateAvailable, Some(latest)) => {
                format!(
                    "{latest} is available; `skrills install {}` shows it",
                    s.name
                )
            }
            (Status::UpdateAvailable, None) => "no release is available".to_string(),
            (Status::Yanked, _) => format!("WITHDRAWN: {detail}"),
            (Status::Removed, _) => "no longer in the registry".to_string(),
            (Status::SourceChanged, _) => {
                "WARNING: the registry now takes this name from somewhere else".to_string()
            }
            (Status::Missing, _) => format!("{} is gone", s.dir.display()),
            (Status::Unknown, _) => format!("could not check: {detail}"),
        };
        let edited = if s.locally_modified {
            " (edited here)"
        } else {
            ""
        };
        println!("{} {}{edited}: {note}", s.name, s.installed);
    }
    Ok(())
}

/// Handle the `install` command.
pub(crate) fn handle_install_command(request: InstallArgs) -> Result<()> {
    let asks = !request.yes && !request.dry_run;
    let is_json = request.format.is_json();
    if asks && (is_json || !crate::dispatcher::is_interactive_terminal()) {
        bail!("installing asks for confirmation, which needs a terminal and text output. Look at it with --dry-run, then pass --yes");
    }
    let source = required_source(request.registry)?;
    let home = skrills_state::home_dir()?;
    let place = Place::for_platform(&home, request.target);
    let plan = block_on(async {
        let index = source.load().await?;
        plan_install(&request.skill, &source.spec(), &index, &place).await
    })?;

    if plan.is_needed() && !is_json {
        print!("{}", render(&plan.report));
    }
    let report = if !plan.is_needed() || request.dry_run {
        plan.report
    } else if request.yes
        || inquire::Confirm::new("Install it?")
            .with_default(false)
            .prompt()?
    {
        plan.apply()?
    } else {
        let mut report = plan.report;
        report.outcome = Outcome::Cancelled;
        report
    };

    if is_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!(
        "{}",
        match report.outcome {
            Outcome::Installed => format!("Installed in {}.", report.dir.display()),
            Outcome::AlreadyInstalled => format!(
                "{} {} is already installed in {}.",
                report.name,
                report.version,
                report.dir.display()
            ),
            Outcome::DryRun => "Dry run; nothing was installed.".to_string(),
            Outcome::Cancelled => "Cancelled; nothing was installed.".to_string(),
        }
    );
    Ok(())
}

/// Handle the `publish` command.
pub(crate) fn handle_publish_command(request: PublishArgs) -> Result<()> {
    let source = required_source(request.registry)?;
    let report = block_on(publish(PublishRequest {
        skill_dir: request.skill_dir,
        registry: source.clone(),
        repo: request.repo,
        version: request.release_version,
        dry_run: request.dry_run,
    }))?;
    if request.format.is_json() {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!(
        "{} {} from {} at {}",
        report.name, report.version, report.repo, report.commit
    );
    println!("  sha256 {}", report.sha256);
    match &source {
        Source::File(path) if report.written => println!(
            "Added to {}. Commit it and open a pull request to share it.",
            path.display()
        ),
        Source::File(_) => println!("Dry run; the index was not changed."),
        // Writing to someone's repository is a reviewed pull request, not a
        // push from here.
        Source::GitHub(registry) => println!(
            "It can be added. Nothing was sent: clone {registry}, run this again with --registry \
             <the clone>, and open a pull request."
        ),
    }
    Ok(())
}
