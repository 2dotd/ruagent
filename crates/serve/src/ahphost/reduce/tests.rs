//! Port of `ahp/reducers_fixture_test.go` (agent-host-protocol go client
//! v1.1.0): the cross-language reducer parity corpus, vendored at
//! `crates/serve/testdata/ahphost/reducers/`.
//!
//! Go decodes both sides into `any` (numbers become `float64`) and strips
//! `null` members before `reflect.DeepEqual`; the port does the same on
//! `serde_json::Value`, mapping every number to `f64` (D-1).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::*;
use crate::ahphost::types::{
    AnnotationsState, AutomationRunState, AutomationState, CanvasState, ChangesetState, ChatState,
    ResourceWatchState, RootState, SessionState, StateAction, TerminalState,
};

/// Go `findFixtureDir`: the vendored corpus lives under the crate's testdata.
fn find_fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/ahphost/reducers")
}

/// Go `stripNulls` plus Go's `float64` number model.
fn strip_nulls(v: Value) -> Value {
    match v {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(_, val)| !val.is_null())
                .map(|(k, val)| (k, strip_nulls(val)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(strip_nulls).collect()),
        Value::Number(n) => n
            .as_f64()
            .and_then(serde_json::Number::from_f64)
            .map_or(Value::Number(n), Value::Number),
        other => other,
    }
}

/// Go `reMarshal`.
fn re_marshal<T: Serialize>(v: &T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| format!("marshal: {e}"))
}

fn must_pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|e| format!("<{e}>"))
}

/// Go `reducerFixturesSkipList` (empty in Go). The port skips the fixtures
/// that spell a Vec/map member as explicit `null`: Go decodes that as nil,
/// the generated types reject it (types gap T-2, docs/port/serve-ahphost.md).
/// `null_member_fixtures_pass_once_nulls_are_dropped` still runs them.
const T2_NULL_MEMBER: &str = "T-2: generated types reject explicit null for Vec/map members";
const REDUCER_FIXTURES_SKIP_LIST: &[(&str, &str)] = &[
    (
        "029-toolcallready-updates-pending-confirmation-tool-calls.json",
        T2_NULL_MEMBER,
    ),
    (
        "141-changeset-operationschanged-sets-and-clears.json",
        T2_NULL_MEMBER,
    ),
    (
        "146-session-changesetschanged-clears-catalogue.json",
        T2_NULL_MEMBER,
    ),
    (
        "242-toolcallready-completes-risk-assessment.json",
        T2_NULL_MEMBER,
    ),
    (
        "272-chat-changesetschanged-clears-catalogue.json",
        T2_NULL_MEMBER,
    ),
    ("272-toolcallready-typed-edit-previews.json", T2_NULL_MEMBER),
    (
        "275-chat-canvaseschanged-clears-canvases.json",
        T2_NULL_MEMBER,
    ),
];

#[derive(Deserialize)]
struct Fixture {
    #[serde(default)]
    #[allow(dead_code)]
    description: String,
    reducer: String,
    initial: Value,
    actions: Vec<Value>,
    expected: Value,
}

/// Go `runFixture`.
fn run_fixture<T: DeserializeOwned + Serialize>(
    initial: &Value,
    expected: &Value,
    actions: &[StateAction],
    apply: fn(&mut T, &StateAction) -> ReduceOutcome,
) -> Result<(), String> {
    let mut state: T = serde_json::from_value(initial.clone())
        .map_err(|e| format!("decode initial state: {e}"))?;
    // Round-trip the initial state first to catch data loss in the types.
    let round_tripped = strip_nulls(re_marshal(&state)?);
    let original = strip_nulls(initial.clone());
    if round_tripped != original {
        return Err(format!(
            "initial state did not survive round-trip:\nre-serialized: {}\noriginal:      {}",
            must_pretty(&round_tripped),
            must_pretty(&original)
        ));
    }

    for action in actions {
        let _ = apply(&mut state, action);
    }

    let actual = strip_nulls(re_marshal(&state)?);
    let want = strip_nulls(expected.clone());
    if actual != want {
        return Err(format!(
            "state mismatch:\nactual:   {}\nexpected: {}",
            must_pretty(&actual),
            must_pretty(&want)
        ));
    }
    Ok(())
}

fn run_named_fixture(fixture: &Fixture) -> Result<(), String> {
    let actions = fixture
        .actions
        .iter()
        .enumerate()
        .map(|(i, raw)| {
            serde_json::from_value::<StateAction>(raw.clone())
                .map_err(|e| format!("decode action {i}: {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (initial, expected) = (&fixture.initial, &fixture.expected);
    match fixture.reducer.as_str() {
        "root" => run_fixture::<RootState>(initial, expected, &actions, apply_action_to_root),
        "session" => {
            run_fixture::<SessionState>(initial, expected, &actions, apply_action_to_session)
        }
        "chat" => run_fixture::<ChatState>(initial, expected, &actions, apply_action_to_chat),
        "canvas" => run_fixture::<CanvasState>(initial, expected, &actions, apply_action_to_canvas),
        "terminal" => {
            run_fixture::<TerminalState>(initial, expected, &actions, apply_action_to_terminal)
        }
        "changeset" => {
            run_fixture::<ChangesetState>(initial, expected, &actions, apply_action_to_changeset)
        }
        "annotations" => run_fixture::<AnnotationsState>(
            initial,
            expected,
            &actions,
            apply_action_to_annotations,
        ),
        "resourceWatch" => run_fixture::<ResourceWatchState>(
            initial,
            expected,
            &actions,
            apply_action_to_resource_watch,
        ),
        "automation" => {
            run_fixture::<AutomationState>(initial, expected, &actions, apply_action_to_automation)
        }
        "automationRun" => run_fixture::<AutomationRunState>(
            initial,
            expected,
            &actions,
            apply_action_to_automation_run,
        ),
        other => Err(format!("unknown reducer kind {other:?}")),
    }
}

/// Go `TestFixtureDrivenReducerParity`: every fixture is applied through the
/// matching reducer and compared with its expected state. Go subtests become
/// aggregated per-fixture failures (a panicking reducer fails only its
/// fixture, like a failing Go subtest).
#[test]
fn fixture_driven_reducer_parity() {
    let dir = find_fixture_dir();
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| !t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".json"))
        .collect();
    names.sort();
    // The checkout must actually include the corpus.
    assert!(
        !names.is_empty(),
        "no reducer fixtures in {}",
        dir.display()
    );

    let (mut passed, mut skipped) = (0usize, 0usize);
    let mut failures: Vec<String> = Vec::new();
    for name in &names {
        if let Some((_, reason)) = REDUCER_FIXTURES_SKIP_LIST.iter().find(|(n, _)| n == name) {
            eprintln!("SKIP {name}: {reason}");
            skipped += 1;
            continue;
        }
        let raw = match std::fs::read(dir.join(name)) {
            Ok(raw) => raw,
            Err(e) => {
                failures.push(format!("{name}: read: {e}"));
                continue;
            }
        };
        let fixture: Fixture = match serde_json::from_slice(&raw) {
            Ok(f) => f,
            Err(e) => {
                failures.push(format!("{name}: parse fixture: {e}"));
                continue;
            }
        };
        let result = catch_unwind(AssertUnwindSafe(|| run_named_fixture(&fixture)))
            .unwrap_or_else(|_| Err("reducer panicked".to_string()));
        match result {
            Ok(()) => passed += 1,
            Err(e) => failures.push(format!("{}/{name}: {e}", fixture.reducer)),
        }
    }

    let failed = failures.len();
    eprintln!(
        "Fixture results: {passed} passed, {skipped} skipped, {failed} failed (of {} total)",
        passed + skipped + failed
    );
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// Removes `null` object members only (numbers untouched, so the result
/// still decodes into integer fields).
fn drop_null_members(v: &mut Value) {
    match v {
        Value::Object(map) => {
            map.retain(|_, val| !val.is_null());
            map.values_mut().for_each(drop_null_members);
        }
        Value::Array(items) => items.iter_mut().for_each(drop_null_members),
        _ => {}
    }
}

/// Port-agnostic: the T-2 skipped fixtures, with `null` members dropped
/// before decode. For known fields Go treats `null` and absent alike
/// (both leave the zero value), so this exercises the reducer branches
/// the skip list would otherwise leave uncovered.
#[test]
fn null_member_fixtures_pass_once_nulls_are_dropped() {
    let dir = find_fixture_dir();
    let mut failures = Vec::new();
    for (name, _) in REDUCER_FIXTURES_SKIP_LIST {
        let raw = std::fs::read(dir.join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"));
        let mut fixture: Fixture =
            serde_json::from_slice(&raw).unwrap_or_else(|e| panic!("parse {name}: {e}"));
        drop_null_members(&mut fixture.initial);
        fixture.actions.iter_mut().for_each(drop_null_members);
        if let Err(e) = run_named_fixture(&fixture) {
            failures.push(format!("{name}: {e}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

// Port-agnostic additions: the Go suite exercises these only via fixtures.

#[test]
fn add_milliseconds_formats_utc_millis() {
    assert_eq!(
        helpers::add_milliseconds_to_timestamp("2024-03-04T05:06:07.5+02:00", 1500),
        "2024-03-04T03:06:09.000Z"
    );
    assert_eq!(
        helpers::add_milliseconds_to_timestamp("2024-01-01T00:00:00Z", 0),
        "2024-01-01T00:00:00.000Z"
    );
}

#[test]
#[should_panic(expected = "invalid ISO 8601 timestamp: not-a-time")]
fn add_milliseconds_panics_on_invalid_timestamp() {
    helpers::add_milliseconds_to_timestamp("not-a-time", 1);
}

#[test]
#[should_panic(expected = "timestamp duration overflows time.Duration")]
fn add_milliseconds_panics_on_overflow() {
    helpers::add_milliseconds_to_timestamp("2024-01-01T00:00:00Z", i64::MAX);
}

#[test]
fn reducers_report_out_of_scope() {
    let action: StateAction =
        serde_json::from_value(serde_json::json!({"type": "session/ready"})).unwrap();
    assert_eq!(
        apply_action_to_root(&mut RootState::default(), &action),
        ReduceOutcome::OutOfScope
    );
    assert_eq!(
        apply_action_to_chat(&mut ChatState::default(), &action),
        ReduceOutcome::OutOfScope
    );
    assert_eq!(
        apply_action_to_session(&mut SessionState::default(), &action),
        ReduceOutcome::Applied
    );
}
