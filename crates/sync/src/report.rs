//! Sync reporting types for tracking what was synced and what was skipped.

use serde::{Deserialize, Serialize};

/// Reasons why an item was skipped during sync.
///
/// Non-exhaustive: new reasons are added as sync learns to report them, so
/// a match needs a `_` arm.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
#[non_exhaustive]
pub enum SkipReason {
    /// Field exists in source but not supported by target agent
    UnsupportedField {
        field: String,
        source_agent: String,
        suggestion: String,
    },
    /// The source has no reader for this field, so there was nothing to collect.
    ///
    /// Separate from [`Self::UnsupportedField`], which blames the target. A
    /// source-side gap used to be reported as "not supported by target" with the
    /// truth only in the free-text suggestion.
    SourceCannotRead { field: String, source_agent: String },
    /// Uses agent-specific features
    AgentSpecificFeature {
        item: String,
        feature: String,
        suggestion: String,
    },
    /// Hash unchanged, no sync needed
    Unchanged { item: String },
    /// Parse error in source file
    ParseError { item: String, error: String },
    /// Would overwrite an existing item on the target side
    WouldOverwrite { item: String },
    /// Excluded by --exclude-plugins filter
    PluginExcluded,
    /// The writer refused a destination it could not write safely: the name
    /// sanitizes to nothing, it collides with another item after sanitizing,
    /// or a symlink sits on the path.
    Refused { item: String, reason: String },
    /// The person running an interactive sync rejected this change, so the
    /// target keeps what it has.
    Declined { item: String },
    /// An interactive sync found this item new, or different from what the
    /// person was shown, when it came to write it: it appeared or changed
    /// while the questions were being answered. Nobody agreed to it, so the
    /// target keeps what it has.
    Unconfirmed { item: String },
}

impl SkipReason {
    /// Returns a human-readable description of the skip reason.
    pub fn description(&self) -> String {
        match self {
            Self::UnsupportedField {
                field,
                source_agent,
                ..
            } => {
                format!(
                    "Field '{}' from {} not supported by target",
                    field, source_agent
                )
            }
            Self::SourceCannotRead {
                field,
                source_agent,
            } => {
                format!("Field '{field}' cannot be read from {source_agent}")
            }
            Self::AgentSpecificFeature { item, feature, .. } => {
                format!("{} uses agent-specific feature: {}", item, feature)
            }
            Self::Unchanged { item } => {
                format!("{} unchanged (same hash)", item)
            }
            Self::ParseError { item, error } => {
                format!("Failed to parse {}: {}", item, error)
            }
            Self::WouldOverwrite { item } => {
                format!("{} already exists on target (would overwrite)", item)
            }
            Self::PluginExcluded => "excluded by --exclude-plugins filter".to_string(),
            Self::Refused { item, reason } => format!("{item} not written: {reason}"),
            Self::Declined { item } => format!("{item} not written: rejected in interactive sync"),
            Self::Unconfirmed { item } => format!(
                "{item} not written: it appeared or changed after the interactive questions were asked"
            ),
        }
    }
}

/// Report for a write operation on a single artifact type.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WriteReport {
    /// Number of items successfully written
    pub written: usize,
    /// Items that were skipped with reasons
    pub skipped: Vec<SkipReason>,
    /// Non-fatal warnings
    pub warnings: Vec<String>,
    /// Items written that the target will not load until their source is
    /// fixed, each naming the source file and the fix. Printed apart from
    /// `warnings` so they are not lost among notes about lossy conversions.
    #[serde(default)]
    pub action_needed: Vec<String>,
    /// Number of duplicate items dropped before sync
    #[serde(default)]
    pub duplicates: usize,
}

/// Complete sync report across all artifact types.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[must_use]
pub struct SyncReport {
    pub skills: WriteReport,
    pub commands: WriteReport,
    pub mcp_servers: WriteReport,
    pub preferences: WriteReport,
    pub agents: WriteReport,
    pub hooks: WriteReport,
    pub instructions: WriteReport,
    pub plugin_assets: WriteReport,
    /// Overall success status
    pub success: bool,
    /// Summary message
    pub summary: String,
}

impl SyncReport {
    /// Creates a new empty report.
    pub fn new() -> Self {
        Self {
            success: true,
            ..Default::default()
        }
    }

    /// Every phase's report, in the order the summary lists them.
    pub fn phases(&self) -> [&WriteReport; 8] {
        [
            &self.skills,
            &self.commands,
            &self.mcp_servers,
            &self.preferences,
            &self.agents,
            &self.hooks,
            &self.instructions,
            &self.plugin_assets,
        ]
    }

    /// Generates a formatted summary for display.
    pub fn format_summary(&self, source: &str, target: &str) -> String {
        fn line(label: &str, r: &WriteReport) -> String {
            let mut s = format!(
                "  {label:<14}{} synced, {} skipped",
                r.written,
                r.skipped.len()
            );
            if r.duplicates > 0 {
                s.push_str(&format!(", {} duplicates dropped", r.duplicates));
            }
            s.push('\n');
            s
        }

        let mut out = String::new();
        let status = if self.success {
            "Sync Complete"
        } else {
            "Sync finished with errors"
        };
        out.push_str(&format!("{status}: {} → {}\n", source, target));
        out.push_str(&line("Skills:", &self.skills));
        out.push_str(&line("Commands:", &self.commands));
        out.push_str(&line("MCP Servers:", &self.mcp_servers));
        out.push_str(&line("Preferences:", &self.preferences));
        out.push_str(&line("Agents:", &self.agents));
        out.push_str(&line("Hooks:", &self.hooks));
        out.push_str(&line("Instructions:", &self.instructions));
        if self.plugin_assets.written > 0 || !self.plugin_assets.skipped.is_empty() {
            out.push_str(&line("Plugin Assets:", &self.plugin_assets));
            // "Plugin Assets: 0 synced, 1 skipped" was the whole of the message
            // for a source with no plugin reader. Unchanged and excluded items
            // stay in the counts: a steady-state mirror has thousands of them.
            for reason in &self.plugin_assets.skipped {
                if matches!(
                    reason,
                    SkipReason::Unchanged { .. } | SkipReason::PluginExcluded
                ) {
                    continue;
                }
                out.push_str(&format!("    - {}\n", reason.description()));
            }
        }

        // Warnings only ever reached the report struct, so a prune that removed a
        // whole mirrored plugin tree left no trace in what the operator sees.
        let warnings: Vec<&String> = self.phases().iter().flat_map(|r| &r.warnings).collect();
        if !warnings.is_empty() {
            out.push_str("\n  Warnings:\n");
            for warning in warnings {
                out.push_str(&format!("    - {warning}\n"));
            }
        }

        let total_dups = self.skills.duplicates
            + self.commands.duplicates
            + self.agents.duplicates
            + self.hooks.duplicates
            + self.instructions.duplicates
            + self.plugin_assets.duplicates;
        if total_dups > 0 {
            out.push_str(&format!(
                "\n  ⚠ {} duplicate name(s) detected; first occurrence kept, others dropped.\n    Run with RUST_LOG=warn for details.\n",
                total_dups
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ==========================================
    // SkipReason Tests (BDD style)
    // ==========================================

    mod skip_reason {
        use super::*;

        #[test]
        fn given_unsupported_field_when_description_then_includes_field_and_source() {
            let reason = SkipReason::UnsupportedField {
                field: "hooks".to_string(),
                source_agent: "codex".to_string(),
                suggestion: "Remove hooks field".to_string(),
            };

            let desc = reason.description();
            assert!(desc.contains("hooks"));
            assert!(desc.contains("codex"));
        }

        #[test]
        fn given_agent_specific_when_description_then_includes_item_and_feature() {
            let reason = SkipReason::AgentSpecificFeature {
                item: "my-skill".to_string(),
                feature: "codex-only-field".to_string(),
                suggestion: "Remove or adapt".to_string(),
            };

            let desc = reason.description();
            assert!(desc.contains("my-skill"));
            assert!(desc.contains("codex-only-field"));
        }

        #[test]
        fn given_unchanged_when_description_then_includes_item() {
            let reason = SkipReason::Unchanged {
                item: "stable-skill".to_string(),
            };

            let desc = reason.description();
            assert!(desc.contains("stable-skill"));
            assert!(desc.contains("unchanged") || desc.contains("hash"));
        }

        #[test]
        fn given_parse_error_when_description_then_includes_item_and_error() {
            let reason = SkipReason::ParseError {
                item: "broken-skill".to_string(),
                error: "invalid YAML".to_string(),
            };

            let desc = reason.description();
            assert!(desc.contains("broken-skill"));
            assert!(desc.contains("invalid YAML"));
        }

        #[test]
        fn given_would_overwrite_when_description_then_includes_item() {
            let reason = SkipReason::WouldOverwrite {
                item: "existing-cmd".to_string(),
            };

            let desc = reason.description();
            assert!(desc.contains("existing-cmd"));
            assert!(desc.contains("exists") || desc.contains("overwrite"));
        }
    }

    // ==========================================
    // WriteReport Tests
    // ==========================================

    mod write_report {
        use super::*;

        #[test]
        fn given_default_when_created_then_empty() {
            let report = WriteReport::default();

            assert_eq!(report.written, 0);
            assert!(report.skipped.is_empty());
            assert!(report.warnings.is_empty());
        }

        #[test]
        fn when_fields_set_then_values_retained() {
            let report = WriteReport {
                written: 5,
                skipped: vec![SkipReason::Unchanged {
                    item: "x".to_string(),
                }],
                warnings: vec!["Warning 1".to_string()],
                action_needed: Vec::new(),
                duplicates: 0,
            };

            assert_eq!(report.written, 5);
            assert_eq!(report.skipped.len(), 1);
            assert_eq!(report.warnings.len(), 1);
        }
    }

    // ==========================================
    // SyncReport Tests
    // ==========================================

    mod sync_report {
        use super::*;

        #[test]
        fn given_report_when_format_summary_then_includes_all_sections() {
            let mut report = SyncReport::new();
            report.skills.written = 5;
            report.commands.written = 3;
            report.mcp_servers.written = 1;
            report.preferences.written = 2;
            report.agents.written = 2;
            report.skills.skipped = vec![SkipReason::Unchanged {
                item: "x".to_string(),
            }];

            let summary = report.format_summary("codex", "claude");

            assert!(summary.contains("codex"));
            assert!(summary.contains("claude"));
            assert!(summary.contains("Skills"));
            assert!(summary.contains("Commands"));
            assert!(summary.contains("MCP Servers"));
            assert!(summary.contains("Preferences"));
            assert!(summary.contains("Agents"));
            assert!(summary.contains("5 synced"));
            assert!(summary.contains("1 skipped"));
        }

        #[test]
        fn given_empty_report_when_format_summary_then_shows_zeros() {
            let report = SyncReport::new();
            let summary = report.format_summary("src", "dest");

            assert!(summary.contains("0 synced"));
            assert!(summary.contains("0 skipped"));
        }
    }

    // ==========================================
    // Serialization Tests (ensure serde works)
    // ==========================================

    mod serialization {
        use super::*;

        #[test]
        fn skip_reason_serializes_with_type_tag() {
            let reason = SkipReason::Unchanged {
                item: "test".to_string(),
            };

            let json = serde_json::to_string(&reason).unwrap();
            assert!(json.contains("\"type\":\"Unchanged\""));
            assert!(json.contains("\"item\":\"test\""));
        }

        #[test]
        fn skip_reason_deserializes_from_json() {
            let json = r#"{"type":"Unchanged","item":"test"}"#;
            let reason: SkipReason = serde_json::from_str(json).unwrap();

            match reason {
                SkipReason::Unchanged { item } => assert_eq!(item, "test"),
                _ => panic!("Wrong variant"),
            }
        }

        #[test]
        fn sync_report_roundtrips_through_json() {
            let mut report = SyncReport::new();
            report.skills.written = 5;
            report.success = true;
            report.summary = "Test summary".to_string();

            let json = serde_json::to_string(&report).unwrap();
            let restored: SyncReport = serde_json::from_str(&json).unwrap();

            assert_eq!(restored.skills.written, 5);
            assert!(restored.success);
            assert_eq!(restored.summary, "Test summary");
        }
    }

    // ==========================================
    // Plugin Assets in Report Tests
    // ==========================================

    mod plugin_assets_report {
        use super::*;

        #[test]
        fn given_plugin_assets_written_when_format_summary_then_line_present() {
            let mut report = SyncReport::new();
            report.plugin_assets.written = 10;

            let summary = report.format_summary("claude", "cursor");
            assert!(
                summary.contains("Plugin Assets"),
                "Summary should contain Plugin Assets line when there are assets"
            );
            assert!(summary.contains("10 synced"));
        }

        #[test]
        fn given_no_plugin_assets_when_format_summary_then_line_omitted() {
            let report = SyncReport::new();
            let summary = report.format_summary("claude", "cursor");
            assert!(
                !summary.contains("Plugin Assets"),
                "Summary should omit Plugin Assets line when empty"
            );
        }
    }
}
