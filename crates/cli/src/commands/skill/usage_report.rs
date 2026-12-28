use anyhow::Result;
use skrills_discovery::discover_skills;
use std::collections::HashSet;
use std::path::PathBuf;

use crate::cli::OutputFormat;

use super::profiling::{
    load_usage_analytics, now_secs, period_label, rfc3339, usage_counts, UNCOUNTED_NOTE,
};
use super::{skill_dir_name, UsageReportResult, UsageStats};

/// Handle the skill-usage-report command.
///
/// `--skill-dir` (and `SKRILLS_SKILL_DIR`) narrow the report to the skills
/// found under those directories.
pub(crate) fn handle_skill_usage_report_command(
    period: u32,
    format: OutputFormat,
    output: Option<PathBuf>,
    skill_dirs: Vec<PathBuf>,
) -> Result<()> {
    // RFC 3339 rather than raw epoch seconds, which "Generated:" printed.
    let now = now_secs();
    let generated_at = rfc3339(now).unwrap_or_else(|| now.to_string());
    let wanted = names_under(&skill_dirs)?;

    let report_text = match load_usage_analytics()? {
        None => {
            let empty = UsageReportResult {
                period_days: period,
                generated_at: generated_at.clone(),
                total_invocations: 0,
                unique_skills: 0,
                skills: vec![],
            };
            if format.is_json() {
                serde_json::to_string_pretty(&empty)?
            } else {
                format!(
                    "Skill Usage Report\n\
                     ═══════════════════\n\
                     Period: {}\n\
                     Generated: {}\n\n\
                     No usage data available.\n\
                     Run `skrills recommend-skills-smart --auto-persist` to build analytics.",
                    period_label(period),
                    generated_at
                )
            }
        }
        Some(analytics) => {
            let counts: Vec<(String, u64)> = usage_counts(&analytics, period, now_secs())
                .into_iter()
                .filter(|(key, _)| {
                    wanted
                        .as_ref()
                        .is_none_or(|names| names.contains(&key.to_ascii_lowercase()))
                })
                .collect();
            let result = usage_report(&counts, period, generated_at);
            if format.is_json() {
                serde_json::to_string_pretty(&result)?
            } else {
                render_text(&result)
            }
        }
    };

    if let Some(ref out_path) = output {
        std::fs::write(out_path, &report_text)?;
        // stdout stays free for a report; the confirmation is a notice.
        eprintln!("Report written to: {}", out_path.display());
    } else {
        println!("{}", report_text);
    }

    Ok(())
}

/// The lowercased names of the skills under `--skill-dir`, or `None` when no
/// directory narrows the report. The analytics record skills by name, not by
/// path.
fn names_under(skill_dirs: &[PathBuf]) -> Result<Option<HashSet<String>>> {
    if skrills_discovery::merge_extra_dirs(skill_dirs).is_empty() {
        return Ok(None);
    }
    // A mistyped directory would otherwise report no use at all.
    if let Some(missing) = skill_dirs.iter().find(|dir| !dir.is_dir()) {
        anyhow::bail!("--skill-dir {} is not a directory", missing.display());
    }
    let roots = crate::commands::skill_roots_for(skill_dirs)?;
    let names = discover_skills(&roots, None)?
        .iter()
        .flat_map(|skill| [Some(skill_dir_name(skill)), skill.frontmatter_name.clone()])
        .flatten()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    Ok(Some(names))
}

fn usage_report(counts: &[(String, u64)], period: u32, generated_at: String) -> UsageReportResult {
    let total: u64 = counts.iter().map(|(_, n)| n).sum();
    let skills: Vec<UsageStats> = counts
        .iter()
        .map(|(name, invocations)| UsageStats {
            skill_name: name.clone(),
            invocations: *invocations,
            percentage: if total > 0 {
                (*invocations as f64 / total as f64) * 100.0
            } else {
                0.0
            },
        })
        .collect();
    UsageReportResult {
        period_days: period,
        generated_at,
        total_invocations: total,
        unique_skills: skills.len(),
        skills,
    }
}

fn render_text(result: &UsageReportResult) -> String {
    let mut text = String::new();
    text.push_str("Skill Usage Report\n");
    text.push_str("═══════════════════════════════════════════════════════════\n\n");
    text.push_str(&format!("Period: {}\n", period_label(result.period_days)));
    text.push_str(&format!("Generated: {}\n", result.generated_at));
    text.push_str(&format!(
        "Total Invocations: {}\n",
        result.total_invocations
    ));
    text.push_str(&format!("Unique Skills: {}\n\n", result.unique_skills));
    text.push_str("Usage by Skill:\n");
    text.push_str("───────────────────────────────────────────────────────────\n");
    for stats in &result.skills {
        text.push_str(&format!(
            "  {:40} {:>6} ({:>5.1}%)\n",
            stats.skill_name, stats.invocations, stats.percentage
        ));
    }
    text.push_str(&format!("\n{UNCOUNTED_NOTE}\n"));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_percentages_and_order() {
        let counts = vec![
            ("commit".to_string(), 50),
            ("review".to_string(), 30),
            ("deploy".to_string(), 20),
        ];

        let result = usage_report(&counts, 30, "t".into());

        assert_eq!(result.total_invocations, 100);
        assert_eq!(result.unique_skills, 3);
        assert_eq!(result.skills[0].skill_name, "commit");
        assert!((result.skills[0].percentage - 50.0).abs() < f64::EPSILON);
    }

    #[test]
    fn an_empty_report_has_no_division_by_zero() {
        let result = usage_report(&[], 7, "t".into());
        assert_eq!(result.total_invocations, 0);
        assert!(result.skills.is_empty());
    }

    /// The cache holds all-time counts, so the report must not present them
    /// as counts for the last N days.
    #[test]
    fn report_text_labels_counts_as_all_time_not_per_period() {
        let result = usage_report(&[("review".to_string(), 500)], 30, "t".into());

        let text = render_text(&result);

        assert!(!text.contains("Period: 30 days"), "{text}");
        assert!(
            text.contains("all-time counts, skills last used within 30 days"),
            "{text}"
        );
    }

    /// The analytics are keyed by skill name, so filtering them as paths
    /// under `--skill-dir` emptied every report.
    #[test]
    fn skill_dirs_narrow_the_report_to_the_skills_in_them() {
        let _g = skrills_test_utils::env_guard();
        let fixture = skrills_test_utils::TestFixture::new().expect("fixture");
        let _home = fixture.home_guard();
        let _dirs = skrills_test_utils::set_env_var("SKRILLS_SKILL_DIR", None);
        fixture
            .create_skill("Review", "# Review")
            .expect("create skill");
        let mut analytics = skrills_intelligence::UsageAnalytics::default();
        for name in ["review", "elsewhere"] {
            analytics.frequency.insert(name.to_string(), 1);
        }
        let cache = fixture.home_path().join(".skrills/analytics_cache.json");
        skrills_intelligence::save_analytics(&analytics, &cache).expect("save");
        let out = fixture.home_path().join("report.json");

        handle_skill_usage_report_command(
            0,
            OutputFormat::Json,
            Some(out.clone()),
            vec![fixture.claude_skills.clone()],
        )
        .expect("report");

        let report: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap();
        assert_eq!(report["unique_skills"], 1, "{report}");
        assert_eq!(report["skills"][0]["skill_name"], "review", "{report}");
    }

    #[test]
    fn a_skill_dir_that_does_not_exist_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("skils");

        let error = names_under(std::slice::from_ref(&missing)).unwrap_err();

        assert!(
            error.to_string().contains(missing.to_str().unwrap()),
            "{error}"
        );
    }
}
