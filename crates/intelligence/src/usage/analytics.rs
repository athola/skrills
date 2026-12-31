//! Build usage analytics from skill usage events.

use super::{SkillUsageEvent, TimeRange, UsageAnalytics};
use std::collections::{HashMap, HashSet};

/// The key a skill is counted under, whatever form an event names it in.
///
/// Session logs name one skill as a `skill://` URI, a path to its SKILL.md, a
/// `plugin:name` reference or a bare name, so analytics and the lookups made
/// against them both reduce it to the skill's directory name. Skills that
/// share a name in different roots are counted together.
pub(crate) fn skill_key(skill: &str) -> &str {
    let trimmed = skill.trim_end_matches(['/', '\\']);
    let trimmed = trimmed
        .strip_suffix("SKILL.md")
        .map_or(trimmed, |t| t.trim_end_matches(['/', '\\']));
    let last = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let key = last.rsplit(':').next().unwrap_or(last);
    if key.is_empty() {
        skill
    } else {
        key
    }
}

/// Build usage analytics from a collection of skill usage events.
pub fn build_analytics(events: Vec<SkillUsageEvent>) -> UsageAnalytics {
    if events.is_empty() {
        return UsageAnalytics::default();
    }

    let mut frequency: HashMap<String, u64> = HashMap::new();
    let mut recency: HashMap<String, u64> = HashMap::new();
    let mut sessions: HashSet<&str> = HashSet::new();

    // Track time range
    let mut min_ts = u64::MAX;
    let mut max_ts = 0u64;

    for event in &events {
        let key = skill_key(&event.skill_path).to_string();

        // Update frequency
        *frequency.entry(key.clone()).or_insert(0) += 1;

        // Update recency (keep latest timestamp)
        let entry = recency.entry(key).or_insert(0);
        if event.timestamp > *entry {
            *entry = event.timestamp;
        }

        sessions.insert(&event.session_id);

        // Update time range
        if event.timestamp > 0 {
            min_ts = min_ts.min(event.timestamp);
            max_ts = max_ts.max(event.timestamp);
        }
    }

    let time_range = if min_ts < u64::MAX && max_ts > 0 {
        Some(TimeRange {
            start: min_ts,
            end: max_ts,
        })
    } else {
        None
    };

    UsageAnalytics {
        frequency,
        recency,
        sessions_analyzed: sessions.len(),
        time_range,
    }
}

/// e-folding time, in days, of every recency signal.
const RECENCY_DECAY_DAYS: f64 = 30.0;

/// Fraction of a recency signal left `now - last_used` seconds after use:
/// 1.0 when just used, about 0.37 after 30 days (a half-life of ~20.8 days).
/// Unknown times (0) score 0.
pub(crate) fn recency_decay(last_used: u64, now: u64) -> f64 {
    if last_used == 0 || now == 0 {
        return 0.0;
    }
    let age_days = now.saturating_sub(last_used) as f64 / 86_400.0;
    (-age_days / RECENCY_DECAY_DAYS).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_empty_analytics() {
        let analytics = build_analytics(vec![]);
        assert!(analytics.frequency.is_empty());
        assert_eq!(analytics.sessions_analyzed, 0);
    }

    #[test]
    fn test_build_frequency() {
        let events = vec![
            SkillUsageEvent {
                timestamp: 1000,
                skill_path: "skill-a".to_string(),
                session_id: "s1".to_string(),
            },
            SkillUsageEvent {
                timestamp: 2000,
                skill_path: "skill-a".to_string(),
                session_id: "s1".to_string(),
            },
            SkillUsageEvent {
                timestamp: 3000,
                skill_path: "skill-b".to_string(),
                session_id: "s1".to_string(),
            },
        ];

        let analytics = build_analytics(events);
        assert_eq!(analytics.frequency.get("skill-a"), Some(&2));
        assert_eq!(analytics.frequency.get("skill-b"), Some(&1));
    }

    fn event(skill: &str) -> SkillUsageEvent {
        SkillUsageEvent {
            timestamp: 1000,
            skill_path: skill.to_string(),
            session_id: "s1".to_string(),
        }
    }

    #[test]
    fn build_analytics_keys_a_skill_by_name_whatever_form_the_event_names_it() {
        let analytics = build_analytics(vec![
            event("skill://skrills/codex/foo/SKILL.md"),
            event("/home/u/.codex/skills/foo/SKILL.md"),
            event("plugin:foo"),
            event("foo"),
        ]);
        assert_eq!(analytics.frequency.len(), 1, "{:?}", analytics.frequency);
        assert_eq!(analytics.frequency.get("foo"), Some(&4));
    }
}
