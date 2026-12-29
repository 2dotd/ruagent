//! Port of `scripts/gotestreport/main_test.go`.

use super::*;
use pretty_assertions::assert_eq;

fn ev(action: &str, pkg: &str, test: &str, elapsed: f64, output: &str) -> String {
    serde_json::json!({"Action": action, "Package": pkg, "Test": test, "Elapsed": elapsed, "Output": output}).to_string()
}

fn lines(events: &[String]) -> String {
    events.join("\n") + "\n"
}

/// Runs `run` and returns (error, raw file, live, fallback summary).
fn run_input(input: &str, summary: Option<&Path>) -> (Result<()>, String, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("nested").join("go-test.json");
    let (mut live, mut fallback) = (Vec::new(), Vec::new());
    let err = run(
        &mut input.as_bytes(),
        &mut live,
        &mut fallback,
        &out,
        summary,
    );
    let raw = std::fs::read_to_string(&out).unwrap();
    (
        err,
        raw,
        String::from_utf8(live).unwrap(),
        String::from_utf8(fallback).unwrap(),
    )
}

fn is_tests_failed(r: &Result<()>) -> bool {
    r.as_ref()
        .err()
        .is_some_and(|e| e.to_string().lines().any(|l| l == ERR_TESTS_FAILED))
}

#[test]
fn run_buffers_interleaved_packages_and_preserves_failed_output() {
    let long = "x".repeat(128 * 1024) + "\n";
    let input = lines(&[
        ev("start", "example/alpha", "", 0.0, ""),
        ev("start", "example/beta", "", 0.0, ""),
        ev(
            "output",
            "example/alpha",
            "TestRoot",
            0.0,
            "=== RUN   TestRoot\n",
        ),
        ev(
            "output",
            "example/beta",
            "TestOK",
            0.0,
            "=== RUN   TestOK\n",
        ),
        ev(
            "output",
            "example/alpha",
            "TestRoot",
            0.0,
            "--- FAIL: TestRoot (0.01s)\n",
        ),
        ev(
            "output",
            "example/beta",
            "TestOK",
            0.0,
            "--- PASS: TestOK (0.01s)\n",
        ),
        ev(
            "output",
            "example/alpha",
            "TestRoot",
            0.0,
            "    root_test.go:12: details\n",
        ),
        ev("output", "example/beta", "", 0.0, "PASS\n"),
        ev("output", "example/alpha", "TestRoot", 0.0, &long),
        ev(
            "output",
            "example/beta",
            "",
            0.0,
            "ok  \texample/beta\t0.10s\n",
        ),
        ev("pass", "example/beta", "TestOK", 0.01, ""),
        ev("pass", "example/beta", "", 0.1, ""),
        ev(
            "output",
            "example/alpha",
            "TestPassing",
            0.0,
            "=== RUN   TestPassing\n",
        ),
        ev(
            "output",
            "example/alpha",
            "TestPassing",
            0.0,
            "passing output\n",
        ),
        ev(
            "output",
            "example/alpha",
            "TestPassing",
            0.0,
            "--- PASS: TestPassing (0.01s)\n",
        ),
        ev("pass", "example/alpha", "TestPassing", 0.01, ""),
        ev("fail", "example/alpha", "TestRoot", 0.01, ""),
        ev("output", "example/alpha", "", 0.0, "FAIL\n"),
        ev(
            "output",
            "example/alpha",
            "",
            0.0,
            "FAIL\texample/alpha\t1.25s\n",
        ),
        ev("fail", "example/alpha", "", 1.25, ""),
    ]);
    let (err, raw, live, summary) = run_input(&input, None);
    assert!(is_tests_failed(&err), "{err:?}");
    assert!(
        raw == input,
        "raw event file did not preserve the input verbatim"
    );
    let beta = "PASS\nok  \texample/beta\t0.10s\n";
    let alpha = format!("=== RUN   TestRoot\n--- FAIL: TestRoot (0.01s)\n    root_test.go:12: details\n{long}FAIL\nFAIL\texample/alpha\t1.25s\n");
    assert!(live == format!("{beta}{alpha}"));
    assert!(
        !live.contains("TestOK")
            && !live.contains("TestPassing")
            && !live.contains("passing output")
    );
    for want in [
        "Status: **failed**",
        "`example/alpha: TestRoot`",
        "1.25s",
        "`example/alpha`",
    ] {
        assert!(
            summary.contains(want),
            "summary missing {want:?}:\n{summary}"
        );
    }
}

#[test]
fn run_groups_interleaved_parallel_root_failures() {
    let p = "example/parallel";
    let input = lines(&[
        ev("start", p, "", 0.0, ""),
        ev("run", p, "TestFirst", 0.0, ""),
        ev("output", p, "TestFirst", 0.0, "=== RUN   TestFirst\n"),
        ev("output", p, "TestFirst", 0.0, "=== PAUSE TestFirst\n"),
        ev("pause", p, "TestFirst", 0.0, ""),
        ev("run", p, "TestSecond", 0.0, ""),
        ev("output", p, "TestSecond", 0.0, "=== RUN   TestSecond\n"),
        ev("output", p, "TestSecond", 0.0, "=== PAUSE TestSecond\n"),
        ev("pause", p, "TestSecond", 0.0, ""),
        ev("cont", p, "TestFirst", 0.0, ""),
        ev("output", p, "TestFirst", 0.0, "=== CONT  TestFirst\n"),
        ev("run", p, "TestFirst/child", 0.0, ""),
        ev(
            "output",
            p,
            "TestFirst/child",
            0.0,
            "=== RUN   TestFirst/child\n",
        ),
        ev("cont", p, "TestSecond", 0.0, ""),
        ev("output", p, "TestSecond", 0.0, "=== CONT  TestSecond\n"),
        ev("run", p, "TestSecond/child", 0.0, ""),
        ev(
            "output",
            p,
            "TestSecond/child",
            0.0,
            "=== RUN   TestSecond/child\n",
        ),
        ev(
            "output",
            p,
            "TestFirst/child",
            0.0,
            "    parallel_test.go:10: first diagnostic\n",
        ),
        ev(
            "output",
            p,
            "TestSecond/child",
            0.0,
            "    parallel_test.go:20: second diagnostic\n",
        ),
        ev(
            "output",
            p,
            "TestFirst",
            0.0,
            "--- FAIL: TestFirst (0.01s)\n",
        ),
        ev(
            "output",
            p,
            "TestFirst/child",
            0.0,
            "    --- FAIL: TestFirst/child (0.01s)\n",
        ),
        ev("fail", p, "TestFirst/child", 0.01, ""),
        ev("fail", p, "TestFirst", 0.01, ""),
        ev(
            "output",
            p,
            "TestSecond",
            0.0,
            "--- FAIL: TestSecond (0.02s)\n",
        ),
        ev(
            "output",
            p,
            "TestSecond/child",
            0.0,
            "    --- FAIL: TestSecond/child (0.02s)\n",
        ),
        ev("fail", p, "TestSecond/child", 0.02, ""),
        ev("fail", p, "TestSecond", 0.02, ""),
        ev("output", p, "", 0.0, "FAIL\n"),
        ev("output", p, "", 0.0, "FAIL\texample/parallel\t0.03s\n"),
        ev("fail", p, "", 0.03, ""),
    ]);
    let (err, raw, live, _) = run_input(&input, None);
    assert!(is_tests_failed(&err));
    assert_eq!(raw, input);
    let first = "=== RUN   TestFirst\n=== PAUSE TestFirst\n=== CONT  TestFirst\n=== RUN   TestFirst/child\n    parallel_test.go:10: first diagnostic\n--- FAIL: TestFirst (0.01s)\n    --- FAIL: TestFirst/child (0.01s)\n";
    let second = "=== RUN   TestSecond\n=== PAUSE TestSecond\n=== CONT  TestSecond\n=== RUN   TestSecond/child\n    parallel_test.go:20: second diagnostic\n--- FAIL: TestSecond (0.02s)\n    --- FAIL: TestSecond/child (0.02s)\n";
    assert_eq!(
        live,
        format!("{first}{second}FAIL\nFAIL\texample/parallel\t0.03s\n")
    );
}

#[test]
fn run_preserves_package_failure_without_test_failure() {
    let p = "example/timeout";
    let input = lines(&[
        ev("start", p, "", 0.0, ""),
        ev("run", p, "TestPassed", 0.0, ""),
        ev("output", p, "TestPassed", 0.0, "=== RUN   TestPassed\n"),
        ev("output", p, "TestPassed", 0.0, "passing output\n"),
        ev(
            "output",
            p,
            "TestPassed",
            0.0,
            "--- PASS: TestPassed (0.01s)\n",
        ),
        ev("pass", p, "TestPassed", 0.01, ""),
        ev("run", p, "TestSkipped", 0.0, ""),
        ev("output", p, "TestSkipped", 0.0, "=== RUN   TestSkipped\n"),
        ev(
            "output",
            p,
            "TestSkipped",
            0.0,
            "--- SKIP: TestSkipped (0.01s)\n",
        ),
        ev("skip", p, "TestSkipped", 0.01, ""),
        ev("run", p, "TestHung", 0.0, ""),
        ev("output", p, "TestHung", 0.0, "=== RUN   TestHung\n"),
        ev(
            "output",
            p,
            "TestHung",
            0.0,
            "panic: test timed out after 10m0s\n",
        ),
        ev("output", p, "TestHung", 0.0, "goroutine 7 [running]:\n"),
        ev("output", p, "", 0.0, "FAIL\texample/timeout\t600.00s\n"),
        ev("fail", p, "", 600.0, ""),
    ]);
    let (err, raw, live, _) = run_input(&input, None);
    assert!(is_tests_failed(&err));
    assert_eq!(raw, input);
    assert_eq!(
        live,
        "=== RUN   TestHung\npanic: test timed out after 10m0s\ngoroutine 7 [running]:\nFAIL\texample/timeout\t600.00s\n"
    );
}

#[test]
fn run_preserves_background_panic_without_test_failure() {
    let p = "example/panic";
    let input = lines(&[
        ev("start", p, "", 0.0, ""),
        ev("run", p, "TestReturns", 0.0, ""),
        ev("output", p, "TestReturns", 0.0, "=== RUN   TestReturns\n"),
        ev("output", p, "TestReturns", 0.0, "panic: background boom\n"),
        ev(
            "output",
            p,
            "TestReturns",
            0.0,
            "created by example/panic.TestReturns\n",
        ),
        ev("output", p, "", 0.0, "FAIL\n"),
        ev("fail", p, "", 0.03, ""),
    ]);
    let (err, _, live, _) = run_input(&input, None);
    assert!(is_tests_failed(&err));
    assert_eq!(live, "=== RUN   TestReturns\npanic: background boom\ncreated by example/panic.TestReturns\nFAIL\n");
}

#[test]
fn run_flushes_truncated_packages_at_eof() {
    let input = [
        ev("start", "example/zeta", "", 0.0, ""),
        ev(
            "output",
            "example/zeta",
            "TestPending",
            0.0,
            "=== RUN   TestPending\n",
        ),
        ev(
            "output",
            "example/zeta",
            "TestPending",
            0.0,
            "pending diagnostic\n",
        ),
        ev("start", "example/alpha", "", 0.0, ""),
        ev(
            "output",
            "example/alpha",
            "TestFailed",
            0.0,
            "=== RUN   TestFailed\n",
        ),
        ev(
            "output",
            "example/alpha",
            "TestFailed",
            0.0,
            "--- FAIL: TestFailed (0.01s)\n",
        ),
        ev(
            "output",
            "example/alpha",
            "TestFailed",
            0.0,
            "    failed_test.go:12: details\n",
        ),
        ev("fail", "example/alpha", "TestFailed", 0.01, ""),
    ]
    .join("\n");
    let (err, raw, live, summary) = run_input(&input, None);
    assert!(
        is_tests_failed(&err),
        "want tests failed for a truncated stream"
    );
    assert_eq!(
        raw, input,
        "raw event file did not preserve the unterminated input verbatim"
    );
    assert_eq!(
        live,
        "=== RUN   TestFailed\n--- FAIL: TestFailed (0.01s)\n    failed_test.go:12: details\n=== RUN   TestPending\npending diagnostic\n"
    );
    assert!(summary.contains("Status: **failed**"));
}

#[test]
fn run_writes_step_summary_and_returns_parse_errors() {
    let input = lines(&[
        ev("pass", "example/ok", "TestOK", 0.25, "ok output\n"),
        ev("output", "example/ok", "", 0.0, "ok  \texample/ok\t0.25s\n"),
        ev("pass", "example/ok", "", 0.25, ""),
        "not-json".into(),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let summary_path = dir.path().join("summary.md");
    let (err, _, live, fallback) = run_input(&input, Some(&summary_path));
    let err = err.unwrap_err().to_string();
    assert!(err.contains("decode event on line 4"), "{err}");
    assert_eq!(fallback, "");
    let summary = std::fs::read_to_string(&summary_path).unwrap();
    assert!(
        summary.contains("Status: **passed; 1 malformed event(s)**"),
        "{summary}"
    );
    assert_eq!(live, "ok  \texample/ok\t0.25s\nnot-json\n");
}

#[test]
fn report_includes_only_terminal_timings_and_sorts_them() {
    let mut r = Report::default();
    r.add(&TestEvent {
        action: "run".into(),
        package: "example/run".into(),
        test: "TestRunning".into(),
        elapsed: 99.0,
        ..Default::default()
    });
    for i in 0..REPORT_LIMIT + 2 {
        r.add(&TestEvent {
            action: "pass".into(),
            package: "example/tests".into(),
            test: format!("Test{i:02}"),
            elapsed: (i + 1) as f64,
            ..Default::default()
        });
    }
    r.add(&TestEvent {
        action: "skip".into(),
        package: "example/pkg".into(),
        elapsed: 2.0,
        ..Default::default()
    });
    let mut out = Vec::new();
    write_summary(&r, None, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(
        !text.contains("TestRunning") && !text.contains("Test00") && !text.contains("Test01"),
        "{text}"
    );
    let (a, b) = (text.find("Test11").unwrap(), text.find("Test10").unwrap());
    assert!(
        a < b,
        "tests are not sorted from slowest to fastest:\n{text}"
    );
    assert!(text.contains("`example/pkg`"));
}

struct Failing;
impl Write for Failing {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("write failed"))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn process_reports_write_failure() {
    let input = ev("pass", "example/ok", "", 1.0, "") + "\n";
    let (_, err) = process(&mut input.as_bytes(), &mut Failing, &mut Vec::new());
    assert!(err.unwrap().to_string().contains("write raw event stream"));
}

#[test]
fn process_reports_live_output_write_failure() {
    let cases = [
        (
            "package terminal",
            lines(&[
                ev(
                    "output",
                    "example/fail",
                    "TestRoot",
                    0.0,
                    "--- FAIL: TestRoot (0.01s)\n",
                ),
                ev("fail", "example/fail", "TestRoot", 0.01, ""),
                ev("fail", "example/fail", "", 0.01, ""),
            ]),
        ),
        (
            "end of stream",
            lines(&[ev(
                "output",
                "example/truncated",
                "TestRoot",
                0.0,
                "--- FAIL: TestRoot (0.01s)\n",
            )]),
        ),
    ];
    for (name, input) in cases {
        let (_, err) = process(&mut input.as_bytes(), &mut Vec::new(), &mut Failing);
        assert!(
            err.is_some_and(|e| e.to_string().contains("write live test output")),
            "{name}"
        );
    }
}

#[test]
fn pipe_in_names_is_escaped() {
    let mut r = Report::default();
    r.add(&TestEvent {
        action: "pass".into(),
        package: "p".into(),
        test: "T|x".into(),
        elapsed: 1.0,
        ..Default::default()
    });
    let mut out = Vec::new();
    write_summary(&r, None, &mut out).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("`p: T\\|x`"));
}
