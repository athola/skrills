//! Intelligence tool implementations for SkillService.
//!
//! Extracted from `app/mod.rs` to keep the main module under the 2500 LOC threshold
//! per ADR-0001. These methods provide smart recommendations, project context analysis,
//! skill gap detection, and skill creation capabilities.

use crate::handler::{bool_arg, invalid_params, run_blocking};
use crate::mcp_result::{tool_err, tool_ok, tool_result};
use anyhow::{anyhow, Result};
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{json, Map as JsonMap, Value};
use skrills_intelligence::usage::CliDirs;
use skrills_setup as setup;
use skrills_state::home_dir;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::offline::{cache_and_offline_source, fetch_or_replay, query_key, Fresh, Outcome};
use super::SkillService;

/// The URI of the skill a transcript names by `path`, if it is a known one.
fn known_skill_uri(
    path: &str,
    path_to_uri: &HashMap<PathBuf, String>,
    dirs: &CliDirs,
) -> Option<String> {
    if let Some(uri) = path_to_uri.get(Path::new(path)) {
        return Some(uri.clone());
    }
    if path.starts_with("skill://") || dirs.is_foreign_network_path(path) {
        return None;
    }
    path_to_uri
        .get(&Path::new(path).canonicalize().ok()?)
        .cloned()
}

impl SkillService {
    // -------------------------------------------------------------------------
    // Intelligence Tools: Smart recommendations, project context, skill creation
    // -------------------------------------------------------------------------

    /// Smart skill recommendations combining dependency graph, usage patterns, and project context.
    pub fn recommend_skills_smart_tool(
        &self,
        args: JsonMap<String, Value>,
    ) -> Result<CallToolResult> {
        use crate::metrics_types::RecommendationRelationship;
        use skrills_analyze::analyze_skill;
        use skrills_intelligence::recommend::{RecommendationScorer, Scorer};
        use skrills_intelligence::{analyze_project, build_analytics, RecommendationSignal};

        let uri = args.get("uri").and_then(|v| v.as_str());
        let prompt = args.get("prompt").and_then(|v| v.as_str());
        let project_dir = args.get("project_dir").and_then(|v| v.as_str());
        let limit = clamp_limit(args.get("limit").and_then(|v| v.as_u64()), 10);
        let include_usage = args
            .get("include_usage")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let include_context = args
            .get("include_context")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let include_context_dir = if include_context {
            self.client_project_dir(project_dir, "recommend_skills_smart_tool")?
        } else {
            None
        };

        // Build scorer with optional usage and context data
        let mut scorer = RecommendationScorer::new();

        let (skills, _) = self.current_skills_with_dups()?;
        let mut path_to_uri: HashMap<PathBuf, String> = HashMap::new();
        for meta in &skills {
            let uri = format!("skill://skrills/{}/{}", meta.source.label(), meta.name);
            path_to_uri.insert(meta.path.clone(), uri.clone());
            if let Ok(canonical) = meta.path.canonicalize() {
                path_to_uri.insert(canonical, uri.clone());
            }
        }

        // Load usage analytics if requested
        if include_usage {
            let events = match dirs::home_dir() {
                Some(home) => run_blocking(|| {
                    let mut events = cached_usage_events(&home, || load_usage_events(&home));
                    let dirs = CliDirs::from_env(&home);
                    for event in &mut events {
                        if let Some(uri) = known_skill_uri(&event.skill_path, &path_to_uri, &dirs) {
                            event.skill_path = uri;
                        }
                    }
                    events
                }),
                None => {
                    tracing::warn!("Could not determine home directory for usage analytics");
                    Vec::new()
                }
            };

            if !events.is_empty() {
                let analytics = build_analytics(events);
                scorer = scorer.with_usage(analytics);
            }
        }

        // Load project context if requested
        if include_context {
            if let Some(project_path) = include_context_dir {
                match analyze_project(&project_path) {
                    Ok(profile) => {
                        scorer = scorer.with_context(profile);
                    }
                    Err(e) => {
                        tracing::debug!(error = %e, "Could not analyze project context");
                    }
                }
            }
        }

        // Build quality scores for all skills
        let mut quality_scores: HashMap<String, f64> = HashMap::new();
        for meta in &skills {
            if let Ok(content) = fs::read_to_string(&meta.path) {
                let analysis = analyze_skill(&meta.path, &content);
                let skill_uri = format!("skill://skrills/{}/{}", meta.source.label(), meta.name);
                quality_scores.insert(skill_uri, analysis.quality_score);
            }
        }
        scorer = scorer.with_quality_scores(quality_scores);

        // Collect recommendations from multiple sources
        let mut all_recommendations = Vec::new();
        let mut seen_uris: HashSet<String> = HashSet::new();

        // If a URI is provided, use dependency-based recommendations
        if let Some(source_uri) = uri {
            let mut cache = self.cache.lock();
            cache.ensure_fresh()?;

            let all_uris = cache.skill_uris()?;
            // The same walk `recommend-skills` uses (SA-44); scoring here is
            // the RecommendationScorer's, so only the walk is shared.
            let related = super::skill_recommendations::related_skills(
                source_uri,
                &all_uris,
                |u| cache.dependencies_raw(u),
                cache.dependents_raw(source_uri),
            );
            drop(cache);

            for (related_uri, relationship) in related {
                if !seen_uris.insert(related_uri.clone()) {
                    continue;
                }
                let signal = match relationship {
                    RecommendationRelationship::Dependency => RecommendationSignal::Dependency,
                    RecommendationRelationship::Dependent => RecommendationSignal::Dependent,
                    RecommendationRelationship::Sibling => RecommendationSignal::Sibling,
                };
                let signals = scorer.enhance_signals(&related_uri, vec![signal]);
                all_recommendations.push(scorer.score(&related_uri, signals));
            }
        }

        // If a prompt is provided, add prompt-matching recommendations
        if let Some(query) = prompt {
            let keywords: Vec<String> =
                query.split_whitespace().map(|s| s.to_lowercase()).collect();

            for meta in &skills {
                let skill_uri = format!("skill://skrills/{}/{}", meta.source.label(), meta.name);
                if seen_uris.contains(&skill_uri) {
                    continue;
                }

                let name_lower = meta.name.to_lowercase();
                let matched_keywords: Vec<String> = keywords
                    .iter()
                    .filter(|kw| name_lower.contains(kw.as_str()))
                    .cloned()
                    .collect();

                if !matched_keywords.is_empty() {
                    seen_uris.insert(skill_uri.clone());
                    let signals = scorer.enhance_signals(
                        &skill_uri,
                        vec![RecommendationSignal::PromptMatch {
                            keywords: matched_keywords,
                        }],
                    );
                    let rec = scorer.score(&skill_uri, signals);
                    all_recommendations.push(rec);
                }
            }
        }

        // If no URI or prompt, recommend based on project context and usage
        if uri.is_none() && prompt.is_none() {
            for meta in &skills {
                let skill_uri = format!("skill://skrills/{}/{}", meta.source.label(), meta.name);
                if seen_uris.contains(&skill_uri) {
                    continue;
                }

                let signals = scorer.enhance_signals(&skill_uri, vec![]);
                if !signals.is_empty() {
                    seen_uris.insert(skill_uri.clone());
                    let rec = scorer.score(&skill_uri, signals);
                    all_recommendations.push(rec);
                }
            }
        }

        // Sort by score descending
        all_recommendations.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let total_found = all_recommendations.len();
        all_recommendations.truncate(limit);

        let text = format!(
            "Found {} smart recommendations (showing top {})",
            total_found,
            all_recommendations.len()
        );

        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(json!({
                "total_found": total_found,
                "recommendations": all_recommendations,
                "include_usage": include_usage,
                "include_context": include_context,
            })),
        ))
    }

    /// Analyze project context for skill recommendations.
    pub fn analyze_project_context_tool(
        &self,
        args: JsonMap<String, Value>,
    ) -> Result<CallToolResult> {
        use skrills_intelligence::{analyze_project_with_options, AnalyzeProjectOptions};

        let project_dir = self
            .client_project_dir(
                args.get("project_dir").and_then(|v| v.as_str()),
                "analyze_project_context_tool",
            )?
            .ok_or_else(|| anyhow!("Could not determine current directory; provide project_dir"))?;

        let include_git = args
            .get("include_git")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let commit_limit = args
            .get("commit_limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(50) as usize;
        let max_languages = args
            .get("max_languages")
            .and_then(|v| v.as_u64())
            .unwrap_or(10) as usize;
        let options = AnalyzeProjectOptions {
            include_git,
            commit_limit,
            max_languages,
        };

        let profile = analyze_project_with_options(&project_dir, options)?;

        // Build summary text
        let primary_langs: Vec<&str> = profile
            .languages
            .iter()
            .filter(|(_, info)| info.primary)
            .map(|(name, _)| name.as_str())
            .collect();
        let lang_summary = if primary_langs.is_empty() {
            "No primary languages detected".to_string()
        } else {
            format!("Primary: {}", primary_langs.join(", "))
        };

        let text = format!(
            "Project: {:?}\nLanguages: {} ({} total)\nFrameworks: {}\nDependencies: {} packages",
            profile.project_type,
            lang_summary,
            profile.languages.len(),
            if profile.frameworks.is_empty() {
                "none detected".to_string()
            } else {
                profile.frameworks.join(", ")
            },
            profile
                .dependencies
                .values()
                .map(|v| v.len())
                .sum::<usize>()
        );

        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(serde_json::to_value(&profile)?),
        ))
    }

    /// Suggest new skills to create based on project needs.
    pub fn suggest_new_skills_tool(&self, args: JsonMap<String, Value>) -> Result<CallToolResult> {
        use skrills_intelligence::{analyze_project, SkillGap, SkillGapAnalysis};

        let project_dir = self
            .client_project_dir(
                args.get("project_dir").and_then(|v| v.as_str()),
                "suggest_new_skills_tool",
            )?
            .ok_or_else(|| anyhow!("Could not determine current directory; provide project_dir"))?;
        let focus_areas: Vec<String> = args
            .get("focus_areas")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let profile = analyze_project(&project_dir)?;

        // Get current skills to compare against
        let (skills, _) = self.current_skills_with_dups()?;
        let skill_names: HashSet<String> = skills.iter().map(|s| s.name.to_lowercase()).collect();

        // Identify gaps based on project context
        let mut gaps = Vec::new();
        let mut suggestions = Vec::new();

        // Check for language-specific skill gaps
        for (lang, info) in &profile.languages {
            if info.primary {
                let lang_lower = lang.to_lowercase();
                let has_lang_skill = skill_names.iter().any(|n| name_covers(n, &lang_lower));
                if !has_lang_skill {
                    gaps.push(SkillGap {
                        area: format!("{} development", lang),
                        evidence: vec![format!(
                            "{} files detected as primary language",
                            info.file_count
                        )],
                        priority: "high".to_string(),
                    });
                    suggestions.push(format!("{}-best-practices", skill_slug(&lang_lower)));
                }
            }
        }

        // Check for framework-specific skill gaps
        for framework in &profile.frameworks {
            let fw_lower = framework.to_lowercase();
            let has_fw_skill = skill_names.iter().any(|n| name_covers(n, &fw_lower));
            if !has_fw_skill {
                gaps.push(SkillGap {
                    area: format!("{} framework", framework),
                    evidence: vec![format!("{} detected in project", framework)],
                    priority: "medium".to_string(),
                });
                suggestions.push(format!("{}-patterns", skill_slug(&fw_lower)));
            }
        }

        // Check for focus area gaps
        for area in &focus_areas {
            let area_lower = area.to_lowercase();
            let has_area_skill = skill_names.iter().any(|n| name_covers(n, &area_lower));
            if !has_area_skill {
                gaps.push(SkillGap {
                    area: area.clone(),
                    evidence: vec!["Requested focus area".to_string()],
                    priority: "high".to_string(),
                });
                suggestions.push(format!("{}-workflow", skill_slug(&area_lower)));
            }
        }

        // Check for common patterns without skills
        let common_patterns = [
            ("testing", vec!["test", "spec", "mock"]),
            ("deployment", vec!["deploy", "ci", "cd", "docker"]),
            ("documentation", vec!["doc", "readme", "wiki"]),
            ("security", vec!["auth", "security", "encryption"]),
        ];

        for (area, patterns) in common_patterns {
            if !focus_areas.is_empty() && !focus_areas.iter().any(|f| f.to_lowercase() == area) {
                continue;
            }
            let has_area_skill = skill_names
                .iter()
                .any(|n| patterns.iter().any(|p| keyword_mentions(n, p)));
            if !has_area_skill {
                // Check if this area is relevant to the project
                let relevant = profile
                    .git_keywords
                    .iter()
                    .chain(profile.keywords.iter())
                    .any(|kw| patterns.iter().any(|p| keyword_mentions(kw, p)));
                if relevant || focus_areas.iter().any(|f| f.to_lowercase() == area) {
                    gaps.push(SkillGap {
                        area: area.to_string(),
                        evidence: vec!["Common development pattern".to_string()],
                        priority: "low".to_string(),
                    });
                }
            }
        }

        let analysis = SkillGapAnalysis { gaps, suggestions };

        let text = format!(
            "Found {} skill gaps with {} suggestions",
            analysis.gaps.len(),
            analysis.suggestions.len()
        );

        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(serde_json::to_value(&analysis)?),
        ))
    }

    /// Create a new skill via GitHub search, LLM generation, or both.
    ///
    /// This is the MCP entry point: the arguments come from a client, so an
    /// explicit `target_dir` must resolve inside one of the writable skill roots.
    pub(crate) async fn create_skill_tool(
        &self,
        args: JsonMap<String, Value>,
    ) -> Result<CallToolResult> {
        self.create_skill(args, TargetDirPolicy::WithinSkillRoots)
            .await
    }

    /// The project directory a tool should analyze: the client's
    /// `project_dir` when given, else the server's working directory. With
    /// `[serve] project_roots` set, a client-supplied path that does not
    /// resolve inside a root is refused as invalid params.
    fn client_project_dir(
        &self,
        project_dir: Option<&str>,
        context: &str,
    ) -> Result<Option<PathBuf>> {
        match (project_dir, self.project_roots.as_deref()) {
            (Some(dir), Some(roots)) => {
                ensure_within_project_roots("project_dir", Path::new(dir), roots).map(Some)
            }
            _ => Ok(resolve_project_dir(project_dir, context)),
        }
    }

    /// Writable skill roots: user-owned skill directories, not plugin caches,
    /// marketplace checkouts or the Codex mirror.
    fn writable_skill_roots(&self) -> Vec<PathBuf> {
        use skrills_discovery::SkillSource;
        self.cache
            .lock()
            .roots()
            .iter()
            .filter(|r| {
                !matches!(
                    r.source,
                    SkillSource::Marketplace
                        | SkillSource::Cache
                        | SkillSource::Mirror
                        | SkillSource::Cursor
                )
            })
            .map(|r| r.root.clone())
            .collect()
    }

    async fn create_skill(
        &self,
        args: JsonMap<String, Value>,
        policy: TargetDirPolicy,
    ) -> Result<CallToolResult> {
        use skrills_intelligence::{
            analyze_project, generate_skill_with_llm, CreateSkillRequest, CreationMethod,
        };

        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid_params("Missing required parameter: name"))?;

        // Security: Reject path traversal attempts and hidden files
        if name.contains("..") {
            return Err(invalid_params(
                "Invalid name: path traversal sequences ('..') are not allowed",
            ));
        }
        if name.starts_with('.') {
            return Err(invalid_params(
                "Invalid name: hidden files (starting with '.') are not allowed",
            ));
        }

        let mut name_components = std::path::Path::new(name).components();
        let is_simple_name = matches!(
            name_components.next(),
            Some(std::path::Component::Normal(_))
        ) && name_components.next().is_none();
        if !is_simple_name {
            return Err(invalid_params(
                "Invalid name: use a simple directory name without path separators",
            ));
        }
        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid_params("Missing required parameter: description"))?;
        let method_str = args
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("both");
        let target_dir = args.get("target_dir").and_then(|v| v.as_str());
        let dry_run = bool_arg(Some(&args), "dry_run")?;
        // Path resolution, the project walk and session parsing below are
        // blocking file I/O; only the GitHub and LLM calls are awaited.
        let project_dir = match args.get("project_dir").and_then(|v| v.as_str()) {
            Some(dir) => run_blocking(|| self.client_project_dir(Some(dir), "create_skill"))?,
            None => None,
        };

        let method: CreationMethod = method_str
            .parse()
            .map_err(|err| invalid_params(format!("Invalid creation method: {}", err)))?;

        // Check containment before any search or generation runs, so a refused
        // request costs nothing and creates nothing.
        if let (Some(dir), TargetDirPolicy::WithinSkillRoots) = (target_dir, policy) {
            let expanded = PathBuf::from(shellexpand::tilde(dir).as_ref());
            run_blocking(|| ensure_within_roots(&expanded, &self.writable_skill_roots()))?;
        }

        // Build request with optional project context
        let mut request = CreateSkillRequest::new(name, description);
        request.method = method.clone();
        request.dry_run = dry_run;

        if let Some(dir) = target_dir {
            request = request.with_target_dir(dir);
        }

        // Add project context if available
        if let Some(dir) = project_dir {
            if let Ok(profile) = run_blocking(|| analyze_project(&dir)) {
                request = request.with_context(profile);
            }
        }

        let mut github_results = Vec::new();
        let mut github_notice: Option<String> = None;
        let mut llm_content: Option<String> = None;
        let mut errors = Vec::new();

        // GitHub search
        if method == CreationMethod::GitHubSearch || method == CreationMethod::Both {
            let query = format!("{} {}", name, description);
            match search_github_cached(&query, 5).await {
                Ok((results, notice)) => {
                    github_results = results;
                    github_notice = notice;
                }
                Err(e) => {
                    errors.push(format!("GitHub search failed: {}", e));
                }
            }
        }

        // LLM generation
        let llm_offline = if method == CreationMethod::LLMGenerate || method == CreationMethod::Both
        {
            run_blocking(skrills_state::offline_source)
        } else {
            None
        };
        if let Some(source) = llm_offline {
            // The LLM CLIs call a remote API, and nothing is cached to replay.
            errors.push(format!(
                "LLM generation skipped: offline mode ({source}), and it needs the network"
            ));
        } else if method == CreationMethod::LLMGenerate || method == CreationMethod::Both {
            match generate_skill_with_llm(&request).await {
                Ok(result) => {
                    if result.success {
                        llm_content = result.content;
                    } else if let Some(err) = result.error {
                        errors.push(format!("LLM generation failed: {}", err));
                    }
                }
                Err(e) => {
                    errors.push(format!("LLM generation error: {}", e));
                }
            }
        }

        // Empirical generation from session patterns
        if method == CreationMethod::Empirical {
            use skrills_intelligence::parse_claude_sessions;

            // Try to load session data from Claude projects directory
            let claude_projects = match skrills_state::home_dir() {
                Ok(home) => home.join(".claude").join("projects"),
                Err(e) => {
                    let error_msg = format!(
                        "Could not determine home directory: {}. \
                         Use --method llm or --method both instead.",
                        e
                    );
                    errors.push(error_msg.clone());
                    return Ok(tool_err(
                        vec![ContentBlock::text(error_msg)],
                        Some(json!({
                            "success": false,
                            "method": method_str,
                            "name": name,
                            "errors": errors,
                        })),
                    ));
                }
            };

            if claude_projects.exists() {
                match run_blocking(|| parse_claude_sessions(&claude_projects)) {
                    Ok(events) if events.len() >= 10 => {
                        // Empirical generation needs tool sequences and file
                        // accesses; the session parsers only yield skill uses.
                        // Nothing is generated on this path, so report it as
                        // not done rather than as a success.
                        let preview_msg = format!(
                            "Found {} session events, but empirical skill generation \
                             is not implemented yet; no skill was created. Use \
                             --method llm or --method both.",
                            events.len()
                        );
                        return Ok(tool_err(
                            vec![ContentBlock::text(&preview_msg)],
                            Some(json!({
                                "success": false,
                                "method": method_str,
                                "name": name,
                                "dry_run": dry_run,
                                "preview": true,
                                "session_events": events.len(),
                                "message": preview_msg,
                            })),
                        ));
                    }
                    Ok(events) => {
                        errors.push(format!(
                            "Found {} session events, but empirical generation requires \
                             at least 10 sessions with detailed behavioral data. \
                             Use Claude Code more to build up patterns, or use \
                             --method llm or --method both.",
                            events.len()
                        ));
                    }
                    Err(e) => {
                        errors.push(format!("Failed to parse session history: {}", e));
                    }
                }
            } else {
                errors.push(format!(
                    "Session history directory not found: {}. \
                     Use Claude Code to build up behavioral patterns, or use \
                     --method llm or --method both.",
                    claude_projects.display()
                ));
            }
        }

        let has_github = !github_results.is_empty();
        let has_llm = llm_content.is_some();
        let llm_requested = method == CreationMethod::LLMGenerate || method == CreationMethod::Both;

        // Write skill file if not dry run and we have content
        let mut written_path: Option<String> = None;
        let write_attempted = !dry_run && has_llm;
        if write_attempted {
            if let Some(ref content) = llm_content {
                let target = target_dir
                    .map(|s| shellexpand::tilde(s).to_string())
                    .unwrap_or_else(|| default_skill_target_dir().display().to_string());
                match run_blocking(|| write_generated_skill(Path::new(&target), name, content)) {
                    Ok(path) => written_path = Some(path.display().to_string()),
                    Err(e) => errors.push(format!("{e:#}")),
                }
            }
        }
        let success = creation_succeeded(
            llm_requested,
            has_llm,
            has_github,
            write_attempted && written_path.is_none(),
        );

        let text = if success {
            let mut parts = Vec::new();
            if has_github {
                parts.push(format!("Found {} GitHub results", github_results.len()));
                parts.extend(github_notice.clone());
            }
            if has_llm {
                parts.push("Generated skill via LLM".to_string());
            }
            if let Some(ref path) = written_path {
                parts.push(format!("Written to {}", path));
            }
            if dry_run {
                parts.push("(dry run)".to_string());
            }
            parts.join(". ")
        } else if has_github {
            format!(
                "Failed to create skill: {}. Found {} GitHub results (see github_results)",
                errors.join("; "),
                github_results.len()
            )
        } else {
            format!("Failed to create skill: {}", errors.join("; "))
        };

        let content = vec![ContentBlock::text(text)];
        let structured = Some(json!({
            "success": success,
            "method": method_str,
            "name": name,
            "dry_run": dry_run,
            "github_results": github_results,
            "github_cache_notice": github_notice,
            "llm_content": llm_content,
            "written_path": written_path,
            "errors": errors,
        }));
        Ok(tool_result(success, content, structured))
    }

    /// Search GitHub for existing SKILL.md files.
    pub(crate) async fn search_skills_github_tool(
        &self,
        args: JsonMap<String, Value>,
    ) -> Result<CallToolResult> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid_params("Missing required parameter: query"))?;
        let limit = clamp_limit(args.get("limit").and_then(|v| v.as_u64()), 10);

        let (results, notice) = search_github_cached(query, limit).await?;

        let text = if results.is_empty() {
            "No SKILL.md files found on GitHub matching the query".to_string()
        } else {
            format!(
                "Found {} SKILL.md files on GitHub:\n{}",
                results.len(),
                results
                    .iter()
                    .take(5)
                    .map(|r| format!("  - {} ({}★)", r.skill_path, r.stars))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };
        let text = match &notice {
            Some(notice) => format!("{notice}: {text}"),
            None => text,
        };

        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(json!({
                "query": query,
                "total_found": results.len(),
                "results": results,
                "cache_notice": notice,
            })),
        ))
    }

    /// Sync wrapper for create-skill in CLI contexts.
    ///
    /// The CLI user chose `target_dir` on the command line, so it is not
    /// confined to the skill roots the way the MCP tool's argument is.
    pub fn create_skill_tool_sync(&self, args: JsonMap<String, Value>) -> Result<CallToolResult> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(self.create_skill(args, TargetDirPolicy::Trusted))
    }

    /// Sync wrapper for search-skills-github in CLI contexts.
    pub fn search_skills_github_tool_sync(
        &self,
        args: JsonMap<String, Value>,
    ) -> Result<CallToolResult> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(self.search_skills_github_tool(args))
    }

    /// Fuzzy search for installed skills using trigram matching.
    ///
    /// Tolerates typos and finds similar skill names.
    pub fn search_skills_fuzzy_tool(&self, args: JsonMap<String, Value>) -> Result<CallToolResult> {
        use anyhow::Context;
        use skrills_intelligence::{find_similar_skills, SkillInfo, DEFAULT_THRESHOLD};

        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid_params("Missing required parameter: query"))?;

        // Validate and clamp threshold to valid range [0.0, 1.0]
        let threshold = args
            .get("threshold")
            .and_then(|v| v.as_f64())
            .map(|t| t.clamp(0.0, 1.0))
            .unwrap_or(DEFAULT_THRESHOLD);

        // Validate and clamp limit to reasonable bounds [1, 1000]
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|l| l.clamp(1, 1000) as usize)
            .unwrap_or(10);

        // Whether to include description matching (default: true for richer results)
        let include_description = args
            .get("include_description")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        tracing::debug!(
            query = %query,
            threshold = %threshold,
            limit = %limit,
            include_description = %include_description,
            "Starting fuzzy skill search"
        );

        // Get all skills
        let (skills, _) = self
            .current_skills_with_dups()
            .context("Failed to load skills for fuzzy search")?;

        // Build skill info for matching
        // Only include descriptions if include_description is true
        let skill_infos: Vec<(String, String, Option<String>)> = skills
            .iter()
            .map(|meta| {
                let uri = format!("skill://skrills/{}/{}", meta.source.label(), meta.name);
                let desc = if include_description {
                    meta.description.clone()
                } else {
                    None
                };
                (uri, meta.name.clone(), desc)
            })
            .collect();

        let skill_info_refs: Vec<SkillInfo<'_>> = skill_infos
            .iter()
            .map(|(uri, name, desc)| SkillInfo {
                uri: uri.as_str(),
                name: name.as_str(),
                description: desc.as_deref(),
            })
            .collect();

        // Perform fuzzy matching
        let matches = find_similar_skills(query, skill_info_refs, threshold);

        // Limit results
        let results: Vec<_> = matches.into_iter().take(limit).collect();

        tracing::debug!(
            query = %query,
            total_skills = skills.len(),
            matches_found = results.len(),
            "Fuzzy skill search completed"
        );

        let text = if results.is_empty() {
            format!(
                "No skills found matching '{}' (threshold: {:.1}%)",
                query,
                threshold * 100.0
            )
        } else {
            let mut lines = vec![format!(
                "Found {} skills matching '{}' (threshold: {:.1}%):",
                results.len(),
                query,
                threshold * 100.0
            )];
            for m in &results {
                lines.push(format!(
                    "  - {} ({:.0}% match via {:?})",
                    m.name,
                    m.similarity * 100.0,
                    m.matched_field
                ));
            }
            lines.join("\n")
        };

        Ok(tool_ok(
            vec![ContentBlock::text(text)],
            Some(json!({
                "query": query,
                "threshold": threshold,
                "total_found": results.len(),
                "results": results.iter().map(|m| json!({
                    "uri": m.uri,
                    "name": m.name,
                    "description": m.description,
                    "similarity": m.similarity,
                    "matched_field": format!("{:?}", m.matched_field),
                })).collect::<Vec<_>>(),
            })),
        ))
    }
}

// -------------------------------------------------------------------------
// Helper Functions
// -------------------------------------------------------------------------

/// Upper bound for caller-supplied result limits.
const MAX_RESULT_LIMIT: u64 = 100;

/// Clamp a caller-supplied `limit` to `1..=MAX_RESULT_LIMIT`.
pub(crate) fn clamp_limit(requested: Option<u64>, default: usize) -> usize {
    requested.map_or(default, |l| l.clamp(1, MAX_RESULT_LIMIT) as usize)
}

/// Lower-case alphanumeric tokens of a skill name (`rust-best-practices/SKILL.md`
/// gives `rust`, `best`, `practices`, `skill`, `md`).
fn name_tokens(name: &str) -> impl Iterator<Item = String> + '_ {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
}

/// Whether `keyword` mentions `pattern` as a word: a token equal to it or the
/// pattern plus a common inflection ("tests", "testing", "deployment"), so
/// "ci" does not match "precision" nor "doc" match "docker".
pub(crate) fn keyword_mentions(keyword: &str, pattern: &str) -> bool {
    const SUFFIXES: [&str; 8] = ["s", "es", "ing", "ed", "er", "ers", "ment", "ments"];
    name_tokens(keyword).any(|token| {
        token == pattern
            || token
                .strip_prefix(pattern)
                .is_some_and(|rest| SUFFIXES.contains(&rest))
    })
}

/// A directory-safe skill name for `term`: `C++` becomes `cpp`, `C#`
/// `csharp`, and other runs of punctuation or spaces a single `-`.
pub(crate) fn skill_slug(term: &str) -> String {
    let spelled = term
        .to_ascii_lowercase()
        .replace("++", "pp")
        .replace('+', "plus")
        .replace('#', "sharp");
    name_tokens(&spelled).collect::<Vec<_>>().join("-")
}

/// Whether a skill name covers `term` as whole tokens, so "go" matches
/// `go-testing` but not `django`, and "c" does not match every name with a c.
pub(crate) fn name_covers(name: &str, term: &str) -> bool {
    let wanted: Vec<String> = name_tokens(term).collect();
    if wanted.is_empty() {
        return false;
    }
    let have: HashSet<String> = name_tokens(name).collect();
    wanted.iter().all(|t| have.contains(t))
}

/// How long parsed session history is reused before it is read again.
const USAGE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// Most usage events kept from session history.
pub(crate) const MAX_USAGE_EVENTS: usize = 200_000;

pub(crate) type UsageCache = Option<(
    PathBuf,
    std::time::Instant,
    Vec<skrills_intelligence::usage::SkillUsageEvent>,
)>;

/// Session-history usage events for `home`, parsed by `load` at most once
/// per [`USAGE_CACHE_TTL`] and capped at [`MAX_USAGE_EVENTS`]. Shared by every
/// session in the process.
pub(crate) fn cached_usage_events(
    home: &Path,
    load: impl FnOnce() -> Vec<skrills_intelligence::usage::SkillUsageEvent>,
) -> Vec<skrills_intelligence::usage::SkillUsageEvent> {
    static CACHE: std::sync::Mutex<UsageCache> = std::sync::Mutex::new(None);
    usage_events_cached_in(&CACHE, home, load)
}

/// [`cached_usage_events`] against a given cache slot, so a test can use a
/// slot that parallel tests calling the tool with another home cannot evict.
pub(crate) fn usage_events_cached_in(
    cache: &std::sync::Mutex<UsageCache>,
    home: &Path,
    load: impl FnOnce() -> Vec<skrills_intelligence::usage::SkillUsageEvent>,
) -> Vec<skrills_intelligence::usage::SkillUsageEvent> {
    let mut cache = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((cached_home, at, events)) = cache.as_ref() {
        if cached_home == home && at.elapsed() < USAGE_CACHE_TTL {
            return events.clone();
        }
    }
    let mut events = load();
    events.truncate(MAX_USAGE_EVENTS);
    *cache = Some((
        home.to_path_buf(),
        std::time::Instant::now(),
        events.clone(),
    ));
    events
}

/// Parses Claude and Codex session history under `home` into usage events.
fn load_usage_events(home: &Path) -> Vec<skrills_intelligence::usage::SkillUsageEvent> {
    use skrills_intelligence::usage::{
        parse_claude_sessions, parse_codex_sessions, read_codex_skills_history,
    };
    let dirs = skrills_intelligence::CliDirs::from_env(home);
    let mut events = Vec::new();
    let mut load_errors: Vec<String> = Vec::new();
    let claude_projects = dirs.claude_transcripts();
    if claude_projects.exists() {
        match parse_claude_sessions(&claude_projects) {
            Ok(claude_events) => events.extend(claude_events),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    path = %claude_projects.display(),
                    "Failed to parse Claude session data"
                );
                load_errors.push(format!("Claude sessions: {}", e));
            }
        }
    }

    let codex_skills_history = dirs.codex.join("skills-history.json");
    let mut codex_events = Vec::new();

    match read_codex_skills_history(&codex_skills_history) {
        Ok(history_events) => codex_events = history_events,
        Err(e) => {
            tracing::warn!(
                error = %format!("{e:#}"),
                "Could not read the Codex skills history; using the sessions instead"
            );
            load_errors.push(format!("Codex skills history: {e:#}"));
        }
    }

    if codex_events.is_empty() {
        let codex_sessions = dirs.codex_transcripts();
        match parse_codex_sessions(&codex_sessions) {
            Ok(session_events) => codex_events = session_events,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    path = %codex_sessions.display(),
                    "Failed to parse Codex session data"
                );
                load_errors.push(format!("Codex sessions: {}", e));
            }
        }
    }
    events.extend(codex_events);
    if !load_errors.is_empty() {
        tracing::info!(
            errors = ?load_errors,
            events_loaded = events.len(),
            "Usage analytics loaded with some errors"
        );
    }
    events
}

/// Whether `create-skill` did what was asked: when generation was requested
/// it must have produced content (and the write, if attempted, succeeded);
/// otherwise GitHub results are the product.
pub(crate) fn creation_succeeded(
    llm_requested: bool,
    has_llm: bool,
    has_github: bool,
    write_failed: bool,
) -> bool {
    if write_failed {
        return false;
    }
    if llm_requested {
        has_llm
    } else {
        has_github
    }
}

/// Who supplied `target_dir`, and therefore how far it is trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetDirPolicy {
    /// An MCP client: the directory must sit inside a writable skill root.
    WithinSkillRoots,
    /// The local CLI user: the directory is used as given.
    Trusted,
}

/// Resolve `path` to an absolute, symlink-free form even when its tail does
/// not exist yet: canonicalize the longest existing ancestor and append the
/// rest. Any `..` component is refused rather than interpreted.
fn resolve_for_containment(path: &Path) -> Result<PathBuf> {
    use std::path::Component;

    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(anyhow!("'..' is not allowed"));
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut existing = absolute.as_path();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        existing = existing
            .parent()
            .ok_or_else(|| anyhow!("target_dir has no existing ancestor"))?;
    }
    let mut resolved = existing.canonicalize()?;
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

/// Refuse a `target_dir` that does not resolve inside one of `roots`.
fn ensure_within_roots(target: &Path, roots: &[PathBuf]) -> Result<()> {
    let resolved = resolve_for_containment(target)
        .map_err(|e| invalid_params(format!("Invalid target_dir {}: {e}", target.display())))?;
    let inside = roots.iter().any(|root| {
        resolve_for_containment(root)
            .map(|r| resolved.starts_with(r))
            .unwrap_or(false)
    });
    if inside {
        Ok(())
    } else {
        Err(invalid_params(format!(
            "Invalid target_dir {}: it must be inside a skill directory ({})",
            target.display(),
            roots
                .iter()
                .map(|r| r.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )))
    }
}

/// Resolve a client-supplied `project_dir` and refuse it unless it lies
/// inside one of `roots` (`[serve] project_roots`). Both sides are
/// canonicalized, so `..` and symlinks are judged by where they lead. A path
/// that cannot be canonicalized (it does not exist) is refused too. Returns
/// the canonical path, which is what the caller should analyze.
pub(super) fn ensure_within_project_roots(
    name: &str,
    dir: &Path,
    roots: &[PathBuf],
) -> Result<PathBuf> {
    let setting = "[serve] project_roots in ~/.skrills/config.toml";
    let resolved = dir.canonicalize().map_err(|e| {
        crate::handler::invalid_params(format!(
            "{name} {} cannot be resolved ({e}); with {setting} set, it must be an existing directory inside one of them",
            dir.display()
        ))
    })?;
    let inside = roots.iter().any(|root| {
        root.canonicalize()
            .map(|r| resolved.starts_with(r))
            .unwrap_or(false)
    });
    if inside {
        Ok(resolved)
    } else {
        Err(crate::handler::invalid_params(format!(
            "{name} {} is outside {setting} ({})",
            dir.display(),
            roots
                .iter()
                .map(|r| r.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )))
    }
}

/// Write `content` to `<target>/<name>/SKILL.md`, refusing to replace an
/// existing file.
pub(crate) fn write_generated_skill(target: &Path, name: &str, content: &str) -> Result<PathBuf> {
    use anyhow::Context;
    use std::io::Write;

    let skill_dir = target.join(name);
    fs::create_dir_all(&skill_dir)
        .with_context(|| format!("Failed to create directory {}", skill_dir.display()))?;
    let skill_path = skill_dir.join("SKILL.md");
    match write_new_file(&skill_path, |file| file.write_all(content.as_bytes())) {
        Ok(()) => Ok(skill_path),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(anyhow!(
            "{} already exists; remove it first to regenerate the skill",
            skill_path.display()
        )),
        Err(e) => Err(anyhow::Error::new(e).context(format!(
            "Failed to write skill file {}",
            skill_path.display()
        ))),
    }
}

/// Creates `path` with what `write` puts in it, never replacing a file. The
/// content is staged in a sibling and linked into place, so a failed write
/// leaves no truncated file that every retry would refuse.
pub(crate) fn write_new_file(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut staged = tempfile::Builder::new();
    staged.prefix(".SKILL.md.").suffix(".tmp");
    // The mode an ordinary new file gets (subject to the umask), not the
    // 0600 of a temporary one.
    #[cfg(unix)]
    staged.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let mut staged = staged.tempfile_in(dir)?;
    write(staged.as_file_mut())?;
    staged.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

pub(crate) fn select_default_skill_root(
    home: &Path,
    claude_setup: bool,
    codex_setup: bool,
) -> PathBuf {
    if claude_setup || !codex_setup {
        home.join(".claude/skills")
    } else {
        // Codex loads user skills from ~/.agents/skills.
        home.join(".agents/skills")
    }
}

fn default_skill_target_dir() -> PathBuf {
    let Ok(home) = home_dir() else {
        return PathBuf::from("skills");
    };

    let is_setup = |client| {
        setup::is_setup(client).unwrap_or_else(|e| {
            tracing::warn!(
                error = %format!("{e:#}"),
                "Cannot tell whether a client is set up; choosing the skill directory as if it is not"
            );
            false
        })
    };
    select_default_skill_root(
        &home,
        is_setup(setup::Client::Claude),
        is_setup(setup::Client::Codex),
    )
}

pub(crate) fn resolve_project_dir(project_dir: Option<&str>, context: &str) -> Option<PathBuf> {
    if let Some(dir) = project_dir {
        return Some(PathBuf::from(dir));
    }

    match std::env::current_dir() {
        Ok(dir) => Some(dir),
        Err(err) => {
            tracing::warn!(
                error = %err,
                context,
                "Could not determine current directory"
            );
            None
        }
    }
}

/// GitHub skill search that replays the last stored answer when offline.
/// The notice is `Some` only when the results came from cache.
async fn search_github_cached(
    query: &str,
    limit: usize,
) -> Result<(Vec<skrills_intelligence::GitHubSkillResult>, Option<String>)> {
    let (cache, offline) = cache_and_offline_source();
    let outcome = fetch_or_replay(
        cache.as_ref(),
        offline,
        "search-skills-github",
        &query_key(query, limit),
        query,
        || async {
            let found = skrills_intelligence::search_github_skills(query, limit).await?;
            Ok(Fresh::Complete(serde_json::to_value(found)?))
        },
    )
    .await?;
    Ok(match outcome {
        Outcome::Live(value) => (serde_json::from_value(value)?, None),
        Outcome::Cached(hit) => {
            let notice = hit.notice();
            (serde_json::from_value(hit.value)?, Some(notice))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `//server/share` is a network path on Windows, and resolving it signs
    /// in to that server. Here it reads as a local path, which shows whether
    /// it was resolved.
    #[cfg(unix)]
    #[test]
    fn a_skill_path_on_another_machine_is_not_resolved() {
        let (home, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dirs = CliDirs::new(home.path(), None, None);
        let skill = |root: &Path| {
            let path = root.canonicalize().unwrap().join("SKILL.md");
            fs::write(&path, "x").unwrap();
            path
        };
        let (own, foreign) = (skill(home.path()), skill(other.path()));
        let uris = HashMap::from([
            (own.clone(), "skill://own".to_string()),
            (foreign.clone(), "skill://foreign".to_string()),
        ]);
        let uri = |path: String| known_skill_uri(&path, &uris, &dirs);
        // `x/..` makes the path differ from the one in the map.
        let indirect = |path: &Path| {
            let dir = path.parent().unwrap();
            fs::create_dir_all(dir.join("x")).unwrap();
            format!("{}/x/../SKILL.md", dir.display())
        };

        assert_eq!(
            uri(own.display().to_string()).as_deref(),
            Some("skill://own")
        );
        assert_eq!(uri(indirect(&foreign)).as_deref(), Some("skill://foreign"));
        assert_eq!(uri(format!("/{}", indirect(&foreign))), None);
        assert_eq!(
            uri(format!("/{}", indirect(&own))).as_deref(),
            Some("skill://own")
        );
    }
}
