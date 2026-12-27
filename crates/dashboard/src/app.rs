//! Application state and main dashboard runner.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use crossterm::{
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::prelude::*;
use ratatui::widgets::ListState;
use skrills_metrics::{MetricEvent, MetricsCollector, ValidationDetail, ValidationSummary};

use crate::events::{Event, EventHandler};
use crate::ui;

/// Sort order for the skills panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    /// Display skills in discovery order (default).
    #[default]
    Discovery,
    /// Display skills sorted alphabetically by name.
    Alphabetical,
}

/// Panel focus for keyboard navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusPanel {
    /// Skills list panel.
    #[default]
    Skills,
    /// Activity feed panel.
    Activity,
    /// Metrics panel.
    Metrics,
}

impl FocusPanel {
    /// Move to next panel.
    pub fn next(self) -> Self {
        match self {
            Self::Skills => Self::Activity,
            Self::Activity => Self::Metrics,
            Self::Metrics => Self::Skills,
        }
    }

    /// Move to previous panel.
    pub fn prev(self) -> Self {
        match self {
            Self::Skills => Self::Metrics,
            Self::Activity => Self::Skills,
            Self::Metrics => Self::Activity,
        }
    }
}

/// A single discovered location for a skill (source and path).
#[derive(Debug, Clone)]
pub struct SkillLocation {
    /// Discovery source label (e.g. "claude", "marketplace", "cache").
    pub source: String,
    /// File path to the skill.
    pub path: String,
}

/// Skill display info (deduplicated by name, with all locations).
#[derive(Debug, Clone)]
pub struct SkillInfo {
    /// Index in the original discovery order.
    pub discovery_index: usize,
    /// Skill name.
    pub name: String,
    /// Primary discovery source (first seen).
    pub source: String,
    /// Primary skill URI.
    pub uri: String,
    /// All locations where this skill was discovered.
    pub locations: Vec<SkillLocation>,
    /// Validation status (None = not validated, Some(true) = valid, Some(false) = invalid).
    pub valid: Option<bool>,
    /// Total invocations.
    pub invocations: u64,
    /// Discovery names of every location, highest priority first. Metrics
    /// are recorded under these (`my-skill/SKILL.md`), not under `name`.
    pub metric_names: Vec<String>,
}

/// MCP server display info for the dashboard.
#[derive(Debug, Clone)]
pub struct McpServerInfo {
    /// Server name.
    pub name: String,
    /// CLI source (claude, codex, copilot, cursor).
    pub source: String,
    /// Transport type.
    pub transport: String,
    /// Command to run the server.
    pub command: String,
    /// Whether the server is enabled.
    pub enabled: bool,
    /// Allowed tool names/patterns.
    pub allowed_tools: Vec<String>,
    /// Disabled tool names/patterns.
    pub disabled_tools: Vec<String>,
}

/// A single activity feed entry with dedup support.
#[derive(Debug, Clone)]
pub struct ActivityEntry {
    /// The activity message.
    pub message: String,
    /// Shortened timestamp (HH:MM:SS).
    pub timestamp: String,
    /// Number of identical events (1 = first occurrence).
    pub count: u32,
    /// Optional dedup key. When present, used instead of `message` for matching.
    /// This allows events with varying message text (e.g. different skill counts)
    /// to still be consolidated into a single line.
    pub key: Option<String>,
    /// Outcome the entry reports; drives its colour instead of the text.
    pub status: ActivityStatus,
}

/// Outcome of an activity entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ActivityStatus {
    /// Neutral notice.
    #[default]
    Info,
    /// Succeeded.
    Ok,
    /// Failed.
    Fail,
    /// Still running.
    Pending,
}

/// `time` as the feed shows it: `HH:MM:SS` in the local zone.
fn clock(time: time::OffsetDateTime) -> String {
    let offset = time::UtcOffset::local_offset_at(time).unwrap_or(time::UtcOffset::UTC);
    let local = time.to_offset(offset);
    format!(
        "{:02}:{:02}:{:02}",
        local.hour(),
        local.minute(),
        local.second()
    )
}

/// A metric event's `created_at`, which SQLite writes in UTC as
/// `YYYY-MM-DD HH:MM:SS`. `None` for a row without a usable time.
fn event_time(created_at: &str) -> Option<time::OffsetDateTime> {
    let rfc3339 = format!("{}Z", created_at.trim().replacen(' ', "T", 1));
    time::OffsetDateTime::parse(&rfc3339, &time::format_description::well_known::Rfc3339).ok()
}

impl ActivityEntry {
    fn new(message: String) -> Self {
        Self {
            message,
            timestamp: clock(time::OffsetDateTime::now_utc()),
            count: 1,
            key: None,
            status: ActivityStatus::Info,
        }
    }

    fn new_keyed(key: String, message: String) -> Self {
        let mut entry = Self::new(message);
        entry.key = Some(key);
        entry
    }

    /// Format the entry for display, truncating to fit `max_width`.
    pub fn format(&self, max_width: usize) -> String {
        let count_suffix = if self.count > 1 {
            format!(" (x{})", self.count)
        } else {
            String::new()
        };
        let prefix = format!("{} ", self.timestamp);
        let overhead = prefix.len() + count_suffix.len();

        if max_width <= overhead + 3 {
            // Not enough room even for "..."
            return format!("{}{}", self.timestamp, count_suffix);
        }

        // Counted in chars, not bytes: slicing at a byte offset panics when
        // the cut lands inside a multi-byte character.
        let msg_budget = max_width - overhead;
        let msg = if self.message.chars().count() > msg_budget {
            let kept: String = self
                .message
                .chars()
                .take(msg_budget.saturating_sub(5))
                .collect();
            format!("{kept}(...)")
        } else {
            self.message.clone()
        };

        format!("{}{}{}", prefix, msg, count_suffix)
    }
}

/// How many recent metric events a refresh reads into the activity feed.
const RECENT_EVENT_LIMIT: usize = 50;

/// Number of skills to show per page for lazy loading.
pub const PAGE_SIZE: usize = 50;

/// Application state.
#[derive(Debug)]
pub struct App {
    /// Whether the app should quit.
    pub should_quit: bool,
    /// Currently focused panel.
    pub focus: FocusPanel,
    /// Selected skill index.
    pub skill_index: usize,
    /// List state for scrollable skills panel.
    pub skill_list_state: ListState,
    /// List of discovered skills.
    pub skills: Vec<SkillInfo>,
    /// How many skills are currently visible (lazy-loaded in pages).
    pub visible_count: usize,
    /// Recent activity events with dedup and timestamps.
    pub activity: Vec<ActivityEntry>,
    /// Total skills count.
    pub total_skills: usize,
    /// Valid skills count.
    pub valid_skills: usize,
    /// Invalid skills count.
    pub invalid_skills: usize,
    /// Last refresh time.
    pub last_refresh: String,
    /// Show help overlay.
    pub show_help: bool,
    /// Current sort order for skills panel.
    pub sort_order: SortOrder,
    /// Total invocations across all skills (from analytics summary).
    pub total_invocations: u64,
    /// Overall success rate percentage (from analytics summary).
    pub overall_success_rate: f64,
    /// Latest validation detail for the currently selected skill.
    pub selected_validation: Option<ValidationDetail>,
    /// MCP servers discovered from all adapters.
    pub mcp_servers: Vec<McpServerInfo>,
    /// Highest metric-event id already shown, per event kind (ids are per
    /// table), so a refresh adds only events it has not shown.
    event_watermarks: HashMap<&'static str, i64>,
}

impl Default for App {
    fn default() -> Self {
        Self {
            should_quit: false,
            focus: FocusPanel::default(),
            skill_index: 0,
            skill_list_state: ListState::default(),
            skills: Vec::new(),
            visible_count: PAGE_SIZE,
            activity: Vec::new(),

            total_skills: 0,
            valid_skills: 0,
            invalid_skills: 0,
            last_refresh: String::new(),
            show_help: false,
            sort_order: SortOrder::default(),
            total_invocations: 0,
            overall_success_rate: 0.0,
            selected_validation: None,
            mcp_servers: Vec::new(),
            event_watermarks: HashMap::new(),
        }
    }
}

impl App {
    /// Create new app state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of skills currently visible (capped to total).
    pub fn visible_skill_count(&self) -> usize {
        self.visible_count.min(self.skills.len())
    }

    /// Handle a full key event from the terminal.
    ///
    /// Only presses and repeats count: Windows also reports releases, which
    /// would act on every key twice. Ctrl+C quits, since raw mode turns it
    /// into a key event instead of SIGINT.
    pub fn on_key_event(&mut self, key: crossterm::event::KeyEvent) {
        use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};

        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        self.on_key(key.code);
    }

    /// Handle keyboard input.
    pub fn on_key(&mut self, key: crossterm::event::KeyCode) {
        use crossterm::event::KeyCode;

        match key {
            // Esc backs out of the help overlay first, as in the cold-window TUI.
            KeyCode::Esc if self.show_help => self.show_help = false,
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Char('?') | KeyCode::F(1) => self.show_help = !self.show_help,
            KeyCode::Char('s') => self.toggle_sort(),
            KeyCode::Tab => self.focus = self.focus.next(),
            KeyCode::BackTab => self.focus = self.focus.prev(),
            KeyCode::Up | KeyCode::Char('k') => self.select_prev(),
            KeyCode::Down | KeyCode::Char('j') => self.select_next(),
            KeyCode::Home if !self.skills.is_empty() => {
                self.skill_index = 0;
                self.skill_list_state.select(Some(0));
            }
            KeyCode::End if !self.skills.is_empty() => {
                // End loads all skills and jumps to the last one
                self.visible_count = self.skills.len();
                self.skill_index = self.skills.len() - 1;
                self.skill_list_state.select(Some(self.skill_index));
            }
            _ => {}
        }
    }

    fn toggle_sort(&mut self) {
        self.sort_order = match self.sort_order {
            SortOrder::Discovery => SortOrder::Alphabetical,
            SortOrder::Alphabetical => SortOrder::Discovery,
        };
        match self.sort_order {
            SortOrder::Alphabetical => self.skills.sort_by(|a, b| a.name.cmp(&b.name)),
            SortOrder::Discovery => self.skills.sort_by_key(|s| s.discovery_index),
        }
        // Reset selection and visible window after re-sort
        self.skill_index = 0;
        self.visible_count = PAGE_SIZE;
        if !self.skills.is_empty() {
            self.skill_list_state.select(Some(0));
        }
    }

    fn select_next(&mut self) {
        let visible = self.visible_skill_count();
        if visible == 0 {
            return;
        }
        if self.skill_index + 1 >= visible {
            if self.visible_count < self.skills.len() {
                // At the bottom of the visible window with more to load
                self.visible_count = (self.visible_count + PAGE_SIZE).min(self.skills.len());
                self.skill_index += 1;
            } else {
                // All skills visible, wrap to top
                self.skill_index = 0;
            }
        } else {
            self.skill_index += 1;
        }
        self.skill_list_state.select(Some(self.skill_index));
    }

    fn select_prev(&mut self) {
        let visible = self.visible_skill_count();
        if visible > 0 {
            if self.skill_index == 0 {
                self.skill_index = visible - 1;
            } else {
                self.skill_index -= 1;
            }
            self.skill_list_state.select(Some(self.skill_index));
        }
    }

    /// Maximum activity entries to keep.
    const MAX_ACTIVITY_ENTRIES: usize = 100;

    /// Add activity message, deduplicating identical events anywhere in the list.
    ///
    /// Matching uses the entry's `key` field when present, otherwise falls back
    /// to exact `message` comparison.
    pub fn add_activity(&mut self, msg: String) {
        if let Some(idx) = self.find_matching_activity(None, &msg) {
            self.bump_activity(idx, msg);
            return;
        }
        self.activity.insert(0, ActivityEntry::new(msg));
        if self.activity.len() > Self::MAX_ACTIVITY_ENTRIES {
            self.activity.pop();
        }
    }

    /// Add activity with a stable dedup key, allowing the display message to
    /// vary (e.g. "Refreshed: 161 skills" vs "Refreshed: 162 skills") while
    /// still consolidating into one line with an incrementing count.
    pub fn add_activity_keyed(&mut self, key: String, msg: String) {
        if let Some(idx) = self.find_matching_activity(Some(&key), &msg) {
            self.bump_activity(idx, msg);
            return;
        }
        self.activity.insert(0, ActivityEntry::new_keyed(key, msg));
        if self.activity.len() > Self::MAX_ACTIVITY_ENTRIES {
            self.activity.pop();
        }
    }

    /// Find an existing activity entry that matches `key` (if given) or `msg`.
    fn find_matching_activity(&self, key: Option<&str>, msg: &str) -> Option<usize> {
        self.activity
            .iter()
            .position(|entry| match (&entry.key, key) {
                // Both have keys, compare keys
                (Some(existing_key), Some(k)) => existing_key == k,
                // Neither has a key, compare messages
                (None, None) => entry.message == msg,
                // One has a key, the other doesn't, no match
                _ => false,
            })
    }

    /// Bump an existing activity entry: update count, timestamp, message, and
    /// move it to the front of the list.
    fn bump_activity(&mut self, idx: usize, msg: String) {
        self.activity[idx].timestamp = clock(time::OffsetDateTime::now_utc());
        self.activity[idx].count += 1;
        self.activity[idx].message = msg;
        if idx > 0 {
            let entry = self.activity.remove(idx);
            self.activity.insert(0, entry);
        }
    }

    /// Whether `event` is newer than every event of its kind already shown;
    /// records it as shown.
    fn is_new_event(&mut self, event: &MetricEvent) -> bool {
        let (kind, id) = match event {
            MetricEvent::SkillInvocation { id, .. } => ("invocation", *id),
            MetricEvent::Validation { id, .. } => ("validation", *id),
            MetricEvent::Sync { id, .. } => ("sync", *id),
            MetricEvent::RuleTrigger { id, .. } => ("rule", *id),
        };
        let seen = self.event_watermarks.entry(kind).or_insert(0);
        if id > *seen {
            *seen = id;
            true
        } else {
            false
        }
    }

    /// Update from metric event.
    pub fn on_metric_event(&mut self, event: MetricEvent) {
        let (MetricEvent::SkillInvocation { created_at, .. }
        | MetricEvent::Validation { created_at, .. }
        | MetricEvent::Sync { created_at, .. }
        | MetricEvent::RuleTrigger { created_at, .. }) = &event;
        let happened = event_time(created_at);
        let (msg, status) = match event {
            MetricEvent::SkillInvocation {
                skill_name,
                success,
                ..
            } => {
                let (tag, status) = if success {
                    ("OK", ActivityStatus::Ok)
                } else {
                    ("FAIL", ActivityStatus::Fail)
                };
                (format!("[INV] {} - {}", skill_name, tag), status)
            }
            MetricEvent::Validation {
                skill_name,
                checks_failed,
                ..
            } => {
                let (tag, status) = if checks_failed.is_empty() {
                    ("PASS", ActivityStatus::Ok)
                } else {
                    ("FAIL", ActivityStatus::Fail)
                };
                (format!("[VAL] {} - {}", skill_name, tag), status)
            }
            MetricEvent::Sync {
                ref operation,
                files_count,
                ref status,
                ..
            } => {
                let (status_tag, status) = match status {
                    skrills_metrics::SyncStatus::Success => ("OK", ActivityStatus::Ok),
                    skrills_metrics::SyncStatus::Failed => ("FAIL", ActivityStatus::Fail),
                    skrills_metrics::SyncStatus::InProgress => ("...", ActivityStatus::Pending),
                };
                (
                    format!(
                        "[SYNC] {} {} files - {}",
                        operation, files_count, status_tag
                    ),
                    status,
                )
            }
            MetricEvent::RuleTrigger {
                rule_name,
                ref outcome,
                ..
            } => {
                let (tag, status) = match outcome {
                    skrills_metrics::RuleOutcome::Pass => ("OK", ActivityStatus::Ok),
                    skrills_metrics::RuleOutcome::Fail => ("FAIL", ActivityStatus::Fail),
                    skrills_metrics::RuleOutcome::Skip => ("SKIP", ActivityStatus::Info),
                    skrills_metrics::RuleOutcome::Error => ("ERR", ActivityStatus::Fail),
                };
                (format!("[RULE] {} - {}", rule_name, tag), status)
            }
        };
        // `add_activity` leaves the new or bumped entry at the front.
        self.add_activity(msg);
        self.activity[0].status = status;
        // Events are read some time after they happen, and the ones from
        // before the dashboard started are replayed on the first refresh.
        if let Some(happened) = happened {
            self.activity[0].timestamp = clock(happened);
        }
    }

    /// Take the validation counts from a summary read, or clear them and name
    /// the failure in the activity feed.
    ///
    /// Counts are cleared rather than left alone because holding the last good
    /// numbers made an unreadable row look like a dashboard that had simply
    /// stopped changing.
    fn apply_validation_summary(&mut self, summary: skrills_metrics::Result<ValidationSummary>) {
        match summary {
            Ok(summary) => {
                self.valid_skills = summary.valid as usize;
                self.invalid_skills = (summary.error + summary.warning) as usize;
            }
            Err(e) => {
                self.valid_skills = 0;
                self.invalid_skills = 0;
                self.add_activity_keyed(
                    "validation-summary-error".into(),
                    format!("Validation counts unavailable: {e}"),
                );
            }
        }
    }

    /// Take the newest validation run for `skill`, or clear the detail panel and
    /// name the failure in the activity feed.
    fn apply_validation_detail(
        &mut self,
        skill: &str,
        history: skrills_metrics::Result<Vec<ValidationDetail>>,
    ) {
        match history {
            Ok(history) => self.selected_validation = history.into_iter().next(),
            Err(e) => {
                self.selected_validation = None;
                self.add_activity_keyed(
                    "validation-detail-error".into(),
                    format!("Validation detail unavailable for {skill}: {e}"),
                );
            }
        }
    }
}

/// Starts listening for SIGINT and SIGTERM (Ctrl-C where there are no
/// signals); the returned future resolves on the first one.
fn stop_signal() -> io::Result<impl std::future::Future<Output = ()>> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        Ok(async move {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
            }
        })
    }
    #[cfg(not(unix))]
    Ok(async {
        let _ = tokio::signal::ctrl_c().await;
    })
}

/// Dashboard runner.
pub struct Dashboard {
    skill_dirs: Vec<PathBuf>,
    collector: Arc<MetricsCollector>,
    /// Refresh interval in ticks (each tick is 250ms).
    refresh_ticks: u32,
    /// Shown in the activity feed on start, e.g. why metrics are not persisted.
    startup_notice: Option<String>,
}

/// What a refresh needs, cloned onto a blocking thread.
#[derive(Clone)]
struct RefreshSource {
    skill_dirs: Vec<PathBuf>,
    collector: Arc<MetricsCollector>,
}

/// Everything one refresh reads from disk, gathered off the UI loop.
struct RefreshSnapshot {
    /// Grouped skills, or the discovery error.
    skills: std::result::Result<(usize, Vec<SkillInfo>), String>,
    analytics: Option<(u64, f64)>,
    validation_summary: skrills_metrics::Result<ValidationSummary>,
    mcp_servers: Vec<McpServerInfo>,
    /// One message per agent whose MCP config could not be read.
    mcp_errors: Vec<String>,
    /// Newest metric events from every process that writes the database.
    recent_events: skrills_metrics::Result<Vec<MetricEvent>>,
}

impl Dashboard {
    /// Create new dashboard reading the shared metrics database.
    ///
    /// Uses the persistent collector at `~/.skrills/metrics.db`, the store
    /// other skrills processes write to, so the panels show recorded usage
    /// rather than a private empty collector. If that database cannot be
    /// opened the dashboard falls back to an in-memory collector and says so in
    /// the activity feed.
    pub fn new(skill_dirs: Vec<PathBuf>) -> Result<Self> {
        let (collector, startup_notice) = match MetricsCollector::persistent_default() {
            Ok(collector) => (collector, None),
            Err(e) => {
                tracing::warn!(error = %e, "metrics database unavailable; using in-memory metrics");
                (
                    MetricsCollector::in_memory()?,
                    Some(format!(
                        "Metrics database unavailable ({e}); showing this session only"
                    )),
                )
            }
        };
        Ok(Self {
            skill_dirs,
            collector: Arc::new(collector),
            refresh_ticks: Self::REFRESH_INTERVAL_TICKS,
            startup_notice,
        })
    }

    /// Create dashboard with existing collector.
    pub fn with_collector(skill_dirs: Vec<PathBuf>, collector: Arc<MetricsCollector>) -> Self {
        Self {
            skill_dirs,
            collector,
            refresh_ticks: Self::REFRESH_INTERVAL_TICKS,
            startup_notice: None,
        }
    }

    /// Set the refresh interval in seconds.
    pub fn with_refresh_secs(mut self, secs: u32) -> Self {
        // Each tick is 250ms, so multiply seconds by 4; saturate rather than
        // overflow on an absurd value.
        self.refresh_ticks = secs.max(1).saturating_mul(4);
        self
    }

    fn source(&self) -> RefreshSource {
        RefreshSource {
            skill_dirs: self.skill_dirs.clone(),
            collector: self.collector.clone(),
        }
    }

    /// Run the dashboard.
    pub async fn run(self) -> Result<()> {
        // Restore the terminal on panic, then hand the panic to the previous
        // hook. The previous hook is put back when the dashboard returns.
        let previous_hook: Arc<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync> =
            Arc::from(std::panic::take_hook());
        let chained = previous_hook.clone();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            chained(info);
        }));

        let result = async {
            // From here on the guard restores the terminal on every exit,
            // including a setup step that fails after raw mode is on.
            enable_raw_mode()?;
            let _restore = TerminalGuard;
            let mut stdout = io::stdout();
            execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
            let backend = CrosstermBackend::new(stdout);
            let mut terminal = Terminal::new(backend)?;
            self.run_inner(&mut terminal).await
        }
        .await;

        let _ours = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| previous_hook(info)));
        result
    }

    /// How many ticks between automatic skill refreshes.
    /// At 250 ms per tick this gives a ~5 s refresh cadence.
    const REFRESH_INTERVAL_TICKS: u32 = 20;

    async fn run_inner(self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        // SIGINT or SIGTERM leaves the loop below, so the terminal is
        // restored. Listened for before the first scan, which can be slow.
        let stop = stop_signal()?;
        tokio::pin!(stop);

        // Create app state
        let mut app = App::new();
        if let Some(notice) = &self.startup_notice {
            app.add_activity(notice.clone());
        }

        // Load initial skills
        self.refresh_skills(&mut app);

        // Event handler
        let mut events = EventHandler::new(Duration::from_millis(250));

        let mut tick_count: u32 = 0;
        // Discovery, config reads and SQLite queries run on a blocking thread;
        // at most one refresh is in flight.
        let mut pending: Option<tokio::task::JoinHandle<RefreshSnapshot>> = None;

        // Main loop
        loop {
            // Draw UI
            terminal.draw(|f| ui::draw(f, &mut app))?;

            // Handle events
            tokio::select! {
                event = events.next() => {
                    match event {
                        Some(Event::Key(key)) => {
                            let selected = app.skills.get(app.skill_index).map(|s| s.name.clone());
                            app.on_key_event(key);
                            if app.should_quit {
                                break;
                            }
                            let now_selected = app.skills.get(app.skill_index).map(|s| s.name.clone());
                            if now_selected != selected {
                                self.load_selected_validation(&mut app);
                            }
                        }
                        Some(Event::Tick) => {
                            tick_count += 1;
                            if tick_count >= self.refresh_ticks && pending.is_none() {
                                tick_count = 0;
                                let source = self.source();
                                pending = Some(tokio::task::spawn_blocking(move || source.collect()));
                            }
                        }
                        Some(Event::Resize(w, h)) => {
                            terminal.resize(Rect::new(0, 0, w, h))?;
                        }
                        None => break, // Event channel closed
                    }
                }
                joined = async { pending.as_mut().expect("guarded by is_some").await }, if pending.is_some() => {
                    pending = None;
                    match joined {
                        Ok(snapshot) => self.apply_snapshot(&mut app, snapshot),
                        Err(e) => app.add_activity_keyed(
                            "refresh-error".into(),
                            format!("Refresh failed: {e}"),
                        ),
                    }
                }
                _ = &mut stop => break,
            }
        }

        Ok(())
    }

    /// Version-like suffix pattern: `-v1.2.3`, `-1.2.3`, etc. The whole
    /// segment after the last `-`/`_` must be `v?N(.N)*`, so names such as
    /// `auth-2fa` or `auth-1password` are left alone.
    fn strip_version_suffix(s: &str) -> &str {
        if let Some(pos) = s.rfind(['-', '_']) {
            let after = &s[pos + 1..];
            let rest = after.strip_prefix('v').unwrap_or(after);
            let is_version = !rest.is_empty()
                && rest
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
            if is_version {
                return &s[..pos];
            }
        }
        s
    }

    /// Extract a display name from a discovery path.
    ///
    /// Discovery names are relative paths like
    /// `leyline-v1.3.0/skills/plugin-validation/SKILL.md`.
    /// We produce `leyline:plugin-validation`, preserving the plugin
    /// namespace so distinct plugins with the same skill name stay separate,
    /// while version-only differences are consolidated.
    fn base_skill_name(raw: &str) -> String {
        let p = std::path::Path::new(raw);

        // Skill dir = parent of SKILL.md
        let skill_dir = p
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or(raw);

        // Plugin dir = first path component (may contain version suffix)
        let components: Vec<_> = p.components().collect();
        if components.len() >= 3 {
            if let Some(plugin_raw) = components[0].as_os_str().to_str() {
                let plugin = Self::strip_version_suffix(plugin_raw);
                if plugin != skill_dir {
                    return format!("{}:{}", plugin, skill_dir);
                }
            }
        }

        skill_dir.to_string()
    }

    /// Refresh on the calling thread: gather, then apply.
    fn refresh_skills(&self, app: &mut App) {
        let snapshot = self.source().collect();
        self.apply_snapshot(app, snapshot);
    }

    /// Apply a gathered refresh to the app state.
    fn apply_snapshot(&self, app: &mut App, snapshot: RefreshSnapshot) {
        // A scan that fails (a permission or I/O error on one file, now that
        // discovery only skips a vanished file) must not blank the list: the
        // previous list stands and the activity feed names the failure.
        // On a discovery error the skill list stands; every other panel is
        // still applied below.
        match snapshot.skills {
            Ok((total, skills)) => {
                app.total_skills = total;
                app.skills = skills;
            }
            Err(e) => {
                app.add_activity_keyed(
                    "skill-discovery-error".into(),
                    format!("Skill discovery failed: {e}"),
                );
            }
        }

        // Re-apply current sort order after rebuilding the list
        match app.sort_order {
            SortOrder::Alphabetical => app.skills.sort_by(|a, b| a.name.cmp(&b.name)),
            SortOrder::Discovery => {} // already in discovery order
        }

        // Reset visible window on refresh (keep existing visible_count if user has scrolled)
        // but cap it to the new skills length
        if app.visible_count > app.skills.len() {
            app.visible_count = app.skills.len().max(PAGE_SIZE);
        }

        // Sync list state selection
        if !app.skills.is_empty() {
            let visible = app.visible_skill_count();
            app.skill_index = app.skill_index.min(visible.saturating_sub(1));
            app.skill_list_state.select(Some(app.skill_index));
        }

        if let Some((total_invocations, success_rate)) = snapshot.analytics {
            app.total_invocations = total_invocations;
            app.overall_success_rate = success_rate;
        }

        app.apply_validation_summary(snapshot.validation_summary);
        self.load_selected_validation(app);
        app.mcp_servers = snapshot.mcp_servers;
        for error in snapshot.mcp_errors {
            app.add_activity_keyed("mcp-config-error".into(), error);
        }

        // Update timestamp
        let now =
            time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
        app.last_refresh = now
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| "now".to_string());

        match snapshot.recent_events {
            Ok(events) => {
                // Oldest first, so the feed ends with the newest.
                for event in events.into_iter().rev() {
                    if app.is_new_event(&event) {
                        app.on_metric_event(event);
                    }
                }
            }
            Err(e) => app.add_activity_keyed(
                "metric-events-error".into(),
                format!("Metric events unavailable: {e}"),
            ),
        }

        app.add_activity_keyed(
            "refresh".into(),
            format!("Refreshed: {} skills discovered", app.total_skills),
        );
    }

    /// Load the validation detail for the selected skill.
    ///
    /// Called after a refresh and whenever the selection moves, so the info
    /// panel never shows the previous skill's result. One indexed query.
    fn load_selected_validation(&self, app: &mut App) {
        app.selected_validation = None;
        let Some(skill) = app.skills.get(app.skill_index) else {
            return;
        };
        let (name, metric_names) = (skill.name.clone(), skill.metric_names.clone());
        // The newest run under the first location that has one.
        let history = metric_names
            .iter()
            .map(|metric_name| self.collector.get_validation_history(metric_name, 1))
            .find(|history| !matches!(history, Ok(runs) if runs.is_empty()))
            .unwrap_or_else(|| Ok(Vec::new()));
        app.apply_validation_detail(&name, history);
    }
}

impl RefreshSource {
    /// Gather one refresh. Blocking: walks the skill roots, reads the agent
    /// configs and queries SQLite, so the loop runs it on `spawn_blocking`.
    fn collect(&self) -> RefreshSnapshot {
        let validity = self.latest_validity();
        let (mcp_servers, mcp_errors) = self.collect_mcp_servers();
        RefreshSnapshot {
            skills: self.collect_skills(&validity),
            analytics: self
                .collector
                .get_analytics_summary()
                .ok()
                .map(|summary| (summary.total_invocations, summary.success_rate)),
            validation_summary: self.collector.get_validation_summary(),
            mcp_servers,
            mcp_errors,
            recent_events: self.collector.get_recent_events(RECENT_EVENT_LIMIT),
        }
    }

    /// Latest validation verdict per skill name: `true` when no check failed.
    /// An unreadable report leaves every skill unvalidated; the summary read
    /// reports the error in the activity feed.
    fn latest_validity(&self) -> HashMap<String, bool> {
        let Ok(report) = self.collector.export_validation_report() else {
            return HashMap::new();
        };
        report
            .get("skills")
            .and_then(|skills| skills.as_array())
            .map(|skills| {
                skills
                    .iter()
                    .filter_map(|skill| {
                        let name = skill.get("skill_name")?.as_str()?;
                        let status = skill.get("status")?.as_str()?;
                        Some((name.to_string(), status == "valid"))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The `--skill-dir` directories, or the roots the user's settings
    /// select, as the MCP server uses.
    fn skill_roots(&self) -> std::result::Result<Vec<skrills_discovery::SkillRoot>, String> {
        let settings = skrills_discovery::RootSettings::from_env().map_err(|e| format!("{e:#}"))?;
        Ok(skrills_discovery::skill_roots_or_default(
            &self.skill_dirs,
            &settings,
        ))
    }

    fn collect_skills(
        &self,
        validity: &HashMap<String, bool>,
    ) -> std::result::Result<(usize, Vec<SkillInfo>), String> {
        let roots = self.skill_roots()?;
        let discovered =
            skrills_discovery::discover_skills(&roots, None).map_err(|e| format!("{e:#}"))?;
        let total = discovered.len();

        // Group all occurrences by base skill name, preserving insertion order.
        // This consolidates the same skill found across cache versions
        // (e.g. leyline-v1.3.0/plugin-validation and leyline-v1.4.2/plugin-validation).
        let mut seen_order: Vec<String> = Vec::new();
        let mut grouped: HashMap<String, Vec<_>> = HashMap::new();
        for skill in discovered {
            let name = Dashboard::base_skill_name(&skill.name);
            if !grouped.contains_key(&name) {
                seen_order.push(name.clone());
            }
            grouped.entry(name).or_default().push(skill);
        }

        let mut skills = Vec::with_capacity(seen_order.len());
        for (idx, base_name) in seen_order.into_iter().enumerate() {
            let entries = grouped
                .remove(&base_name)
                .expect("base_name present in grouped by seen_order construction");

            // Primary entry is the first (highest-priority) occurrence
            let primary = &entries[0];
            let source = primary.source.label();
            let uri = format!("skill://{}", primary.path.display());

            let locations: Vec<SkillLocation> = entries
                .iter()
                .map(|s| SkillLocation {
                    source: s.source.label(),
                    path: s.path.display().to_string(),
                })
                .collect();

            let metric_names: Vec<String> = entries.iter().map(|s| s.name.clone()).collect();
            let invocations = metric_names
                .iter()
                .filter_map(|name| self.collector.get_skill_stats(name).ok())
                .map(|stats| stats.total_invocations())
                .sum();
            let valid = metric_names
                .iter()
                .find_map(|name| validity.get(name).copied());

            skills.push(SkillInfo {
                discovery_index: idx,
                name: base_name,
                source,
                uri,
                locations,
                valid,
                invocations,
                metric_names,
            });
        }
        Ok((total, skills))
    }

    /// The servers every agent config lists, plus one message per agent
    /// whose adapter or config could not be read, so a broken config does
    /// not pass for "no servers".
    fn collect_mcp_servers(&self) -> (Vec<McpServerInfo>, Vec<String>) {
        use skrills_sync::adapters::traits::AgentAdapter;
        use skrills_sync::common::McpTransport;

        let mut mcp_servers = Vec::new();
        let mut errors = Vec::new();

        let adapters: Vec<(&str, anyhow::Result<Box<dyn AgentAdapter>>)> = vec![
            (
                "claude",
                skrills_sync::ClaudeAdapter::new().map(|a| Box::new(a) as Box<dyn AgentAdapter>),
            ),
            (
                "codex",
                skrills_sync::CodexAdapter::new().map(|a| Box::new(a) as Box<dyn AgentAdapter>),
            ),
            (
                "copilot",
                skrills_sync::CopilotAdapter::new().map(|a| Box::new(a) as Box<dyn AgentAdapter>),
            ),
            (
                "cursor",
                skrills_sync::CursorAdapter::new().map(|a| Box::new(a) as Box<dyn AgentAdapter>),
            ),
        ];

        for (source, adapter) in adapters {
            let servers = match adapter.and_then(|adapter| adapter.read_mcp_servers()) {
                Ok(servers) => servers,
                Err(e) => {
                    tracing::warn!(source, error = %e, "could not read MCP server configuration");
                    errors.push(format!("MCP config for {source} unreadable: {e:#}"));
                    continue;
                }
            };
            for (name, server) in servers {
                mcp_servers.push(McpServerInfo {
                    name,
                    source: source.to_string(),
                    transport: match server.transport {
                        McpTransport::Stdio => "stdio".to_string(),
                        McpTransport::Http => "http".to_string(),
                    },
                    command: server.command,
                    enabled: server.enabled,
                    allowed_tools: server.allowed_tools,
                    disabled_tools: server.disabled_tools,
                });
            }
        }

        mcp_servers.sort_by(|a, b| a.source.cmp(&b.source).then(a.name.cmp(&b.name)));
        (mcp_servers, errors)
    }
}

/// Puts the terminal back: raw mode off, main screen, mouse capture off,
/// cursor shown. Each step is attempted even if an earlier one failed.
fn restore_terminal() {
    if let Err(e) = disable_raw_mode() {
        eprintln!("Warning: failed to disable raw mode: {e}");
    }
    if let Err(e) = execute!(
        io::stdout(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        crossterm::cursor::Show
    ) {
        eprintln!("Warning: failed to restore the terminal: {e}");
    }
}

/// Restores the terminal when dropped, so every exit path after raw mode is
/// enabled, including a failed setup step, leaves the shell usable.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyCode;
    use skrills_metrics::MetricsError;

    fn corrupt_row_error() -> MetricsError {
        MetricsError::CorruptValidationRow {
            skill_name: "broken-skill".into(),
            column: "checks_failed",
            source: serde_json::from_str::<Vec<String>>("{not json").unwrap_err(),
        }
    }

    #[test]
    fn validation_counts_follow_the_summary_that_was_read() {
        let mut app = App::new();

        app.apply_validation_summary(Ok(ValidationSummary {
            total_skills: 3,
            valid: 1,
            warning: 1,
            error: 1,
        }));

        assert_eq!(app.valid_skills, 1);
        assert_eq!(app.invalid_skills, 2);
    }

    #[test]
    fn validation_counts_clear_and_report_when_the_summary_cannot_be_read() {
        let mut app = App::new();
        app.valid_skills = 7;
        app.invalid_skills = 2;

        app.apply_validation_summary(Err(corrupt_row_error()));

        assert_eq!(
            (app.valid_skills, app.invalid_skills),
            (0, 0),
            "counts from the last good read must not stand in for a failed one"
        );
        assert!(
            app.activity
                .iter()
                .any(|entry| entry.message.contains("broken-skill")),
            "the activity feed should name the unreadable row: {:?}",
            app.activity
        );
    }

    #[test]
    fn validation_detail_takes_the_newest_run_that_was_read() {
        let mut app = App::new();

        app.apply_validation_detail(
            "example",
            Ok(vec![ValidationDetail {
                id: 4,
                skill_name: "example".into(),
                checks_passed: vec!["frontmatter".into()],
                checks_failed: Vec::new(),
                created_at: "2026-09-21 00:00:00".into(),
            }]),
        );

        assert_eq!(app.selected_validation.as_ref().map(|d| d.id), Some(4));
    }

    #[test]
    fn validation_detail_clears_and_reports_when_the_run_cannot_be_read() {
        let mut app = App::new();
        app.selected_validation = Some(ValidationDetail {
            id: 1,
            skill_name: "example".into(),
            checks_passed: Vec::new(),
            checks_failed: Vec::new(),
            created_at: "2026-09-20 00:00:00".into(),
        });

        app.apply_validation_detail("example", Err(corrupt_row_error()));

        assert!(app.selected_validation.is_none());
        assert!(
            app.activity
                .iter()
                .any(|entry| entry.message.contains("example")),
            "the activity feed should name the skill: {:?}",
            app.activity
        );
    }

    #[test]
    fn test_focus_panel_next() {
        assert_eq!(FocusPanel::Skills.next(), FocusPanel::Activity);
        assert_eq!(FocusPanel::Activity.next(), FocusPanel::Metrics);
        assert_eq!(FocusPanel::Metrics.next(), FocusPanel::Skills);
    }

    #[test]
    fn test_focus_panel_prev() {
        assert_eq!(FocusPanel::Skills.prev(), FocusPanel::Metrics);
        assert_eq!(FocusPanel::Activity.prev(), FocusPanel::Skills);
        assert_eq!(FocusPanel::Metrics.prev(), FocusPanel::Activity);
    }

    #[test]
    fn test_app_quit() {
        let mut app = App::new();
        assert!(!app.should_quit);
        app.on_key(KeyCode::Char('q'));
        assert!(app.should_quit);
    }

    #[test]
    fn esc_closes_the_help_overlay_without_quitting() {
        let mut app = App::new();
        app.on_key(KeyCode::Char('?'));
        app.on_key(KeyCode::Esc);
        assert!(!app.show_help, "Esc closes help");
        assert!(!app.should_quit, "Esc with help open does not quit");
    }

    #[test]
    fn esc_quits_when_no_overlay_is_open() {
        let mut app = App::new();
        app.on_key(KeyCode::Esc);
        assert!(app.should_quit);
    }

    #[test]
    fn test_app_navigation() {
        let mut app = App::new();
        app.skills = vec![
            SkillInfo {
                discovery_index: 0,
                name: "a".into(),
                source: "claude".into(),
                uri: "a".into(),
                locations: vec![SkillLocation {
                    source: "claude".into(),
                    path: "/a".into(),
                }],
                valid: None,

                invocations: 0,
                metric_names: Vec::new(),
            },
            SkillInfo {
                discovery_index: 1,
                name: "b".into(),
                source: "claude".into(),
                uri: "b".into(),
                locations: vec![SkillLocation {
                    source: "claude".into(),
                    path: "/b".into(),
                }],
                valid: None,

                invocations: 0,
                metric_names: Vec::new(),
            },
        ];
        app.skill_list_state.select(Some(0));

        assert_eq!(app.skill_index, 0);
        app.on_key(KeyCode::Down);
        assert_eq!(app.skill_index, 1);
        assert_eq!(app.skill_list_state.selected(), Some(1));
        app.on_key(KeyCode::Down);
        assert_eq!(app.skill_index, 0); // Wraps
        assert_eq!(app.skill_list_state.selected(), Some(0));
        app.on_key(KeyCode::Up);
        assert_eq!(app.skill_index, 1); // Wraps back
        assert_eq!(app.skill_list_state.selected(), Some(1));

        // Home/End
        app.on_key(KeyCode::Home);
        assert_eq!(app.skill_index, 0);
        assert_eq!(app.skill_list_state.selected(), Some(0));
        app.on_key(KeyCode::End);
        assert_eq!(app.skill_index, 1);
        assert_eq!(app.skill_list_state.selected(), Some(1));
    }

    #[test]
    fn test_activity_limit() {
        let mut app = App::new();
        for i in 0..150 {
            app.add_activity(format!("msg {}", i));
        }
        assert_eq!(app.activity.len(), 100);
    }

    #[test]
    fn test_activity_dedup_consecutive() {
        let mut app = App::new();
        app.add_activity("Refreshed: 161 skills discovered".into());
        app.add_activity("Refreshed: 161 skills discovered".into());
        app.add_activity("Refreshed: 161 skills discovered".into());
        assert_eq!(app.activity.len(), 1);
        assert_eq!(app.activity[0].count, 3);
    }

    #[test]
    fn test_activity_dedup_interleaved() {
        let mut app = App::new();
        app.add_activity("Refreshed: 161 skills discovered".into());
        app.add_activity("[INV] some-skill - OK".into());
        app.add_activity("[RULE] some-rule - PASS".into());
        // Same refresh message should still dedup within the scan window
        app.add_activity("Refreshed: 161 skills discovered".into());
        assert_eq!(app.activity.len(), 3); // not 4
                                           // The deduped entry should be moved to the front
        assert_eq!(app.activity[0].message, "Refreshed: 161 skills discovered");
        assert_eq!(app.activity[0].count, 2);
    }

    #[test]
    fn test_activity_dedup_across_many_events() {
        let mut app = App::new();
        app.add_activity("Refreshed: 161 skills discovered".into());
        // Push many unique events between the two identical messages
        for i in 0..20 {
            app.add_activity(format!("unique-event-{}", i));
        }
        // Same message should still dedup regardless of distance
        app.add_activity("Refreshed: 161 skills discovered".into());
        let refresh_count: usize = app
            .activity
            .iter()
            .filter(|e| e.message == "Refreshed: 161 skills discovered")
            .count();
        assert_eq!(refresh_count, 1);
        // Should be moved to the front with count bumped
        assert_eq!(app.activity[0].message, "Refreshed: 161 skills discovered");
        assert_eq!(app.activity[0].count, 2);
    }

    #[test]
    fn test_activity_keyed_dedup_varying_message() {
        let mut app = App::new();
        // Simulate refresh cycles where skill count changes
        app.add_activity_keyed("refresh".into(), "Refreshed: 161 skills discovered".into());
        app.add_activity("[INV] some-skill - OK".into());
        app.add_activity_keyed("refresh".into(), "Refreshed: 162 skills discovered".into());
        app.add_activity_keyed("refresh".into(), "Refreshed: 160 skills discovered".into());

        // Should be 2 entries: one refresh (consolidated) plus one invocation
        assert_eq!(app.activity.len(), 2);
        // Refresh entry should be at front with count 3 and the latest message
        assert_eq!(app.activity[0].message, "Refreshed: 160 skills discovered");
        assert_eq!(app.activity[0].count, 3);
        assert!(app.activity[0].key.as_deref() == Some("refresh"));
    }

    /// Discovery now fails the scan on a permission error instead of skipping
    /// the file. The dashboard used to `unwrap_or_default()` that result, so
    /// one unreadable entry blanked every skill on screen.
    #[test]
    #[cfg(unix)]
    fn refresh_keeps_the_last_skill_list_when_discovery_fails() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("codex");
        std::fs::create_dir_all(&root).unwrap();
        let skill = root.join("SKILL.md");
        std::fs::write(&skill, "content").unwrap();

        let dashboard = Dashboard::with_collector(
            vec![root.clone()],
            Arc::new(MetricsCollector::in_memory().unwrap()),
        );
        let mut app = App::new();
        app.skills.push(SkillInfo {
            discovery_index: 0,
            name: "kept".into(),
            source: "test".into(),
            uri: "skill://kept".into(),
            locations: Vec::new(),
            valid: None,
            invocations: 0,
            metric_names: Vec::new(),
        });
        app.total_skills = 1;

        // Readable but not searchable: the walk lists the entry while the
        // stat on the child fails with EACCES.
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o444)).unwrap();
        let stat_denied = std::fs::metadata(&skill).is_err();
        if stat_denied {
            dashboard.refresh_skills(&mut app);
        }
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !stat_denied {
            // As root, or on a filesystem that ignores the mode, EACCES cannot
            // be provoked and there is nothing to assert.
            return;
        }

        assert_eq!(app.skills.len(), 1, "the last good list must stand");
        assert_eq!(app.total_skills, 1);
        assert!(
            app.activity
                .iter()
                .any(|entry| entry.message.contains("Skill discovery failed")),
            "the activity feed should report the failure: {:?}",
            app.activity
        );
    }

    #[test]
    fn test_activity_keyed_does_not_match_unkeyted() {
        let mut app = App::new();
        // A keyed entry should NOT match an unkeyed entry with the same message
        app.add_activity("refresh".into());
        app.add_activity_keyed("refresh".into(), "Refreshed: 161 skills discovered".into());
        assert_eq!(app.activity.len(), 2);
    }

    #[test]
    fn test_activity_format_includes_timestamp_and_count() {
        let mut app = App::new();
        app.add_activity("test event".into());
        app.add_activity("test event".into());
        let formatted = app.activity[0].format(80);
        // Should contain timestamp (HH:MM:SS pattern) and count suffix
        assert!(formatted.contains("(x2)"), "missing count: {}", formatted);
        // Timestamp is 8 chars (HH:MM:SS) at the start
        assert!(
            formatted.len() >= 8,
            "too short for timestamp: {}",
            formatted
        );
        assert_eq!(&formatted[2..3], ":", "no timestamp colon: {}", formatted);
    }

    #[test]
    fn test_base_skill_name() {
        // Versioned cache path → plugin:skill
        assert_eq!(
            Dashboard::base_skill_name("leyline-v1.3.0/skills/plugin-validation/SKILL.md"),
            "leyline:plugin-validation"
        );
        // Different version of same plugin → same key
        assert_eq!(
            Dashboard::base_skill_name("leyline-v1.4.2/skills/plugin-validation/SKILL.md"),
            "leyline:plugin-validation"
        );
        // Different plugin, same skill name → different key
        assert_eq!(
            Dashboard::base_skill_name("abstract-v2.0.0/skills/plugin-validation/SKILL.md"),
            "abstract:plugin-validation"
        );
        // Simple path without plugin prefix
        assert_eq!(Dashboard::base_skill_name("my-skill/SKILL.md"), "my-skill");
        // Bare SKILL.md
        assert_eq!(Dashboard::base_skill_name("SKILL.md"), "SKILL.md");
    }

    #[test]
    fn test_strip_version_suffix() {
        assert_eq!(Dashboard::strip_version_suffix("leyline-v1.3.0"), "leyline");
        assert_eq!(
            Dashboard::strip_version_suffix("abstract-2.0.0"),
            "abstract"
        );
        assert_eq!(Dashboard::strip_version_suffix("my-plugin"), "my-plugin");
        assert_eq!(Dashboard::strip_version_suffix("foo_v3.1"), "foo");
    }

    #[test]
    fn test_toggle_sort() {
        let mut app = App::new();
        app.skills = vec![
            SkillInfo {
                discovery_index: 0,
                name: "c".into(),
                source: "claude".into(),
                uri: "c".into(),
                locations: vec![SkillLocation {
                    source: "claude".into(),
                    path: "/c".into(),
                }],
                valid: None,

                invocations: 0,
                metric_names: Vec::new(),
            },
            SkillInfo {
                discovery_index: 1,
                name: "a".into(),
                source: "claude".into(),
                uri: "a".into(),
                locations: vec![SkillLocation {
                    source: "claude".into(),
                    path: "/a".into(),
                }],
                valid: None,

                invocations: 0,
                metric_names: Vec::new(),
            },
            SkillInfo {
                discovery_index: 2,
                name: "b".into(),
                source: "claude".into(),
                uri: "b".into(),
                locations: vec![SkillLocation {
                    source: "claude".into(),
                    path: "/b".into(),
                }],
                valid: None,

                invocations: 0,
                metric_names: Vec::new(),
            },
        ];
        app.skill_list_state.select(Some(0));

        // Toggle to Alphabetical
        app.on_key(KeyCode::Char('s'));
        assert_eq!(app.sort_order, SortOrder::Alphabetical);
        let names: Vec<&str> = app.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["a", "b", "c"]);
        assert_eq!(app.skill_index, 0);

        // Toggle back to Discovery
        app.on_key(KeyCode::Char('s'));
        assert_eq!(app.sort_order, SortOrder::Discovery);
        let names: Vec<&str> = app.skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["c", "a", "b"]);
        assert_eq!(app.skill_index, 0);
    }

    #[test]
    fn test_sort_order_default() {
        assert_eq!(SortOrder::default(), SortOrder::Discovery);
    }

    /// Helper to create N dummy skills.
    fn make_skills(n: usize) -> Vec<SkillInfo> {
        (0..n)
            .map(|i| SkillInfo {
                discovery_index: i,
                name: format!("skill-{}", i),
                source: "claude".into(),
                uri: format!("skill://{}", i),
                locations: vec![SkillLocation {
                    source: "claude".into(),
                    path: format!("/skill-{}", i),
                }],
                valid: None,

                invocations: 0,
                metric_names: Vec::new(),
            })
            .collect()
    }

    #[test]
    fn test_lazy_loading_initial_visible_count() {
        let mut app = App::new();
        app.skills = make_skills(120);
        // Default visible count is PAGE_SIZE
        assert_eq!(app.visible_skill_count(), PAGE_SIZE);
        assert_eq!(app.visible_count, PAGE_SIZE);
    }

    #[test]
    fn test_lazy_loading_extends_at_bottom() {
        let mut app = App::new();
        app.skills = make_skills(120);
        app.skill_list_state.select(Some(0));

        // Navigate to the last visible item (index 49)
        for _ in 0..PAGE_SIZE - 1 {
            app.on_key(KeyCode::Down);
        }
        assert_eq!(app.skill_index, PAGE_SIZE - 1);
        // Still on the first page
        assert_eq!(app.visible_count, PAGE_SIZE);

        // One more Down at the bottom loads the next page
        app.on_key(KeyCode::Down);
        assert_eq!(app.visible_count, PAGE_SIZE * 2);
        assert_eq!(app.skill_index, PAGE_SIZE); // moved to first item of new page
    }

    #[test]
    fn test_lazy_loading_wraps_only_when_all_loaded() {
        let mut app = App::new();
        app.skills = make_skills(60);
        app.skill_list_state.select(Some(0));

        // Navigate to the last visible item (index 49)
        for _ in 0..PAGE_SIZE - 1 {
            app.on_key(KeyCode::Down);
        }
        // Down at bottom extends to show remaining 10 skills
        app.on_key(KeyCode::Down);
        assert_eq!(app.visible_count, 60);
        assert_eq!(app.skill_index, PAGE_SIZE);

        // Navigate to the real end
        for _ in 0..9 {
            app.on_key(KeyCode::Down);
        }
        assert_eq!(app.skill_index, 59);

        // Now Down should wrap since all skills are visible
        app.on_key(KeyCode::Down);
        assert_eq!(app.skill_index, 0);
    }

    #[test]
    fn test_lazy_loading_end_key_loads_all() {
        let mut app = App::new();
        app.skills = make_skills(120);
        app.skill_list_state.select(Some(0));

        assert_eq!(app.visible_count, PAGE_SIZE);
        app.on_key(KeyCode::End);
        // End should reveal all skills and jump to last
        assert_eq!(app.visible_count, 120);
        assert_eq!(app.skill_index, 119);
    }

    #[test]
    fn test_lazy_loading_sort_resets_visible() {
        let mut app = App::new();
        app.skills = make_skills(120);
        app.skill_list_state.select(Some(0));

        // Extend visible
        app.on_key(KeyCode::End);
        assert_eq!(app.visible_count, 120);

        // Sort resets to PAGE_SIZE
        app.on_key(KeyCode::Char('s'));
        assert_eq!(app.visible_count, PAGE_SIZE);
    }

    #[test]
    fn test_lazy_loading_small_set_shows_all() {
        let mut app = App::new();
        app.skills = make_skills(10);
        app.skill_list_state.select(Some(0));

        // With fewer skills than PAGE_SIZE, visible_skill_count is just the total
        assert_eq!(app.visible_skill_count(), 10);
    }

    #[test]
    fn test_end_key_on_empty_skills_is_noop() {
        let mut app = App::new();
        // No skills loaded, End should not panic or change state
        assert!(app.skills.is_empty());
        app.on_key(KeyCode::End);
        assert_eq!(app.skill_index, 0);
        assert_eq!(app.visible_count, PAGE_SIZE);
    }

    #[test]
    fn test_home_key_on_empty_skills_is_noop() {
        let mut app = App::new();
        assert!(app.skills.is_empty());
        app.on_key(KeyCode::Home);
        assert_eq!(app.skill_index, 0);
    }

    fn skill_named(name: &str) -> SkillInfo {
        SkillInfo {
            discovery_index: 0,
            name: name.into(),
            source: "test".into(),
            uri: format!("skill://{name}"),
            locations: Vec::new(),
            valid: None,
            invocations: 0,
            metric_names: vec![name.into()],
        }
    }

    /// RT-22: truncation used a byte offset, so a cut inside a multi-byte
    /// character panicked inside `terminal.draw`.
    #[test]
    fn format_truncates_multibyte_messages_on_a_char_boundary() {
        let mut entry = ActivityEntry::new("é".repeat(40));
        entry.timestamp = "12:00:00".into();
        // Budget of 16 chars leaves 11 kept; byte 11 is inside an "é".
        let line = entry.format(9 + 16);
        assert_eq!(line, format!("12:00:00 {}(...)", "é".repeat(11)));
    }

    /// RT-23: Windows reports releases too; only presses may act.
    #[test]
    fn key_release_is_ignored() {
        use crossterm::event::{KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

        let mut app = App::new();
        app.on_key_event(KeyEvent {
            code: KeyCode::Char('q'),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Release,
            state: KeyEventState::NONE,
        });
        assert!(!app.should_quit);
    }

    /// A held key keeps acting, as in the cold-window TUI.
    #[test]
    fn key_repeat_acts() {
        use crossterm::event::{KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

        let mut app = App::new();
        app.on_key_event(KeyEvent {
            code: KeyCode::Char('q'),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Repeat,
            state: KeyEventState::NONE,
        });
        assert!(app.should_quit);
    }

    /// RT-23: raw mode turns Ctrl+C into a key event, so it must quit.
    #[test]
    fn ctrl_c_quits() {
        use crossterm::event::{KeyEvent, KeyModifiers};

        let mut app = App::new();
        app.on_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(app.should_quit);

        let mut app = App::new();
        app.on_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert!(!app.should_quit, "a plain 'c' is not a quit key");
    }

    /// RT-50: `secs * 4` overflowed `u32` on a huge refresh interval.
    #[test]
    fn huge_refresh_interval_saturates() {
        let dashboard =
            Dashboard::with_collector(Vec::new(), Arc::new(MetricsCollector::in_memory().unwrap()))
                .with_refresh_secs(u32::MAX);
        assert_eq!(dashboard.refresh_ticks, u32::MAX);
    }

    /// RT-48: the info panel kept the previous skill's validation until the
    /// next refresh. It is loaded for whichever skill is selected now.
    #[test]
    fn selected_validation_follows_the_selection() {
        let collector = Arc::new(MetricsCollector::in_memory().unwrap());
        collector
            .record_validation("alpha", &["lint"], &[])
            .unwrap();
        collector
            .record_validation("beta", &[], &["format"])
            .unwrap();
        let dashboard = Dashboard::with_collector(Vec::new(), collector);

        let mut app = App::new();
        app.skills = vec![skill_named("alpha"), skill_named("beta")];
        app.visible_count = 2;
        dashboard.load_selected_validation(&mut app);
        assert_eq!(
            app.selected_validation.as_ref().unwrap().skill_name,
            "alpha"
        );

        app.skill_index = 1;
        dashboard.load_selected_validation(&mut app);
        let detail = app.selected_validation.as_ref().unwrap();
        assert_eq!(detail.skill_name, "beta");
        assert_eq!(detail.checks_failed, vec!["format".to_string()]);
    }

    /// M457: the dashboard searched `~/.claude` whatever
    /// `SKRILLS_INCLUDE_CLAUDE` said, unlike the MCP server.
    #[test]
    fn dashboard_skill_roots_honour_include_claude() {
        let _env = skrills_test_utils::env_guard();
        let home = tempfile::tempdir().unwrap();
        let _home = skrills_test_utils::set_env_var("HOME", home.path().to_str());
        let claude = home.path().join(".claude/skills");
        let source =
            Dashboard::with_collector(Vec::new(), Arc::new(MetricsCollector::in_memory().unwrap()))
                .source();

        let _off = skrills_test_utils::set_env_var("SKRILLS_INCLUDE_CLAUDE", None);
        let roots = source.skill_roots().unwrap();
        assert!(!roots.iter().any(|r| r.root == claude), "{roots:?}");

        let _on = skrills_test_utils::set_env_var("SKRILLS_INCLUDE_CLAUDE", Some("1"));
        let roots = source.skill_roots().unwrap();
        assert!(roots.iter().any(|r| r.root == claude), "{roots:?}");
    }

    /// RT-48: `SkillInfo::valid` was always `None`, so every row showed `[--]`.
    #[test]
    fn refresh_fills_in_the_latest_validation_verdict() {
        // A refresh also reads the agents' MCP configs under HOME.
        let _env = skrills_test_utils::env_guard();
        let fixture = skrills_test_utils::TestFixture::new().unwrap();
        let _home = fixture.home_guard();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills");
        for name in ["passing", "failing", "unchecked"] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: test\n---\nbody\n"),
            )
            .unwrap();
        }

        let collector = Arc::new(MetricsCollector::in_memory().unwrap());
        let dashboard = Dashboard::with_collector(vec![root], collector.clone());
        let mut app = App::new();
        dashboard.refresh_skills(&mut app);
        let names: Vec<_> = app.skills.iter().map(|s| s.name.clone()).collect();
        assert_eq!(app.skills.len(), 3, "discovered: {names:?}");

        let name_of = |needle: &str| {
            app.skills
                .iter()
                .find(|s| s.name.contains(needle))
                .unwrap()
                .metric_names[0]
                .clone()
        };
        collector
            .record_validation(&name_of("passing"), &["lint"], &[])
            .unwrap();
        collector
            .record_validation(&name_of("failing"), &[], &["lint"])
            .unwrap();
        dashboard.refresh_skills(&mut app);

        let valid_of = |needle: &str| {
            app.skills
                .iter()
                .find(|s| s.name.contains(needle))
                .unwrap()
                .valid
        };
        assert_eq!(valid_of("passing"), Some(true));
        assert_eq!(valid_of("failing"), Some(false));
        assert_eq!(valid_of("unchecked"), None);
    }

    /// The server records metrics under the discovery name
    /// (`my-skill/SKILL.md`); the dashboard displays a shortened name, and
    /// queried by that, so every row read 0 invocations and `[--]`.
    #[test]
    fn refresh_reads_metrics_recorded_under_discovery_names() {
        let _env = skrills_test_utils::env_guard();
        let fixture = skrills_test_utils::TestFixture::new().unwrap();
        let _home = fixture.home_guard();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills");
        let dir = root.join("my-skill");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: my-skill\ndescription: test\n---\nbody\n",
        )
        .unwrap();
        let discovered = skrills_discovery::discover_skills(
            &skrills_discovery::skill_roots_or_default(
                std::slice::from_ref(&root),
                &skrills_discovery::RootSettings::default(),
            ),
            None,
        )
        .unwrap();
        let recorded_name = discovered[0].name.clone();

        let collector = Arc::new(MetricsCollector::in_memory().unwrap());
        collector
            .record_skill_invocation(&recorded_name, 5, true, None)
            .unwrap();
        collector
            .record_validation(&recorded_name, &["lint"], &[])
            .unwrap();
        let dashboard = Dashboard::with_collector(vec![root], collector);
        let mut app = App::new();
        dashboard.refresh_skills(&mut app);

        assert_eq!(app.skills.len(), 1);
        assert_eq!(app.skills[0].invocations, 1, "recorded as {recorded_name}");
        assert_eq!(app.skills[0].valid, Some(true));
        assert_eq!(
            app.selected_validation
                .as_ref()
                .map(|d| d.skill_name.as_str()),
            Some(recorded_name.as_str())
        );
    }

    /// A config that fails to parse showed as "no servers" with nothing
    /// said about why.
    #[test]
    fn refresh_reports_an_unreadable_mcp_config() {
        let _env = skrills_test_utils::env_guard();
        let fixture = skrills_test_utils::TestFixture::new().unwrap();
        let _home = fixture.home_guard();
        // Claude Code keeps user MCP servers in ~/.claude.json.
        let home = dirs::home_dir().unwrap();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude.json"), "{broken").unwrap();

        let dashboard =
            Dashboard::with_collector(Vec::new(), Arc::new(MetricsCollector::in_memory().unwrap()));
        let mut app = App::new();
        dashboard.refresh_skills(&mut app);
        assert!(
            app.activity
                .iter()
                .any(|entry| entry.message.contains("MCP") && entry.message.contains("claude")),
            "{:?}",
            app.activity
        );
    }

    #[test]
    fn strip_version_suffix_needs_a_whole_version_segment() {
        assert_eq!(Dashboard::strip_version_suffix("auth-2fa"), "auth-2fa");
        assert_eq!(
            Dashboard::strip_version_suffix("auth-1password"),
            "auth-1password"
        );
        assert_eq!(Dashboard::strip_version_suffix("leyline-v1.3.0"), "leyline");
        assert_eq!(Dashboard::strip_version_suffix("leyline-1.3"), "leyline");
        assert_eq!(Dashboard::strip_version_suffix("tool_2"), "tool");
    }

    #[test]
    fn discovery_failure_still_applies_the_other_panels() {
        let dashboard =
            Dashboard::with_collector(Vec::new(), Arc::new(MetricsCollector::in_memory().unwrap()));
        let mut app = App::new();
        let snapshot = RefreshSnapshot {
            skills: Err("boom".into()),
            analytics: Some((7, 50.0)),
            validation_summary: Ok(ValidationSummary::default()),
            mcp_servers: Vec::new(),
            mcp_errors: Vec::new(),
            recent_events: Ok(Vec::new()),
        };
        dashboard.apply_snapshot(&mut app, snapshot);
        assert_eq!(app.total_invocations, 7);
        assert!(!app.last_refresh.is_empty());
        assert!(app
            .activity
            .iter()
            .any(|e| e.message.contains("Skill discovery failed")));
    }

    /// The server and CLI write metrics from other processes, so the
    /// in-process broadcast never carried them to the activity feed.
    #[test]
    fn refresh_shows_metric_events_written_elsewhere_once() {
        let _env = skrills_test_utils::env_guard();
        let fixture = skrills_test_utils::TestFixture::new().unwrap();
        let _home = fixture.home_guard();
        let collector = Arc::new(MetricsCollector::in_memory().unwrap());
        let dashboard = Dashboard::with_collector(Vec::new(), collector.clone());
        let mut app = App::new();
        collector
            .record_skill_invocation("elsewhere", 1, true, None)
            .unwrap();
        dashboard.refresh_skills(&mut app);
        dashboard.refresh_skills(&mut app);
        let inv: Vec<_> = app
            .activity
            .iter()
            .filter(|e| e.message.starts_with("[INV] elsewhere"))
            .collect();
        assert_eq!(inv.len(), 1);
        assert_eq!(inv[0].count, 1, "{:?}", app.activity);
    }

    /// The unix time in the local zone, as the activity feed shows it.
    fn local_clock(unix: i64) -> String {
        let time = time::OffsetDateTime::from_unix_timestamp(unix).unwrap();
        let offset = time::UtcOffset::local_offset_at(time).unwrap_or(time::UtcOffset::UTC);
        let local = time.to_offset(offset);
        format!(
            "{:02}:{:02}:{:02}",
            local.hour(),
            local.minute(),
            local.second()
        )
    }

    /// Events recorded before the dashboard started are replayed into the
    /// feed; each shows when it happened, not when it was read. A repeat
    /// shows the time of the latest one.
    #[test]
    fn a_replayed_event_shows_when_it_happened() {
        let event = |id, created_at: &str| MetricEvent::SkillInvocation {
            id,
            skill_name: "earlier".into(),
            plugin: None,
            duration_ms: 1,
            success: true,
            tokens_used: None,
            created_at: created_at.into(),
        };
        let mut app = App::new();

        // The database stores UTC as `YYYY-MM-DD HH:MM:SS`.
        app.on_metric_event(event(1, "2024-01-15 03:04:05"));
        assert_eq!(app.activity[0].timestamp, local_clock(1_705_287_845));

        app.on_metric_event(event(2, "2024-07-15 13:14:15"));
        assert_eq!(app.activity[0].count, 2);
        assert_eq!(app.activity[0].timestamp, local_clock(1_721_049_255));
    }

    #[test]
    fn activity_status_comes_from_the_event_not_the_text() {
        let mut app = App::new();
        app.on_metric_event(MetricEvent::SkillInvocation {
            id: 1,
            skill_name: "FAILSAFE".into(),
            plugin: None,
            duration_ms: 1,
            success: true,
            tokens_used: None,
            created_at: String::new(),
        });
        assert_eq!(app.activity[0].status, ActivityStatus::Ok);
    }

    fn sync_event(id: i64, status: skrills_metrics::SyncStatus) -> MetricEvent {
        MetricEvent::Sync {
            id,
            operation: skrills_metrics::SyncOperation::Push,
            files_count: 2,
            status,
            created_at: String::new(),
        }
    }

    fn rule_event(id: i64, outcome: skrills_metrics::RuleOutcome) -> MetricEvent {
        MetricEvent::RuleTrigger {
            id,
            rule_name: "no-secrets".into(),
            category: None,
            outcome,
            duration_ms: None,
            created_at: String::new(),
        }
    }

    #[test]
    fn failed_sync_shows_fail_tag_and_fail_status() {
        let mut app = App::new();
        app.on_metric_event(sync_event(1, skrills_metrics::SyncStatus::Failed));
        assert!(
            app.activity[0].message.ends_with("- FAIL"),
            "{:?}",
            app.activity[0]
        );
        assert_eq!(app.activity[0].status, ActivityStatus::Fail);
    }

    #[test]
    fn in_progress_sync_shows_ellipsis_and_pending_status() {
        let mut app = App::new();
        app.on_metric_event(sync_event(1, skrills_metrics::SyncStatus::InProgress));
        assert!(
            app.activity[0].message.ends_with("- ..."),
            "{:?}",
            app.activity[0]
        );
        assert_eq!(app.activity[0].status, ActivityStatus::Pending);
    }

    #[test]
    fn skipped_rule_shows_skip_tag_and_info_status() {
        let mut app = App::new();
        app.on_metric_event(rule_event(1, skrills_metrics::RuleOutcome::Skip));
        assert!(
            app.activity[0].message.ends_with("- SKIP"),
            "{:?}",
            app.activity[0]
        );
        assert_eq!(app.activity[0].status, ActivityStatus::Info);
    }

    #[test]
    fn errored_rule_shows_err_tag_and_fail_status() {
        let mut app = App::new();
        app.on_metric_event(rule_event(1, skrills_metrics::RuleOutcome::Error));
        assert!(
            app.activity[0].message.ends_with("- ERR"),
            "{:?}",
            app.activity[0]
        );
        assert_eq!(app.activity[0].status, ActivityStatus::Fail);
    }

    #[test]
    fn sync_and_rule_events_keep_separate_watermarks() {
        let mut app = App::new();
        let synced = sync_event(5, skrills_metrics::SyncStatus::Success);
        assert!(app.is_new_event(&synced));
        assert!(!app.is_new_event(&synced), "same sync id is not new twice");
        assert!(
            app.is_new_event(&rule_event(3, skrills_metrics::RuleOutcome::Pass)),
            "a rule id below the sync watermark is still new"
        );
        assert!(!app.is_new_event(&rule_event(3, skrills_metrics::RuleOutcome::Pass)));
        assert!(app.is_new_event(&sync_event(6, skrills_metrics::SyncStatus::Success)));
    }
}
