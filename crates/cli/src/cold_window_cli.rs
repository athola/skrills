//! Cold-window subcommand entry point.
//!
//! Wires the engine, a tick producer, and the optional HTTP browser
//! surface together. Listens for SIGINT, SIGTERM and SIGHUP and cleanly tears
//! everything down within the 2-second budget.
//!
//! Two surfaces are available, independently or together:
//!
//! - **Browser** (`--browser`): serves the SSE dashboard at
//!   `http://localhost:<port>/dashboard`.
//! - **TUI** (`--tui`): mounts the `skrills_dashboard::cold_window`
//!   panes into a crossterm raw-mode loop in the current terminal
//!   (requires a TTY). Quit with `q` or `Ctrl-C`.
//!
//! With neither flag the engine still ticks but no surface attaches.

#![cfg(feature = "http-transport")]

#[cfg(feature = "dashboard")]
use std::io::IsTerminal;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::shutdown_signal::StopSignals;
use anyhow::{Context, Result};
use clap::Args;
use skrills_analyze::cold_window::alert::LayeredAlertPolicy;
use skrills_analyze::cold_window::cadence::{read_loadavg_1min, LoadAwareCadence};
use skrills_analyze::cold_window::diff::FieldwiseDiff;
use skrills_analyze::cold_window::engine::TickInput;
use skrills_analyze::cold_window::{
    ColdWindowEngine, DefaultHintScorer, PluginHealthCollector, SkillCollector,
};
use skrills_intelligence::cold_window_hints::MultiSignalScorer;
use skrills_snapshot::{
    BudgetCeiling, Hint, HintCategory, KillSwitch, LoadSample, ResearchChannel, ResearchFinding,
    TokenEntry, TokenLedger, TokenTotal,
};
use skrills_sync::kill_switch_marker::EngagedMarker;
use skrills_tome::dispatcher::{current_ms_checked, BucketedBudget};
use tokio::sync::watch;

use skrills_discovery::merge_extra_dirs;
use skrills_server::api::{cold_window_routes, ColdWindowDashboardState};

/// Floor on the adaptive tick delay (ms). Prevents the engine from
/// busy-looping if the snapshot's `next_tick_ms` is reported as 0
/// or close to it under unusual load conditions.
const MIN_TICK_MS: u64 = 50;

/// CLI flags for `skrills cold-window`.
#[derive(Debug, Clone, Args)]
pub struct ColdWindowArgs {
    /// Token budget ceiling. Above this the LayeredAlertPolicy fires
    /// a Warning and engages the kill-switch. At least 3: 0 tripped the
    /// kill-switch on the first tick, and below 3 the tiers cannot be ordered.
    #[arg(long, default_value_t = 100_000, value_parser = clap::value_parser!(u64).range(3..))]
    pub alert_budget: u64,

    /// Research dispatcher fetches per hour. The quota is kept in memory
    /// and resets on every run.
    #[arg(long, default_value_t = 10)]
    pub research_rate: u32,

    /// Disable the load-aware adaptive cadence and use the fixed base
    /// tick rate. Equivalent to clamping load_ratio to 0.0.
    #[arg(long, default_value_t = false)]
    pub no_adaptive: bool,

    /// Run the HTTP browser surface alongside the engine. Without
    /// this flag the engine still ticks but no surface attaches.
    #[arg(long, default_value_t = false)]
    pub browser: bool,

    /// Browser port (only meaningful with `--browser`). `0` picks a free
    /// port; the bound address is logged as "browser surface listening".
    #[arg(long, default_value_t = 8888)]
    pub port: u16,

    /// Feed the engine the built-in demo data: invented token growth, hints
    /// and research findings that walk every alert tier. Without it, only
    /// real data is shown (skills from `--skill-dir` and plugin health).
    #[arg(long, default_value_t = false)]
    pub demo: bool,

    /// Render the live dashboard as a TUI in the current terminal.
    /// Requires a TTY. Can run alongside `--browser`. Quit with `q`
    /// or `Ctrl-C`.
    #[arg(long, default_value_t = false)]
    pub tui: bool,

    /// Suppress the terminal bell the TUI rings when a new WARNING
    /// alert fires.
    #[arg(long, default_value_t = false)]
    pub no_bell: bool,

    /// Override the base tick rate in milliseconds (default 2_000ms).
    #[arg(long, value_name = "MILLIS")]
    pub tick_rate_ms: Option<u64>,

    /// Additional skill directories the producer walks each tick to
    /// build the snapshot's per-skill token attribution. Combined with
    /// any directories supplied via `SKRILLS_SKILL_DIR`; the
    /// default skill roots are not walked. Token totals are estimated from file size
    /// (`bytes / 4`); a real BPE tokenizer is a follow-up.
    #[arg(long = "skill-dir", value_name = "DIR")]
    pub skill_dirs: Vec<PathBuf>,

    /// Plugins root directory whose `<plugin>/health.toml` files
    /// participate in each tick. Defaults to `./plugins`
    /// relative to the current working directory; missing or
    /// unreadable directories yield an empty plugin set without
    /// error (the cold-window must never crash on user state).
    #[arg(long = "plugins-dir", value_name = "DIR")]
    pub plugins_dir: Option<PathBuf>,
}

/// Await a spawned task handle, surfacing any failure instead of
/// silently dropping it. A clean exit (`Ok(Ok(()))`) is silent; a task
/// that returns `Err(...)` is logged at error level so a failed
/// producer/server never exits the TUI as if nothing went wrong; a
/// panic is logged at error level so it shows up in production logs by
/// default; an unexpected end (cancellation, abort) is a warning. The
/// `kind` argument is interpolated into the message and into the
/// structured fields so log filters can target just the producer or
/// just the server.
async fn await_task_handle(handle: tokio::task::JoinHandle<Result<()>>, kind: &str) {
    match handle.await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tracing::error!(kind = %kind, error = %e, "{kind} task failed");
        }
        Err(e) if e.is_panic() => {
            tracing::error!(kind = %kind, error = ?e, "{kind} task panicked");
        }
        Err(e) => {
            tracing::warn!(kind = %kind, error = ?e, "{kind} task ended unexpectedly");
        }
    }
}

/// Run the cold-window subcommand to completion (or until SIGINT, SIGTERM or SIGHUP).
///
/// The async runtime is created/used by the caller, this function
/// is meant to be invoked from inside `tokio::main` or
/// `tokio::runtime::Runtime::block_on`.
pub async fn run(args: ColdWindowArgs) -> Result<()> {
    tracing::info!(
        budget = args.alert_budget,
        research_rate = args.research_rate,
        port = args.port,
        browser = args.browser,
        "starting cold-window subcommand"
    );

    // Fail fast before spawning any background work: the raw-mode TUI
    // needs a real terminal. Without this guard a piped/redirected
    // `--tui` either surfaces a bare "enable raw mode" error or leaks
    // alternate-screen escapes into the redirected stream. Mirrors the
    // canonical guard in `crates/server/src/tui.rs`.
    #[cfg(feature = "dashboard")]
    if args.tui && !std::io::stdout().is_terminal() {
        anyhow::bail!(
            "cold-window --tui requires a TTY; use --browser for non-interactive environments"
        );
    }

    // Mint one shared kill-switch. Cloned into the engine via
    // `with_kill_switch`, then handed to any sync adapter constructed
    // in this run. The engine engages it on token-budget breach;
    // adapters consult it before mutating I/O.
    let kill_switch = KillSwitch::new();
    // Syncs run in other processes; while the switch is engaged the
    // producer keeps a pid marker here so they refuse too (FR12).
    let kill_switch_marker = skrills_sync::kill_switch_marker::marker_path();

    // The floor applies to a fixed rate too: `--no-adaptive
    // --tick-rate-ms 0` otherwise spun with no delay at all.
    let base_tick_ms = args.tick_rate_ms.unwrap_or(2_000).max(MIN_TICK_MS);
    let engine = Arc::new(
        build_engine(args.alert_budget, base_tick_ms).with_kill_switch(kill_switch.clone()),
    );
    let bus = engine.bus_sender();

    // Mint the research-budget dispatcher from the parsed CLI rate.
    // In-memory variant, persistent path is the daemon's job
    // (`skrills daemon`), not the cold-window subcommand.
    let dispatcher = Arc::new(BucketedBudget::in_memory(args.research_rate));

    // Resolve the merged skill-dir list once at startup so the
    // user sees confirmation in the logs that their `--skill-dir`
    // flags were honored. Per-tick discovery wiring lands when the
    // producer takes a real skill collector.
    let merged_skill_dirs = merge_extra_dirs(&args.skill_dirs);
    if !merged_skill_dirs.is_empty() {
        tracing::info!(
            skill_dir_count = merged_skill_dirs.len(),
            "cold-window resolved extra skill directories",
        );
    }

    // Listened for from here on, whichever surface runs, so a signal ends
    // the run in order instead of killing the process mid-way.
    let mut signals = StopSignals::listen().context("listening for stop signals")?;

    // Shutdown channel: producer and server both watch this.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Bind the browser listener before spawning anything, so a port in use
    // fails the command at once instead of surfacing only after Ctrl-C.
    let listener = if args.browser {
        let addr: SocketAddr = (Ipv4Addr::LOCALHOST, args.port).into();
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .with_context(|| format!("binding the browser surface to {addr}"))?;
        let bound = listener.local_addr().context("reading the bound address")?;
        tracing::info!(addr = %bound, "browser surface listening");
        Some(listener)
    } else {
        None
    };

    // Spawn the producer task.
    let plugins_dir = args
        .plugins_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("plugins"));
    let producer_handle = tokio::spawn(producer_loop(
        Arc::clone(&engine),
        base_tick_ms,
        args.no_adaptive,
        args.demo,
        plugins_dir,
        merged_skill_dirs,
        shutdown_rx.clone(),
        kill_switch_marker,
    ));

    // Spawn the browser server if requested.
    let server_handle = listener.map(|listener| {
        // Hand the dispatcher to the dashboard so the status bar
        // reflects live drain state, not a frozen snapshot.
        let state = ColdWindowDashboardState::new(bus.clone(), args.alert_budget)
            .with_research_quota_source(Arc::clone(&dispatcher))
            .with_shutdown(shutdown_rx.clone());
        let shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move { run_browser(state, listener, shutdown_rx).await })
    });

    // TUI surface owns the foreground when requested: it watches the
    // same shutdown channel and also quits on `q`/`Ctrl-C`. Raw mode turns
    // Ctrl-C into a key, so a signal here comes from another process; the
    // TUI still has to return for the terminal to be restored. When it
    // returns, tear the producer/browser down through the shared
    // 2-second budget and surface any TUI error.
    #[cfg(feature = "dashboard")]
    if args.tui {
        use skrills_dashboard::cold_window::{run_tui, QuotaFn, TuiOptions};
        use skrills_snapshot::ResearchQuota;

        let quota_dispatcher = Arc::clone(&dispatcher);
        let quota: QuotaFn = Box::new(move || {
            // Mirror `ResearchQuotaSource for Arc<BucketedBudget>`: floor
            // available so a partial token never advertises a fetch that
            // would block, and derive used = total - available.
            let s = quota_dispatcher.current_state();
            let available = s.available().max(0.0).floor() as u32;
            let total = s.rate_per_hour();
            ResearchQuota::new(total.saturating_sub(available), total)
        });
        let opts = TuiOptions {
            budget_ceiling: args.alert_budget,
            bell_enabled: !args.no_bell,
        };
        let tui = run_tui(engine.subscribe(), shutdown_rx.clone(), Some(quota), opts);
        tokio::pin!(tui);
        let tui_result = tokio::select! {
            result = &mut tui => result,
            signal = signals.recv() => {
                tracing::info!(?signal, "shutdown signal received; closing the TUI");
                let _ = shutdown_tx.send(true);
                tokio::spawn(signals.exit_on_next());
                tui.await
            }
        };

        let _ = shutdown_tx.send(true);
        shut_down(producer_handle, server_handle).await;
        return tui_result;
    }

    #[cfg(not(feature = "dashboard"))]
    if args.tui {
        anyhow::bail!("--tui requires the `dashboard` feature, which was not compiled in");
    }

    // Wait for a stop signal, or for the browser server to end on its own: a server that fails while running is the command's error, not
    // something to find out about at Ctrl-C.
    let mut server_handle = server_handle;
    let server_ended = match server_handle.as_mut() {
        Some(server) => tokio::select! {
            _ = signals.recv() => None,
            joined = server => Some(joined),
        },
        None => {
            signals.recv().await;
            None
        }
    };
    if let Some(joined) = server_ended {
        let _ = shutdown_tx.send(true);
        shut_down(producer_handle, None).await;
        return match joined {
            Ok(Ok(())) => Err(anyhow::anyhow!("the browser surface stopped unexpectedly")),
            Ok(Err(e)) => Err(e.context("browser surface failed")),
            Err(e) => Err(anyhow::anyhow!("browser surface task ended: {e}")),
        };
    }
    tracing::info!("shutdown signal received; tearing down");
    tokio::spawn(signals.exit_on_next());
    let _ = shutdown_tx.send(true);
    shut_down(producer_handle, server_handle).await;
    Ok(())
}

/// Waits up to the 2-second budget (spec § 3) for the producer and server to
/// finish, then aborts whatever is still running. Dropping a `JoinHandle`
/// only detaches its task, so a stuck task has to be aborted explicitly.
async fn shut_down(
    producer: tokio::task::JoinHandle<Result<()>>,
    server: Option<tokio::task::JoinHandle<Result<()>>>,
) {
    let aborts: Vec<tokio::task::AbortHandle> = std::iter::once(&producer)
        .chain(server.as_ref())
        .map(|h| h.abort_handle())
        .collect();
    let cleanup = async {
        await_task_handle(producer, "producer").await;
        if let Some(h) = server {
            await_task_handle(h, "server").await;
        }
    };
    match tokio::time::timeout(Duration::from_secs(2), cleanup).await {
        Ok(()) => tracing::info!("clean shutdown"),
        Err(_) => {
            for handle in &aborts {
                handle.abort();
            }
            tracing::warn!("shutdown did not complete within 2s; aborted the remaining tasks");
        }
    }
}

/// Keeps the kill-switch marker at `path` in step with the switch: created
/// once it engages, removed when it releases. Another cold-window shares the
/// path and removes the marker when it releases, so one still engaged puts it
/// back on its next tick.
fn hold_marker(engaged: bool, path: &std::path::Path, held: &mut Option<EngagedMarker>) {
    if !engaged {
        *held = None;
        return;
    }
    let written = match held {
        Some(marker) => marker.ensure_present(),
        None => EngagedMarker::create(path).map(|marker| *held = Some(marker)),
    };
    if let Err(e) = written {
        tracing::error!(
            path = %path.display(),
            error = %e,
            "kill switch engaged but its marker could not be written; syncs in other processes are not stopped"
        );
    }
}

/// Producer loop: synthesize a `TickInput` from the local environment
/// every `next_tick_ms` (read from the most recent snapshot) and call
/// `engine.tick`. Demo body uses a small synthetic ledger that
/// grows over time so the alert policy gets exercised, but plugin
/// participation is real: each tick re-walks
/// `<plugins_dir>/*/health.toml` cold and feeds the result to the
/// engine. Skill tokens come from real discovery in both modes.
// Each argument is a separate CLI setting; the tests drive them one by one.
#[allow(clippy::too_many_arguments)]
async fn producer_loop(
    engine: Arc<ColdWindowEngine>,
    base_tick_ms: u64,
    no_adaptive: bool,
    demo: bool,
    plugins_dir: PathBuf,
    skill_dirs: Vec<PathBuf>,
    mut shutdown: watch::Receiver<bool>,
    kill_switch_marker: Option<PathBuf>,
) -> Result<()> {
    let mut tick_count: u64 = 0;
    let mut next_delay_ms = base_tick_ms;
    let plugin_collector = Arc::new(PluginHealthCollector::new(plugins_dir));
    // Wire the `--skill-dir` flag through to a real per-tick walk.
    // When the operator supplied no dirs the collector short-circuits
    // to empty; the producer keeps the synthetic demo ledger so the
    // dashboard stays interactive in that mode.
    let skill_collector = Arc::new(SkillCollector::new(skill_dirs));
    // Dropped with this future, so shutdown, an error and an abort all
    // remove the marker.
    let mut held_marker: Option<EngagedMarker> = None;
    loop {
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                // A dropped sender is a shutdown too: `changed()` would
                // return `Err` at once on every turn and spin the loop.
                if changed.is_err() || *shutdown.borrow() {
                    tracing::info!("producer received shutdown");
                    break;
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(next_delay_ms)) => {
                tick_count += 1;
                let input = if demo {
                    build_demo_input(tick_count, no_adaptive)
                } else {
                    build_live_input(no_adaptive)
                };
                let Some(mut input) = input else {
                    // Clock precedes UNIX_EPOCH (NTP recovery / container
                    // time-warp / VM resume). Skip the tick rather than
                    // fabricate a zero timestamp; the next loop iteration
                    // will retry with a fresh clock read.
                    tracing::warn!(
                        tick_count,
                        "system clock precedes UNIX_EPOCH; skipping tick"
                    );
                    continue;
                };
                // Real plugin participation each tick. Cold rewalk,
                // never cached, per the spec contract. The
                // walk runs on the blocking pool so the runtime's
                // worker threads stay free for IO-bound tasks (SSE
                // subscribers, signal handlers).
                let collector = Arc::clone(&plugin_collector);
                let collector_output = match tokio::task::spawn_blocking(move || {
                    collector.collect()
                })
                .await
                {
                    Ok(out) => out,
                    Err(join_err) => {
                        tracing::warn!(
                            error = ?join_err,
                            "plugin collector spawn_blocking task failed; \
                             skipping plugin participation for this tick"
                        );
                        continue;
                    }
                };
                input = input.with_plugin_collector_output(collector_output);

                // Real per-tick skill discovery on the blocking
                // pool. When no skill-dirs are configured the collector
                // is empty and we keep the synthetic demo ledger so the
                // dashboard stays alive without flags.
                if !skill_collector.is_empty() {
                    let collector = Arc::clone(&skill_collector);
                    let skill_output = match tokio::task::spawn_blocking(move || {
                        collector.collect()
                    })
                    .await
                    {
                        Ok(out) => out,
                        Err(join_err) => {
                            tracing::warn!(
                                error = ?join_err,
                                "skill collector spawn_blocking task failed; \
                                 keeping synthetic demo ledger this tick"
                            );
                            Default::default()
                        }
                    };
                    if !skill_output.entries.is_empty() {
                        // Replace the synthetic `skill://demo` entries
                        // with real attribution from the configured
                        // skill_dirs while preserving demo per_mcp /
                        // per_plugin (no MCP collector exists in v0.8.0).
                        input.token_ledger.per_skill = skill_output.entries;
                        let skill_sum: u64 = input
                            .token_ledger
                            .per_skill
                            .iter()
                            .map(|e| e.tokens)
                            .sum();
                        let mcp_sum: u64 = input
                            .token_ledger
                            .per_mcp
                            .iter()
                            .map(|e| e.tokens)
                            .sum();
                        let plugin_sum: u64 = input
                            .token_ledger
                            .per_plugin
                            .iter()
                            .map(|e| e.tokens)
                            .sum();
                        input.token_ledger.total = TokenTotal::new(skill_sum + mcp_sum + plugin_sum);
                    }
                    for malformed in skill_output.malformed {
                        tracing::warn!(
                            source = %malformed.source,
                            error = %malformed.error_message,
                            "skill discovery surfaced malformed entry"
                        );
                    }
                }

                let snap = engine.tick(input);
                if let Some(path) = kill_switch_marker.as_deref() {
                    hold_marker(engine.kill_switch().is_engaged(), path, &mut held_marker);
                }
                next_delay_ms = if no_adaptive {
                    base_tick_ms
                } else {
                    snap.next_tick_ms.max(MIN_TICK_MS)
                };
            }
        }
    }
    Ok(())
}

/// The default engine, with the adaptive cadence based on `base_tick_ms`
/// instead of the cadence's own 2 s default.
fn build_engine(alert_budget: u64, base_tick_ms: u64) -> ColdWindowEngine {
    ColdWindowEngine::with_strategies(
        Box::new(LoadAwareCadence::new().with_base(Duration::from_millis(base_tick_ms))),
        Box::new(LayeredAlertPolicy::for_budget(BudgetCeiling::new(
            alert_budget,
        ))),
        Box::new(DefaultHintScorer(MultiSignalScorer::new())),
        Box::new(FieldwiseDiff::new()),
    )
    .with_budget_ceiling(BudgetCeiling::new(alert_budget))
}

/// The load sample for a tick: zeroed under `--no-adaptive`.
fn load_sample(no_adaptive: bool) -> LoadSample {
    if no_adaptive {
        LoadSample::default()
    } else {
        LoadSample {
            loadavg_1min: read_loadavg_1min(),
            last_edit_age_ms: None,
        }
    }
}

/// A tick with no invented data: an empty ledger, no hints and no research,
/// for the producer to fill from the skill and plugin collectors. `None`
/// when the clock precedes `UNIX_EPOCH`, as for [`build_demo_input`].
fn build_live_input(no_adaptive: bool) -> Option<TickInput> {
    let timestamp_ms = current_ms_checked()?;
    Some(
        TickInput::empty()
            .with_timestamp_ms(timestamp_ms)
            .with_token_ledger(TokenLedger::default())
            .with_load_sample(load_sample(no_adaptive)),
    )
}

/// Synthetic per-tick token growth for the demo producer.
///
/// Sized so a session steps through every tier of the 4-tier policy —
/// Advisory (20K) → Caution (50K) → Warning (80% of ceiling) →
/// kill-switch (100%) — within ~13 ticks. At the README recording's
/// 500 ms tick that is a watchable ~6.5 s climb against the default
/// 100K ceiling, with each tier a discrete on-screen step rather than
/// a single jump straight to the budget Warning.
const DEMO_TOKENS_PER_TICK: u64 = 8_000;

/// Demo hint catalog: `(uri, category, message, frequency, impact,
/// ease_score, age_days)`. One row is revealed per tick so the Hints
/// pane visibly fills in during the demo instead of starting (and
/// staying) empty. Spans the recommender's category taxonomy so the
/// `1`–`5` category filters all have something to match. Replace with
/// real recommender output alongside the token-attribution follow-up.
const DEMO_HINTS: &[(&str, HintCategory, &str, u32, f64, f64, f64)] = &[
    (
        "skill://verbose-guide",
        HintCategory::Token,
        "split into modules to shed ~1.2K idle tokens",
        12,
        8.4,
        7.0,
        3.0,
    ),
    (
        "mcp://github",
        HintCategory::Redundancy,
        "36 tools exposed; prune unused to cut ~4.8K tokens",
        7,
        7.1,
        5.5,
        1.0,
    ),
    (
        "skill://api-helper",
        HintCategory::Validation,
        "frontmatter fails schema since v0.7.2",
        5,
        6.8,
        8.0,
        6.0,
    ),
    (
        "skill://review",
        HintCategory::SyncDrift,
        "Claude Code copy is 3 edits ahead of Codex",
        4,
        5.6,
        6.5,
        2.0,
    ),
    (
        "skill://old-notes",
        HintCategory::Quality,
        "score 0.41 — below the 0.60 quality floor",
        3,
        4.9,
        4.0,
        9.0,
    ),
    (
        "skill://git-commit",
        HintCategory::Redundancy,
        "duplicates skill://acp commit-message logic",
        6,
        6.2,
        5.0,
        4.0,
    ),
];

/// Demo research catalog: `(fingerprint, channel, title, url, score)`.
/// Research is pull-only and arrives asynchronously, so the demo
/// reveals one finding every other tick — a slower trickle than the
/// hints — to mimic the dispatcher fetching in the background.
const DEMO_RESEARCH: &[(&str, ResearchChannel, &str, &str, f64)] = &[
    (
        "token-budget-advisory",
        ResearchChannel::HackerNews,
        "Expensively Quadratic: why long contexts cost more",
        "https://news.ycombinator.com/item?id=43210000",
        284.0,
    ),
    (
        "mcp-overhead",
        ResearchChannel::Lobsters,
        "Taming MCP token overhead in practice",
        "https://lobste.rs/s/mcp-overhead",
        96.0,
    ),
    (
        "skill-schema",
        ResearchChannel::GitHub,
        "anthropics/skills — canonical skill schema",
        "https://github.com/anthropics/skills",
        1820.0,
    ),
    (
        "mode-collapse",
        ResearchChannel::Paper,
        "Verbalized Sampling mitigates mode collapse",
        "https://arxiv.org/abs/2510.01234",
        0.91,
    ),
    (
        "alarm-management",
        ResearchChannel::Triz,
        "Aviation CRM two-challenge rule → agent retry guards",
        "https://example.org/triz/crm",
        0.78,
    ),
];

/// Reveal the first `tick_count` demo hints, capped at the catalog
/// size, so the Hints pane fills in one row per tick.
fn demo_hints(tick_count: u64) -> Vec<Hint> {
    let visible = (tick_count as usize).min(DEMO_HINTS.len());
    DEMO_HINTS[..visible]
        .iter()
        .map(
            |&(uri, category, message, frequency, impact, ease_score, age_days)| Hint {
                uri: uri.to_string(),
                category,
                message: message.to_string(),
                frequency,
                impact,
                ease_score,
                age_days,
            },
        )
        .collect()
}

/// Reveal one demo research finding every other tick, capped at the
/// catalog size, so the Research pane populates as a background trickle.
fn demo_research(tick_count: u64, fetched_at_ms: u64) -> Vec<ResearchFinding> {
    let visible = (tick_count / 2) as usize;
    let visible = visible.min(DEMO_RESEARCH.len());
    DEMO_RESEARCH[..visible]
        .iter()
        .map(
            |&(fingerprint, channel, title, url, score)| ResearchFinding {
                fingerprint: fingerprint.into(),
                channel,
                title: title.to_string(),
                url: url.to_string(),
                score,
                fetched_at_ms,
            },
        )
        .collect()
}

/// Build a synthetic `TickInput` that exercises the alert pipeline.
///
/// Token totals scale with `tick_count` so a long-running session
/// crosses Advisory → Caution → Warning thresholds; the chaos-style
/// trajectory shows the dashboard "doing something" during a demo. The
/// producer also reveals hints and research findings progressively (see
/// [`demo_hints`] and [`demo_research`]) so the Hints and Research panes
/// fill in live rather than staying empty. Replace with real discovery
/// and analyze::tokens attribution in a follow-up.
///
/// Returns `None` when the system clock precedes `UNIX_EPOCH` (NTP
/// recovery, container time-warp, VM resume). The caller must skip
/// the tick rather than fabricate `timestamp_ms = 0`, a synthesized
/// zero would propagate through the engine's monotonic guards and
/// silently corrupt cadence/dwell/alert hysteresis.
fn build_demo_input(tick_count: u64, no_adaptive: bool) -> Option<TickInput> {
    let timestamp_ms = current_ms_checked()?;
    let total = tick_count.saturating_mul(DEMO_TOKENS_PER_TICK);
    let load_sample = load_sample(no_adaptive);
    let token_ledger = TokenLedger {
        per_skill: vec![TokenEntry {
            source: "skill://demo".into(),
            tokens: total / 2,
        }],
        per_plugin: vec![],
        per_mcp: vec![TokenEntry {
            source: "mcp://demo".into(),
            tokens: total / 2,
        }],
        conversation_cache_reads: 0,
        conversation_cache_writes: 0,
        total: total.into(),
    };
    Some(
        TickInput::empty()
            .with_timestamp_ms(timestamp_ms)
            .with_token_ledger(token_ledger)
            .with_load_sample(load_sample)
            .with_raw_hints(demo_hints(tick_count))
            .with_research_findings(demo_research(tick_count, timestamp_ms)),
    )
}

/// Serve the cold-window router on an already bound `listener` with axum's
/// graceful-shutdown future tied to `shutdown_rx`. Returns when the
/// server has fully drained.
async fn run_browser(
    state: ColdWindowDashboardState,
    listener: tokio::net::TcpListener,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    let app = cold_window_routes(state);
    let shutdown = async move {
        // Wait for the watch channel to flip to true.
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            if shutdown_rx.changed().await.is_err() {
                break;
            }
        }
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .context("axum::serve")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::{Arc, Mutex};

    /// Shared in-memory writer for capturing tracing output. Cloned
    /// across thread/task boundaries so the test can inspect what the
    /// subscriber wrote regardless of which worker emitted the event.
    #[derive(Clone, Default)]
    struct CaptureWriter {
        buf: Arc<Mutex<Vec<u8>>>,
    }

    impl CaptureWriter {
        fn contents(&self) -> String {
            String::from_utf8_lossy(&self.buf.lock().unwrap()).to_string()
        }
    }

    impl io::Write for CaptureWriter {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.buf.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CaptureWriter {
        type Writer = CaptureWriter;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn build_demo_input_scales_tokens_with_tick_count() {
        let i1 = build_demo_input(1, true).expect("clock available in test env");
        let i10 = build_demo_input(10, true).expect("clock available in test env");
        let i100 = build_demo_input(100, true).expect("clock available in test env");
        assert_eq!(i1.token_ledger.total.get(), DEMO_TOKENS_PER_TICK);
        assert_eq!(i10.token_ledger.total.get(), 10 * DEMO_TOKENS_PER_TICK);
        assert_eq!(i100.token_ledger.total.get(), 100 * DEMO_TOKENS_PER_TICK);
    }

    #[test]
    fn build_demo_input_token_trajectory_crosses_every_alert_tier() {
        // The reshot README demo must visibly step through the full
        // 4-tier policy, not just the budget Warning. With the default
        // 100K ceiling the static Advisory (20K) and Caution (50K)
        // thresholds and the 80%/100% Warning bands must all be reached
        // within a watchable handful of ticks.
        let advisory = 20_000u64;
        let caution = 50_000u64;
        let warning = 80_000u64; // 80% of the 100K demo ceiling
        let kill = 100_000u64; // hard ceiling
        let total_at = |t: u64| {
            build_demo_input(t, true)
                .expect("clock available")
                .token_ledger
                .total
                .get()
        };
        assert!(total_at(3) >= advisory, "advisory crossed by ~tick 3");
        assert!(total_at(7) >= caution, "caution crossed by ~tick 7");
        assert!(total_at(10) >= warning, "warning crossed by ~tick 10");
        assert!(total_at(13) >= kill, "kill-switch crossed by ~tick 13");
        // Still ramps gradually so each tier is a discrete on-screen step.
        assert!(total_at(2) < advisory, "tier 1 not skipped on tick 2");
    }

    #[test]
    fn build_demo_input_populates_hints_progressively_then_caps() {
        // Hints pane starts empty in the legacy fixture; the reshoot
        // requires it to fill in over the first few ticks (a "live"
        // feel) and then hold steady at the catalog size.
        let early = build_demo_input(1, true).expect("clock available");
        let mid = build_demo_input(4, true).expect("clock available");
        let late = build_demo_input(50, true).expect("clock available");
        assert!(
            early.raw_hints.len() < mid.raw_hints.len(),
            "hints must accrue as ticks advance ({} !< {})",
            early.raw_hints.len(),
            mid.raw_hints.len()
        );
        assert_eq!(
            late.raw_hints.len(),
            DEMO_HINTS.len(),
            "hints cap at the catalog size once fully revealed"
        );
    }

    #[test]
    fn build_demo_input_hints_span_multiple_categories() {
        use std::collections::HashSet;
        let i = build_demo_input(50, true).expect("clock available");
        let cats: HashSet<_> = i.raw_hints.iter().map(|h| h.category).collect();
        assert!(
            cats.len() >= 3,
            "demo hints should exercise >=3 categories, got {}",
            cats.len()
        );
    }

    #[test]
    fn build_demo_input_populates_research_progressively_then_caps() {
        // Research is pull-only and trickles in asynchronously; the
        // demo should show it populating over time, slower than hints.
        let early = build_demo_input(1, true).expect("clock available");
        let late = build_demo_input(50, true).expect("clock available");
        assert!(
            early.research_findings.len() < late.research_findings.len(),
            "research must populate as ticks advance"
        );
        assert_eq!(
            late.research_findings.len(),
            DEMO_RESEARCH.len(),
            "research caps at the catalog size once fully fetched"
        );
    }

    #[test]
    fn build_demo_input_with_no_adaptive_zeros_load_sample() {
        let i = build_demo_input(5, true).expect("clock available in test env");
        assert_eq!(i.load_sample.loadavg_1min, 0.0);
        assert!(i.load_sample.last_edit_age_ms.is_none());
    }

    /// `--tick-rate-ms` sets the adaptive cadence base, so every tick after
    /// the first keeps it rather than falling back to the 2 s default.
    #[test]
    fn tick_rate_sets_the_adaptive_cadence_base_for_later_ticks() {
        let engine = build_engine(u64::MAX, 1_000);
        let input = build_demo_input(1, true).expect("clock available in test env");

        let snap = engine.tick(input);

        assert_eq!(snap.next_tick_ms, 1_000);
    }

    #[test]
    fn build_demo_input_partitions_total_between_skill_and_mcp() {
        let i = build_demo_input(40, true).expect("clock available in test env");
        let skill_total: u64 = i.token_ledger.per_skill.iter().map(|e| e.tokens).sum();
        let mcp_total: u64 = i.token_ledger.per_mcp.iter().map(|e| e.tokens).sum();
        assert_eq!(skill_total + mcp_total, i.token_ledger.total.get());
    }

    #[test]
    fn build_demo_input_emits_real_unix_millis_timestamp() {
        // Regression: producer must surface a real epoch-ms timestamp,
        // not the fabricated `0` of the pre-fix `now_ms` helper. We can
        // only assert the lower bound (clocks vary), so check that the
        // value lands in a sensible "after 2020" window.
        let twenty_twenty_unix_ms = 1_577_836_800_000u64; // 2020-01-01T00:00:00Z
        let i = build_demo_input(1, true).expect("clock available in test env");
        assert!(
            i.timestamp_ms >= twenty_twenty_unix_ms,
            "expected real epoch-ms timestamp; got {}",
            i.timestamp_ms
        );
    }

    #[tokio::test]
    async fn producer_loop_terminates_on_shutdown() {
        let engine = Arc::new(ColdWindowEngine::with_defaults(BudgetCeiling::new(100_000)));
        let (tx, rx) = watch::channel(false);
        let handle = tokio::spawn(producer_loop(
            Arc::clone(&engine),
            50,
            true,
            true,
            PathBuf::from("/nonexistent-plugins-test"),
            Vec::new(),
            rx,
            None,
        ));
        // Let the producer fire a few ticks.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = tx.send(true);
        // Should terminate within a small budget (well below the 2s
        // shutdown budget guaranteed by the caller).
        let result = tokio::time::timeout(Duration::from_secs(1), handle).await;
        assert!(result.is_ok(), "producer did not terminate within 1s");
    }

    #[tokio::test]
    async fn producer_loop_drives_engine_versions_forward() {
        let engine = Arc::new(ColdWindowEngine::with_defaults(BudgetCeiling::new(100_000)));
        let mut rx = engine.subscribe();
        let (tx, shutdown_rx) = watch::channel(false);
        let _handle = tokio::spawn(producer_loop(
            Arc::clone(&engine),
            30,
            true,
            true,
            PathBuf::from("/nonexistent-plugins-test"),
            Vec::new(),
            shutdown_rx,
            None,
        ));

        let mut last_version = 0;
        for _ in 0..3 {
            match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
                Ok(Ok(snap)) => {
                    assert!(
                        snap.version > last_version,
                        "version did not advance: {} <= {}",
                        snap.version,
                        last_version
                    );
                    last_version = snap.version;
                }
                _ => panic!("did not receive snapshot in time"),
            }
        }
        let _ = tx.send(true);
    }

    /// A dropped shutdown sender made `changed()` return `Err` at once, and
    /// the biased `select!` spun on it forever instead of stopping.
    #[tokio::test]
    async fn producer_loop_stops_when_the_shutdown_sender_is_dropped() {
        let engine = Arc::new(ColdWindowEngine::with_defaults(BudgetCeiling::new(100_000)));
        let (tx, shutdown_rx) = watch::channel(false);
        drop(tx);

        let finished = tokio::time::timeout(
            Duration::from_secs(2),
            producer_loop(
                engine,
                60_000,
                true,
                true,
                PathBuf::from("/nonexistent-plugins-test"),
                vec![],
                shutdown_rx,
                None,
            ),
        )
        .await;

        assert!(
            finished.is_ok(),
            "producer kept running after the sender dropped"
        );
    }

    #[tokio::test]
    async fn producer_loop_consumes_skill_dirs_into_per_skill_attribution() {
        // Regression: the `--skill-dir` flag must actually drive
        // per-tick discovery, not be silently dropped (`_skill_dirs`).
        // Set up a tempdir with two real SKILL.md files
        // and assert that the broadcast snapshots include them in
        // `token_ledger.per_skill`, not the synthetic `skill://demo`.
        use tempfile::TempDir;

        let tmp = TempDir::new().expect("tempdir");
        let alpha = tmp.path().join("alpha");
        let beta = tmp.path().join("beta");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        std::fs::write(alpha.join("SKILL.md"), "alpha body").unwrap();
        std::fs::write(beta.join("SKILL.md"), "beta body").unwrap();

        let engine = Arc::new(ColdWindowEngine::with_defaults(BudgetCeiling::new(100_000)));
        let mut rx = engine.subscribe();
        let (tx, shutdown_rx) = watch::channel(false);
        let _handle = tokio::spawn(producer_loop(
            Arc::clone(&engine),
            30,
            true,
            true,
            PathBuf::from("/nonexistent-plugins-test"),
            vec![tmp.path().to_path_buf()],
            shutdown_rx,
            None,
        ));

        // Walk a few snapshots until we see one that picked up the
        // skill collector (the very first tick may race the spawn of
        // the blocking task; allow up to 4 ticks before failing).
        let mut found_alpha = false;
        let mut found_beta = false;
        for _ in 0..4 {
            match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
                Ok(Ok(snap)) => {
                    for entry in &snap.token_ledger.per_skill {
                        if entry.source == "skill://alpha" {
                            found_alpha = true;
                        }
                        if entry.source == "skill://beta" {
                            found_beta = true;
                        }
                    }
                    if found_alpha && found_beta {
                        break;
                    }
                }
                _ => panic!("did not receive snapshot in time"),
            }
        }
        let _ = tx.send(true);

        assert!(
            found_alpha,
            "alpha skill missing from per_skill, flag was dropped"
        );
        assert!(
            found_beta,
            "beta skill missing from per_skill, flag was dropped"
        );
    }

    #[test]
    fn cold_window_args_parse_with_defaults() {
        use clap::Parser;

        #[derive(Parser, Debug)]
        struct TestCli {
            #[command(flatten)]
            args: ColdWindowArgs,
        }

        let cli = TestCli::parse_from(["test"]);
        assert_eq!(cli.args.alert_budget, 100_000);
        assert_eq!(cli.args.research_rate, 10);
        assert_eq!(cli.args.port, 8888);
        assert!(!cli.args.browser);
        assert!(!cli.args.tui);
        assert!(!cli.args.no_bell);
        assert!(!cli.args.no_adaptive);
        assert!(cli.args.tick_rate_ms.is_none());
    }

    #[tokio::test]
    async fn await_task_handle_logs_error_when_producer_panics() {
        // Simulate a panicking producer task and assert the
        // `tracing::error!` call fires, instead of the previous
        // `let _ = handle.await;` which dropped the JoinError silently.
        let writer = CaptureWriter::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let handle: tokio::task::JoinHandle<Result<()>> =
            tokio::spawn(async { panic!("simulated producer crash") });
        await_task_handle(handle, "producer").await;

        let logs = writer.contents();
        assert!(
            logs.contains("ERROR"),
            "expected ERROR-level log, got:\n{logs}"
        );
        assert!(
            logs.contains("producer task panicked"),
            "expected panic message, got:\n{logs}"
        );
    }

    #[tokio::test]
    async fn await_task_handle_logs_warn_when_task_aborted() {
        // An aborted task surfaces as a (non-panic) JoinError;
        // it must hit the WARN arm instead of being dropped.
        let writer = CaptureWriter::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let handle: tokio::task::JoinHandle<Result<()>> = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(())
        });
        handle.abort();
        await_task_handle(handle, "server").await;

        let logs = writer.contents();
        assert!(
            logs.contains("WARN"),
            "expected WARN-level log, got:\n{logs}"
        );
        assert!(
            logs.contains("server task ended unexpectedly"),
            "expected unexpected-end message, got:\n{logs}"
        );
    }

    #[tokio::test]
    async fn await_task_handle_is_silent_on_clean_exit() {
        let writer = CaptureWriter::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let handle: tokio::task::JoinHandle<Result<()>> = tokio::spawn(async { Ok(()) });
        await_task_handle(handle, "producer").await;

        let logs = writer.contents();
        assert!(
            !logs.contains("panicked"),
            "clean exit must not log panic, got:\n{logs}"
        );
        assert!(
            !logs.contains("ended unexpectedly"),
            "clean exit must not log unexpected end, got:\n{logs}"
        );
    }

    #[tokio::test]
    async fn await_task_handle_logs_error_when_task_returns_err() {
        // A task that joins cleanly but returns `Err(...)` is a real
        // failure (e.g. the browser server bound a busy port). The old
        // `Ok(_) => {}` arm swallowed it; the inner error must now
        // surface at ERROR level.
        let writer = CaptureWriter::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let handle: tokio::task::JoinHandle<Result<()>> =
            tokio::spawn(async { Err(anyhow::anyhow!("simulated server bind failure")) });
        await_task_handle(handle, "server").await;

        let logs = writer.contents();
        assert!(
            logs.contains("ERROR"),
            "expected ERROR-level log, got:\n{logs}"
        );
        assert!(
            logs.contains("server task failed"),
            "expected task-failed message, got:\n{logs}"
        );
        assert!(
            logs.contains("simulated server bind failure"),
            "expected the inner error to be surfaced, got:\n{logs}"
        );
    }

    #[test]
    fn research_rate_one_caps_dispatcher_at_one_per_hour() {
        // A `--research-rate 1` flag must yield a dispatcher whose
        // capacity is exactly 1/hour. Build the same `BucketedBudget`
        // the runner builds and observe the snapshot.
        let dispatcher = BucketedBudget::in_memory(1);
        let snap = dispatcher.current_state();
        assert_eq!(snap.rate_per_hour(), 1);
        assert_eq!(snap.available(), 1.0);
    }

    #[tokio::test]
    async fn producer_collect_runs_in_blocking_pool() {
        // Regression: `producer_loop` previously called
        // `plugin_collector.collect()` directly on a runtime worker,
        // which can stall the executor under slow filesystems. The fix
        // wraps the call in `tokio::task::spawn_blocking`. We verify
        // the loop continues to drive snapshots forward through the
        // bus even when the plugins dir does not exist (collect()
        // returns empty), which exercises the spawn_blocking path.
        let engine = Arc::new(ColdWindowEngine::with_defaults(BudgetCeiling::new(100_000)));
        let mut rx = engine.subscribe();
        let (tx, shutdown_rx) = watch::channel(false);
        let _handle = tokio::spawn(producer_loop(
            Arc::clone(&engine),
            30,
            true,
            true,
            PathBuf::from("/nonexistent-plugins-test"),
            Vec::new(),
            shutdown_rx,
            None,
        ));
        let snap = tokio::time::timeout(Duration::from_millis(500), rx.recv())
            .await
            .expect("snapshot did not arrive in time")
            .expect("bus closed");
        // The plugins dir does not exist, so the collector returns
        // empty; assert the engine still ticked at least once.
        assert!(snap.version >= 1);
        assert!(snap.plugin_health.is_empty());
        let _ = tx.send(true);
    }

    /// Sync runs in other processes, so an engaged switch has to leave a
    /// marker they can see, and the marker must go when cold-window stops.
    #[tokio::test]
    async fn producer_loop_holds_the_kill_switch_marker_while_engaged() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join(".skrills/kill-switch.pid");
        // The demo ledger is far above a ten-token ceiling.
        let engine = Arc::new(ColdWindowEngine::with_defaults(BudgetCeiling::new(10)));
        let (tx, rx) = watch::channel(false);
        let handle = tokio::spawn(producer_loop(
            Arc::clone(&engine),
            20,
            true,
            true,
            PathBuf::from("/nonexistent-plugins-test"),
            Vec::new(),
            rx,
            Some(marker.clone()),
        ));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !marker.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(engine.kill_switch().is_engaged());
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap(),
            std::process::id().to_string()
        );

        let _ = tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        assert!(!marker.exists(), "marker must be removed on shutdown");
    }

    /// Another cold-window that releases removes the marker both share, so a
    /// process still engaged has to put it back.
    #[test]
    fn hold_marker_restores_a_marker_that_went_away() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("kill-switch.pid");
        let mut held = None;
        hold_marker(true, &path, &mut held);
        std::fs::remove_file(&path).unwrap();

        hold_marker(true, &path, &mut held);

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
        hold_marker(false, &path, &mut held);
        assert!(!path.exists());
    }

    #[test]
    fn kill_switch_engages_when_engine_observes_budget_breach() {
        // A switch shared with the engine engages once
        // a tick crosses the budget ceiling. We construct the engine
        // exactly the way `run` does, via `with_defaults` then
        // `with_kill_switch`, so any drift in that chain breaks this
        // assertion.
        use skrills_analyze::cold_window::engine::TickInput;
        let kill_switch = KillSwitch::new();
        assert!(!kill_switch.is_engaged());
        let engine = ColdWindowEngine::with_defaults(BudgetCeiling::new(10_000))
            .with_kill_switch(kill_switch.clone());
        // Drive a tick whose token total is at the ceiling. The engine
        // engages the switch in `tick()` per FR12.
        let breach = TickInput::empty().with_token_ledger(TokenLedger {
            per_skill: vec![],
            per_plugin: vec![],
            per_mcp: vec![TokenEntry {
                source: "mcp://breach".into(),
                tokens: 10_000,
            }],
            conversation_cache_reads: 0,
            conversation_cache_writes: 0,
            total: TokenTotal::new(10_000),
        });
        let _ = engine.tick(breach);
        assert!(
            kill_switch.is_engaged(),
            "kill-switch must engage when token total reaches budget"
        );
    }

    #[test]
    fn skill_dirs_arg_propagates_through_merge_extra_dirs() {
        // The user-provided `--skill-dir` paths flow through the
        // same `merge_extra_dirs` helper that the rest of the server
        // uses, so a future producer that takes a real skill collector
        // sees them. Until that producer lands, this contract pins the
        // call site so it can't silently drop the field.
        let cli_dirs = vec![PathBuf::from("/tmp/skrills-test-a")];
        let merged = merge_extra_dirs(&cli_dirs);
        assert!(
            merged
                .iter()
                .any(|p| p == &PathBuf::from("/tmp/skrills-test-a")),
            "merge_extra_dirs must include the CLI-supplied dir, got: {merged:?}"
        );
    }

    #[test]
    fn cold_window_args_parse_with_overrides() {
        use clap::Parser;

        #[derive(Parser, Debug)]
        struct TestCli {
            #[command(flatten)]
            args: ColdWindowArgs,
        }

        let cli = TestCli::parse_from([
            "test",
            "--alert-budget",
            "50000",
            "--research-rate",
            "5",
            "--port",
            "9000",
            "--browser",
            "--tui",
            "--no-bell",
            "--no-adaptive",
            "--tick-rate-ms",
            "500",
            "--skill-dir",
            "/tmp/skills",
        ]);
        assert_eq!(cli.args.alert_budget, 50_000);
        assert_eq!(cli.args.research_rate, 5);
        assert_eq!(cli.args.port, 9000);
        assert!(cli.args.browser);
        assert!(cli.args.tui);
        assert!(cli.args.no_bell);
        assert!(cli.args.no_adaptive);
        assert_eq!(cli.args.tick_rate_ms, Some(500));
        assert_eq!(cli.args.skill_dirs.len(), 1);
    }

    #[derive(clap::Parser, Debug)]
    struct ArgsCli {
        #[command(flatten)]
        args: ColdWindowArgs,
    }

    /// IN-18: a budget below 3 cannot hold ordered alert tiers (advisory >= 1,
    /// caution above it, warning at the ceiling).
    #[test]
    fn alert_budget_below_three_is_rejected() {
        use clap::Parser;
        for bad in ["0", "1", "2"] {
            assert!(
                ArgsCli::try_parse_from(["t", "--alert-budget", bad]).is_err(),
                "--alert-budget {bad} must be rejected"
            );
        }
        let ok = ArgsCli::try_parse_from(["t", "--alert-budget", "3"]).unwrap();
        assert_eq!(ok.args.alert_budget, 3);
    }

    #[test]
    fn demo_is_off_by_default() {
        use clap::Parser;
        assert!(!ArgsCli::parse_from(["t"]).args.demo);
        assert!(ArgsCli::parse_from(["t", "--demo"]).args.demo);
    }

    /// SA-15: without `--demo` the engine was fed invented MCP tokens, hints
    /// and research, which tripped the default budget within ~25 ticks.
    #[test]
    fn live_input_carries_no_invented_data() {
        let input = build_live_input(true).expect("clock available");
        assert_eq!(input.token_ledger.total.get(), 0);
        assert!(input.token_ledger.per_mcp.is_empty());
        assert!(input.token_ledger.per_skill.is_empty());
        assert!(input.raw_hints.is_empty());
        assert!(input.research_findings.is_empty());
    }

    #[tokio::test]
    async fn producer_without_demo_publishes_no_demo_sources() {
        let engine = Arc::new(ColdWindowEngine::with_defaults(BudgetCeiling::new(100_000)));
        let mut rx = engine.subscribe();
        let (tx, shutdown_rx) = watch::channel(false);
        let _handle = tokio::spawn(producer_loop(
            Arc::clone(&engine),
            MIN_TICK_MS,
            true,
            false,
            PathBuf::from("/nonexistent-plugins-test"),
            Vec::new(),
            shutdown_rx,
            None,
        ));
        for _ in 0..3 {
            let snap = tokio::time::timeout(Duration::from_millis(500), rx.recv())
                .await
                .expect("snapshot in time")
                .expect("snapshot");
            assert_eq!(snap.token_ledger.total.get(), 0, "{:?}", snap.token_ledger);
            assert!(snap
                .token_ledger
                .per_mcp
                .iter()
                .chain(&snap.token_ledger.per_skill)
                .all(|e| !e.source.contains("demo")));
        }
        let _ = tx.send(true);
    }

    /// SA-30: dropping a JoinHandle detached a stuck task; it is aborted now.
    #[tokio::test]
    async fn shut_down_aborts_a_task_that_overruns_the_budget() {
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let stuck = tokio::spawn(async move {
            let _keep = done_tx;
            std::future::pending::<()>().await;
            Ok(())
        });
        shut_down(stuck, None).await;
        // The task's captured sender is dropped only when the task is
        // aborted and torn down.
        let closed = tokio::time::timeout(Duration::from_secs(1), done_rx).await;
        assert!(matches!(closed, Ok(Err(_))), "the stuck task kept running");
    }
}
