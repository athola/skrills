//! The skill marketplace commands: `marketplace`, `search-marketplace`,
//! `install`, `outdated` and `publish`. The work is in
//! [`skrills_marketplace`]; this asks and prints.

use anyhow::{bail, Result};
use serde_json::json;
use skrills_marketplace::{
    add_marketplace, apply_all, find_skill, index_source, list_marketplaces, pin, plan_install,
    publish, remove_marketplace, render, search, InstallReport, InstallStatus, MarketplaceSummary,
    Outcome, PinRequest, Place, PublishReport, PublishRequest, SearchRequest, Source, Status,
};

use crate::cli::{
    InstallArgs, MarketplaceAction, OutputFormat, PinArgs, PublishArgs, SearchMarketplaceArgs,
};

fn block_on<T>(work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(work)
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

/// Handle the `marketplace` command.
pub(crate) fn handle_marketplace_command(action: MarketplaceAction) -> Result<()> {
    let home = skrills_state::home_dir()?;
    match action {
        MarketplaceAction::Add { source, format } => {
            let added = block_on(add_marketplace(&home, &source))?;
            if format.is_json() {
                return print_json(&added);
            }
            print!("Added {}", describe(&added));
            println!(
                "\nIts skills are now offered by name; adding it vouches for whoever keeps it."
            );
        }
        MarketplaceAction::List { format } => {
            let all = block_on(list_marketplaces(&home))?;
            if format.is_json() {
                return print_json(&all);
            }
            if all.is_empty() {
                println!(
                    "No marketplace was added. Add one with `skrills marketplace add <owner/name or path>`."
                );
            }
            for marketplace in &all {
                print!("{}", describe(marketplace));
            }
        }
        MarketplaceAction::Remove { name, format } => {
            let source = remove_marketplace(&home, &name)?.spec();
            if format.is_json() {
                return print_json(&json!({"name": name, "source": source}));
            }
            println!("Removed {name} ({source}). Skills installed from it were left in place.");
        }
        MarketplaceAction::Pin(args) => return handle_pin(&home, args),
    }
    Ok(())
}

fn describe(marketplace: &MarketplaceSummary) -> String {
    let mut text = format!("{} ({})", marketplace.name, marketplace.source);
    match (&marketplace.error, marketplace.skills) {
        (Some(error), _) => text += &format!(": could not be read: {error}"),
        (None, Some(1)) => text += ": 1 skill",
        (None, count) => text += &format!(": {} skills", count.unwrap_or_default()),
    }
    text.push('\n');
    if let Some(description) = &marketplace.description {
        text += &format!("    {description}\n");
    }
    for (name, description) in &marketplace.categories {
        text += &format!("    [{name}] {description}\n");
    }
    text
}

/// Handle the `search-marketplace` command.
pub(crate) fn handle_search_marketplace_command(args: SearchMarketplaceArgs) -> Result<()> {
    let request = SearchRequest {
        query: args.query,
        marketplace: args.marketplace,
        category: args.category,
        limit: args.limit,
    };
    let result = block_on(search(&skrills_state::home_dir()?, &request))?;
    if args.format.is_json() {
        return print_json(&result);
    }
    for (name, reason) in &result.unavailable {
        eprintln!("Warning: '{name}' was not searched: {reason}");
    }
    if result.skills.is_empty() {
        println!("No skill matches.");
        return Ok(());
    }
    for skill in &result.skills {
        let version = skill.latest.as_deref().unwrap_or("(no release to install)");
        print!("{}@{} {version}", skill.name, skill.marketplace);
        if let Some(category) = &skill.category {
            print!("  [{category}]");
        }
        println!("  ({})", skill.repo);
        println!("    {}", skill.description);
    }
    if result.total > result.skills.len() {
        println!(
            "{} of {} shown; raise --limit for more.",
            result.skills.len(),
            result.total
        );
    }
    println!("\nInstall one with `skrills install <name>`. Read it first: a listing is not a safety check.");
    Ok(())
}

/// Handle the `outdated` command. It changes nothing.
pub(crate) fn handle_outdated_command(format: OutputFormat) -> Result<()> {
    let statuses = block_on(skrills_marketplace::outdated(&skrills_state::home_dir()?))?;
    if format.is_json() {
        return print_json(&statuses);
    }
    if statuses.is_empty() {
        println!("No skill was installed from a marketplace.");
    }
    for status in &statuses {
        println!("{}", describe_status(status));
    }
    Ok(())
}

fn describe_status(s: &InstallStatus) -> String {
    let detail = s.detail.as_deref().unwrap_or("no reason given");
    let note = match (s.status, &s.latest) {
        (Status::Current, _) => "up to date".to_string(),
        (Status::UpdateAvailable, Some(latest)) => {
            let place = match (&s.target, s.dir.parent()) {
                (Some(target), _) => format!("--target {target}"),
                (None, parent) => format!("--dir '{}'", parent.unwrap_or(&s.dir).display()),
            };
            format!(
                "{latest} is available; `skrills install {}@{} {place}` shows it",
                s.name, s.marketplace
            )
        }
        (Status::UpdateAvailable, None) => "no release is available".to_string(),
        (Status::Yanked, _) => format!("WITHDRAWN: {detail}"),
        (Status::Removed, _) => "no longer in the marketplace".to_string(),
        (Status::SourceChanged, _) => {
            "WARNING: the marketplace now takes this name from somewhere else".to_string()
        }
        (Status::Missing, _) => format!("{} is gone", s.dir.display()),
        (Status::Unknown, _) => format!("could not check: {detail}"),
    };
    let edited = if s.locally_modified {
        " (edited here)"
    } else {
        ""
    };
    let target = s.target.as_deref().unwrap_or("folder");
    format!("{} {} [{target}]{edited}: {note}", s.name, s.installed)
}

/// Handle the `install` command.
pub(crate) fn handle_install_command(request: InstallArgs) -> Result<()> {
    let asks = !request.yes && !request.dry_run;
    let is_json = request.format.is_json();
    if asks && (is_json || !crate::dispatcher::is_interactive_terminal()) {
        bail!("installing asks for confirmation, which needs a terminal and text output. Look at it with --dry-run, then pass --yes");
    }
    let home = skrills_state::home_dir()?;
    let places: Vec<Place> = match &request.dir {
        Some(dir) => vec![Place::for_dir(&home, dir)?],
        None => request
            .target
            .iter()
            .map(|target| Place::for_target(&home, target))
            .collect::<Result<_>>()?,
    };
    let plans = block_on(async {
        let found = find_skill(&home, &request.skill).await?;
        plan_install(&found, request.release_version.as_deref(), &places).await
    })?;

    let is_needed = plans.iter().any(|plan| plan.is_needed());
    if !is_json {
        for plan in plans.iter().filter(|plan| plan.is_needed()) {
            println!("{}", render(&plan.report));
        }
    }
    let agreed = is_needed
        && !request.dry_run
        && (request.yes
            || inquire::Confirm::new("Install it?")
                .with_default(false)
                .prompt()?);
    let reports: Vec<InstallReport> = if agreed {
        apply_all(plans)?
    } else {
        let mut reports: Vec<InstallReport> = plans.into_iter().map(|plan| plan.report).collect();
        for report in &mut reports {
            if report.outcome == Outcome::DryRun && !request.dry_run {
                report.outcome = Outcome::Cancelled;
            }
        }
        reports
    };

    if is_json {
        return print_json(&reports);
    }
    for report in &reports {
        let dir = report.dir.display();
        println!(
            "{}",
            match report.outcome {
                Outcome::Installed => format!("Installed in {dir}."),
                Outcome::AlreadyInstalled => format!(
                    "{} {} is already installed in {dir}.",
                    report.name, report.version
                ),
                Outcome::DryRun => format!("Dry run; nothing was installed in {dir}."),
                Outcome::Cancelled => format!("Cancelled; nothing was installed in {dir}."),
            }
        );
    }
    Ok(())
}

/// Handle the `publish` command.
pub(crate) fn handle_publish_command(request: PublishArgs) -> Result<()> {
    let index = index_source(&skrills_state::home_dir()?, &request.marketplace)?;
    let report = block_on(publish(PublishRequest {
        skill_dir: request.skill_dir,
        index: index.clone(),
        repo: request.repo,
        version: request.release_version,
        dry_run: request.dry_run,
        known_sources_only: false,
    }))?;
    print_release(&report, &index, request.format)
}

fn handle_pin(home: &std::path::Path, args: PinArgs) -> Result<()> {
    let index = index_source(home, &args.marketplace)?;
    let report = block_on(pin(PinRequest {
        skill: args.skill,
        index: index.clone(),
        commit: args.commit,
        version: args.release_version,
        dry_run: args.dry_run,
    }))?;
    print_release(&report, &index, args.format)
}

fn print_release(report: &PublishReport, index: &Source, format: OutputFormat) -> Result<()> {
    if format.is_json() {
        return print_json(report);
    }
    println!(
        "{} {} from {} at {}",
        report.name, report.version, report.repo, report.commit
    );
    println!("  sha256 {}", report.sha256);
    match index {
        Source::File(path) if report.written => println!(
            "Added to {}. If others use it, commit it and open a pull request.",
            path.display()
        ),
        Source::File(_) => println!("Dry run; the index was not changed."),
        // Writing to someone's repository is a reviewed pull request, not a
        // push from here.
        Source::GitHub(repo) => println!(
            "It can be added. Nothing was sent: clone {repo}, run this again with --marketplace \
             <the clone>, and open a pull request."
        ),
    }
    Ok(())
}
