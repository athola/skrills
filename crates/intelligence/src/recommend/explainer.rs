//! Generate human-readable explanations for recommendations.

use super::RecommendationSignal;

/// Generate a human-readable explanation from recommendation signals.
pub fn generate_explanation(signals: &[RecommendationSignal]) -> String {
    if signals.is_empty() {
        return "Related skill".to_string();
    }

    let mut parts = Vec::new();

    for signal in signals {
        let part = match signal {
            RecommendationSignal::Dependency => "Required dependency".to_string(),
            RecommendationSignal::Dependent => "Used by your skills".to_string(),
            RecommendationSignal::Sibling => "Related via shared dependencies".to_string(),
            RecommendationSignal::ProjectMatch { matched } => {
                if matched.len() == 1 {
                    format!("Matches project technology: {}", matched[0])
                } else {
                    format!("Matches project technologies: {}", matched.join(", "))
                }
            }
            RecommendationSignal::RecentlyUsed { last_used } => format_recency(*last_used),
            RecommendationSignal::PromptMatch { keywords } => {
                if keywords.len() == 1 {
                    format!("Matches your query: \"{}\"", keywords[0])
                } else {
                    format!("Matches your query: {}", keywords.join(", "))
                }
            }
            RecommendationSignal::HighQuality { score } => {
                format!("High quality skill ({:.0}%)", score * 100.0)
            }
        };
        parts.push(part);
    }

    parts.join("; ")
}

/// Format recency as human-readable text.
fn format_recency(timestamp: u64) -> String {
    if timestamp == 0 {
        return "Previously used".to_string();
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // Claude's history records milliseconds. A value that far past now is
    // read as milliseconds rather than as "recent" forever.
    let timestamp = if timestamp > now.saturating_mul(100) {
        timestamp / 1000
    } else {
        timestamp
    };
    if now == 0 || timestamp > now {
        return "Recently used".to_string();
    }

    let age_seconds = now - timestamp;
    let age_minutes = age_seconds / 60;
    let age_hours = age_minutes / 60;
    let age_days = age_hours / 24;

    if age_days >= 730 {
        format!("Used {} years ago", age_days / 365)
    } else if age_days >= 365 {
        "Used a year ago".to_string()
    } else if age_days >= 60 {
        format!("Used {} months ago", age_days / 30)
    } else if age_days > 30 {
        "Used over a month ago".to_string()
    } else if age_days > 0 {
        if age_days == 1 {
            "Used yesterday".to_string()
        } else {
            format!("Used {} days ago", age_days)
        }
    } else if age_hours > 0 {
        if age_hours == 1 {
            "Used an hour ago".to_string()
        } else {
            format!("Used {} hours ago", age_hours)
        }
    } else if age_minutes > 0 {
        format!("Used {} minutes ago", age_minutes)
    } else {
        "Just used".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_signals() {
        assert_eq!(generate_explanation(&[]), "Related skill");
    }

    #[test]
    fn test_dependency_explanation() {
        let signals = vec![RecommendationSignal::Dependency];
        let explanation = generate_explanation(&signals);
        assert_eq!(explanation, "Required dependency");
    }

    #[test]
    fn test_multiple_signals() {
        let signals = vec![
            RecommendationSignal::Dependency,
            RecommendationSignal::HighQuality { score: 0.9 },
        ];
        let explanation = generate_explanation(&signals);
        assert!(explanation.contains("Required dependency"));
        assert!(explanation.contains("High quality skill (90%)"));
    }

    #[test]
    fn test_project_match_single() {
        let signals = vec![RecommendationSignal::ProjectMatch {
            matched: vec!["Rust".to_string()],
        }];
        let explanation = generate_explanation(&signals);
        assert_eq!(explanation, "Matches project technology: Rust");
    }

    #[test]
    fn test_project_match_multiple() {
        let signals = vec![RecommendationSignal::ProjectMatch {
            matched: vec!["Rust".to_string(), "Tokio".to_string()],
        }];
        let explanation = generate_explanation(&signals);
        assert_eq!(explanation, "Matches project technologies: Rust, Tokio");
    }

    #[test]
    fn test_format_recency_zero() {
        assert_eq!(format_recency(0), "Previously used");
    }

    /// IN-48: past a month the wording changes instead of repeating the
    /// days branch.
    #[test]
    fn format_recency_uses_months_for_old_usage() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let days_ago = |d: u64| format_recency(now - d * 86_400 - 60);
        assert_eq!(days_ago(10), "Used 10 days ago");
        assert_eq!(days_ago(45), "Used over a month ago");
        assert_eq!(days_ago(95), "Used 3 months ago");
    }

    #[test]
    fn format_recency_uses_years_for_very_old_usage() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(format_recency(now - 800 * 86_400), "Used 2 years ago");
    }

    #[test]
    fn format_recency_says_a_year_ago_from_365_to_729_days() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let days_ago = |d: u64| format_recency(now - d * 86_400 - 60);
        assert_eq!(days_ago(364), "Used 12 months ago");
        assert_eq!(days_ago(365), "Used a year ago");
        assert_eq!(days_ago(729), "Used a year ago");
    }

    #[test]
    fn format_recency_reads_millisecond_timestamps() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(
            format_recency((now - 10 * 86_400 - 60) * 1000),
            "Used 10 days ago"
        );
    }

    #[test]
    fn project_and_prompt_matches_read_differently() {
        let project = generate_explanation(&[RecommendationSignal::ProjectMatch {
            matched: vec!["Rust".into(), "Tokio".into()],
        }]);
        let prompt = generate_explanation(&[RecommendationSignal::PromptMatch {
            keywords: vec!["Rust".into(), "Tokio".into()],
        }]);
        assert_ne!(project, prompt);
    }
}
