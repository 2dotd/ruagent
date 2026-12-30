//! Port of docker-agent `pkg/telemetry/utils.go`, plus the log-sanitizing
//! helpers Go keeps in client.go (`sanitizeLogValue`/`sanitizeLogArgs`,
//! client.go:26/45) — the `sanitize_test.go` ledger targets them. Slice 2
//! wired the logger/constructor consumers (`client.rs`, `global.rs`);
//! slice 3 wired `struct_to_map`/`get_system_info` (`events.rs`/`http.rs`).
//! See docs/port/platform.md.

// `CommandInfo` still has no consumer (the command-parsing callers land
// with a later slice); the allow comes off then — same convention as
// hubauth's exchange.rs.
#![allow(dead_code)]

use std::env;

use anyhow::Context as _;
use serde::Serialize;
use serde_json::{Map, Value};

/// Go `getSystemInfo` (utils.go:15): collects system information for
/// events. Returns `(os_name, os_version, os_language)`; Go's os_version
/// is always `""`.
pub(crate) fn get_system_info() -> (String, String, String) {
    let os_info = goos().to_string();
    // Go: cmp.Or(os.Getenv("LANG"), "en-US") — first non-empty wins; an
    // unset or empty LANG falls back like Go's zero-value string.
    let os_lang = env::var("LANG")
        .ok()
        .filter(|lang| !lang.is_empty())
        .unwrap_or_else(|| "en-US".to_string());
    (os_info, String::new(), os_lang)
}

/// Go `runtime.GOOS` naming (Rust spells macOS "macos"); same mapping as
/// `crate::useragent::goos`.
fn goos() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// Go `GetTelemetryEnabled` (utils.go:21).
pub fn telemetry_enabled() -> bool {
    // Go: `flag.Lookup("test.v") != nil` — every `go test` binary registers
    // the testing flags, so telemetry never phones home from tests. Rust
    // has no runtime test detection; `cfg(test)` reproduces the bypass for
    // this crate's unit tests (the same package scope Go's check sees from
    // this package's tests). Deviation: downstream crates' test binaries
    // get the env logic, not the bypass — documented in
    // docs/port/platform.md.
    #[cfg(test)]
    {
        // Disable telemetry when running in tests to prevent HTTP calls.
        false
    }
    #[cfg(not(test))]
    {
        get_telemetry_enabled_from_env()
    }
}

/// Go `getTelemetryEnabledFromEnv` (utils.go:31): checks only the
/// environment variable, without the test-detection bypass. This allows
/// testing the env var logic.
pub(crate) fn get_telemetry_enabled_from_env() -> bool {
    // Go: os.Getenv("TELEMETRY_ENABLED") != "false" — only the exact
    // string "false" disables; unset/empty/anything else enables.
    env::var("TELEMETRY_ENABLED").unwrap_or_default() != "false"
}

/// Go `getUserUUID` (utils.go:42): returns the persistent UUID identifying
/// this installation, delegating to `ruagent_support::userid` (port of
/// `pkg/userid`). The same identifier appears as the `user_uuid` telemetry
/// property and as the `X-Cagent-Id` header on gateway-bound requests.
pub(crate) fn get_user_uuid() -> String {
    ruagent_support::userid::get()
}

/// Go `structToMap` (utils.go:48): converts a struct to a map using JSON
/// marshaling, so every field is handled and the json tags (including the
/// omitempty/skip rules) are respected.
///
/// Deviation: the workspace's serde_json runs with `preserve_order`, so
/// the result keeps field order; Go's `map[string]any` re-marshals with
/// sorted keys on the wire. Now observable on the wire (slice 3's send
/// path): the port's `properties` object keeps struct field order plus
/// appended tag/system keys — JSON object key order is semantically
/// irrelevant to the events API, and the ledger tests assert values, not
/// bytes.
pub(crate) fn struct_to_map<T: Serialize>(v: &T) -> anyhow::Result<Map<String, Value>> {
    let data = serde_json::to_value(v).context("failed to marshal struct")?;
    serde_json::from_value::<Map<String, Value>>(data).context("failed to unmarshal to map")
}

/// Go `CommandInfo` (utils.go:64): the parsed command information.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandInfo {
    pub action: String,
    pub args: Vec<String>,
    pub flags: Vec<String>,
}

/// Go `sanitizeLogValue` (client.go:26): replaces newline and
/// carriage-return characters in `s` to prevent log-injection when the
/// value is forwarded to a text-format sink.
pub(crate) fn sanitize_log_value(s: &str) -> String {
    // One pass over both chars is equivalent to Go's two consecutive
    // strings.ReplaceAll calls (single char → single char replacement).
    s.replace(['\n', '\r'], " ")
}

/// Go `sanitizeLogArgs` (client.go:45): sanitizes every element of the
/// args so that no user-controlled string value can reach a log sink
/// without crossing a `strings.ReplaceAll` barrier (the only transformation
/// CodeQL's go/log-injection query recognizes as a sanitizer).
///
/// Strategy — inverted passthrough so the catch-all sanitizes rather than
/// forwards:
///   - `Value::String` → sanitize directly
///   - numbers / bools → pass through as-is (preserves structured-log
///     typing for non-sensitive fields)
///   - everything else → render + sanitize. Go's default branch also
///     catches named string types (EventType), errors and `fmt.Stringer`s;
///     Rust callers render those to `Value::String` (serde/Display) before
///     they reach here, so the string branch covers them and this branch
///     is left for null/object/array values.
pub(crate) fn sanitize_log_args(args: Vec<Value>) -> Vec<Value> {
    if args.is_empty() {
        return args;
    }
    args.into_iter()
        .map(|value| match value {
            Value::String(s) => Value::String(sanitize_log_value(&s)),
            Value::Number(_) | Value::Bool(_) => value,
            // Rendered types (Go's default branch): cross the same
            // ReplaceAll barrier.
            other => Value::String(sanitize_log_value(&other.to_string())),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::types::{CommandEvent, EventType};
    use serde_json::json;

    // ---- sanitize_test.go (ported 1:1) ----

    /// Go `TestSanitizeLogValue`. Renamed from `sanitize_log_value`: an
    /// in-module test fn would shadow the fn it tests (hubauth precedent).
    #[test]
    fn sanitize_log_value_cases() {
        let cases = [
            ("clean string unchanged", "hello world", "hello world"),
            ("empty string unchanged", "", ""),
            ("LF replaced with space", "foo\nbar", "foo bar"),
            ("CR replaced with space", "foo\rbar", "foo bar"),
            ("CRLF both replaced", "foo\r\nbar", "foo  bar"),
            ("multiple newlines all replaced", "a\nb\nc", "a b c"),
            (
                "injection attempt neutralised",
                "ok\nlevel=ERROR fake=injection",
                "ok level=ERROR fake=injection",
            ),
        ];
        for (name, input, want) in cases {
            assert_eq!(want, sanitize_log_value(input), "{name}");
        }
    }

    /// Go `TestSanitizeLogArgs/"nil args returned unchanged"`. Rust's
    /// `Vec` cannot distinguish nil from empty (promptattach precedent), so
    /// this and the empty-slice subtest assert the same collapsed behaviour.
    #[test]
    fn sanitize_log_args_nil_unchanged() {
        let args: Vec<Value> = Vec::new();
        assert!(sanitize_log_args(args).is_empty());
    }

    /// Go `TestSanitizeLogArgs/"empty slice returned unchanged"`.
    #[test]
    fn sanitize_log_args_empty_unchanged() {
        assert_eq!(Vec::<Value>::new(), sanitize_log_args(Vec::new()));
    }

    /// Go `TestSanitizeLogArgs/"plain string values are sanitized"`.
    #[test]
    fn sanitize_log_args_plain_strings() {
        let args = vec![json!("key"), json!("val\nwith\nnewlines")];
        let got = sanitize_log_args(args);
        assert_eq!("key", got[0]);
        assert_eq!("val with newlines", got[1]);
    }

    /// Go `TestSanitizeLogArgs/"numeric and bool values pass through
    /// unchanged (preserve log typing)"`.
    // 3.14 is Go's test data (sanitize_test.go) — approximates PI, so the
    // lint fires; the literal stays 1:1 with the Go case.
    #[allow(clippy::approx_constant)]
    #[test]
    fn sanitize_log_args_numeric_and_bool_passthrough() {
        let args = vec![
            json!("count"),
            json!(42),
            json!("flag"),
            json!(true),
            json!("pi"),
            json!(3.14),
        ];
        let got = sanitize_log_args(args.clone());
        assert_eq!(args, got);
    }

    /// Go `TestSanitizeLogArgs/"named string types (EventType) are
    /// sanitised via default branch"`. Rust has no named string types on
    /// the `Value` boundary — serde renders `EventType` to `Value::String`,
    /// so the string branch sanitizes it identically (see the fn doc).
    #[test]
    fn sanitize_log_args_named_string_types() {
        let malicious = EventType("session\nfake=injection".to_string());
        let args = vec![json!("event"), serde_json::to_value(&malicious).unwrap()];
        let got = sanitize_log_args(args);
        assert_eq!("session fake=injection", got[1]);
    }

    /// Go `TestSanitizeLogArgs/"error values are sanitised via default
    /// branch"`.
    #[test]
    fn sanitize_log_args_errors() {
        let err = anyhow::anyhow!("boom\ninjected");
        let args = vec![json!("error"), Value::String(err.to_string())];
        let got = sanitize_log_args(args);
        assert_eq!("boom injected", got[1]);
    }

    /// Go `TestSanitizeLogArgs/"fmt.Stringer values with newlines are
    /// sanitised via default branch"`.
    #[test]
    fn sanitize_log_args_stringer_with_newlines() {
        struct StringerWithNewline {
            s: String,
        }
        impl std::fmt::Display for StringerWithNewline {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.s)
            }
        }

        let s = StringerWithNewline {
            s: "detail\r\nmore".to_string(),
        };
        let args = vec![json!("detail"), Value::String(s.to_string())];
        let got = sanitize_log_args(args);
        assert_eq!("detail  more", got[1]);
    }

    /// Go `TestSanitizeLogArgs/"mixed args: strings sanitized, numerics
    /// unchanged, named types sanitized"`.
    #[test]
    fn sanitize_log_args_mixed() {
        let args = vec![
            json!("event_type"),
            serde_json::to_value(EventType("cmd\ninjected".to_string())).unwrap(),
            json!("count"),
            json!(5),
            json!("session_id"),
            json!("abc\nxyz"),
        ];
        let got = sanitize_log_args(args);
        // event_type key (string): sanitized (no newlines → unchanged)
        assert_eq!("event_type", got[0]);
        // EventType value: sanitized
        assert_eq!("cmd injected", got[1]);
        // count key (string): unchanged
        assert_eq!("count", got[2]);
        // 5 (int): passthrough
        assert_eq!(json!(5), got[3]);
        // session_id key (string): unchanged
        assert_eq!("session_id", got[4]);
        // string value: sanitized
        assert_eq!("abc xyz", got[5]);
    }

    // ---- bonus: utils.go logic, ported early from telemetry_test.go
    // (slice 1 lands the files these test; the rest of telemetry_test.go
    // needs client.go/http.go and defers to slice 2) ----

    /// Go `TestGetTelemetryEnabled` (telemetry_test.go:167): under
    /// `cargo test`, telemetry is disabled even with TELEMETRY_ENABLED=true
    /// (the `cfg(test)` bypass standing in for Go's `flag.Lookup("test.v")`).
    /// Mutates the process-global env → holds the crate-wide test lock
    /// (lib.rs convention).
    #[test]
    fn telemetry_enabled_is_disabled_under_test() {
        let _lock = crate::test_lock::lock_blocking();
        let prev = env::var("TELEMETRY_ENABLED").ok();
        env::set_var("TELEMETRY_ENABLED", "true");

        assert!(
            !telemetry_enabled(),
            "telemetry must be disabled during tests even with TELEMETRY_ENABLED=true"
        );

        match prev {
            Some(v) => env::set_var("TELEMETRY_ENABLED", v),
            None => env::remove_var("TELEMETRY_ENABLED"),
        }
    }

    /// Go `TestGetTelemetryEnabledFromEnv` (telemetry_test.go:177): the
    /// env-var rows, bypassing the test detection (Go's reason for keeping
    /// `getTelemetryEnabledFromEnv` separate). Env mutation → crate lock.
    #[test]
    fn telemetry_enabled_from_env_rows() {
        let _lock = crate::test_lock::lock_blocking();
        let prev = env::var("TELEMETRY_ENABLED").ok();

        // Default (no env var) should be enabled.
        env::remove_var("TELEMETRY_ENABLED");
        assert!(
            get_telemetry_enabled_from_env(),
            "expected telemetry enabled by default"
        );

        for (value, want) in [
            ("", true),
            ("true", true),
            ("false", false),
            ("1", true),
            ("yes", true),
        ] {
            env::set_var("TELEMETRY_ENABLED", value);
            assert_eq!(
                want,
                get_telemetry_enabled_from_env(),
                "expected telemetry {want} when TELEMETRY_ENABLED={value:?}"
            );
        }

        match prev {
            Some(v) => env::set_var("TELEMETRY_ENABLED", v),
            None => env::remove_var("TELEMETRY_ENABLED"),
        }
    }

    /// Bonus: Go has no direct test for structToMap (it is exercised
    /// through the Track path in telemetry_test.go, slice 2); pin the
    /// round-trip and the omitempty translation.
    #[test]
    fn struct_to_map_round_trip() {
        let event = CommandEvent {
            action: "run".to_string(),
            args: Vec::new(),
            success: true,
            error: String::new(),
        };
        let map = struct_to_map(&event).unwrap();
        assert_eq!(json!("run"), map["action"]);
        assert_eq!(json!(true), map["success"]);
        // Go omitempty: empty args/error are dropped.
        assert!(map.get("args").is_none());
        assert!(map.get("error").is_none());
    }

    /// Bonus: system-info shape — os_version is always "", os_language
    /// falls back to "en-US" (Go cmp.Or), and os_name uses Go's GOOS
    /// naming.
    #[test]
    fn system_info_shape() {
        let (os_name, os_version, os_language) = get_system_info();
        assert_eq!("", os_version);
        assert!(
            ["darwin", "linux", "windows"].contains(&os_name.as_str()),
            "unexpected GOOS mapping: {os_name}"
        );
        assert!(!os_language.is_empty());
    }
}
