//! MCP ServerHandler implementation for SkillService.
//!
//! This module implements the Remote Method Call Protocol (RMCP) `ServerHandler` trait
//! for `SkillService`, providing the core MCP functionality:
//!
//! - `list_resources()` - lists available skill resources
//! - `read_resource()` - reads a specific skill resource by URI
//! - `list_tools()` - lists all MCP tools with their JSON schemas
//! - `call_tool()` - dispatches tool calls to specific handlers
//!
//! # Tool Naming Convention
//!
//! MCP tools accept **both kebab-case and snake_case** for tool names:
//! - `validate-skill` or `validate_skill`
//! - `analyze-tokens` or `analyze_tokens`
//! - `sync-from-claude` or `sync_from_claude`
//!
//! This dual convention exists because MCP clients may normalize tool names differently.
//! Claude Code uses kebab-case internally but MCP spec examples often show snake_case.
//! The canonical names in `list_tools()` use kebab-case, but `call_tool()` normalizes
//! incoming names to support both conventions for compatibility.

use crate::app::{tools::unreadable_skill, SkillService};
use crate::mcp_result::{tool_ok, tool_result};
use crate::tool_schemas;
use anyhow::Result;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListResourcesResult,
    ListToolsResult, PaginatedRequestParams, ProtocolVersion, ReadResourceRequestParams,
    ReadResourceResponse,
};
use rmcp::ServerHandler;
use serde_json::json;
use skrills_discovery::priority_labels_and_rank_map;
use skrills_state::home_dir;
use skrills_sync::{mirror_source_root, sync_between, Platform, SyncParams};
use std::borrow::Cow;
use std::fs;

/// Common arguments for sync tool requests.
struct SyncToolArgs {
    from: String,
    to: Option<String>,
    dry_run: bool,
    include_marketplace: bool,
    skip_existing_commands: bool,
}

impl SyncToolArgs {
    fn from_request(request: &CallToolRequestParams) -> Result<Self> {
        let args = request.arguments.as_ref();
        Ok(Self {
            from: args
                .and_then(|obj| obj.get("from"))
                .and_then(|v| v.as_str())
                .unwrap_or("claude")
                .to_string(),
            to: args
                .and_then(|obj| obj.get("to"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            dry_run: bool_arg(args, "dry_run")?,
            include_marketplace: bool_arg(args, "include_marketplace")?,
            skip_existing_commands: bool_arg(args, "skip_existing_commands")?,
        })
    }

    fn pair(&self) -> Result<(Platform, Platform)> {
        sync_pair(&self.from, self.to.as_deref())
    }
}

/// Runs a tool that syncs the one kind of item `params` selects.
fn sync_one(request: &CallToolRequestParams, params: SyncParams) -> Result<CallToolResult> {
    let args = SyncToolArgs::from_request(request)?;
    let (from, to) = args.pair()?;
    let params = SyncParams {
        from: Some(args.from.clone()),
        dry_run: args.dry_run,
        exclude_plugins: skrills_sync::excluded_plugins(),
        ..params
    };
    let report = sync_between(from, to, &params)?;
    let succeeded = report.success;
    let content = vec![ContentBlock::text(report.summary.clone())];
    let structured = Some(json!({
        "from": args.from,
        "to": to.as_str(),
        "report": report,
        "dry_run": args.dry_run
    }));
    Ok(tool_result(succeeded, content, structured))
}

/// An optional boolean argument of a tool that writes, false when missing.
/// Another type is refused: reading `"dry_run": "true"` as false would write.
pub(crate) fn bool_arg(
    args: Option<&serde_json::Map<String, serde_json::Value>>,
    name: &str,
) -> Result<bool> {
    bool_arg_or(args, name, false)
}

/// [`bool_arg`] with another default.
pub(crate) fn bool_arg_or(
    args: Option<&serde_json::Map<String, serde_json::Value>>,
    name: &str,
    default: bool,
) -> Result<bool> {
    match args.and_then(|obj| obj.get(name)) {
        None | Some(serde_json::Value::Null) => Ok(default),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| invalid_params(format!("{name} must be a boolean, got {value}"))),
    }
}

/// A tool argument that is missing or has the wrong value. Mapped to the
/// JSON-RPC `invalid_params` code (-32602) instead of `internal_error`.
#[derive(Debug)]
struct InvalidParams(String);

impl std::fmt::Display for InvalidParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidParams {}

pub(crate) fn invalid_params(message: impl Into<String>) -> anyhow::Error {
    InvalidParams(message.into()).into()
}

/// Parses one platform argument of a sync tool. Names are matched exactly,
/// as the tools document them.
pub(crate) fn parse_sync_platform(field: &str, value: &str) -> Result<Platform> {
    Platform::ALL
        .into_iter()
        .find(|p| p.as_str() == value)
        .ok_or_else(|| {
            let names: Vec<&str> = Platform::ALL.iter().map(|p| p.as_str()).collect();
            invalid_params(format!(
                "Invalid '{field}' value '{value}': expected one of {}",
                names.join(", ")
            ))
        })
}

/// Parses a sync tool's `from` and optional `to` (defaulting to
/// [`Platform::default_target`]), refusing a sync from a platform to itself,
/// which would read a tool's configuration and write it back through its own
/// lossy writer.
pub(crate) fn sync_pair(from: &str, to: Option<&str>) -> Result<(Platform, Platform)> {
    let from = parse_sync_platform("from", from)?;
    let to = match to {
        Some(to) => parse_sync_platform("to", to)?,
        None => from.default_target(),
    };
    if from == to {
        return Err(invalid_params(format!(
            "Source and target cannot be the same: {from}"
        )));
    }
    Ok((from, to))
}

/// A resource URI that names nothing (a deleted skill, a hidden document).
/// Mapped to `resource_not_found` (-32002).
#[derive(Debug)]
struct ResourceNotFound(String);

impl std::fmt::Display for ResourceNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ResourceNotFound {}

pub(crate) fn resource_not_found(message: impl Into<String>) -> anyhow::Error {
    ResourceNotFound(message.into()).into()
}

/// Converts a tool or resource error to the JSON-RPC error the client sees.
fn tool_error(e: anyhow::Error) -> rmcp::ErrorData {
    if e.downcast_ref::<InvalidParams>().is_some() {
        rmcp::ErrorData::invalid_params(e.to_string(), None)
    } else if e.downcast_ref::<ResourceNotFound>().is_some()
        || e.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    {
        rmcp::ErrorData::resource_not_found(e.to_string(), None)
    } else {
        // With the causes: the outermost message alone may only say what failed.
        rmcp::ErrorData::internal_error(format!("{e:#}"), None)
    }
}

/// Runs synchronous filesystem work from an async handler.
///
/// On a multi-threaded runtime (the HTTP transport) the worker hands its other
/// tasks to another thread first, so a directory walk in one tool call does
/// not stall concurrent requests. A current-thread runtime cannot do that, so
/// the work runs inline there, as it did before.
pub(crate) fn run_blocking<T>(work: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(work)
        }
        _ => work(),
    }
}

/// Files a sync tool wrote, from its structured result: the sum of every
/// `written` (adapter reports) and `copied` (skill mirror report) count.
fn synced_file_count(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(map) => map
            .iter()
            .map(|(key, v)| match (key.as_str(), v.as_u64()) {
                ("written" | "copied", Some(n)) => usize::try_from(n).unwrap_or(usize::MAX),
                _ => synced_file_count(v),
            })
            .fold(0usize, usize::saturating_add),
        serde_json::Value::Array(items) => items
            .iter()
            .map(synced_file_count)
            .fold(0usize, usize::saturating_add),
        _ => 0,
    }
}

/// The direction a sync tool moves configuration, from skrills' side:
/// `sync-from-<peer>` pulls a peer's configuration into Claude or Codex;
/// every other sync tool (including `sync-from-claude`, which copies Claude
/// out) pushes.
fn sync_operation(tool: &str) -> skrills_metrics::SyncOperation {
    match tool.strip_prefix("sync-from-") {
        Some(peer) if peer != "claude" => skrills_metrics::SyncOperation::Pull,
        _ => skrills_metrics::SyncOperation::Push,
    }
}

impl SkillService {
    /// Feeds `get-context-stats` from a `list-mcp-tools` answer: the listed
    /// schemas the client did not have to load, less the listing itself, and
    /// the schema size of each category.
    fn record_listing_savings(
        &self,
        registry: &crate::mcp_gateway::McpToolRegistry,
        listing: &CallToolResult,
    ) {
        let listed_tokens = listing
            .structured_content
            .as_ref()
            .and_then(|v| v.get("total_estimated_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let listing_tokens = listing
            .content
            .iter()
            .filter_map(|block| block.as_text())
            .map(|t| crate::mcp_gateway::estimate_tokens(&t.text) as u64)
            .sum::<u64>();
        self.context_stats
            .record_tokens_saved(listed_tokens.saturating_sub(listing_tokens));
        for category in registry.categories() {
            let tokens = registry
                .list_by_category(category)
                .iter()
                .map(|e| e.estimated_tokens as u64)
                .sum();
            self.context_stats.set_category_tokens(category, tokens);
        }
    }

    /// Records a `sync-*` tool call for the dashboard. Previews
    /// (`sync-status`, `dry_run: true`) wrote nothing and are not recorded.
    fn record_sync_tool(
        &self,
        tool: &str,
        args: Option<&serde_json::Map<String, serde_json::Value>>,
        result: &Result<CallToolResult>,
    ) {
        use skrills_metrics::SyncStatus;

        let dry_run = args
            .and_then(|a| a.get("dry_run"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !tool.starts_with("sync-") || tool == "sync-status" || dry_run {
            return;
        }
        let (files, status) = match result {
            Ok(res) if res.is_error != Some(true) => (
                res.structured_content.as_ref().map_or(0, synced_file_count),
                SyncStatus::Success,
            ),
            _ => (0, SyncStatus::Failed),
        };
        self.record_metric("sync", |m| {
            m.record_sync_event(sync_operation(tool), files, status)
        });
    }
}

/// The newest MCP revision this server advertises.
///
/// rmcp 3.4 knows 2026-07-28, whose sessions bypass the session manager and
/// are served statelessly. That behaviour has not been exercised here, so the
/// advertised ceiling stays one revision below it.
const MAX_SUPPORTED_PROTOCOL: ProtocolVersion = ProtocolVersion::V_2025_11_25;

impl ServerHandler for SkillService {
    /// Narrows rmcp's default, which advertises every revision the SDK knows.
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(ProtocolVersion::known_up_to(&MAX_SUPPORTED_PROTOCOL))
    }

    /// List all available resources, including skills and the AGENTS.md document.
    fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        __context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListResourcesResult, rmcp::ErrorData>> + Send + '_
    {
        let result = run_blocking(|| self.list_resources_payload())
            .map(ListResourcesResult::with_all_items)
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None));
        std::future::ready(result)
    }

    /// Read the content of a specific resource identified by its URI.
    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        __context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> impl std::future::Future<Output = Result<ReadResourceResponse, rmcp::ErrorData>> + Send + '_
    {
        let result = run_blocking(|| self.read_resource_sync(&request.uri))
            .map(ReadResourceResponse::from)
            .map_err(tool_error);
        std::future::ready(result)
    }

    /// Lists the tools provided by this service.
    ///
    /// It defines several tools for interacting with skills, including
    /// validating skills for CLI compatibility, analyzing token usage,
    /// and synchronizing configurations between Claude Code and Codex CLI.
    ///
    /// Tool schemas are defined in the `tool_schemas` module for maintainability.
    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        __context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListToolsResult, rmcp::ErrorData>> + Send + '_
    {
        #[cfg_attr(not(feature = "subagents"), allow(unused_mut))]
        let mut tools = tool_schemas::all_tools();

        #[cfg(feature = "subagents")]
        if let Some(subagents) = &self.subagents {
            tools.extend(subagents.tools());
        }

        // Add MCP gateway tools for context optimization
        tools.extend(crate::mcp_gateway::mcp_gateway_tools());

        std::future::ready(Ok(ListToolsResult::with_all_items(tools)))
    }

    /// Executes a specific tool identified by `request.name`.
    ///
    /// It dispatches to internal functions based on the tool name,
    /// such as validating skills, analyzing token usage, or synchronizing
    /// configurations between Claude Code and Codex CLI.
    fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> impl std::future::Future<Output = Result<CallToolResponse, rmcp::ErrorData>> + Send + '_
    {
        Box::pin(async move {
            self.context_stats.record_invocation();
            #[cfg(feature = "subagents")]
            {
                let name = request.name.to_string();
                if matches!(
                    name.as_str(),
                    "list-subagents"
                        | "list-agents"
                        | "run-subagent"
                        | "run-subagent-async"
                        | "get-run-status"
                        | "get-async-status"
                        | "stop-run"
                        | "get-run-history"
                        | "get-run-events"
                        | "download-transcript-secure"
                        | "list_subagents"
                        | "list_agents"
                        | "run_subagent"
                        | "run_subagent_async"
                        | "get_run_status"
                        | "get_async_status"
                        | "stop_run"
                        | "get_run_history"
                        | "get_run_events"
                        | "download_transcript_secure"
                ) {
                    if let Some(service) = &self.subagents {
                        let args = request.arguments.as_ref();
                        let res = service.handle_call(&name, args).await.map_err(|e| {
                            rmcp::model::ErrorData::new(
                                rmcp::model::ErrorCode::INTERNAL_ERROR,
                                format!("subagent error: {e}"),
                                None,
                            )
                        })?;
                        return Ok(CallToolResponse::from(res));
                    }
                }
            }
            // Normalize snake_case tool names to kebab-case so callers can
            // use either convention (e.g. "search_papers" -> "search-papers").
            let canonical_name = request.name.replace('_', "-");
            let args = request.arguments.clone().unwrap_or_default();
            match canonical_name.as_str() {
                "create-skill" => self.create_skill_tool(args).await,
                "search-skills-github" => self.search_skills_github_tool(args).await,
                "list-marketplaces" => self.list_marketplaces_tool().await,
                "search-marketplace" => self.search_marketplace_tool(args).await,
                "preview-skill" => self.preview_skill_tool(args).await,
                "install-skill" => self.install_skill_tool(args).await,
                "outdated-skills" => self.outdated_skills_tool().await,
                "publish-skill" => self.publish_skill_tool(args).await,
                // Research tools (async, require HTTP calls to external APIs)
                "search-papers" => self.search_papers_tool(args).await,
                "search-discussions" => self.search_discussions_tool(args).await,
                "resolve-doi" => self.resolve_doi_tool(args).await,
                "fetch-pdf" => self.fetch_pdf_tool(args).await,
                _ => {
                let result = run_blocking(|| -> Result<CallToolResult> {
                    match canonical_name.as_str() {
                    "sync-from-claude" => {
                        let args = request.arguments.as_ref();
                        if bool_arg(args, "dry_run")? {
                            return Err(invalid_params(
                                "sync-from-claude has no dry run; \
                                 use sync-skills with dry_run",
                            ));
                        }
                        let include_marketplace = bool_arg(args, "include_marketplace")?;
                        let home = home_dir()?;
                        let claude_root = mirror_source_root(&home);
                        let report = skrills_sync::sync_claude_skills_to_codex(
                            &claude_root,
                            &home,
                            include_marketplace,
                            false,
                        )?;
                        let skills = &report.skills;
                        let mut text = format!(
                            "copied: {}, skipped: {}",
                            skills.written,
                            skills.skipped.len()
                        );
                        for warning in &skills.warnings {
                            text.push_str(&format!("\nwarning: {warning}"));
                        }
                        let (priority, rank_map) = priority_labels_and_rank_map();
                        let succeeded = report.success;
                        let content = vec![ContentBlock::text(text)];
                        let structured = Some(json!({
                                "report": {
                                    "copied": skills.written,
                                    "skipped": skills.skipped.len(),
                                    "warnings": skills.warnings
                                },
                                "_meta": {
                                    "priority": priority,
                                    "priority_rank_by_source": rank_map
                                }
                            }));
                        Ok(tool_result(succeeded, content, structured))
                    }
                    // Copilot-specific sync tools
                    "sync-from-copilot" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.sync_from_copilot_tool(args)
                    }
                    "sync-to-copilot" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.sync_to_copilot_tool(args)
                    }
                    // Cursor-specific sync tools
                    "sync-from-cursor" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.sync_from_cursor_tool(args)
                    }
                    "sync-to-cursor" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.sync_to_cursor_tool(args)
                    }
                    // Cross-agent sync tools
                    "sync-skills" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.sync_skills_tool(args)
                    }
                    "sync-commands" => {
                        let args = SyncToolArgs::from_request(&request)?;
                        let (from, to) = args.pair()?;

                        let params = SyncParams {
                            from: Some(args.from.clone()),
                            dry_run: args.dry_run,
                            sync_commands: true,
                            skip_existing_commands: args.skip_existing_commands,
                            include_marketplace: args.include_marketplace,
                            exclude_plugins: skrills_sync::excluded_plugins(),
                            ..SyncParams::none()
                        };

                        let report = sync_between(from, to, &params)?;

                        let succeeded = report.success;
                        let content = vec![ContentBlock::text(report.summary.clone())];
                        let structured = Some(json!({
                                "from": args.from,
                                "to": to.as_str(),
                                "report": report,
                                "dry_run": args.dry_run,
                                "skip_existing_commands": args.skip_existing_commands
                        }));
                        Ok(tool_result(succeeded, content, structured))
                    }
                    "sync-mcp-servers" => sync_one(
                        &request,
                        SyncParams {
                            sync_mcp_servers: true,
                            ..SyncParams::none()
                        },
                    ),
                    "sync-preferences" => sync_one(
                        &request,
                        SyncParams {
                            sync_preferences: true,
                            ..SyncParams::none()
                        },
                    ),
                    "sync-all" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.sync_all_tool(args)
                    }
                    "sync-status" => {
                        let args = SyncToolArgs::from_request(&request)?;

                        let (from, to) = args.pair()?;

                        // Same rule as sync-all, so the preview matches the run.
                        let delivery = skrills_sync::skill_delivery(from, to);
                        let params = SyncParams {
                            from: Some(args.from.clone()),
                            dry_run: true, // Always dry run for status
                            sync_commands: true,
                            sync_mcp_servers: true,
                            sync_preferences: true,
                            sync_skills: delivery.sync_skills,
                            full_plugin_mirror: delivery.full_plugin_mirror,
                            sync_agents: true,
                            sync_instructions: true,
                            exclude_plugins: skrills_sync::excluded_plugins(),
                            ..Default::default()
                        };

                        let report = sync_between(from, to, &params)?;

                        Ok(tool_ok(
                            vec![ContentBlock::text(format!(
                                "Sync Preview ({} → {})\n{}",
                                args.from, to, report.summary
                            ))],
                            Some(json!({
                                "preview": true,
                                "from": args.from,
                                "to": to.as_str(),
                                "report": report
                            })),
                        ))
                    }
                    "validate-skills" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.validate_skills_tool(args)
                    }
                    "skill-diff" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.skill_diff_tool(args)
                    }
                    "analyze-skills" => {
                        use skrills_analyze::analyze_skill;

                        let args = request.arguments.clone().unwrap_or_default();
                        let min_tokens = args
                            .get("min_tokens")
                            .and_then(|v| v.as_u64())
                            .map(|v| usize::try_from(v).unwrap_or(usize::MAX));
                        let include_suggestions = args
                            .get("include_suggestions")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);

                        let (skills, _) = self.current_skills_with_dups()?;
                        let mut analyses = Vec::new();
                        let mut unreadable = Vec::new();

                        for meta in &skills {
                            let content = match fs::read_to_string(&meta.path) {
                                Ok(c) => c,
                                Err(e) => {
                                    tracing::warn!(path = %meta.path.display(), error = %e, "Failed to read skill file during analysis, skipping");
                                    unreadable.push(unreadable_skill(&meta.path, &e));
                                    continue;
                                }
                            };
                            let analysis = analyze_skill(&meta.path, &content);

                            if let Some(min) = min_tokens {
                                if analysis.tokens.total < min {
                                    continue;
                                }
                            }

                            let mut result = json!({
                                "name": analysis.name,
                                "tokens": {
                                    "total": analysis.tokens.total,
                                    "frontmatter": analysis.tokens.frontmatter,
                                    "prose": analysis.tokens.prose,
                                    "code": analysis.tokens.code
                                },
                                "category": analysis.category.label(),
                                "quality_score": format!("{:.0}%", analysis.quality_score * 100.0),
                                "dependencies": {
                                    "directories": analysis.dependencies.directories,
                                    "external_urls": analysis.dependencies.external_urls().len(),
                                    "missing": analysis.dependencies.missing.len()
                                }
                            });

                            if include_suggestions && !analysis.suggestions.is_empty() {
                                // RATIONALE: json!({...}) with braces always produces Value::Object,
                                // so as_object_mut() cannot fail here.
                                result
                                    .as_object_mut()
                                    .expect("analysis result JSON is an object constructed inline")
                                    .insert(
                                    "suggestions".to_string(),
                                    json!(analysis
                                        .suggestions
                                        .iter()
                                        .map(|s| json!({
                                            "priority": format!("{:?}", s.priority),
                                            "type": format!("{:?}", s.opt_type),
                                            "message": s.message,
                                            "action": s.action
                                        }))
                                        .collect::<Vec<_>>()),
                                );
                            }

                            analyses.push(result);
                        }

                        let mut text = format!(
                            "Analyzed {} skills: {} total tokens",
                            analyses.len(),
                            analyses
                                .iter()
                                .filter_map(|a| a
                                    .get("tokens")
                                    .and_then(|t| t.get("total"))
                                    .and_then(|v| v.as_u64()))
                                .sum::<u64>()
                        );
                        if !unreadable.is_empty() {
                            text.push_str(&format!(
                                "\nCould not read {} skills",
                                unreadable.len()
                            ));
                        }

                        Ok(tool_ok(
                            vec![ContentBlock::text(text)],
                            Some(json!({
                                "total": analyses.len(),
                                "unreadable": unreadable,
                                "analyses": analyses
                            })),
                        ))
                    }
                    "resolve-dependencies" => {
                        let args = request.arguments.clone().unwrap_or_default();

                        // Extract URI
                        let uri = args
                            .get("uri")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| invalid_params("uri parameter is required"))?;

                        // Extract direction (default: dependencies)
                        let direction = args
                            .get("direction")
                            .and_then(|v| v.as_str())
                            .unwrap_or("dependencies");

                        // Extract transitive flag (default: true)
                        let transitive = args
                            .get("transitive")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);

                        // Validate direction
                        if direction != "dependencies" && direction != "dependents" {
                            return Err(invalid_params(
                                "direction must be 'dependencies' or 'dependents'",
                            ));
                        }

                        // Resolve based on direction and transitive flag
                        let results = match (direction, transitive) {
                            ("dependencies", true) => self.resolve_dependencies(uri)?,
                            ("dependencies", false) => {
                                // For non-transitive dependencies, get direct deps only
                                let mut cache = self.cache.lock();
                                cache.get_direct_dependencies(uri)?
                            }
                            ("dependents", true) => self.get_transitive_dependents(uri)?,
                            ("dependents", false) => self.get_dependents(uri)?,
                            _ => unreachable!(),
                        };

                        let text = format!(
                            "Found {} {} for {}",
                            results.len(),
                            if direction == "dependencies" {
                                if transitive {
                                    "transitive dependencies"
                                } else {
                                    "direct dependencies"
                                }
                            } else if transitive {
                                "transitive dependents"
                            } else {
                                "direct dependents"
                            },
                            uri
                        );

                        Ok(tool_ok(
                            vec![ContentBlock::text(text)],
                            Some(json!({
                                "uri": uri,
                                "direction": direction,
                                "transitive": transitive,
                                "results": results,
                                "count": results.len()
                            })),
                        ))
                    }
                    "skill-metrics" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        let include_validation = args
                            .get("include_validation")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);

                        let metrics = self.compute_metrics(include_validation)?;

                        let summary = format!(
                            "Metrics for {} skills: {} tokens total, {} high quality",
                            metrics.total_skills,
                            metrics.token_stats.total_tokens,
                            metrics.by_quality.high
                        );

                        Ok(tool_ok(
                            vec![ContentBlock::text(summary)],
                            Some(serde_json::to_value(&metrics)?),
                        ))
                    }
                    "recommend-skills" => {
                        let args = request.arguments.clone().unwrap_or_default();

                        let uri = args
                            .get("uri")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| invalid_params("uri parameter is required"))?;

                        let limit = crate::app::clamp_limit(
                            args.get("limit").and_then(|v| v.as_u64()),
                            10,
                        );

                        let include_quality = args
                            .get("include_quality")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);

                        let recommendations =
                            self.recommend_skills(uri, limit, include_quality)?;

                        let summary = format!(
                            "Found {} recommendations for {} ({} dependencies, {} dependents, {} siblings)",
                            recommendations.recommendations.len(),
                            uri,
                            recommendations.recommendations.iter()
                                .filter(|r| matches!(r.relationship, crate::app::RecommendationRelationship::Dependency))
                                .count(),
                            recommendations.recommendations.iter()
                                .filter(|r| matches!(r.relationship, crate::app::RecommendationRelationship::Dependent))
                                .count(),
                            recommendations.recommendations.iter()
                                .filter(|r| matches!(r.relationship, crate::app::RecommendationRelationship::Sibling))
                                .count(),
                        );

                        Ok(tool_ok(
                            vec![ContentBlock::text(summary)],
                            Some(serde_json::to_value(&recommendations)?),
                        ))
                    }
                    "skill-loading-status" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.skill_loading_status_tool(args)
                    }
                    "enable-skill-trace" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.enable_skill_trace_tool(args)
                    }
                    "disable-skill-trace" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.disable_skill_trace_tool(args)
                    }
                    "skill-loading-selftest" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.skill_loading_selftest_tool(args)
                    }
                    // Intelligence tools (smart recommendations, project context, skill creation)
                    "recommend-skills-smart" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.recommend_skills_smart_tool(args)
                    }
                    "analyze-project-context" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.analyze_project_context_tool(args)
                    }
                    "suggest-new-skills" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.suggest_new_skills_tool(args)
                    }
                    "search-skills-fuzzy" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.search_skills_fuzzy_tool(args)
                    }
                    // MCP Gateway tools for context optimization
                    "list-mcp-tools" => {
                        // Get tool entries from the real registry
                        let registry = self.mcp_registry.lock();
                        let entries: Vec<_> = registry.list_all();
                        let listing =
                            crate::mcp_gateway::list_mcp_tools(request.arguments.as_ref(), entries)?;
                        self.record_listing_savings(&registry, &listing);
                        Ok(listing)
                    }
                    "describe-mcp-tool" => {
                        // Lookup tool in all_tools by name; only a schema that
                        // was actually returned counts as loaded.
                        // The same set `list_tools` advertises, found by
                        // either spelling `call_tool` accepts.
                        #[cfg_attr(not(feature = "subagents"), allow(unused_mut))]
                        let mut all = tool_schemas::all_tools();
                        all.extend(crate::mcp_gateway::mcp_gateway_tools());
                        #[cfg(feature = "subagents")]
                        if let Some(subagents) = &self.subagents {
                            all.extend(subagents.tools());
                        }
                        crate::mcp_gateway::describe_mcp_tool(request.arguments.as_ref(), |name| {
                            let kebab = name.replace('_', "-");
                            let found = all
                                .iter()
                                .find(|t| t.name.as_ref() == name)
                                .or_else(|| all.iter().find(|t| t.name.as_ref() == kebab))
                                .cloned();
                            if found.is_some() {
                                self.context_stats.record_schema_load();
                            }
                            found
                        })
                    }
                    "get-context-stats" => {
                        // Return current context stats from the real tracker
                        let stats = self.context_stats.snapshot();
                        crate::mcp_gateway::get_context_stats(stats)
                    }
                    // Research tools (sync, local database operations)
                    "query-knowledge-graph" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.query_knowledge_graph_tool(args)
                    }
                    "add-knowledge-node" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.add_knowledge_node_tool(args)
                    }
                    "link-knowledge" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.link_knowledge_tool(args)
                    }
                    "track-citations" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.track_citations_tool(args)
                    }
                    "resolve-contradiction" => {
                        let args = request.arguments.clone().unwrap_or_default();
                        self.resolve_contradiction_tool(args)
                    }
                    other => Err(invalid_params(format!("unknown tool {other}"))),
                }
                });
                self.record_sync_tool(&canonical_name, request.arguments.as_ref(), &result);
                result
                }
            }
            .map_err(tool_error)
            .map(CallToolResponse::from)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents_doc::{AGENTS_DESCRIPTION, AGENTS_URI};
    use crate::test_support;
    use rmcp::model::{
        ClientCapabilities, Implementation, InitializeRequestParams, ProtocolVersion, RequestId,
        ResourceContents,
    };
    use rmcp::service::{serve_directly, RequestContext, RunningService};
    use std::future::Future;
    use std::time::Duration;
    use tempfile::tempdir;

    fn service_with_context(
        service: SkillService,
    ) -> (
        RunningService<rmcp::RoleServer, SkillService>,
        RequestContext<rmcp::RoleServer>,
        tokio::io::DuplexStream,
    ) {
        let (client, server) = tokio::io::duplex(64);
        let running = serve_directly::<rmcp::RoleServer, _, _, _, _>(service, server, None);
        let context = RequestContext::new(RequestId::Number(1), running.peer().clone());
        (running, context, client)
    }

    fn build_service(temp: &tempfile::TempDir) -> SkillService {
        let skill_root = temp.path().join(".codex/skills/demo");
        std::fs::create_dir_all(&skill_root).expect("create skill root");
        std::fs::write(skill_root.join("SKILL.md"), "demo skill").expect("write skill");
        SkillService::new_with_ttl(Vec::new(), std::time::Duration::from_secs(1))
            .expect("service should build")
    }

    use crate::test_support::set_env_var;

    fn run_async<T>(future: impl Future<Output = T>) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime should build");
        let result = runtime.block_on(future);
        runtime.shutdown_timeout(Duration::from_millis(100));
        result
    }

    #[test]
    fn list_resources_includes_agents_doc() {
        /*
        GIVEN a service with a temp home and skill roots
        WHEN listing resources
        THEN the AGENTS.md resource should be included
        */
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var(
            "HOME",
            Some(
                temp.path()
                    .to_str()
                    .expect("temp home should be valid utf-8"),
            ),
        );

        let service = build_service(&temp);
        let result = run_async(async move {
            let (running, context, _client) = service_with_context(service);
            running
                .service()
                .list_resources(None, context)
                .await
                .expect("list_resources should succeed")
        });

        let agents = result
            .resources
            .iter()
            .find(|r| r.uri == AGENTS_URI)
            .expect("AGENTS resource should be listed");
        // A dropped `.with_mime_type(..)` or `.with_description(..)` still
        // compiles, and clients lose the rendering hint and the label.
        assert_eq!(agents.mime_type.as_deref(), Some("text/markdown"));
        assert_eq!(agents.description.as_deref(), Some(AGENTS_DESCRIPTION));
    }

    #[test]
    fn read_resource_returns_completed_agents_doc() {
        /*
        GIVEN a service with a temp home
        WHEN reading the AGENTS.md resource through the MCP handler
        THEN it completes with the document text and its location metadata
        */
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var(
            "HOME",
            Some(
                temp.path()
                    .to_str()
                    .expect("temp home should be valid utf-8"),
            ),
        );

        let service = build_service(&temp);
        let response = run_async(async move {
            let (running, context, _client) = service_with_context(service);
            running
                .service()
                .read_resource(
                    ReadResourceRequestParams::new(AGENTS_URI.to_string()),
                    context,
                )
                .await
                .expect("read_resource should succeed")
        });

        let result = match response {
            ReadResourceResponse::Complete(result) => result,
            other => panic!("expected a completed resource read, got {other:?}"),
        };
        let content = result
            .contents
            .first()
            .expect("AGENTS.md read should return content");
        match content {
            ResourceContents::TextResourceContents { uri, meta, .. } => {
                assert_eq!(uri, AGENTS_URI);
                let meta = meta.as_ref().expect("location metadata should be present");
                assert_eq!(
                    meta.get("location").and_then(|v| v.as_str()),
                    Some("global")
                );
            }
            other => panic!("expected text contents, got {other:?}"),
        }
    }

    #[test]
    fn list_tools_includes_core_tooling() {
        /*
        GIVEN a service
        WHEN listing tools
        THEN core tools like create-skill should be present
        */
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var(
            "HOME",
            Some(
                temp.path()
                    .to_str()
                    .expect("temp home should be valid utf-8"),
            ),
        );

        let service = build_service(&temp);
        let result = run_async(async move {
            let (running, context, _client) = service_with_context(service);
            running
                .service()
                .list_tools(None, context)
                .await
                .expect("list_tools should succeed")
        });

        assert!(
            result.tools.iter().any(|tool| tool.name == "create-skill"),
            "create-skill tool should be available"
        );
    }

    #[test]
    fn call_tool_unknown_returns_error() {
        /*
        GIVEN a service
        WHEN calling an unknown tool
        THEN it should return a structured error
        */
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var(
            "HOME",
            Some(
                temp.path()
                    .to_str()
                    .expect("temp home should be valid utf-8"),
            ),
        );

        let service = build_service(&temp);
        let result = run_async(async move {
            let (running, context, _client) = service_with_context(service);
            running
                .service()
                .call_tool(CallToolRequestParams::new("does-not-exist"), context)
                .await
        });

        let err = result.expect_err("unknown tool should error");
        assert!(
            err.message.contains("unknown tool"),
            "error message should mention unknown tool"
        );
    }

    #[test]
    fn sync_from_claude_reports_an_unwritable_codex_config() {
        /*
        GIVEN a home whose ~/.codex/config.toml cannot be read as a file
        WHEN calling sync-from-claude
        THEN the tool result text names the codex skills feature flag
        */
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var(
            "HOME",
            Some(
                temp.path()
                    .to_str()
                    .expect("temp home should be valid utf-8"),
            ),
        );
        // A directory where the config file belongs makes every read and write
        // of it fail, which is the shape of a read-only or corrupted home.
        std::fs::create_dir_all(temp.path().join(".codex/config.toml"))
            .expect("create config.toml as a directory");
        // The flag is only set when there is a skill for Codex to load.
        let claude_skill = temp.path().join(".claude/skills/demo");
        std::fs::create_dir_all(&claude_skill).expect("create claude skill");
        std::fs::write(claude_skill.join("SKILL.md"), "demo skill").expect("write skill");

        let service = build_service(&temp);
        let result = run_async(async move {
            let (running, context, _client) = service_with_context(service);
            running
                .service()
                .call_tool(CallToolRequestParams::new("sync-from-claude"), context)
                .await
        });

        let res = match result.expect("sync-from-claude should complete") {
            CallToolResponse::Complete(res) => res,
            other => panic!("expected a completed tool call, got {other:?}"),
        };
        assert_eq!(
            res.is_error,
            Some(false),
            "the skills themselves synced, so the call still succeeds"
        );
        let text = res
            .content
            .iter()
            .filter_map(|block| block.as_text().map(|t| t.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("codex skills feature"),
            "result text should surface the feature-flag failure, got: {text}"
        );
    }

    // -------------------------------------------------------------------------
    // Protocol version negotiation tests
    // -------------------------------------------------------------------------

    fn initialize_request(version: ProtocolVersion) -> InitializeRequestParams {
        InitializeRequestParams::new(
            ClientCapabilities::default(),
            Implementation::new("skrills-test-client", "0"),
        )
        .with_protocol_version(version)
    }

    /// 2026-07-28 serves its sessions statelessly, bypassing the session
    /// manager, and rmcp's default advertises every version it knows. Nothing
    /// here has been exercised against those semantics, so the advertised set
    /// stops one revision earlier.
    #[test]
    fn supported_versions_exclude_the_unvalidated_2026_revision() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());
        let service = build_service(&temp);
        let supported = ServerHandler::supported_protocol_versions(&service);

        assert!(
            !supported.contains(&ProtocolVersion::V_2026_07_28),
            "2026-07-28 should not be advertised, got {supported:?}"
        );
        assert_eq!(
            supported.as_ref(),
            ProtocolVersion::known_up_to(&ProtocolVersion::V_2025_11_25),
            "the cap should keep every revision up to 2025-11-25"
        );
    }

    /// Guards the cap against over-narrowing: the versions real clients pin
    /// must still be agreed to by `initialize`.
    #[test]
    fn initialize_still_negotiates_the_legacy_client_versions() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());
        let service = build_service(&temp);

        for version in [
            ProtocolVersion::V_2024_11_05,
            ProtocolVersion::V_2025_06_18,
            ProtocolVersion::V_2025_11_25,
        ] {
            let negotiated = service
                .negotiate_initialize(&initialize_request(version.clone()))
                .expect("initialize should negotiate")
                .protocol_version;
            assert_eq!(negotiated, version, "{version} should be negotiated as-is");
        }
    }

    /// A client asking for the capped-out revision is not rejected: rmcp falls
    /// back to the newest version that still has an `initialize` handshake.
    #[test]
    fn initialize_falls_back_when_client_requests_the_2026_revision() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());
        let service = build_service(&temp);

        let negotiated = service
            .negotiate_initialize(&initialize_request(ProtocolVersion::V_2026_07_28))
            .expect("initialize should fall back rather than fail")
            .protocol_version;
        assert_eq!(negotiated, ProtocolVersion::V_2025_11_25);
    }

    // -------------------------------------------------------------------------
    // Snake-case tool name normalization tests
    // -------------------------------------------------------------------------

    /// GIVEN a sync research tool called via snake_case name
    /// WHEN call_tool dispatches the request
    /// THEN it routes to the correct handler (same as kebab-case)
    #[test]
    fn snake_case_aliases_route_sync_research_tools() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var(
            "HOME",
            Some(
                temp.path()
                    .to_str()
                    .expect("temp home should be valid utf-8"),
            ),
        );

        let service = build_service(&temp);

        // Test resolve_contradiction (snake_case) returns principles, not "unknown tool"
        let result = run_async(async {
            let (running, context, _client) = service_with_context(service);
            running
                .service()
                .call_tool(
                    CallToolRequestParams::new("resolve_contradiction").with_arguments(
                        serde_json::json!({
                            "improve": "performance",
                            "degrades": "reliability"
                        })
                        .as_object()
                        .cloned()
                        .unwrap(),
                    ),
                    context,
                )
                .await
        });

        let res = match result.expect("resolve_contradiction should not return unknown tool error")
        {
            CallToolResponse::Complete(res) => res,
            other => panic!("expected a completed tool call, got {other:?}"),
        };
        assert!(
            !res.is_error.unwrap_or(true),
            "resolve_contradiction should succeed"
        );
    }

    /// GIVEN sync research tools called via snake_case names
    /// WHEN each snake_case alias is dispatched
    /// THEN none return "unknown tool" errors
    #[test]
    fn snake_case_aliases_accepted_for_all_sync_research_tools() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        // HOME alone left XDG_CACHE_HOME/LOCALAPPDATA pointing at the
        // developer's real research databases.
        let _env = isolate_home(&temp);

        // Each (snake_case_name, minimal_valid_args) pair for sync research tools
        let cases: Vec<(&str, serde_json::Value)> = vec![
            (
                "query_knowledge_graph",
                serde_json::json!({}), // stats mode, no args needed
            ),
            (
                "add_knowledge_node",
                serde_json::json!({"id": "test-snake", "kind": "topic", "label": "Snake Test"}),
            ),
            (
                "link_knowledge",
                serde_json::json!({"source_id": "test-snake", "target_id": "test-snake", "kind": "cites"}),
            ),
            (
                "track_citations",
                serde_json::json!({"paper_id": "p-snake", "action": "track", "title": "Snake Paper"}),
            ),
            (
                "resolve_contradiction",
                serde_json::json!({"improve": "performance", "degrades": "reliability"}),
            ),
        ];

        for (name, args) in cases {
            let svc = SkillService::new_with_ttl(Vec::new(), Duration::from_secs(1))
                .expect("service should build");
            let result = run_async(async move {
                let (running, context, _client) = service_with_context(svc);
                running
                    .service()
                    .call_tool(
                        CallToolRequestParams::new(name)
                            .with_arguments(args.as_object().cloned().unwrap()),
                        context,
                    )
                    .await
            });

            let response = result.unwrap_or_else(|e| {
                panic!("snake_case tool '{name}' should be dispatched, got error: {e:?}")
            });
            let CallToolResponse::Complete(result) = response else {
                panic!("{name}: expected a tool result");
            };
            assert_ne!(result.is_error, Some(true), "{name}: {:?}", result.content);
        }
    }

    /// GIVEN async research tools called via snake_case names
    /// WHEN each snake_case alias is dispatched
    /// THEN none return "unknown tool" errors (network errors are acceptable)
    #[test]
    fn snake_case_aliases_accepted_for_async_research_tools() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var(
            "HOME",
            Some(
                temp.path()
                    .to_str()
                    .expect("temp home should be valid utf-8"),
            ),
        );

        // Each tool is called with no arguments, so it fails its own argument
        // check before any network call. That error proves the snake_case
        // name was normalized and dispatched, offline and deterministically.
        let cases = [
            ("search_papers", "query"),
            ("search_discussions", "query"),
            ("resolve_doi", "doi"),
            ("fetch_pdf", "doi"),
        ];

        for (name, missing) in cases {
            let svc = SkillService::new_with_ttl(Vec::new(), Duration::from_secs(1))
                .expect("service should build");
            let result = run_async(async move {
                let (running, context, _client) = service_with_context(svc);
                running
                    .service()
                    .call_tool(CallToolRequestParams::new(name), context)
                    .await
            });

            let err = result.expect_err("a call with no arguments should fail");
            assert!(
                err.message
                    .contains(&format!("Missing required parameter: {missing}")),
                "snake_case async tool '{name}' should reach its own argument check, got: {err:?}"
            );
        }
    }

    fn call(
        service: SkillService,
        name: &'static str,
        args: serde_json::Value,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        run_async(async move {
            let (running, context, _client) = service_with_context(service);
            running
                .service()
                .call_tool(
                    CallToolRequestParams::new(name)
                        .with_arguments(args.as_object().cloned().unwrap_or_default()),
                    context,
                )
                .await
        })
    }

    /// Points HOME and the platform cache dir at `temp`, so tools that write
    /// research databases or sync output stay inside it.
    fn isolate_home(temp: &tempfile::TempDir) -> Vec<skrills_test_utils::EnvVarGuard> {
        let home = temp.path().to_str().map(str::to_string);
        let cache = temp.path().join("cache");
        vec![
            set_env_var("HOME", home.as_deref()),
            set_env_var("XDG_CACHE_HOME", cache.to_str()),
            set_env_var("LOCALAPPDATA", cache.to_str()),
        ]
    }

    fn put(path: std::path::PathBuf, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// [`isolate_home`], with the variables that move a CLI's config cleared.
    fn sync_home(temp: &tempfile::TempDir) -> Vec<skrills_test_utils::EnvVarGuard> {
        let mut env = isolate_home(temp);
        for name in [
            "XDG_CONFIG_HOME",
            "COPILOT_HOME",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "SKRILLS_MIRROR_SOURCE",
        ] {
            env.push(set_env_var(name, None));
        }
        env
    }

    fn outcome(temp: &tempfile::TempDir, name: &'static str, args: serde_json::Value) -> bool {
        let response = call(build_service(temp), name, args.clone())
            .unwrap_or_else(|e| panic!("{name} {args}: {}", e.message));
        let CallToolResponse::Complete(result) = response else {
            panic!("{name}: expected a tool result");
        };
        result.is_error != Some(true)
    }

    /// A home whose user added a marketplace on disk, `team`, with the skill
    /// `alpha`. There is no network: only tests in `skrills-intelligence` can
    /// put another server in GitHub's place.
    fn marketplace_home(temp: &tempfile::TempDir) -> Vec<skrills_test_utils::EnvVarGuard> {
        let mut env = sync_home(temp);
        env.push(set_env_var("SKRILLS_OFFLINE", Some("1")));
        let index = temp.path().join("index");
        put(
            index.join("skills.toml"),
            &format!(
                "name = \"team\"\n[skills.alpha]\ndescription = \"Finds bugs\"\nrepo = \"o/r\"\n\
                 path = \"alpha\"\n[[skills.alpha.releases]]\nversion = \"1.0.0\"\n\
                 commit = \"{}\"\nsha256 = \"{}\"\n",
                "a".repeat(40),
                "b".repeat(64)
            ),
        );
        put(
            temp.path().join(".skrills/marketplaces.toml"),
            &format!("[marketplaces.team]\nsource = {index:?}\n"),
        );
        env
    }

    fn message(
        temp: &tempfile::TempDir,
        name: &'static str,
        args: serde_json::Value,
    ) -> (bool, String) {
        match call(build_service(temp), name, args) {
            Ok(CallToolResponse::Complete(result)) => {
                let text = result.content.iter().filter_map(|c| c.as_text());
                let text = text.map(|t| t.text.as_str()).collect();
                (result.is_error != Some(true), text)
            }
            Ok(_) => panic!("{name}: expected a tool result"),
            Err(e) => (false, e.message.to_string()),
        }
    }

    #[test]
    fn the_marketplaces_a_user_added_are_listed_and_searched() {
        let _guard = test_support::env_guard();
        let temp = tempdir().unwrap();
        let _env = marketplace_home(&temp);
        let result = |name, args| structured(call(build_service(&temp), name, args).unwrap());

        let listed = result("list-marketplaces", json!({}));
        assert_eq!(listed["marketplaces"][0]["name"], "team", "{listed}");
        let found = result("search-marketplace", json!({"query": "bugs"}));
        assert_eq!(found["total"], 1, "{found}");
        assert_eq!(found["skills"][0]["name"], "alpha", "{found}");
        assert_eq!(found["skills"][0]["marketplace"], "team", "{found}");
        let none = result("outdated-skills", json!({}));
        assert_eq!(none["skills"], json!([]), "{none}");
    }

    /// The skill is found and only its download is refused.
    #[test]
    fn preview_and_install_reach_the_download_and_write_nothing_without_it() {
        let _guard = test_support::env_guard();
        let temp = tempdir().unwrap();
        let _env = marketplace_home(&temp);
        for (name, args) in [
            ("preview-skill", json!({"skill": "alpha@team"})),
            (
                "install-skill",
                json!({"skill": "alpha", "targets": ["codex"], "sha256": "b".repeat(64)}),
            ),
        ] {
            let (ok, text) = message(&temp, name, args);
            assert!(!ok && text.contains("offline"), "{name}: {text}");
        }
        assert!(!temp.path().join(".claude/skills").exists());
        assert!(!temp.path().join(".agents/skills").exists());
    }

    /// A client could otherwise have the server read an index, or ask a
    /// repository, that the user never chose.
    #[test]
    fn a_marketplace_the_user_did_not_add_is_not_used() {
        let _guard = test_support::env_guard();
        let temp = tempdir().unwrap();
        let _env = marketplace_home(&temp);
        let index = temp.path().join("index");
        for other in ["o/r", index.to_str().unwrap()] {
            for (name, args) in [
                ("preview-skill", json!({"skill": format!("alpha@{other}")})),
                ("search-marketplace", json!({"marketplace": other})),
                (
                    "publish-skill",
                    json!({"skill_dir": temp.path(), "marketplace": other}),
                ),
            ] {
                let (ok, text) = message(&temp, name, args);
                assert!(!ok, "{name} {other}: {text}");
                // Offline would mean that it was about to ask GitHub.
                assert!(!text.contains("offline"), "{name} {other}: {text}");
            }
        }
    }

    /// Otherwise a client could list any skill and then install it, and the
    /// user would not have chosen whose skills to trust.
    #[test]
    fn publish_lists_no_skill_from_a_repository_the_user_did_not_choose() {
        let _guard = test_support::env_guard();
        let temp = tempdir().unwrap();
        let _env = marketplace_home(&temp);
        let checkout = temp.path().join("checkout");
        for name in ["alpha", "other"] {
            put(
                checkout.join(name).join("SKILL.md"),
                &format!("---\nname: {name}\ndescription: d\n---\nBody\n"),
            );
        }
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "x",
            ],
        ] {
            let git = std::process::Command::new("git")
                .arg("-C")
                .arg(&checkout)
                .args(args)
                .status();
            assert!(git.unwrap().success(), "git {args:?}");
        }
        let publish = |skill: &str, dry_run: bool| {
            let args = json!({
                "skill_dir": checkout.join(skill), "marketplace": "team",
                "repo": "o/r", "dry_run": dry_run,
            });
            message(&temp, "publish-skill", args)
        };

        let (ok, text) = publish("other", false);
        assert!(!ok && text.contains("does not list"), "{text}");
        // These pass that check and stop at the download.
        for (skill, dry_run) in [("alpha", false), ("other", true)] {
            let (ok, text) = publish(skill, dry_run);
            assert!(!ok && text.contains("offline"), "{skill}: {text}");
        }
    }

    #[test]
    fn a_skill_to_publish_must_be_in_a_project_root() {
        let _guard = test_support::env_guard();
        let temp = tempdir().unwrap();
        let _env = marketplace_home(&temp);
        let (allowed, outside) = (temp.path().join("src"), temp.path().join("other"));
        for dir in [&allowed, &outside] {
            put(dir.join("SKILL.md"), "x");
        }
        let service = build_service(&temp).with_project_roots(vec![allowed]);
        let error = call(
            service,
            "publish-skill",
            json!({"skill_dir": outside, "marketplace": "team"}),
        )
        .unwrap_err();
        assert!(error.message.contains("skill_dir"), "{}", error.message);
        assert!(error.message.contains("project_roots"), "{}", error.message);
    }

    fn files_holding(dir: &std::path::Path, needle: &str) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(files_holding(&path, needle));
            } else if std::fs::read_to_string(&path).is_ok_and(|body| body.contains(needle)) {
                found.push(path);
            }
        }
        found
    }

    #[test]
    fn a_narrow_sync_tool_writes_no_other_category() {
        let _guard = test_support::env_guard();
        let mut leaked = Vec::new();
        // Claude takes Cursor's hooks and Codex takes Claude's agents; a
        // narrow tool writes neither.
        for (name, from, to) in [
            ("sync-commands", "cursor", "claude"),
            ("sync-mcp-servers", "cursor", "claude"),
            ("sync-preferences", "cursor", "claude"),
            ("sync-skills", "claude", "codex"),
        ] {
            let temp = tempdir().expect("tempdir");
            let _env = sync_home(&temp);
            put(
                temp.path().join(".claude/agents/rev.md"),
                "---\nname: rev\ndescription: d\n---\nBODY-MARKER\n",
            );
            put(
                temp.path().join(".cursor/hooks.json"),
                r#"{"version":1,"hooks":{"stop":[{"command":"BODY-MARKER"}]}}"#,
            );
            let before = files_holding(temp.path(), "BODY-MARKER");

            let args = json!({"from": from, "to": to});
            let result = structured(call(build_service(&temp), name, args).expect(name));

            if files_holding(temp.path(), "BODY-MARKER") != before {
                leaked.push(format!("{name}: wrote a copy"));
            }
            // Claude's writer only reports hooks, so a hooks phase that ran
            // shows here and not on disk.
            let hooks = &result["report"]["hooks"]["skipped"];
            if hooks.as_array().is_some_and(|skipped| !skipped.is_empty()) {
                leaked.push(format!("{name}: ran the hooks phase"));
            }
        }
        assert!(leaked.is_empty(), "{leaked:#?}");
    }

    #[test]
    fn a_sync_tool_whose_phase_fails_is_an_error() {
        let _guard = test_support::env_guard();
        let mut reported_ok = Vec::new();
        for name in [
            "sync-commands",
            "sync-mcp-servers",
            "sync-preferences",
            "sync-from-claude",
        ] {
            let temp = tempdir().expect("tempdir");
            let _env = sync_home(&temp);
            let home = temp.path();
            put(home.join(".claude/commands/c.md"), "body\n");
            put(
                home.join(".claude/skills/s/SKILL.md"),
                "---\nname: s\ndescription: d\n---\nbody\n",
            );
            put(home.join(".claude/settings.json"), r#"{"model":"opus"}"#);
            put(
                home.join(".claude.json"),
                r#"{"mcpServers":{"x":{"command":"echo"}}}"#,
            );
            // Each phase's destination is unusable.
            put(home.join(".codex/config.toml"), "[unclosed");
            put(home.join(".codex/prompts"), "a file");
            put(home.join(".agents/skills"), "a file");

            // A Claude model id has no Codex equivalent, so preferences go
            // from Codex to a Copilot config that does not parse.
            let args = if name == "sync-preferences" {
                put(home.join(".codex/config.toml"), "model = \"gpt-5\"\n");
                put(home.join(".copilot/config.json"), "[unclosed");
                json!({"from": "codex", "to": "copilot"})
            } else {
                json!({})
            };

            if outcome(&temp, name, args) {
                reported_ok.push(name);
            }
        }
        assert!(reported_ok.is_empty(), "{reported_ok:?}");
    }

    #[test]
    fn a_dry_run_that_is_not_a_boolean_is_refused_before_anything_is_written() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _env = sync_home(&temp);
        put(
            temp.path().join(".claude/skills/alpha/SKILL.md"),
            "---\nname: alpha\ndescription: a\n---\nbody\n",
        );
        let mut cases: Vec<(&'static str, serde_json::Value)> = [
            "sync-from-claude",
            "sync-from-copilot",
            "sync-to-copilot",
            "sync-from-cursor",
            "sync-to-cursor",
            "sync-skills",
            "sync-commands",
            "sync-mcp-servers",
            "sync-preferences",
            "sync-all",
        ]
        .into_iter()
        .map(|name| (name, json!({"dry_run": "true"})))
        .collect();
        cases.extend([
            ("enable-skill-trace", json!({"dry_run": "true"})),
            ("enable-skill-trace", json!({"backup": "true"})),
            ("disable-skill-trace", json!({"dry_run": "true"})),
            ("skill-loading-selftest", json!({"dry_run": "true"})),
            (
                "create-skill",
                json!({"name": "n", "description": "d", "method": "llm", "dry_run": "true"}),
            ),
        ]);
        // It has no preview, so asking for one must not copy.
        cases.push(("sync-from-claude", json!({"dry_run": true})));

        let mut accepted = Vec::new();
        for (name, args) in cases {
            let shown = args.to_string();
            match call(build_service(&temp), name, args) {
                Err(e) if e.code == rmcp::model::ErrorCode::INVALID_PARAMS => {}
                _ => accepted.push(format!("{name} {shown}")),
            }
        }
        assert!(accepted.is_empty(), "{accepted:#?}");
        for target in [".agents", ".cursor", ".copilot", ".codex/prompts"] {
            assert!(!temp.path().join(target).exists(), "{target} was written");
        }
        let skills = std::fs::read_dir(temp.path().join(".claude/skills")).unwrap();
        assert_eq!(skills.count(), 1, "a tool added a skill");
    }

    /// Plugin skills reach Cursor through the plugin mirror, so these tools
    /// follow `skill_delivery` as `sync-all` does.
    #[test]
    fn cursor_skill_sync_and_status_carry_plugin_skills_in_the_mirror() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _env = sync_home(&temp);
        let plugin = temp.path().join(".claude/plugins/cache/pub/plug/1.0.0");
        put(
            plugin.join(".claude-plugin/plugin.json"),
            r#"{"name":"plug","version":"1.0.0"}"#,
        );
        put(
            plugin.join("skills/foo/SKILL.md"),
            "---\nname: foo\ndescription: d\n---\nbody\n",
        );

        let status = structured(
            call(build_service(&temp), "sync-status", json!({"to": "cursor"})).expect("status"),
        );
        assert_eq!(status["report"]["skills"]["written"], 0, "{status}");
        assert_ne!(status["report"]["plugin_assets"]["written"], 0, "{status}");

        assert!(outcome(&temp, "sync-skills", json!({"to": "cursor"})));

        let cursor = temp.path().join(".cursor");
        assert!(cursor
            .join("plugins/local/plug/skills/foo/SKILL.md")
            .is_file());
        assert!(!cursor.join("skills/foo").exists());
    }

    /// Every tool `list_tools` advertises must reach a handler; a name that
    /// falls through to "unknown tool" is a listing the server cannot serve.
    #[test]
    fn every_listed_tool_dispatches() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _env = isolate_home(&temp);
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project).expect("project dir");

        let service = build_service(&temp);
        let names: Vec<String> = run_async(async move {
            let (running, context, _client) = service_with_context(service);
            running
                .service()
                .list_tools(None, context)
                .await
                .expect("list_tools")
                .tools
                .into_iter()
                .map(|t| t.name.to_string())
                .collect()
        });
        for name in names {
            // Keep context-analysing tools off the developer's checkout.
            let args = json!({"project_dir": project.to_str().unwrap()});
            let args = match name.as_str() {
                "recommend-skills-smart" | "analyze-project-context" | "suggest-new-skills" => args,
                _ => json!({}),
            };
            let tool = name.clone();
            let service = build_service(&temp);
            let result = run_async(async move {
                let (running, context, _client) = service_with_context(service);
                running
                    .service()
                    .call_tool(
                        CallToolRequestParams::new(tool)
                            .with_arguments(args.as_object().cloned().unwrap_or_default()),
                        context,
                    )
                    .await
            });
            if let Err(err) = result {
                assert!(
                    !err.message.contains("unknown tool"),
                    "{name} is listed but not dispatched: {}",
                    err.message
                );
            }
        }
    }

    /// Missing or invalid arguments are -32602 so clients do not retry a
    /// call that can never succeed.
    #[test]
    fn argument_mistakes_are_invalid_params_for_every_tool() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _env = isolate_home(&temp);
        let outside = temp.path().join("elsewhere");
        let cases: Vec<(&'static str, serde_json::Value)> = vec![
            ("search-papers", json!({})),
            ("search-discussions", json!({})),
            ("resolve-doi", json!({})),
            ("fetch-pdf", json!({})),
            (
                "query-knowledge-graph",
                json!({"query": "x", "kind": "bogus"}),
            ),
            ("add-knowledge-node", json!({})),
            (
                "add-knowledge-node",
                json!({"id": "a", "kind": "bogus", "label": "l"}),
            ),
            ("link-knowledge", json!({})),
            (
                "link-knowledge",
                json!({"source_id": "a", "target_id": "b", "kind": "bogus"}),
            ),
            ("track-citations", json!({})),
            (
                "track-citations",
                json!({"paper_id": "p", "action": "bogus"}),
            ),
            (
                "track-citations",
                json!({"paper_id": "p", "action": "track"}),
            ),
            ("resolve-contradiction", json!({})),
            (
                "resolve-contradiction",
                json!({"improve": "bogus", "degrades": "latency"}),
            ),
            ("create-skill", json!({})),
            ("create-skill", json!({"name": "x"})),
            ("create-skill", json!({"name": "../x", "description": "d"})),
            ("create-skill", json!({"name": ".x", "description": "d"})),
            ("create-skill", json!({"name": "a/b", "description": "d"})),
            (
                "create-skill",
                json!({"name": "x", "description": "d", "method": "bogus"}),
            ),
            (
                "create-skill",
                json!({"name": "x", "description": "d", "target_dir": outside.to_str().unwrap()}),
            ),
            ("search-skills-github", json!({})),
            ("search-marketplace", json!({"category": 1})),
            ("preview-skill", json!({})),
            ("preview-skill", json!({"skill": "a", "targets": "claude"})),
            ("preview-skill", json!({"skill": "a", "targets": []})),
            ("preview-skill", json!({"skill": "a", "targets": ["/tmp"]})),
            ("preview-skill", json!({"skill": "a", "version": 1})),
            ("install-skill", json!({"skill": "a"})),
            ("install-skill", json!({"skill": "a", "sha256": ""})),
            ("publish-skill", json!({"skill_dir": "."})),
            (
                "publish-skill",
                json!({"skill_dir": ".", "marketplace": outside.to_str().unwrap()}),
            ),
            ("search-skills-fuzzy", json!({})),
            ("skill-diff", json!({})),
            ("validate-skills", json!({"target": "bogus"})),
            ("enable-skill-trace", json!({"target": "bogus"})),
            ("sync-skills", json!({"from": "claude", "to": "claude"})),
            ("sync-skills", json!({"from": "gemini", "to": "claude"})),
            ("sync-to-cursor", json!({"from": "gemini"})),
            ("describe-mcp-tool", json!({})),
            ("sync-commands", json!({"from": "claude", "to": "claude"})),
            ("sync-commands", json!({"from": "claude", "to": "Claude"})),
            ("sync-mcp-servers", json!({"from": "codex", "to": "codex"})),
            ("sync-preferences", json!({"from": "gemini"})),
            ("sync-status", json!({"from": "cursor", "to": "cursor"})),
            ("sync-all", json!({"from": "claude", "to": "claude"})),
            ("sync-all", json!({"from": "claude", "to": "gemini"})),
        ];
        for (name, args) in cases {
            let shown = args.to_string();
            let err = call(build_service(&temp), name, args)
                .expect_err(&format!("{name} {shown} should fail"));
            assert_eq!(
                err.code,
                rmcp::model::ErrorCode::INVALID_PARAMS,
                "{name} {shown}: {}",
                err.message
            );
        }
    }

    /// The subagent branch of `call_tool` runs before name normalization and
    /// has its own alias list; both spellings must reach the subagent service.
    #[cfg(feature = "subagents")]
    #[test]
    fn list_subagents_dispatches_in_both_spellings() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _env = isolate_home(&temp);
        for name in [
            "list-subagents",
            "list_subagents",
            "list-agents",
            "list_agents",
        ] {
            let response = call(build_service(&temp), name, json!({}))
                .unwrap_or_else(|e| panic!("{name}: {}", e.message));
            let CallToolResponse::Complete(result) = response else {
                panic!("{name}: expected a tool result");
            };
            assert_ne!(result.is_error, Some(true), "{name}: {:?}", result.content);
        }
    }

    /// `list_tools` advertises the subagent tools and `call_tool` accepts
    /// snake_case names; the gateway must describe and list the same set.
    #[cfg(feature = "subagents")]
    #[test]
    fn gateway_describes_and_lists_every_advertised_tool() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _env = isolate_home(&temp);
        for name in ["run-subagent", "list_mcp_tools", "validate_skills"] {
            let response = call(
                build_service(&temp),
                "describe-mcp-tool",
                json!({"tool_name": name}),
            )
            .expect("describe");
            let CallToolResponse::Complete(result) = response else {
                panic!("{name}: expected a tool result");
            };
            assert_ne!(result.is_error, Some(true), "{name} not described");
        }
        let listing =
            structured(call(build_service(&temp), "list-mcp-tools", json!({})).expect("list"));
        let names: Vec<&str> = listing["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(names.contains(&"run-subagent"), "{names:?}");
    }

    fn read(service: SkillService, uri: &str) -> Result<ReadResourceResponse, rmcp::ErrorData> {
        let uri = uri.to_string();
        run_async(async move {
            let (running, context, _client) = service_with_context(service);
            running
                .service()
                .read_resource(ReadResourceRequestParams::new(uri), context)
                .await
        })
    }

    /// A deleted skill is not a server fault, a malformed URI is the
    /// caller's, and skill text is Markdown as `list_resources` says.
    #[test]
    fn read_resource_reports_missing_and_malformed_uris_and_serves_markdown() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _env = isolate_home(&temp);

        let err = read(build_service(&temp), "skill://skrills/codex/nope").unwrap_err();
        assert_eq!(
            err.code,
            rmcp::model::ErrorCode::RESOURCE_NOT_FOUND,
            "{}",
            err.message
        );
        let err = read(build_service(&temp), "https://example.com/x").unwrap_err();
        assert_eq!(
            err.code,
            rmcp::model::ErrorCode::INVALID_PARAMS,
            "{}",
            err.message
        );

        for uri in ["skill://skrills/codex/demo/SKILL.md", AGENTS_URI] {
            let ReadResourceResponse::Complete(result) =
                read(build_service(&temp), uri).expect("read")
            else {
                panic!("expected a completed read");
            };
            let ResourceContents::TextResourceContents { mime_type, .. } = &result.contents[0]
            else {
                panic!("expected text");
            };
            assert_eq!(mime_type.as_deref(), Some("text/markdown"), "{uri}");
        }
    }

    /// `limit` was taken as given: 0 silently returned nothing. It is
    /// clamped to 1..=100 like every other tool's.
    #[test]
    fn recommend_skills_clamps_its_limit() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _env = isolate_home(&temp);
        let skills = temp.path().join("extra");
        for (name, body) in [
            ("a", "See [b](../b/SKILL.md) and [c](../c/SKILL.md)."),
            ("b", "b"),
            ("c", "c"),
        ] {
            std::fs::create_dir_all(skills.join(name)).unwrap();
            std::fs::write(
                skills.join(name).join("SKILL.md"),
                format!("---\nname: {name}\ndescription: fixture {name}\n---\n{body}\n"),
            )
            .unwrap();
        }
        let service = SkillService::new_with_ttl(vec![skills], Duration::from_secs(60)).unwrap();
        let result = structured(
            call(
                service,
                "recommend-skills",
                json!({"uri": "skill://skrills/extra0/a/SKILL.md", "limit": 0}),
            )
            .expect("recommend"),
        );
        assert_eq!(
            result["recommendations"].as_array().unwrap().len(),
            1,
            "{result}"
        );
    }

    /// A missing argument is the caller's mistake, not the server's.
    #[test]
    fn missing_uri_is_reported_as_invalid_params() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());

        for name in ["resolve-dependencies", "recommend-skills"] {
            let err = call(build_service(&temp), name, json!({})).expect_err("no uri");
            assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS, "{name}");
            assert!(err.message.contains("uri"), "{name}: {}", err.message);
        }

        let err = call(build_service(&temp), "does-not-exist", json!({})).unwrap_err();
        assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
    }

    #[test]
    fn invalid_direction_is_reported_as_invalid_params() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());

        let err = call(
            build_service(&temp),
            "resolve-dependencies",
            json!({"uri": "skill://x", "direction": "sideways"}),
        )
        .unwrap_err();
        assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
    }

    /// SA-23: a `project_dir` outside `[serve] project_roots` is the caller's
    /// mistake, reported as invalid params naming the setting.
    #[test]
    fn project_dir_outside_project_roots_is_invalid_params() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());
        let allowed = temp.path().join("allowed");
        std::fs::create_dir_all(&allowed).expect("create root");

        let service = build_service(&temp).with_project_roots(vec![allowed]);
        let err = call(
            service,
            "analyze-project-context",
            json!({"project_dir": temp.path().to_str().unwrap()}),
        )
        .unwrap_err();
        assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("[serve] project_roots"),
            "{}",
            err.message
        );
    }

    /// `describe-mcp-tool` counted a schema load even for a name it could not
    /// find.
    #[test]
    fn describe_mcp_tool_counts_only_schemas_it_returned() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());
        let service = build_service(&temp);
        let stats = service.context_stats.clone();

        let result = run_async(async move {
            let (running, context, _client) = service_with_context(service);
            let svc = running.service();
            let _ = svc
                .call_tool(
                    CallToolRequestParams::new("describe-mcp-tool").with_arguments(
                        json!({"tool_name": "no-such-tool"})
                            .as_object()
                            .cloned()
                            .unwrap(),
                    ),
                    context.clone(),
                )
                .await;
            svc.call_tool(
                CallToolRequestParams::new("describe-mcp-tool").with_arguments(
                    json!({"tool_name": "sync-from-claude"})
                        .as_object()
                        .cloned()
                        .unwrap(),
                ),
                context,
            )
            .await
        });

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(stats.snapshot().schemas_loaded, 1);
    }

    /// On the multi-threaded runtime the HTTP transport uses, a blocking tool
    /// body must not hold the only worker while other requests wait.
    #[test]
    fn run_blocking_lets_other_tasks_progress_on_a_multi_thread_runtime() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let progressed = runtime.block_on(async {
            let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let worker = tokio::spawn(async move {
                let other = flag.clone();
                tokio::spawn(async move {
                    other.store(true, std::sync::atomic::Ordering::SeqCst);
                });
                run_blocking(|| {
                    let deadline = std::time::Instant::now() + Duration::from_secs(2);
                    while std::time::Instant::now() < deadline {
                        if flag.load(std::sync::atomic::Ordering::SeqCst) {
                            return true;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    false
                })
            });
            worker.await.unwrap()
        });
        assert!(progressed, "a concurrent task was starved by blocking work");
    }

    /// Checks a value against the subset of JSON Schema the tool output
    /// schemas use: `type`, `required` and nested `properties`/`items`.
    fn assert_matches_schema(value: &serde_json::Value, schema: &serde_json::Value, at: &str) {
        if let Some(kind) = schema.get("type").and_then(|t| t.as_str()) {
            let ok = match kind {
                "object" => value.is_object(),
                "array" => value.is_array(),
                "string" => value.is_string(),
                "boolean" => value.is_boolean(),
                "integer" => value.is_u64() || value.is_i64(),
                "number" => value.is_number(),
                other => panic!("schema type {other} not handled at {at}"),
            };
            assert!(ok, "{at}: expected {kind}, got {value}");
        }
        if let Some(required) = schema.get("required").and_then(|r| r.as_array()) {
            for key in required {
                let key = key.as_str().unwrap();
                assert!(
                    value.get(key).is_some(),
                    "{at}: missing required {key} in {value}"
                );
            }
        }
        if let (Some(props), Some(obj)) = (
            schema.get("properties").and_then(|p| p.as_object()),
            value.as_object(),
        ) {
            for (key, sub) in props {
                if let Some(v) = obj.get(key) {
                    assert_matches_schema(v, sub, &format!("{at}.{key}"));
                }
            }
        }
        if let (Some(items), Some(arr)) = (schema.get("items"), value.as_array()) {
            for (i, v) in arr.iter().enumerate() {
                assert_matches_schema(v, items, &format!("{at}[{i}]"));
            }
        }
    }

    fn output_schema(name: &str) -> serde_json::Value {
        let tool = tool_schemas::all_tools()
            .into_iter()
            .find(|t| t.name == name)
            .unwrap();
        serde_json::Value::Object(tool.output_schema.expect("output schema").as_ref().clone())
    }

    fn structured(response: CallToolResponse) -> serde_json::Value {
        match response {
            CallToolResponse::Complete(res) => res.structured_content.expect("structured content"),
            other => panic!("expected a completed tool call, got {other:?}"),
        }
    }

    /// A skill left out of the totals is named, not dropped without a word.
    #[test]
    fn analyze_skills_names_a_skill_it_cannot_read() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());
        let binary = temp.path().join(".codex/skills/binary/SKILL.md");
        put(binary.clone(), "");
        std::fs::write(&binary, [0xff, 0xfe]).unwrap();

        let response = call(build_service(&temp), "analyze-skills", json!({})).expect("analyze");
        let CallToolResponse::Complete(result) = response else {
            panic!("expected a completed tool call");
        };

        let text = &result.content[0].as_text().unwrap().text;
        assert!(text.contains("Could not read 1 skills"), "{text}");
        let found = result.structured_content.unwrap();
        assert_eq!(found["total"], 1, "{found}");
        assert_eq!(
            found["unreadable"][0]["path"],
            binary.to_str().unwrap(),
            "{found}"
        );
        let error = found["unreadable"][0]["error"].as_str().unwrap();
        assert!(error.contains("UTF-8"), "{found}");
    }

    /// The declared output schemas did not describe what the handlers return:
    /// a validating client would reject both results.
    #[test]
    fn structured_tool_results_match_their_declared_output_schemas() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());
        let claude_skill = temp.path().join(".claude/skills/alpha");
        std::fs::create_dir_all(&claude_skill).unwrap();
        std::fs::write(
            claude_skill.join("SKILL.md"),
            "---\nname: alpha\ndescription: a\n---\nbody",
        )
        .unwrap();

        let sync = structured(
            call(
                build_service(&temp),
                "sync-from-claude",
                json!({"include_marketplace": true}),
            )
            .expect("sync-from-claude"),
        );
        assert_matches_schema(
            &sync,
            &output_schema("sync-from-claude"),
            "sync-from-claude",
        );

        let validate = structured(
            call(
                build_service(&temp),
                "validate-skills",
                json!({"check_dependencies": true}),
            )
            .expect("validate-skills"),
        );
        assert_matches_schema(
            &validate,
            &output_schema("validate-skills"),
            "validate-skills",
        );
        assert!(validate["results"]
            .as_array()
            .is_some_and(|r| !r.is_empty()));
    }

    /// The handler reads `include_marketplace`, so the input schema has to
    /// allow it; `additionalProperties: false` used to forbid it.
    #[test]
    fn sync_from_claude_input_schema_declares_include_marketplace() {
        let tool = tool_schemas::all_tools()
            .into_iter()
            .find(|t| t.name == "sync-from-claude")
            .unwrap();
        assert_eq!(
            tool.input_schema["properties"]["include_marketplace"]["type"],
            "boolean"
        );
    }

    /// SB-16: `get-context-stats` reported zero invocations and zero tokens
    /// saved because nothing called the counters.
    #[test]
    fn context_stats_count_invocations_and_listing_savings() {
        let _guard = test_support::env_guard();
        let temp = tempdir().expect("tempdir");
        let _home = set_env_var("HOME", temp.path().to_str());
        let service = build_service(&temp);
        let stats = service.context_stats.clone();
        let registry_tokens = service.mcp_registry.lock().total_estimated_tokens() as u64;
        let categorized_tokens: u64 = service
            .mcp_registry
            .lock()
            .list_all()
            .iter()
            .filter(|e| e.category.is_some())
            .map(|e| e.estimated_tokens as u64)
            .sum();

        let listing = run_async(async move {
            let (running, context, _client) = service_with_context(service);
            let svc = running.service();
            let listing = svc
                .call_tool(
                    CallToolRequestParams::new("list-mcp-tools"),
                    context.clone(),
                )
                .await;
            let _ = svc
                .call_tool(CallToolRequestParams::new("get-context-stats"), context)
                .await;
            listing
        });

        let listing_text = match listing.expect("list-mcp-tools") {
            CallToolResponse::Complete(res) => res.content[0].as_text().expect("text").text.clone(),
            other => panic!("expected a completed tool call, got {other:?}"),
        };
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.total_invocations, 2);
        assert_eq!(
            snapshot.tokens_saved,
            registry_tokens
                .saturating_sub(crate::mcp_gateway::estimate_tokens(&listing_text) as u64)
        );
        assert!(snapshot.tokens_saved > 0);
        assert!(
            !snapshot.category_tokens.is_empty(),
            "per-category totals should be filled in"
        );
        assert_eq!(
            snapshot.category_tokens.values().sum::<u64>(),
            categorized_tokens,
            "each category holds the schema size of its tools"
        );
    }

    /// RT-21: the dashboard reads skill, validation and sync rows that
    /// nothing wrote. These pin the writers, using an in-memory collector.
    mod metrics_writers {
        use super::*;
        use skrills_metrics::{MetricEvent, MetricsCollector, SyncOperation, SyncStatus};
        use std::sync::Arc;

        /// The skill `build_service` writes, by the name `/api/skills`
        /// reports, so the dashboard can join the two.
        const DEMO: &str = "demo/SKILL.md";

        /// `sync-from-copilot` and `sync-from-cursor` pull into Claude or
        /// Codex but were recorded as pushes.
        #[test]
        fn sync_direction_follows_the_tool_name() {
            assert_eq!(sync_operation("sync-from-copilot"), SyncOperation::Pull);
            assert_eq!(sync_operation("sync-from-cursor"), SyncOperation::Pull);
            assert_eq!(sync_operation("sync-from-claude"), SyncOperation::Push);
            assert_eq!(sync_operation("sync-to-cursor"), SyncOperation::Push);
            assert_eq!(sync_operation("sync-all"), SyncOperation::Push);
        }

        fn events(collector: &MetricsCollector) -> Vec<MetricEvent> {
            collector.get_recent_events(100).expect("read events")
        }

        #[test]
        fn serving_a_skill_records_an_invocation() {
            let _guard = test_support::env_guard();
            let temp = tempdir().expect("tempdir");
            let _home = set_env_var("HOME", temp.path().to_str());
            let collector = Arc::new(MetricsCollector::in_memory().unwrap());
            let service = build_service(&temp).with_metrics(collector.clone());
            let uri = service
                .list_resources_payload()
                .unwrap()
                .into_iter()
                .map(|r| r.uri.clone())
                .find(|u| u.starts_with("skill://"))
                .expect("a skill resource");

            service.read_resource_sync(&uri).expect("read skill");

            assert!(
                events(&collector).iter().any(|e| matches!(
                    e,
                    MetricEvent::SkillInvocation { skill_name, success: true, .. }
                        if skill_name == DEMO
                )),
                "{:?}",
                events(&collector)
            );
        }

        #[test]
        fn validate_skills_records_a_validation_per_skill() {
            let _guard = test_support::env_guard();
            let temp = tempdir().expect("tempdir");
            let _home = set_env_var("HOME", temp.path().to_str());
            let collector = Arc::new(MetricsCollector::in_memory().unwrap());
            let service = build_service(&temp).with_metrics(collector.clone());

            call(service, "validate-skills", json!({"target": "claude"})).expect("validate");

            let recorded = events(&collector);
            assert!(
                recorded.iter().any(|e| matches!(
                    e,
                    MetricEvent::Validation { skill_name, checks_passed, checks_failed, .. }
                        if skill_name == DEMO
                            && checks_passed.len() + checks_failed.len() == 1
                )),
                "{recorded:?}"
            );
        }

        #[test]
        fn a_sync_tool_records_a_sync_event_with_its_file_count() {
            let _guard = test_support::env_guard();
            let temp = tempdir().expect("tempdir");
            let _home = set_env_var("HOME", temp.path().to_str());
            let claude_skill = temp.path().join(".claude/skills/alpha");
            std::fs::create_dir_all(&claude_skill).unwrap();
            std::fs::write(
                claude_skill.join("SKILL.md"),
                "---\nname: alpha\ndescription: a\n---\nbody",
            )
            .unwrap();
            let collector = Arc::new(MetricsCollector::in_memory().unwrap());
            let service = build_service(&temp).with_metrics(collector.clone());

            call(service, "sync-from-claude", json!({})).expect("sync");

            let recorded = events(&collector);
            assert!(
                recorded.iter().any(|e| matches!(
                    e,
                    MetricEvent::Sync {
                        files_count: 1,
                        status: SyncStatus::Success,
                        ..
                    }
                )),
                "{recorded:?}"
            );
        }

        /// A preview writes nothing, so it is not a sync.
        #[test]
        fn sync_status_records_nothing() {
            let _guard = test_support::env_guard();
            let temp = tempdir().expect("tempdir");
            let _home = set_env_var("HOME", temp.path().to_str());
            let collector = Arc::new(MetricsCollector::in_memory().unwrap());
            let service = build_service(&temp).with_metrics(collector.clone());

            let _ = call(service, "sync-status", json!({}));

            assert!(
                !events(&collector)
                    .iter()
                    .any(|e| matches!(e, MetricEvent::Sync { .. })),
                "{:?}",
                events(&collector)
            );
        }

        #[test]
        fn synced_file_count_sums_written_and_copied_counts() {
            let report = json!({
                "report": {
                    "skills": {"written": 2, "skipped": [], "duplicates": 0},
                    "commands": {"written": 3, "skipped": []},
                    "copied": 1,
                    "summary": "x"
                },
                "_meta": {"priority": []}
            });
            assert_eq!(synced_file_count(&report), 6);
        }
    }
}
