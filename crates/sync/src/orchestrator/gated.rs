//! Reading, gating, writing and recording the items of one phase.

use super::*;

impl<S: AgentAdapter, T: AgentAdapter> SyncOrchestrator<S, T> {
    /// Adds, per kind, one warning naming the items both sides changed since
    /// the last sync. The source wins in a plain run, so the target's edits
    /// are gone unless a snapshot can bring them back.
    pub(super) fn warn_of_conflicts(
        &self,
        params: &SyncParams,
        ledger: &Ledger,
        report: &mut SyncReport,
    ) {
        for kind in [
            ItemKind::Command,
            ItemKind::Skill,
            ItemKind::Agent,
            ItemKind::Hook,
            ItemKind::Instruction,
            ItemKind::McpServer,
        ] {
            let names = ledger.found_names(kind);
            if names.is_empty() {
                continue;
            }
            let label = if names.len() == 1 {
                kind.to_string()
            } else {
                format!("{} {}", names.len(), kind.plural())
            };
            let outcome = match (params.dry_run, crate::write_session::is_active()) {
                (true, _) => "a sync would overwrite the target's edits",
                (false, true) => {
                    "the source overwrote the target's edits; `skrills sync-rollback` undoes it"
                }
                (false, false) => "the source overwrote the target's edits",
            };
            let slot = match kind {
                ItemKind::Command => &mut report.commands,
                ItemKind::Skill => &mut report.skills,
                ItemKind::Agent => &mut report.agents,
                ItemKind::Hook => &mut report.hooks,
                ItemKind::Instruction => &mut report.instructions,
                ItemKind::McpServer => &mut report.mcp_servers,
                ItemKind::Preferences => &mut report.preferences,
                ItemKind::PluginAssets => &mut report.plugin_assets,
            };
            slot.warnings.push(format!(
                "{label} changed on both the source and the target since the last sync, so {outcome}: {}",
                names.join(", ")
            ));
        }
    }

    /// Reports the `native` items (of plugins the target loads from Claude
    /// Code itself) as not copied, and removes the target's earlier copies of
    /// them unless `keep_versions` keeps them.
    pub(super) fn drop_copies_loaded_natively(
        &self,
        kind: ItemKind,
        native: &[crate::common::Command],
        params: &SyncParams,
        gate: &Gate,
        slot: &mut WriteReport,
    ) -> Result<()> {
        if native.is_empty() {
            return Ok(());
        }
        slot.warnings.push(format!(
            "Not copied, since the target loads them from Claude Code itself: {} {}",
            native.len(),
            kind.plural()
        ));
        if !params.keep_versions {
            let removed = self.target.remove_copies_loaded_natively(
                kind,
                native,
                params.dry_run || gate.is_collecting(),
            )?;
            slot.warnings.extend(removed.warnings);
        }
        Ok(())
    }

    /// Finds the items the source and the target both changed, for a run that
    /// asks nobody (a plain sync or a dry run). A target that cannot be read
    /// reports no conflicts, and the returned warning says they were not
    /// checked.
    #[must_use]
    pub(super) fn scan_files(
        &self,
        ledger: &Ledger,
        kind: ItemKind,
        items: &[Command],
        read_target: impl FnOnce() -> Result<Vec<Command>>,
    ) -> Option<String> {
        if !ledger.has_baseline() {
            return None;
        }
        let held = match read_target() {
            Ok(held) => held,
            Err(e) => return Some(unchecked_conflicts(kind, &e)),
        };
        let by_key: HashMap<String, &Command> = held
            .iter()
            .filter(|t| t.plugin_origin.is_none())
            .map(|t| (file_key(kind, t), t))
            .collect();
        for item in items {
            ledger.file_conflict(kind, item, by_key.get(&file_key(kind, item)).copied());
        }
        None
    }

    /// Notes what each item of `items` hashed to on both sides after the
    /// write, so the next sync can tell what changed. `skip` leaves out items
    /// whose baseline should not move.
    fn record_files(
        &self,
        ledger: &Ledger,
        kind: ItemKind,
        items: &[Command],
        read_target: impl FnOnce() -> Result<Vec<Command>>,
        skip: impl Fn(&Command) -> bool,
    ) {
        if !ledger.is_enabled() {
            return;
        }
        let held = match read_target() {
            Ok(held) => held,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "Could not read the target to record a baseline");
                return;
            }
        };
        let by_key: HashMap<String, &Command> = held
            .iter()
            .filter(|t| t.plugin_origin.is_none())
            .map(|t| (file_key(kind, t), t))
            .collect();
        for item in items.iter().filter(|item| !skip(item)) {
            if let Some(after) = by_key.get(&file_key(kind, item)) {
                ledger.record_file(kind, item, after);
            }
        }
    }

    /// Hands `write` what `gate` allows: everything when off, nothing when
    /// collecting (the questions are asked and no item is written), and the
    /// accepted items when applying.
    ///
    /// A category the target's writer does not give back byte for byte
    /// ([`AgentAdapter::decision_scope`]) is one question, and a rejection
    /// skips `write` altogether so none of its sweeps can run.
    pub(super) fn write_files_gated(
        &self,
        gate: &Gate,
        ledger: &Ledger,
        kind: ItemKind,
        items: Vec<Command>,
        read_target: impl Fn() -> Result<Vec<Command>>,
        write: impl FnOnce(&[Command]) -> Result<WriteReport>,
    ) -> Result<WriteReport> {
        if gate.is_off() {
            let unchecked = self.scan_files(ledger, kind, &items, &read_target);
            let mut report = write(&items)?;
            report.warnings.extend(unchecked);
            // A file the writer refused still holds the target's edits, so
            // it is neither reported as overwritten nor recorded.
            let refused: Vec<&String> = report
                .skipped
                .iter()
                .filter_map(|reason| match reason {
                    SkipReason::Refused { item, .. } => Some(item),
                    _ => None,
                })
                .collect();
            for item in &refused {
                ledger.forget(kind, item);
            }
            self.record_files(ledger, kind, &items, &read_target, |item| {
                refused.contains(&&item.name)
            });
            return Ok(report);
        }
        // An unreadable target cannot be classified, so it is not written.
        let mut target = read_target()?;
        target.retain(|t| t.plugin_origin.is_none());
        let resolved = match self.target.decision_scope(kind) {
            DecisionScope::PerItem => {
                gate.resolve_files(kind, items.clone(), &target, |c| file_key(kind, c), ledger)?
            }
            DecisionScope::WholeCategory => {
                let pending = changed_names(&items, &target, |c| file_key(kind, c));
                // The target's own preview is the arbiter where it differs
                // from a byte compare (Codex rewrites a skill's `name`).
                let anything = match kind {
                    ItemKind::Skill => self.target.preview_skills(&items)?.written > 0,
                    _ => !pending.is_empty(),
                };
                let conflicting = items
                    .iter()
                    .filter(|item| {
                        let by_key = file_key(kind, item);
                        let held = target.iter().find(|t| file_key(kind, t) == by_key);
                        ledger.file_conflict(kind, item, held)
                    })
                    .count();
                let decision = if anything {
                    let seen =
                        crate::interactive::files_seen(&items, &target, |c| file_key(kind, c));
                    gate.decide_category(kind, &pending, conflicting, seen)?
                } else {
                    Some(crate::decision::Decision::Accept)
                };
                let category = vec![kind.plural().to_string()];
                let (declined, unconfirmed) = match decision {
                    Some(crate::decision::Decision::Accept) => (Vec::new(), Vec::new()),
                    Some(crate::decision::Decision::Reject) => (category, Vec::new()),
                    None => (Vec::new(), category),
                };
                let skip_write = !declined.is_empty() || !unconfirmed.is_empty();
                Resolved {
                    items: if skip_write {
                        Vec::new()
                    } else {
                        items.clone()
                    },
                    declined,
                    unconfirmed,
                    skip_write,
                }
            }
        };
        if gate.is_collecting() {
            return Ok(WriteReport::default());
        }
        let report = if resolved.skip_write {
            WriteReport::default()
        } else {
            write(&resolved.items)?
        };
        // A rejected change leaves its baseline where it was, except a
        // rejected conflict: that was resolved, and asking again every sync
        // would be noise. An unconfirmed one was never decided, so its
        // baseline stays too.
        let whole = |names: &[String]| resolved.skip_write && !names.is_empty();
        let keeps_baseline = |item: &Command| {
            let named = |names: &[String]| whole(names) || names.contains(&item.name);
            named(&resolved.unconfirmed)
                || (named(&resolved.declined) && !ledger.is_found(kind, &item.name))
        };
        self.record_files(ledger, kind, &items, &read_target, keeps_baseline);
        Ok(gate.annotate(report, &resolved.declined, &resolved.unconfirmed))
    }

    /// [`Self::write_files_gated`] for MCP servers, which are keyed by name
    /// and merged into the target's config.
    pub(super) fn write_servers_gated(
        &self,
        gate: &Gate,
        ledger: &Ledger,
        servers: HashMap<String, crate::common::McpServer>,
    ) -> Result<WriteReport> {
        if gate.is_off() {
            let mut unchecked = None;
            if ledger.has_baseline() {
                match self.target.read_mcp_servers() {
                    Ok(held) => {
                        for (name, server) in &servers {
                            ledger.server_conflict(name, server, held.get(name));
                        }
                    }
                    Err(e) => unchecked = Some(unchecked_conflicts(ItemKind::McpServer, &e)),
                }
            }
            let mut report = self.target.write_mcp_servers(&servers)?;
            report.warnings.extend(unchecked);
            let kept = forget_kept_servers(ledger, &report);
            self.record_servers(ledger, &servers, &[], &kept);
            return Ok(report);
        }
        let held = self.target.read_mcp_servers()?;
        let scope = self.target.decision_scope(ItemKind::McpServer);
        let source = servers.clone();
        let (kept, declined, unconfirmed) = gate.resolve_servers(scope, servers, &held, ledger)?;
        if gate.is_collecting() {
            return Ok(WriteReport::default());
        }
        let report = if kept.is_empty() && (!declined.is_empty() || !unconfirmed.is_empty()) {
            WriteReport::default()
        } else {
            self.target.write_mcp_servers(&kept)?
        };
        let mut unmoved = forget_kept_servers(ledger, &report);
        unmoved.extend(unconfirmed.iter().cloned());
        self.record_servers(ledger, &source, &declined, &unmoved);
        Ok(gate.annotate(report, &declined, &unconfirmed))
    }

    /// [`Self::record_files`] for MCP servers; `declined` names keep their
    /// baseline unless they were a conflict, and `unmoved` ones always.
    fn record_servers(
        &self,
        ledger: &Ledger,
        servers: &HashMap<String, crate::common::McpServer>,
        declined: &[String],
        unmoved: &[String],
    ) {
        if !ledger.is_enabled() {
            return;
        }
        let held = match self.target.read_mcp_servers() {
            Ok(held) => held,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "Could not read the target to record a baseline");
                return;
            }
        };
        for (name, server) in servers {
            let moved = !unmoved.contains(name)
                && (!declined.contains(name) || ledger.is_found(ItemKind::McpServer, name));
            if let (true, Some(after)) = (moved, held.get(name)) {
                ledger.record_server(name, server, after);
            }
        }
    }
}
