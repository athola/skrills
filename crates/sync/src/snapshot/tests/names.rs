//! Snapshot directory names and how they read back.

use super::*;

#[test]
fn name_round_trips_through_format_and_parse() {
    assert_eq!(format_name(at(SAMPLE)), "20261113T142530Z");
    assert_eq!(parse_name("20261113T142530Z"), Some(at(SAMPLE)));
    assert_eq!(parse_name("20261113T142530Z-2"), Some(at(SAMPLE)));
}

#[test]
fn leap_day_is_formatted_and_parsed() {
    let leap = 1_709_210_096; // 2024-02-29 12:34:56 UTC
    assert_eq!(format_name(at(leap)), "20240229T123456Z");
    assert_eq!(parse_name("20240229T123456Z"), Some(at(leap)));
}

#[test]
fn display_time_is_human_readable_utc() {
    assert_eq!(display_time(at(SAMPLE)), "2026-11-13 14:25:30 UTC");
}

#[test]
fn parse_rejects_names_that_are_not_snapshots() {
    for name in [
        "",
        "latest",
        "20261113T142530",
        "20261113 142530Z",
        "20261113T142530Zjunk",
        "20261113T142530Z-",
        "20261113T142530Z-x",
        "2026111xT142530Z",
        "20261313T142530Z",
        "20261100T142530Z",
        "20261113T242530Z",
        "20261113T146030Z",
        "20261113T142560Z",
    ] {
        assert_eq!(parse_name(name), None, "{name:?} should not parse");
    }
}

#[test]
fn parse_rejects_signs_that_integer_parsing_would_accept() {
    assert_eq!(parse_name("+0261113T142530Z"), None);
}
