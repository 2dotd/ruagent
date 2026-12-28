//! Port of `pkg/tools/builtin/scheduler/schedule_test.go`.

use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use ruagent_config::GoDuration;

use super::super::test_now;
use super::*;

fn utc(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, hh, mm, ss).unwrap()
}

/// Go `TestParseWhen`.
#[test]
fn test_parse_when() {
    let now = test_now();

    // (name, when, want_next, want_interval, want_err)
    type Row = (
        &'static str,
        &'static str,
        Option<DateTime<Utc>>,
        Option<GoDuration>,
        bool,
    );
    let rows: Vec<Row> = vec![
        (
            "delay",
            "in:10m",
            Some(test_now() + chrono::Duration::minutes(10)),
            None,
            false,
        ),
        (
            "at rfc3339",
            "at:2026-07-13T15:00:00Z",
            Some(utc(2026, 7, 13, 15, 0, 0)),
            None,
            false,
        ),
        (
            "every",
            "every:1h",
            Some(test_now() + chrono::Duration::hours(1)),
            Some(GoDuration::from_std(Duration::from_secs(3600))),
            false,
        ),
        (
            "minutely",
            "minutely",
            Some(test_now() + chrono::Duration::minutes(1)),
            Some(GoDuration::from_std(Duration::from_secs(60))),
            false,
        ),
        (
            "hourly",
            "hourly",
            Some(test_now() + chrono::Duration::hours(1)),
            Some(GoDuration::from_std(Duration::from_secs(3600))),
            false,
        ),
        (
            "daily",
            "daily",
            Some(test_now() + chrono::Duration::hours(24)),
            Some(GoDuration::from_std(Duration::from_secs(86_400))),
            false,
        ),
        (
            "weekly",
            "weekly",
            Some(test_now() + chrono::Duration::hours(7 * 24)),
            Some(GoDuration::from_std(Duration::from_secs(7 * 86_400))),
            false,
        ),
        (
            "whitespace and case",
            "  Hourly  ",
            Some(test_now() + chrono::Duration::hours(1)),
            Some(GoDuration::from_std(Duration::from_secs(3600))),
            false,
        ),
        ("empty", "", None, None, true),
        ("garbage", "sometimes", None, None, true),
        ("at in past", "at:2020-01-01T00:00:00Z", None, None, true),
        ("every zero", "every:0s", None, None, true),
        ("every negative", "every:-5m", None, None, true),
        ("every below floor", "every:100ms", None, None, true),
        ("every just below floor", "every:59s", None, None, true),
        (
            "every at floor",
            "every:1m",
            Some(test_now() + chrono::Duration::minutes(1)),
            Some(GoDuration::from_std(Duration::from_secs(60))),
            false,
        ),
        (
            "short one-shot allowed",
            "in:1s",
            Some(test_now() + chrono::Duration::seconds(1)),
            None,
            false,
        ),
        ("in bad duration", "in:abc", None, None, true),
    ];

    for (name, when, want_next, want_interval, want_err) in rows {
        let got = parse_when(when, now);
        if want_err {
            assert!(got.is_err(), "{name}: expected an error");
            continue;
        }
        let (next, interval) = got.unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(Some(next), want_next, "{name}");
        // Go returns a zero duration for one-shot schedules; `None` means the
        // same thing here.
        if let Some(want) = want_interval {
            assert_eq!(interval, want, "{name}");
        } else {
            assert_eq!(interval.nanos(), 0, "{name}");
        }
    }
}

/// Edge cases Go does not cover: the `at:` branch is case-insensitive on the
/// prefix, and the RFC3339 parse keeps the input's offset.
#[test]
fn parse_when_prefix_is_case_insensitive_and_offsets_are_honoured() {
    let now = test_now();
    let (next, interval) = parse_when("IN:30m", now).unwrap();
    assert_eq!(next, test_now() + chrono::Duration::minutes(30));
    assert_eq!(interval.nanos(), 0);

    let (next, _) = parse_when("AT:2026-07-13T17:00:00+02:00", now).unwrap();
    assert_eq!(
        next,
        utc(2026, 7, 13, 15, 0, 0),
        "offset is normalised to UTC"
    );

    let (next, _) = parse_when("Every:90s", now).unwrap();
    assert_eq!(next, test_now() + chrono::Duration::seconds(90));

    assert!(parse_when("at:", now).is_err(), "empty RFC3339 payload");
    assert!(parse_when("in:", now).is_err(), "empty duration");
    assert!(parse_when("every:", now).is_err(), "empty duration");
}

/// Go does not test the exact error text; the port keeps it stable because the
/// tool surfaces it to the model.
#[test]
fn parse_when_error_text_matches_go() {
    let now = test_now();
    assert_eq!(
        parse_when("", now).unwrap_err().to_string(),
        "empty schedule spec"
    );
    assert_eq!(
        parse_when("sometimes", now).unwrap_err().to_string(),
        "unrecognized schedule \"sometimes\": use in:<dur>, at:<RFC3339>, every:<dur>, or minutely/hourly/daily/weekly"
    );
    assert_eq!(
        parse_when("in:abc", now).unwrap_err().to_string(),
        "invalid delay in \"in:abc\": time: invalid duration \"abc\""
    );
    assert_eq!(
        parse_when("in:0s", now).unwrap_err().to_string(),
        "delay must be positive in \"in:0s\""
    );
    assert_eq!(
        parse_when("every:30s", now).unwrap_err().to_string(),
        "recurring interval must be at least 1m0s in \"every:30s\""
    );
    assert_eq!(
        parse_when("at:2020-01-01T00:00:00Z", now)
            .unwrap_err()
            .to_string(),
        "scheduled time 2020-01-01T00:00:00Z is not in the future"
    );
    assert!(parse_when("at:not-a-time", now)
        .unwrap_err()
        .to_string()
        .starts_with("invalid RFC3339 time in \"at:not-a-time\":"));
}
