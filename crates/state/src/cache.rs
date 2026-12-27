//! Age display for cached answers.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Human-readable age string from a unix timestamp.
pub fn human_age(cached_at_unix: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();

    let age_secs = now.saturating_sub(cached_at_unix);
    let minutes = age_secs / 60;
    let hours = age_secs / 3600;
    let days = age_secs / 86400;

    if age_secs < 60 {
        "just now".to_string()
    } else if minutes < 60 {
        format!(
            "{} minute{} ago",
            minutes,
            if minutes == 1 { "" } else { "s" }
        )
    } else if hours < 24 {
        format!("{} hour{} ago", hours, if hours == 1 { "" } else { "s" })
    } else {
        format!("{} day{} ago", days, if days == 1 { "" } else { "s" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_age_just_now() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(human_age(now), "just now");
    }

    #[test]
    fn human_age_minutes() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(human_age(now - 300), "5 minutes ago");
        assert_eq!(human_age(now - 60), "1 minute ago");
    }

    #[test]
    fn human_age_hours() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(human_age(now - 3600), "1 hour ago");
        assert_eq!(human_age(now - 7200), "2 hours ago");
    }

    #[test]
    fn human_age_days() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(human_age(now - 86400), "1 day ago");
        assert_eq!(human_age(now - 259200), "3 days ago");
    }
}
