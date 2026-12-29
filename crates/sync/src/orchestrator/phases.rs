//! The phases of one sync run.

use super::*;

impl<S: AgentAdapter, T: AgentAdapter> SyncOrchestrator<S, T> {
    /// Runs every phase once. `gate` decides what each writer is given: all of
    /// it when off, nothing (the questions are only asked) when collecting,
    /// the accepted items when applying. `notes` are warnings about the run
    /// as a whole, such as a snapshot that could not be started.
    pub(super) fn run_phases(
        &self,
        params: &SyncParams,
        gate: &Gate,
        ledger: &Ledger,
        notes: &[&str],
    ) -> Result<SyncReport> {
        let mut report = SyncReport::new();
        let target_support = self.target.write_support();
        let source_support = self.source.read_support();
        let (source_name, target_name) = (self.source.name(), self.target.name());

        // A full plugin mirror already carries every plugin skill body into the
        // target's plugin tree, so the flat skill copy would be a second copy of
        // the same file. This is the single place that can decide it: callers
        // see neither the support flags nor which skills came from a plugin.
        let natively = self.target.plugins_loaded_natively();
        let mirror_carries_plugin_skills = params.sync_plugin_assets
            && params.full_plugin_mirror
            && source_support.plugin_assets
            && target_support.plugin_assets;

        // Each phase runs on its own: one that fails is recorded in its slot of
        // the report and the rest still run, so the caller learns what was
        // already written instead of getting a bare error.
        let mut failed = false;
        // Plugin skills the mirror carries, whose earlier flat copies can go
        // once the mirror has run.
        let mut carried_by_mirror: Vec<String> = Vec::new();
        // What a preview's mirror would write; empty once it has been written.
        let mut unwritten_assets = Vec::new();

        // Sync commands
        if params.sync_commands
            && target_writes(
                target_support.commands,
                "commands",
                source_name,
                target_name,
                &mut report.commands,
            )
        {
            run_phase(
                ItemKind::Command,
                ledger,
                &mut report.commands,
                &mut failed,
                |slot| {
                    let commands = self.source.read_commands(params.include_marketplace)?;
                    let commands = without_excluded_plugins(commands, params);
                    let (commands, cmd_dups) = dedup_by_name(
                        commands,
                        "command",
                        |c| c.name.clone(),
                        |c| c.source_path.display().to_string(),
                    );
                    let (commands, native) = split_loaded_natively(commands, &natively);
                    // Only the writer's own directory: plugin-cache and
                    // marketplace commands are never overwritten, so they
                    // cannot make a command "already exist".
                    let read_existing = || -> Result<Vec<Command>> {
                        let mut existing = self.target.read_commands(false)?;
                        existing.retain(|c| c.plugin_origin.is_none());
                        Ok(existing)
                    };
                    // A skipped existing command is never overwritten, so it
                    // cannot be a conflict either.
                    let unchecked = (params.dry_run
                        && (params.force || !params.skip_existing_commands))
                        .then(|| {
                            self.scan_files(ledger, ItemKind::Command, &commands, read_existing)
                        })
                        .flatten();
                    *slot = sync_items(
                        commands,
                        params.force,
                        params.dry_run,
                        params.skip_existing_commands,
                        read_existing,
                        |items| {
                            self.write_files_gated(
                                gate,
                                ledger,
                                ItemKind::Command,
                                items.to_vec(),
                                read_existing,
                                |kept| self.target.write_commands(kept),
                            )
                        },
                    )?;
                    slot.warnings.extend(unchecked);
                    slot.duplicates = cmd_dups;
                    self.drop_copies_loaded_natively(
                        ItemKind::Command,
                        &native,
                        params,
                        gate,
                        slot,
                    )?;
                    Ok(())
                },
            )?;
        }

        // Sync skills
        if params.sync_skills
            && target_writes(
                target_support.skills,
                "skills",
                source_name,
                target_name,
                &mut report.skills,
            )
        {
            run_phase(
                ItemKind::Skill,
                ledger,
                &mut report.skills,
                &mut failed,
                |slot| {
                    let (skills, unread) =
                        crate::adapters::utils::noting_unread_files(|| self.source.read_skills());
                    let mut skills = skills?;
                    let mut in_mirror_names = Vec::new();
                    if mirror_carries_plugin_skills {
                        let before = skills.len();
                        in_mirror_names = skills
                            .iter()
                            .filter(|s| {
                                s.plugin_origin
                                    .as_ref()
                                    .is_some_and(|o| !params.is_plugin_excluded(&o.plugin_name))
                            })
                            .map(crate::adapters::utils::skill_folder_name)
                            .collect();
                        skills.retain(|s| s.plugin_origin.is_none());
                        let in_mirror = before - skills.len();
                        if in_mirror > 0 {
                            tracing::debug!(
                            in_mirror,
                            "Plugin skills ride the plugin mirror; not copying them flat as well"
                        );
                        }
                    }
                    let before = skills.len();
                    let skills = without_excluded_plugins(skills, params);
                    let excluded_count = before - skills.len();
                    if excluded_count > 0 {
                        tracing::info!(
                            excluded = excluded_count,
                            "Excluded skills from filtered plugins"
                        );
                    }
                    let (skills, skill_dups) = dedup_by_name(
                        skills,
                        "skill",
                        |s| s.name.clone(),
                        |s| s.source_path.display().to_string(),
                    );
                    let folders: Vec<(String, String)> = skills
                        .iter()
                        .map(|s| (s.name.clone(), crate::adapters::utils::skill_folder_name(s)))
                        .collect();
                    // Not for an excluded skill, which is not copied at all.
                    let incomplete: Vec<String> = unread
                        .into_iter()
                        .filter(|file| {
                            skills
                                .iter()
                                .any(|s| s.source_path.parent() == Some(&file.skill_dir))
                        })
                        .map(|file| file.message)
                        .collect();
                    if !params.dry_run {
                        *slot = self.write_files_gated(
                            gate,
                            ledger,
                            ItemKind::Skill,
                            skills,
                            || self.target.read_skills(),
                            |kept| self.target.write_skills(kept),
                        )?;
                    } else {
                        let unchecked = self.scan_files(ledger, ItemKind::Skill, &skills, || {
                            self.target.read_skills()
                        });
                        *slot = self.target.preview_skills(&skills)?;
                        slot.warnings.extend(unchecked);
                    }
                    if !params.keep_versions {
                        let removed = self.target.remove_legacy_skill_folders(
                            &folders,
                            params.dry_run || gate.is_collecting(),
                        )?;
                        slot.warnings.extend(removed.warnings);
                    }
                    slot.warnings.extend(incomplete);
                    slot.duplicates = skill_dups;
                    // Report excluded plugins as skipped
                    for _ in 0..excluded_count {
                        slot.skipped.push(SkipReason::PluginExcluded);
                    }
                    // A local skill's own folder is not a copy of a plugin's.
                    in_mirror_names.retain(|name| folders.iter().all(|(_, folder)| folder != name));
                    carried_by_mirror = in_mirror_names;
                    Ok(())
                },
            )?;
        }

        // Sync MCP servers
        if params.sync_mcp_servers
            && target_writes(
                target_support.mcp_servers,
                "mcp servers",
                source_name,
                target_name,
                &mut report.mcp_servers,
            )
        {
            run_phase(
                ItemKind::McpServer,
                ledger,
                &mut report.mcp_servers,
                &mut failed,
                |slot| {
                    let servers = self.source.read_mcp_servers()?;
                    if !params.dry_run {
                        *slot = self.write_servers_gated(gate, ledger, servers)?;
                    } else {
                        // A target the real run would refuse fails the preview too.
                        let target = self.target.read_mcp_servers()?;
                        for (name, server) in &servers {
                            ledger.server_conflict(name, server, target.get(name));
                        }
                        *slot = self.target.preview_mcp_servers(&servers, &target)?;
                        forget_kept_servers(ledger, slot);
                    }
                    Ok(())
                },
            )?;
        }

        // Sync preferences (with model transformation)
        if params.sync_preferences
            && target_writes(
                target_support.preferences,
                "preferences",
                source_name,
                target_name,
                &mut report.preferences,
            )
        {
            run_phase(
                ItemKind::Preferences,
                ledger,
                &mut report.preferences,
                &mut failed,
                |slot| {
                    let mut prefs = self.source.read_preferences()?;
                    let mut untranslated = None;

                    // Transform model name to target platform equivalent
                    if let Some(model) = prefs.model.take() {
                        let (source, target) = (self.source.name(), self.target.name());
                        match transform_model(&model, source, target) {
                            Some(transformed) => prefs.model = Some(transformed),
                            None => {
                                // Another vendor's tool rejects an id it does not
                                // know, so the target keeps the model it has.
                                tracing::debug!(
                                    model = %model,
                                    source = %source,
                                    target = %target,
                                    "Model has no equivalent on target; leaving target model alone"
                                );
                                untranslated = Some(format!(
                                "Model `{model}` from {source} has no known {target} equivalent; \
                                 the {target} model was left unchanged"
                            ));
                            }
                        }
                    }

                    if !params.dry_run {
                        let decision = match prefs.model.as_deref() {
                            Some(model) if !gate.is_off() => {
                                let current = self.target.read_preferences()?.model;
                                gate.decide_model(current.as_deref(), model)?
                            }
                            _ => Some(crate::decision::Decision::Accept),
                        };
                        let item = "model".to_string();
                        match decision {
                            // Asked above; the applying pass writes.
                            _ if gate.is_collecting() => {}
                            Some(crate::decision::Decision::Accept) => {
                                *slot = self.target.write_preferences(&prefs)?;
                            }
                            Some(crate::decision::Decision::Reject) => {
                                slot.skipped.push(SkipReason::Declined { item });
                            }
                            None => slot.skipped.push(SkipReason::Unconfirmed { item }),
                        }
                    } else if let Some(model) = &prefs.model {
                        let current = self.target.read_preferences().ok().and_then(|p| p.model);
                        if current.as_ref() == Some(model) {
                            slot.skipped.push(SkipReason::Unchanged {
                                item: "model".to_string(),
                            });
                        } else {
                            slot.written += 1;
                        }
                    }
                    slot.warnings.extend(untranslated);
                    Ok(())
                },
            )?;
        }

        // Sync agents (subagents)
        if params.sync_agents
            && target_writes(
                target_support.agents,
                "agents",
                source_name,
                target_name,
                &mut report.agents,
            )
        {
            run_phase(
                ItemKind::Agent,
                ledger,
                &mut report.agents,
                &mut failed,
                |slot| {
                    let agents = without_excluded_plugins(self.source.read_agents()?, params);
                    let (agents, native) = split_loaded_natively(agents, &natively);
                    let names: Vec<String> = agents.iter().map(|a| a.name.clone()).collect();
                    if !params.dry_run {
                        *slot = self.write_files_gated(
                            gate,
                            ledger,
                            ItemKind::Agent,
                            agents,
                            || self.target.read_agents(),
                            |kept| self.target.write_agents(kept),
                        )?;
                    } else {
                        let unchecked = self.scan_files(ledger, ItemKind::Agent, &agents, || {
                            self.target.read_agents()
                        });
                        *slot = preview_items(&agents, || self.target.read_agents());
                        slot.warnings.extend(unchecked);
                    }
                    if !params.keep_versions {
                        let removed = self.target.remove_legacy_agent_copies(
                            &names,
                            params.dry_run || gate.is_collecting(),
                        )?;
                        slot.warnings.extend(removed.warnings);
                    }
                    self.drop_copies_loaded_natively(ItemKind::Agent, &native, params, gate, slot)?;
                    Ok(())
                },
            )?;
        }

        // Sync hooks (lifecycle events). Cursor reads Claude's own hooks from
        // ~/.claude/settings.json and runs every match from both files, so a
        // copy would run each hook twice.
        if params.sync_hooks && source_name == "claude" && target_name == "cursor" {
            report.hooks.skipped.push(SkipReason::AgentSpecificFeature {
                item: "hooks".to_string(),
                feature: "Cursor loads Claude Code hooks from ~/.claude/settings.json itself"
                    .to_string(),
                suggestion: "Keep them in ~/.claude/settings.json; a copy in \
                             ~/.cursor/hooks.json would run each hook twice"
                    .to_string(),
            });
        } else if params.sync_hooks
            && target_writes(
                target_support.hooks,
                "hooks",
                source_name,
                target_name,
                &mut report.hooks,
            )
        {
            run_phase(
                ItemKind::Hook,
                ledger,
                &mut report.hooks,
                &mut failed,
                |slot| {
                    let hooks = without_excluded_plugins(self.source.read_hooks()?, params);
                    if !params.dry_run {
                        *slot = self.write_files_gated(
                            gate,
                            ledger,
                            ItemKind::Hook,
                            hooks,
                            || self.target.read_hooks(),
                            |kept| self.target.write_hooks(kept),
                        )?;
                    } else {
                        let unchecked = self.scan_files(ledger, ItemKind::Hook, &hooks, || {
                            self.target.read_hooks()
                        });
                        *slot = preview_items(&hooks, || self.target.read_hooks());
                        slot.warnings.extend(unchecked);
                    }
                    Ok(())
                },
            )?;
        }

        // Sync instructions (CLAUDE.md → *.instructions.md / .cursor/rules/*.mdc)
        if params.sync_instructions
            && target_writes(
                target_support.instructions,
                "instructions",
                source_name,
                target_name,
                &mut report.instructions,
            )
        {
            run_phase(
                ItemKind::Instruction,
                ledger,
                &mut report.instructions,
                &mut failed,
                |slot| {
                    let instructions = self.source.read_instructions()?;
                    let read_existing = || self.target.read_instructions();
                    let unchecked = (params.dry_run
                        && (params.force || !params.skip_existing_instructions))
                        .then(|| {
                            self.scan_files(
                                ledger,
                                ItemKind::Instruction,
                                &instructions,
                                read_existing,
                            )
                        })
                        .flatten();
                    *slot = sync_items(
                        instructions,
                        params.force,
                        params.dry_run,
                        params.skip_existing_instructions,
                        read_existing,
                        |items| {
                            self.write_files_gated(
                                gate,
                                ledger,
                                ItemKind::Instruction,
                                items.to_vec(),
                                read_existing,
                                |kept| self.target.write_instructions(kept),
                            )
                        },
                    )?;
                    slot.warnings.extend(unchecked);
                    Ok(())
                },
            )?;
        }

        // Sync plugin assets (scripts, binaries, libraries)
        if params.sync_plugin_assets {
            // Both ends are checked. Reading from a source with no reader
            // yields an empty Vec and writing to a target with no writer
            // reports a successful write of nothing, so an entirely
            // unimplemented pair used to come back as success.
            // Which end is missing decides which reason is the true one, so it is
            // computed once instead of building the same value twice and letting
            // the free-text suggestion carry the difference.
            let missing_end = match (source_support.plugin_assets, target_support.plugin_assets) {
                (false, _) => {
                    tracing::debug!(
                        source = %self.source.name(),
                        "Source cannot read plugin assets; skipping"
                    );
                    Some(SkipReason::SourceCannotRead {
                        field: "plugin_assets".to_string(),
                        source_agent: self.source.name().to_string(),
                    })
                }
                (true, false) => {
                    tracing::debug!(
                        target = %self.target.name(),
                        "Target does not natively support plugin assets; skipping"
                    );
                    Some(SkipReason::UnsupportedField {
                        field: "plugin_assets".to_string(),
                        source_agent: self.source.name().to_string(),
                        suggestion: format!("{} cannot write plugin assets", self.target.name()),
                    })
                }
                (true, true) => None,
            };

            if let Some(reason) = missing_end {
                report.plugin_assets.skipped.push(reason);
            } else {
                run_phase(
                    ItemKind::PluginAssets,
                    ledger,
                    &mut report.plugin_assets,
                    &mut failed,
                    |slot| {
                        let assets = self.source.read_plugin_assets(params.full_plugin_mirror)?;
                        // Apply plugin exclusion filter to assets
                        let before = assets.len();
                        let assets: Vec<_> = assets
                            .into_iter()
                            .filter(|a| !params.is_plugin_excluded(&a.plugin_name))
                            .collect();
                        let excluded_asset_count = before - assets.len();
                        if !params.dry_run {
                            let options = crate::adapters::MirrorOptions {
                                keep_versions: params.keep_versions,
                            };
                            // The mirror prunes as well as writes and has no
                            // per-file round trip, so it is one question. It
                            // shows only a count, which the earlier phases of
                            // the applying pass can change, so its answer
                            // carries no fingerprint.
                            let decision = if gate.is_off() {
                                Some(crate::decision::Decision::Accept)
                            } else {
                                let pending = self.target.preview_plugin_assets(&assets)?.written;
                                if pending == 0 {
                                    Some(crate::decision::Decision::Accept)
                                } else {
                                    gate.decide_category(
                                        ItemKind::PluginAssets,
                                        &[format!(
                                            "{pending} plugin asset file(s) to write or prune"
                                        )],
                                        0,
                                        String::new(),
                                    )?
                                }
                            };
                            let item = ItemKind::PluginAssets.plural().to_string();
                            match decision {
                                // Asked above; the applying pass writes.
                                _ if gate.is_collecting() => {}
                                Some(crate::decision::Decision::Accept) => {
                                    *slot =
                                        self.target.write_plugin_assets_with(&assets, &options)?;
                                }
                                Some(crate::decision::Decision::Reject) => {
                                    slot.skipped.push(SkipReason::Declined { item });
                                }
                                None => slot.skipped.push(SkipReason::Unconfirmed { item }),
                            }
                        } else {
                            // The writer also deletes, so the preview has to come from
                            // the adapter rather than from the batch length alone.
                            *slot = self.target.preview_plugin_assets(&assets)?;
                        }
                        if params.dry_run || gate.is_collecting() {
                            unwritten_assets = assets;
                        }
                        for _ in 0..excluded_asset_count {
                            slot.skipped.push(SkipReason::PluginExcluded);
                        }
                        Ok(())
                    },
                )?;
            }
        }

        // The flat copies go only because the plugin mirror carries those
        // skills; a rejected mirror leaves them as the only copy, and so does
        // one that did not write a skill (refused directory, failed phase).
        if !params.keep_versions && !gate.category_rejected(ItemKind::PluginAssets) {
            let preview = params.dry_run || gate.is_collecting();
            if !carried_by_mirror.is_empty() {
                let present = self.target.mirrored_skill_folders(&unwritten_assets);
                carried_by_mirror.retain(|name| present.contains(name));
            }
            if !carried_by_mirror.is_empty() {
                run_phase(
                    ItemKind::Skill,
                    ledger,
                    &mut report.skills,
                    &mut failed,
                    |slot| {
                        let removed = self
                            .target
                            .remove_flat_skill_copies(&carried_by_mirror, preview)?;
                        slot.warnings.extend(removed.warnings);
                        slot.action_needed.extend(removed.action_needed);
                        Ok(())
                    },
                )?;
            }
        }

        report.success = !failed;
        // A plain run overwrites what the baseline says the target changed;
        // an interactive one asked, so the person already knows.
        if gate.is_off() {
            self.warn_of_conflicts(params, ledger, &mut report);
        }
        // Saved after a failed phase too: only phases that wrote noted their
        // items, and a phase that failed forgot its conflicts.
        if !params.dry_run && !gate.is_collecting() {
            let saved = ledger.persist(std::time::SystemTime::now(), |kind, name| {
                gate.answered(kind, name)
            });
            if let Err(e) = saved {
                tracing::warn!(error = %format!("{e:#}"), "Could not save the conflict baseline");
                // The report has no list of its own, so this rides on the
                // first phase.
                report.commands.warnings.push(format!(
                    "The sync wrote, but its conflict baseline could not be saved: {e:#}"
                ));
            }
        }
        if !gate.is_collecting() {
            report
                .commands
                .warnings
                .extend(notes.iter().map(|note| note.to_string()));
        }
        report.summary = report.format_summary(self.source.name(), self.target.name());

        Ok(report)
    }
}
