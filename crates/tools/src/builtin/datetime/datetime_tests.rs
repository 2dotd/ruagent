//! Port of `pkg/tools/builtin/datetime/datetime_test.go` and
//! `local_native_test.go`. `local_js_test.go` (2, `//go:build js`) is not
//! ported: there is no browser build of this crate.

use std::sync::atomic::{AtomicUsize, Ordering};

use ruagent_core::tools::{FunctionCall, NoopRuntime, ToolCall};

use super::*;

const GO_RFC3339: &str = "2006-01-02T15:04:05Z07:00";
const GO_RFC3339_NANO: &str = "2006-01-02T15:04:05.999999999Z07:00";

fn fixed_now(nanos: i32) -> Timestamp {
    jiff::civil::date(2026, 10, 7)
        .at(23, 4, 5, nanos)
        .to_zoned_datetime(TimeZone::UTC)
        .unwrap()
        .timestamp()
}

fn args(format: &str, timezone: &str) -> Args {
    Args {
        format: format.into(),
        timezone: timezone.into(),
    }
}

// Go TestGetDatetimeFormats (10 subcases).
#[test]
fn get_datetime_formats() {
    let now = fixed_now(123_456_789);
    let ts = DatetimeToolSet::with_clock(Arc::new(move || now));
    for (name, a, want) in [
        ("date", args("2006-01-02", "UTC"), "2026-10-07"),
        ("time", args("15:04:05", "UTC"), "23:04:05"),
        ("datetime", args(GO_RFC3339, "UTC"), "2026-10-07T23:04:05Z"),
        (
            "nanoseconds",
            args(GO_RFC3339_NANO, "UTC"),
            "2026-10-07T23:04:05.123456789Z",
        ),
        (
            "long date",
            args("Monday, January 2, 2006", "UTC"),
            "Wednesday, October 7, 2026",
        ),
        ("12 hour time", args("3:04 PM", "UTC"), "11:04 PM"),
        (
            "daylight saving time",
            args(GO_RFC3339, "America/New_York"),
            "2026-10-07T19:04:05-04:00",
        ),
        (
            "next day",
            args(GO_RFC3339, "Asia/Tokyo"),
            "2026-10-08T08:04:05+09:00",
        ),
        (
            "fractional offset",
            args(GO_RFC3339, "Asia/Kathmandu"),
            "2026-10-08T04:49:05+05:45",
        ),
        (
            "preserve whitespace",
            args(" 2006-01-02\n", "UTC"),
            " 2026-10-07\n",
        ),
    ] {
        let r = ts.get(&a);
        assert!(!r.is_error, "{name}: {}", r.output);
        assert_eq!(r.output, want, "{name}");
    }
}

// Go TestGetDatetimeInvalidArguments (6 subcases).
#[test]
fn get_datetime_invalid_arguments() {
    let ts = DatetimeToolSet::new();
    for (name, a, want) in [
        ("missing format", Args::default(), "format is required"),
        ("blank format", args(" \t\n", ""), "format is required"),
        (
            "invalid timezone",
            args(GO_RFC3339, "Not/A_Zone"),
            r#"invalid timezone "Not/A_Zone""#,
        ),
        (
            "traversal",
            args(GO_RFC3339, "../etc/passwd"),
            "invalid timezone",
        ),
        (
            "absolute path",
            args(GO_RFC3339, "/etc/passwd"),
            "invalid timezone",
        ),
        ("null byte", args(GO_RFC3339, "UTC\0"), "invalid timezone"),
    ] {
        let r = ts.get(&a);
        assert!(r.is_error, "{name}");
        assert!(r.output.contains(want), "{name}: {}", r.output);
    }
}

// Go TestGetDatetimeReadsClockOnEachCall.
#[test]
fn get_datetime_reads_clock_on_each_call() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let ts = DatetimeToolSet::with_clock(Arc::new(move || {
        let n = c.fetch_add(1, Ordering::SeqCst) as i64;
        fixed_now(0)
            .checked_add(jiff::SignedDuration::from_hours(n))
            .unwrap()
    }));
    for hour in [23, 0] {
        let r = ts.get(&args(GO_RFC3339_NANO, "UTC"));
        assert!(!r.is_error);
        assert!(
            r.output.contains(&format!("T{hour:02}:04:05Z")),
            "{}",
            r.output
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

// Go TestDatetimeToolDefinitionAndHandler.
#[tokio::test]
async fn tool_definition_and_handler() {
    let ts = DatetimeToolSet::create().unwrap();
    let list = ts.tools(&Context::background()).await.unwrap();
    assert_eq!(list.len(), 1);
    let tool = &list[0];
    assert_eq!(tool.name, TOOL_NAME_GET_DATETIME);
    assert_eq!(tool.category, "datetime");
    assert_eq!(tool.annotations.read_only_hint, Some(true));
    assert!(tool.allow_repeated_calls);
    assert_ne!(tool.annotations.idempotent_hint, Some(true));
    let as_toolset: Arc<dyn ToolSet> = ts.clone();
    assert!(!crate::capabilities::get_instructions(&as_toolset).is_empty());

    assert_eq!(tool.parameters["type"], "object");
    assert_eq!(tool.parameters["required"], json!(["format"]));
    assert!(tool.parameters["properties"].get("format").is_some());
    assert!(tool.parameters["properties"].get("timezone").is_some());
    assert_eq!(tool.output_schema["type"], "string");

    let handler = tool.handler.clone().unwrap();
    let call = |args: &str| ToolCall {
        function: FunctionCall {
            name: TOOL_NAME_GET_DATETIME.into(),
            arguments: args.into(),
        },
        ..Default::default()
    };
    let ctx = Context::background();
    let r = handler
        .call(
            &ctx,
            &call(r#"{"format":"2006-01-02","timezone":"UTC"}"#),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert!(!r.is_error);
    assert!(
        regex::Regex::new(r"^\d{4}-\d{2}-\d{2}$")
            .unwrap()
            .is_match(&r.output),
        "{}",
        r.output
    );

    let r = handler.call(&ctx, &call("{}"), &NoopRuntime).await.unwrap();
    assert!(r.is_error);

    assert!(handler
        .call(&ctx, &call(r#"{"format":{}}"#), &NoopRuntime)
        .await
        .is_err());
}

// Go TestGetDatetimeLocalTimezone (local_native_test.go): "" and "Local"
// both render in the host zone.
#[test]
fn get_datetime_local_timezone() {
    let now = fixed_now(0);
    let ts = DatetimeToolSet::with_clock(Arc::new(move || now));
    let want = chrono::DateTime::from_timestamp(now.as_second(), 0)
        .unwrap()
        .with_timezone(&chrono::Local)
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    for tz in ["", "Local"] {
        let r = ts.get(&args(GO_RFC3339, tz));
        assert!(!r.is_error);
        assert_eq!(r.output, want);
    }
}
