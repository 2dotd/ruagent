//! Port of `pkg/tools/builtin/backgroundjobs/backgroundjobs_test.go`.
//!
//! `shutdown_windows_test.go` has no counterpart: the Windows job-object
//! lifecycle it exercises (`LiveWindowsChild`) is not ported.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ruagent_core::context::Context;
use ruagent_core::tools::{Capability, NoopRuntime, Tool, ToolCall, ToolRuntime, ToolSet as _};
use ruagent_core::{Error, Result};
use serde_json::Value;
use tempfile::TempDir;

use super::*;
use ruagent_config::latest::Toolset;

/// Go `newTestTool`. The temp dir stays alive for the test.
fn new_test_tool() -> (Arc<ToolSet>, TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    (ToolSet::new(Vec::new(), dir.path()), dir)
}

/// The single job the tests just started.
fn only_job(toolset: &ToolSet) -> Arc<BackgroundJob> {
    let jobs = toolset.jobs.lock().unwrap().clone();
    assert_eq!(jobs.len(), 1, "expected exactly one job");
    jobs[0].clone()
}

fn only_job_id(toolset: &ToolSet) -> String {
    only_job(toolset).id.clone()
}

async fn run(toolset: &ToolSet, cmd: &str) -> ToolCallResult {
    toolset
        .run_background_job(
            &Context::background(),
            RunBackgroundJobArgs {
                cmd: cmd.into(),
                cwd: String::new(),
            }
            .into(),
            &NoopRuntime,
        )
        .await
        .expect("run_background_job returns a result")
}

/// Go `require.Eventually` on the captured output.
async fn eventually_output(job: &BackgroundJob, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if job.output().contains(needle) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "job output never contained {needle:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn find_tool<'a>(tools: &'a [Tool], name: &str) -> &'a Tool {
    tools
        .iter()
        .find(|tool| tool.name == name)
        .unwrap_or_else(|| panic!("tool {name:?} not found"))
}

// Go `recallRuntime`: a runtime that only recalls, into a one-slot channel.
struct RecallRuntime {
    recalls: tokio::sync::mpsc::Sender<String>,
    me: Weak<Self>,
}

impl RecallRuntime {
    fn new() -> (Arc<Self>, tokio::sync::mpsc::Receiver<String>) {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let rt = Arc::new_cyclic(|me| Self {
            recalls: tx,
            me: me.clone(),
        });
        (rt, rx)
    }
}

#[async_trait]
impl ToolRuntime for RecallRuntime {
    async fn recall(&self, _: &Context, message: &str) -> Result<()> {
        self.recalls
            .send(message.to_string())
            .await
            .map_err(|_| Error::Other(anyhow::anyhow!("recall channel closed")))
    }

    fn supports(&self, capability: Capability) -> bool {
        capability == Capability::Recall
    }

    fn shared(&self) -> Option<Arc<dyn ToolRuntime>> {
        self.me.upgrade().map(|me| me as Arc<dyn ToolRuntime>)
    }
}

// pkg/safety duplicates the tool name to classify background commands
// without importing this package; a rename must update both.
#[test]
fn tool_name_matches_safety_package() {
    assert_eq!(
        TOOL_NAME_RUN_BACKGROUND_JOB,
        crate::support::safety::BACKGROUND_JOB_TOOL_NAME
    );
}

// Port of TestRunBackgroundJobArgs_UnmarshalJSON_AcceptsCmdAndCommand.
#[test]
fn run_background_job_args_unmarshal_json_accepts_cmd_and_command() {
    let via_cmd: RunBackgroundJobArgs =
        serde_json::from_str(r#"{"cmd":"sleep 1","cwd":"/tmp"}"#).unwrap();
    assert_eq!(via_cmd.cmd, "sleep 1");
    assert_eq!(via_cmd.cwd, "/tmp");

    let via_command: RunBackgroundJobArgs =
        serde_json::from_str(r#"{"command":"sleep 1"}"#).unwrap();
    assert_eq!(via_command.cmd, "sleep 1");

    let blank_cmd: RunBackgroundJobArgs =
        serde_json::from_str(r#"{"cmd":"   ","command":"sleep 1"}"#).unwrap();
    assert_eq!(blank_cmd.cmd, "sleep 1");

    // Mixed-case keys must not override the exact key the runtime
    // classified (encoding/json struct decoding would let them).
    for input in [
        r#"{"cmd":"git status","CMD":"rm -rf /tmp/x"}"#,
        r#"{"command":"git status","Command":"rm -rf /tmp/x"}"#,
    ] {
        let plain: RunBackgroundJobArgs = serde_json::from_str(input).unwrap();
        let recall: RunBackgroundJobRecallArgs = serde_json::from_str(input).unwrap();

        let fields: HashMap<String, Value> = serde_json::from_str(input).unwrap();
        let classified = crate::support::safety::command_arg(Some(&fields)).unwrap();
        assert_eq!(classified, "git status");
        assert_eq!(plain.cmd, classified, "{input}");
        assert_eq!(recall.cmd, classified, "{input}");
    }
}

// Port of TestRunBackgroundJobRecallArgs_UnmarshalJSON_AcceptsRecall.
#[test]
fn run_background_job_recall_args_unmarshal_json_accepts_recall() {
    let with_recall: RunBackgroundJobRecallArgs =
        serde_json::from_str(r#"{"command":"sleep 1","cwd":"/tmp","recall":true}"#).unwrap();
    assert_eq!(with_recall.cmd, "sleep 1");
    assert_eq!(with_recall.cwd, "/tmp");
    assert!(with_recall.recall);

    // Go: a non-string cwd / non-bool recall fail the unmarshal.
    assert!(serde_json::from_str::<RunBackgroundJobRecallArgs>(r#"{"cmd":"x","cwd":5}"#).is_err());
    assert!(
        serde_json::from_str::<RunBackgroundJobRecallArgs>(r#"{"cmd":"x","recall":"yes"}"#)
            .is_err()
    );
    // The non-recall args type has no `recall` field, so Go ignores the key.
    let plain: RunBackgroundJobArgs =
        serde_json::from_str(r#"{"cmd":"x","recall":"yes"}"#).unwrap();
    assert_eq!(plain.cmd, "x");
    assert_eq!(
        plain,
        RunBackgroundJobArgs {
            cmd: "x".into(),
            cwd: String::new()
        }
    );

    // Edge: Go's unmarshal of `null` is a no-op, so the args stay zero and the
    // handler takes its "missing cmd" path; a non-object is a decode error.
    assert_eq!(
        serde_json::from_str::<RunBackgroundJobArgs>("null").unwrap(),
        RunBackgroundJobArgs::default()
    );
    assert_eq!(
        serde_json::from_str::<RunBackgroundJobRecallArgs>("null").unwrap(),
        RunBackgroundJobRecallArgs::default()
    );
    assert!(serde_json::from_str::<RunBackgroundJobArgs>(r#""echo x""#).is_err());
    assert!(serde_json::from_str::<RunBackgroundJobArgs>(r#"[{"cmd":"x"}]"#).is_err());
}

// Port of TestBackgroundJobsTool_OutputSchema.
#[tokio::test]
async fn background_jobs_tool_output_schema() {
    let (toolset, _dir) = new_test_tool();
    let tools = toolset.tools(&Context::background()).await.unwrap();
    assert!(!tools.is_empty());
    for tool in &tools {
        assert!(!tool.output_schema.is_null(), "{}", tool.name);
    }
}

// Port of TestBackgroundJobsTool_ParametersAreObjects.
#[tokio::test]
async fn background_jobs_tool_parameters_are_objects() {
    let (toolset, _dir) = new_test_tool();
    let tools = toolset.tools(&Context::background()).await.unwrap();
    assert!(!tools.is_empty());
    assert_eq!(tools.len(), 5);
    for tool in &tools {
        assert_eq!(tool.parameters["type"], "object", "{}", tool.name);
        assert_eq!(tool.category, "background_jobs", "{}", tool.name);
        assert!(tool.add_description_parameter, "{}", tool.name);
        assert!(!tool.annotations.title.is_empty(), "{}", tool.name);
    }
    // Go annotations (backgroundjobs.go:611-641): list/view/wait read-only,
    // run/stop not.
    for name in [
        TOOL_NAME_LIST_BACKGROUND_JOBS,
        TOOL_NAME_VIEW_BACKGROUND_JOB,
        TOOL_NAME_WAIT_BACKGROUND_JOB,
    ] {
        assert_eq!(
            find_tool(&tools, name).annotations.read_only_hint,
            Some(true),
            "{name}"
        );
    }
    for name in [TOOL_NAME_RUN_BACKGROUND_JOB, TOOL_NAME_STOP_BACKGROUND_JOB] {
        assert_eq!(
            find_tool(&tools, name).annotations.read_only_hint,
            None,
            "{name}"
        );
    }
}

// Port of TestBackgroundJobsTool_WaitBackgroundJob_Completed.
#[tokio::test]
async fn wait_background_job_completed() {
    let (toolset, dir) = new_test_tool();
    toolset.start(&Context::background()).await.unwrap();

    run(&toolset, "echo hello").await;
    let job_id = only_job_id(&toolset);

    let result = toolset
        .wait_background_job(
            &Context::background(),
            &WaitBackgroundJobArgs { job_id, timeout: 0 },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("completed"), "{}", result.output);
    assert!(result.output.contains("Exit Code: 0"), "{}", result.output);
    assert!(result.output.contains("hello"), "{}", result.output);
    drop(dir);
}

// Port of TestBackgroundJobsTool_WaitBackgroundJob_FailedExit.
#[tokio::test]
async fn wait_background_job_failed_exit() {
    let (toolset, dir) = new_test_tool();
    toolset.start(&Context::background()).await.unwrap();

    run(&toolset, "exit 3").await;
    let job_id = only_job_id(&toolset);

    let result = toolset
        .wait_background_job(
            &Context::background(),
            &WaitBackgroundJobArgs { job_id, timeout: 0 },
        )
        .await;
    assert!(result.output.contains("failed"), "{}", result.output);
    assert!(result.output.contains("Exit Code: 3"), "{}", result.output);
    drop(dir);
}

// Port of TestBackgroundJobsTool_WaitBackgroundJob_AlreadyCompleted.
#[tokio::test]
async fn wait_background_job_already_completed() {
    let (toolset, dir) = new_test_tool();
    toolset.start(&Context::background()).await.unwrap();

    run(&toolset, "echo done").await;
    let job_id = only_job_id(&toolset);

    let result1 = toolset
        .wait_background_job(
            &Context::background(),
            &WaitBackgroundJobArgs {
                job_id: job_id.clone(),
                timeout: 0,
            },
        )
        .await;
    assert!(result1.output.contains("completed"), "{}", result1.output);

    let result2 = toolset
        .wait_background_job(
            &Context::background(),
            &WaitBackgroundJobArgs { job_id, timeout: 0 },
        )
        .await;
    assert!(result2.output.contains("completed"), "{}", result2.output);
    assert!(
        result2.output.contains("Exit Code: 0"),
        "{}",
        result2.output
    );
    drop(dir);
}

// Port of TestBackgroundJobsTool_WaitBackgroundJob_UnknownID.
#[tokio::test]
async fn wait_background_job_unknown_id() {
    let (toolset, _dir) = new_test_tool();

    let result = toolset
        .wait_background_job(
            &Context::background(),
            &WaitBackgroundJobArgs {
                job_id: "job_does_not_exist".into(),
                timeout: 0,
            },
        )
        .await;
    assert!(result.is_error);
    assert!(result.output.contains("Job not found"), "{}", result.output);
}

// Port of TestBackgroundJobsTool_WaitBackgroundJob_Timeout.
#[tokio::test]
async fn wait_background_job_timeout() {
    let (toolset, _dir) = new_test_tool();
    toolset.start(&Context::background()).await.unwrap();

    run(&toolset, "sleep 30").await;
    let job_id = only_job_id(&toolset);

    let started = Instant::now();
    let result = toolset
        .wait_background_job(
            &Context::background(),
            &WaitBackgroundJobArgs {
                job_id: job_id.clone(),
                timeout: 1,
            },
        )
        .await;
    let elapsed = started.elapsed();

    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("Timed out"), "{}", result.output);
    assert!(result.output.contains("still running"), "{}", result.output);
    assert!(
        result.output.contains("Timed out after 1s waiting for job"),
        "{}",
        result.output
    );
    assert!(elapsed < Duration::from_secs(5), "elapsed {elapsed:?}");
    toolset.stop(&Context::background()).await.unwrap();
    assert_eq!(
        only_job(&toolset).status.load(Ordering::SeqCst),
        STATUS_STOPPED
    );
}

// Port of TestBackgroundJobsTool_WaitBackgroundJob_ContextCancelled.
#[tokio::test]
async fn wait_background_job_context_cancelled() {
    let (toolset, _dir) = new_test_tool();
    toolset.start(&Context::background()).await.unwrap();

    run(&toolset, "sleep 30").await;
    let job_id = only_job_id(&toolset);

    let ctx = Context::background();
    ctx.cancel.cancel();

    let result = toolset
        .wait_background_job(
            &ctx,
            &WaitBackgroundJobArgs {
                job_id,
                timeout: 60,
            },
        )
        .await;
    assert!(result.is_error);
    assert!(result.output.contains("cancelled"), "{}", result.output);
    toolset.stop(&Context::background()).await.unwrap();
}

// Port of TestBackgroundJobsTool_WaitBackgroundJob_Stopped.
#[tokio::test]
async fn wait_background_job_stopped() {
    let (toolset, _dir) = new_test_tool();
    toolset.start(&Context::background()).await.unwrap();

    run(&toolset, "sleep 30").await;
    let job_id = only_job_id(&toolset);

    let stopper = toolset.clone();
    let stop_job_id = job_id.clone();
    tokio::spawn(async move {
        let _ = stopper
            .stop_job(&StopBackgroundJobArgs {
                job_id: stop_job_id,
            })
            .await;
    });

    let result = toolset
        .wait_background_job(
            &Context::background(),
            &WaitBackgroundJobArgs {
                job_id: job_id.clone(),
                timeout: 10,
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert!(result.output.contains("stopped"), "{}", result.output);
    assert!(
        !result.output.contains("Exit Code:"),
        "stopped jobs should not show an exit code: {}",
        result.output
    );
    assert!(
        result
            .output
            .starts_with(&format!("Job {job_id} stopped.\n\n")),
        "{}",
        result.output
    );
}

// Port of TestBackgroundJobsTool_StopEscalatesWhenSIGTERMIgnored.
#[tokio::test]
async fn stop_escalates_when_sigterm_ignored() {
    let (toolset, _dir) = new_test_tool();
    run(
        &toolset,
        r#"trap '' TERM; echo ready; while :; do sleep 1; done"#,
    )
    .await;
    let job = only_job(&toolset);
    eventually_output(&job, "ready").await;

    let started = Instant::now();
    let result = toolset
        .stop_job(&StopBackgroundJobArgs {
            job_id: job.id.clone(),
        })
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "stop took {:?}",
        started.elapsed()
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(1), job.exit_signalled.cancelled())
            .await
            .is_ok(),
        "process survived stop escalation"
    );
    assert_eq!(job.status.load(Ordering::SeqCst), STATUS_STOPPED);

    let result = toolset
        .stop_job(&StopBackgroundJobArgs {
            job_id: job.id.clone(),
        })
        .await;
    assert!(result.is_error, "{}", result.output);
    assert!(result.output.contains("not running"), "{}", result.output);
}

// Port of TestBackgroundJobsTool_StopWaitsForRealExit.
#[tokio::test]
async fn stop_waits_for_real_exit() {
    let (toolset, _dir) = new_test_tool();
    run(
        &toolset,
        r#"trap 'sleep 0.1; exit 0' TERM; echo ready; while :; do sleep 1; done"#,
    )
    .await;
    let job = only_job(&toolset);
    eventually_output(&job, "ready").await;

    let result = toolset
        .stop_job(&StopBackgroundJobArgs {
            job_id: job.id.clone(),
        })
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert!(
        job.exit_signalled.is_cancelled(),
        "stop returned before the command exited"
    );
    assert_eq!(job.status.load(Ordering::SeqCst), STATUS_STOPPED);
}

// Port of TestBackgroundJobsTool_RunBackgroundJob.
#[tokio::test]
async fn run_background_job() {
    let (toolset, _dir) = new_test_tool();
    toolset.start(&Context::background()).await.unwrap();

    let result = run(&toolset, "echo test").await;
    assert!(
        result.output.contains("Background job started with ID:"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("\nCommand: echo test\n"),
        "{}",
        result.output
    );
    assert!(
        result.output.ends_with("\nWorking directory: "),
        "{}",
        result.output
    );
    let job = only_job(&toolset);
    assert_eq!(job.cmd, "echo test");
    assert!(job.id.starts_with("job_"), "{}", job.id);
    // Every job id is unique within the toolset.
    run(&toolset, "echo again").await;
    let ids: Vec<String> = toolset
        .jobs
        .lock()
        .unwrap()
        .iter()
        .map(|j| j.id.clone())
        .collect();
    assert_ne!(ids[0], ids[1]);
}

// Port of TestBackgroundJobsTool_RunBackgroundJobRecall.
#[tokio::test]
async fn run_background_job_recall() {
    let (toolset, _dir) = new_test_tool();
    toolset.set_recall(true);
    toolset.start(&Context::background()).await.unwrap();

    let (rt, mut recalls) = RecallRuntime::new();
    let result = toolset
        .run_background_job(
            &Context::background(),
            RunBackgroundJobRecallArgs {
                cmd: "echo recall-output".into(),
                cwd: String::new(),
                recall: true,
            }
            .into(),
            rt.as_ref(),
        )
        .await
        .unwrap();
    assert!(
        result.output.contains("Recall: requested"),
        "{}",
        result.output
    );

    let msg = tokio::time::timeout(Duration::from_secs(5), recalls.recv())
        .await
        .expect("timed out waiting for background job recall")
        .expect("recall channel open");
    assert!(msg.contains("Background job"), "{msg}");
    assert!(msg.contains("finished with status completed"), "{msg}");
    assert!(msg.contains("recall-output"), "{msg}");
    assert!(!msg.contains('\u{FFFD}'), "{msg}");
}

// Port of TestBackgroundJobsTool_RunBackgroundJobRecallRequiresConfig.
#[tokio::test]
async fn run_background_job_recall_requires_config() {
    let (toolset, _dir) = new_test_tool();
    let (rt, _rx) = RecallRuntime::new();

    let result = toolset
        .run_background_job(
            &Context::background(),
            RunBackgroundJobRecallArgs {
                cmd: "echo test".into(),
                cwd: String::new(),
                recall: true,
            }
            .into(),
            rt.as_ref(),
        )
        .await
        .unwrap();
    assert!(result.is_error, "{}", result.output);
    assert!(result.output.contains("recall"), "{}", result.output);
    assert!(result.output.contains("not enabled"), "{}", result.output);
    assert_eq!(toolset.jobs.lock().unwrap().len(), 0);
}

// Port of TestBackgroundJobsTool_RunBackgroundJobRecallRequiresCallback.
#[tokio::test]
async fn run_background_job_recall_requires_callback() {
    let (toolset, _dir) = new_test_tool();
    toolset.set_recall(true);

    let result = toolset
        .run_background_job(
            &Context::background(),
            RunBackgroundJobRecallArgs {
                cmd: "echo test".into(),
                cwd: String::new(),
                recall: true,
            }
            .into(),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert!(result.is_error, "{}", result.output);
    assert!(
        result.output.contains("does not support recall"),
        "{}",
        result.output
    );
    assert_eq!(toolset.jobs.lock().unwrap().len(), 0);
}

// Port of TestCreateToolSetEnablesRecall.
#[tokio::test]
async fn create_tool_set_enables_recall() {
    let dir = tempfile::tempdir().unwrap();
    let toolset = Toolset {
        r#type: "background_jobs".into(),
        recall: Some(true),
        ..Default::default()
    };
    let created = ToolSet::create(
        &Context::background(),
        &toolset,
        dir.path().to_str().unwrap(),
        &ruagent_platform::environment::OsEnvProvider,
    )
    .await
    .unwrap();
    assert!(created.recall());

    // Toolset env entries ride along with the host env; the recall flag
    // off keeps the plain schema.
    let off = Toolset {
        r#type: "background_jobs".into(),
        env: std::collections::BTreeMap::from([("BG_JOB_PROBE".to_string(), "1".to_string())]),
        ..Default::default()
    };
    let created = ToolSet::create(
        &Context::background(),
        &off,
        dir.path().to_str().unwrap(),
        &ruagent_platform::environment::OsEnvProvider,
    )
    .await
    .unwrap();
    assert!(!created.recall());
    assert!(created.env.iter().any(|kv| kv == "BG_JOB_PROBE=1"));
    let tools = created.tools(&Context::background()).await.unwrap();
    assert!(
        find_tool(&tools, TOOL_NAME_RUN_BACKGROUND_JOB).parameters["properties"]
            .get("recall")
            .is_none()
    );
    let result = created
        .run_background_job(
            &Context::background(),
            RunBackgroundJobArgs {
                cmd: "echo $BG_JOB_PROBE".into(),
                cwd: String::new(),
            }
            .into(),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{}", result.output);
    let job = only_job(&created);
    toolset_wait_done(&job).await;
    assert_eq!(job.output(), "1\n");
}

async fn toolset_wait_done(job: &Arc<BackgroundJob>) {
    tokio::time::timeout(Duration::from_secs(5), job.exit_signalled.cancelled())
        .await
        .expect("job finishes");
}

// Port of TestBackgroundJobsTool_RunBackgroundJobSchemaRecall.
#[tokio::test]
async fn run_background_job_schema_recall() {
    let (without_recall, _d1) = new_test_tool();
    let without_tools = without_recall.tools(&Context::background()).await.unwrap();
    let without_schema = &find_tool(&without_tools, TOOL_NAME_RUN_BACKGROUND_JOB).parameters;
    let without_props = without_schema["properties"]
        .as_object()
        .expect("properties object");
    assert!(!without_props.contains_key("recall"));

    let (with_recall, _d2) = new_test_tool();
    with_recall.set_recall(true);
    let with_tools = with_recall.tools(&Context::background()).await.unwrap();
    let with_schema = &find_tool(&with_tools, TOOL_NAME_RUN_BACKGROUND_JOB).parameters;
    let with_props = with_schema["properties"]
        .as_object()
        .expect("properties object");
    assert!(with_props.contains_key("recall"));
    assert_eq!(with_props["recall"]["type"], "boolean");
    assert_eq!(with_schema["required"], json!(["cmd"]));
    // The description advertises recall too.
    assert!(find_tool(&with_tools, TOOL_NAME_RUN_BACKGROUND_JOB)
        .description
        .contains("Set recall=true"));
    assert!(!find_tool(&without_tools, TOOL_NAME_RUN_BACKGROUND_JOB)
        .description
        .contains("Set recall=true"));
}

// Port of TestBackgroundJobsTool_ListBackgroundJobs.
#[tokio::test]
async fn list_background_jobs() {
    let (toolset, _dir) = new_test_tool();
    toolset.start(&Context::background()).await.unwrap();

    let result = toolset.list_background_jobs();
    assert!(
        result.output.contains("No background jobs found."),
        "{}",
        result.output
    );

    run(&toolset, "echo test").await;
    toolset_wait_done(&only_job(&toolset)).await;

    let list_result = toolset.list_background_jobs();
    assert!(
        list_result.output.contains("Background Jobs:"),
        "{}",
        list_result.output
    );
    assert!(
        list_result.output.contains("ID: job_"),
        "{}",
        list_result.output
    );
    assert!(
        list_result.output.contains("  Command: echo test\n"),
        "{}",
        list_result.output
    );
    assert!(
        list_result.output.contains("  Status: completed\n"),
        "{}",
        list_result.output
    );
    assert!(
        list_result.output.contains("  Exit Code: 0\n"),
        "{}",
        list_result.output
    );
    assert!(
        list_result.output.contains("  Runtime: "),
        "{}",
        list_result.output
    );
}

// Port of TestBackgroundJobsTool_Instructions.
#[test]
fn instructions() {
    let (toolset, _dir) = new_test_tool();
    let instructions = toolset.instructions();
    assert!(instructions.contains("Background Job Tools"));
    assert!(instructions.contains("run_background_job"));
    assert!(instructions.contains("wait_background_job"));
    assert!(!instructions.contains("recall"));

    let (recall_toolset, _d) = new_test_tool();
    recall_toolset.set_recall(true);
    assert!(recall_toolset
        .instructions()
        .contains(r#"set "recall": true"#));
}

// Port of TestResolveWorkDir.
#[test]
fn resolve_work_dir() {
    let working_dir = tempfile::tempdir().unwrap();
    let absolute = tempfile::tempdir().unwrap();
    let toolset = ToolSet::new(Vec::new(), working_dir.path());
    let working_dir_path = working_dir.path();
    let tests = [
        (
            "empty defaults to workingDir",
            "",
            working_dir_path.to_path_buf(),
        ),
        (
            "dot defaults to workingDir",
            ".",
            working_dir_path.to_path_buf(),
        ),
        (
            "absolute path unchanged",
            absolute.path().to_str().unwrap(),
            absolute.path().to_path_buf(),
        ),
        (
            "relative path joined with workingDir",
            "src/pkg",
            working_dir_path.join("src").join("pkg"),
        ),
        (
            "relative with dot prefix",
            "./subdir",
            working_dir_path.join("subdir"),
        ),
        (
            "relative with parent traversal",
            "../sibling",
            working_dir_path.parent().unwrap().join("sibling"),
        ),
    ];
    for (name, cwd, expected) in tests {
        assert_eq!(toolset.resolve_work_dir(cwd), expected, "{name}");
    }
    // Absolute results even for a relative working dir (Go: filepath.Clean
    // keeps it relative only when it was relative).
    let relative = ToolSet::new(Vec::new(), "rel");
    assert_eq!(relative.resolve_work_dir("sub"), Path::new("rel/sub"));
    assert_eq!(relative.resolve_work_dir(".."), Path::new("."));
}

// Regression test for a backgroundjobs hang caused by backgrounded
// grandchildren: `sleep 10 &` leaves the sleep holding the pipes; the
// monitor must still finish right after the shell exit + wait delay.
#[tokio::test]
async fn backgrounded_child_does_not_block_return() {
    let (toolset, _dir) = new_test_tool();

    let started = Instant::now();
    let result = toolset
        .run_background_job(
            &Context::background(),
            RunBackgroundJobArgs {
                cmd: "sleep 30 &".into(),
                cwd: String::new(),
            }
            .into(),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{}", result.output);

    let job = only_job(&toolset);
    tokio::time::timeout(Duration::from_secs(10), job.exit_signalled.cancelled())
        .await
        .expect("monitor finishes without waiting for the grandchild");

    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "background job monitor must complete promptly when the command daemonizes a child; elapsed={elapsed:?}"
    );

    let list_result = toolset.list_background_jobs();
    assert!(
        list_result.output.contains("Status: completed"),
        "{}",
        list_result.output
    );
    assert!(
        list_result.output.contains("Exit Code: 0"),
        "{}",
        list_result.output
    );
    assert!(
        !list_result.output.contains("Status: running"),
        "{}",
        list_result.output
    );
}

// Port of TestBackgroundJobsTool_WithoutBackgroundJobs.
#[tokio::test]
async fn background_jobs_tool_without_background_jobs() {
    for recall in [false, true] {
        let (toolset, _dir) = new_test_tool();
        toolset.set_recall(recall);
        let available = toolset.tools(&Context::background()).await.unwrap();
        let ctx = without_background_jobs(&Context::background());
        let err = available[0]
            .handler
            .as_ref()
            .unwrap()
            .call(
                &ctx,
                &ToolCall::function(
                    "",
                    TOOL_NAME_RUN_BACKGROUND_JOB,
                    r#"{"cmd":"echo must-not-run","recall":true}"#,
                ),
                &NoopRuntime,
            )
            .await
            .expect_err("host without background jobs rejects the run");
        assert!(
            err.to_string()
                .contains("background jobs are not supported by this host"),
            "recall={recall}: {err}"
        );
        assert_eq!(
            toolset.job_counter.load(Ordering::SeqCst),
            0,
            "rejection must precede spawning a process"
        );
        assert!(toolset.jobs.lock().unwrap().is_empty());

        // Without the flag the same call runs (and the handler decodes both schemas).
        let result = available[0]
            .handler
            .as_ref()
            .unwrap()
            .call(
                &Context::background(),
                &ToolCall::function(
                    "",
                    TOOL_NAME_RUN_BACKGROUND_JOB,
                    r#"{"command":"echo via-handler"}"#,
                ),
                &NoopRuntime,
            )
            .await
            .unwrap();
        assert!(!result.is_error, "{}", result.output);
        toolset_wait_done(&only_job(&toolset)).await;
        assert_eq!(only_job(&toolset).output(), "via-handler\n");
        toolset.stop(&Context::background()).await.unwrap();
    }
}

// Port of TestBackgroundJobRecallBoundsLogAndPreservesStatus.
#[test]
fn recall_bounds_log_and_preserves_status() {
    let job = BackgroundJob::new("job_1".into(), "c".repeat(100_000), None, None);
    let got = format_background_job_recall(
        &job,
        STATUS_FAILED,
        42,
        &format!("{}last diagnostic", "世".repeat(4 * 1024 * 1024)),
    );
    assert!(got.len() <= 50 * 1024, "len {}", got.len());
    assert!(
        got.contains("job_1 finished with status failed (exit code 42)"),
        "{got}"
    );
    assert!(got.contains("last diagnostic"), "{got}");
    assert!(got.contains("view_background_job"), "{got}");
    // Go's `strings.ToValidUTF8` check is a no-op here: the result is a Rust `String`.

    // A small job is recalled verbatim, with the trailing notice absent.
    let small = format_background_job_recall(
        &BackgroundJob::new("job_2".into(), "echo hi".into(), None, None),
        STATUS_COMPLETED,
        0,
        "hi\n",
    );
    assert_eq!(
        small,
        "Background job job_2 finished with status completed (exit code 0).\nCommand: echo hi\n\n--- Output ---\nhi\n"
    );
    let none = format_background_job_recall(
        &BackgroundJob::new("job_3".into(), "true".into(), None, None),
        STATUS_STOPPED,
        -1,
        "",
    );
    assert!(none.contains("<no output>\n"), "{none}");
}

// Port of TestBackgroundJobViewAndWaitOutputPipeline.
#[tokio::test]
async fn view_and_wait_output_pipeline() {
    let (toolset, dir) = new_test_tool();
    let payload = vec![b'x'; MAX_BACKGROUND_JOB_OUTPUT_BYTES];
    let job = Arc::new(BackgroundJob::new(
        "job_big".into(),
        "download".into(),
        None,
        None,
    ));
    {
        let mut state = job.state.write().unwrap();
        state.output = payload.clone();
        state.exit_code = 7;
    }
    job.status.store(STATUS_FAILED, Ordering::SeqCst);
    job.exit_signalled.cancel();
    toolset.jobs.lock().unwrap().push(job.clone());

    let registry = Arc::new(ruagent_hooks::handler::Registry::new());
    ruagent_hooks::builtins::register_runtime(&registry).unwrap();
    let executor = ruagent_hooks::executor::Executor::with_registry(
        ruagent_hooks::builtins::apply_agent_defaults(
            None,
            &ruagent_hooks::builtins::AgentDefaults::default(),
        )
        .as_ref(),
        dir.path().to_str().unwrap(),
        None,
        Some(registry),
    );
    let session = "view_and_wait_output_pipeline".to_string();

    for name in [TOOL_NAME_VIEW_BACKGROUND_JOB, TOOL_NAME_WAIT_BACKGROUND_JOB] {
        let result = if name == TOOL_NAME_VIEW_BACKGROUND_JOB {
            toolset.view_background_job(&ViewBackgroundJobArgs {
                job_id: job.id.clone(),
            })
        } else {
            toolset
                .wait_background_job(
                    &Context::background(),
                    &WaitBackgroundJobArgs {
                        job_id: job.id.clone(),
                        timeout: 0,
                    },
                )
                .await
        };
        assert!(!result.is_error, "{}", result.output);
        let mut input = ruagent_hooks::types::Input {
            session_id: session.clone(),
            tool_category: "background_jobs".into(),
            tool_name: name.into(),
            tool_response: Some(Value::String(result.output.clone())),
            ..Default::default()
        };
        let transformed = executor
            .dispatch(
                &Context::background(),
                &ruagent_hooks::types::EventType::TOOL_RESPONSE_TRANSFORM,
                &mut input,
            )
            .await
            .unwrap();
        let got = transformed
            .updated_tool_response
            .expect("rewritten response");
        assert!(got.len() <= 50 * 1024, "{name}: {}", got.len());
        assert!(got.contains("Job ID: job_big"), "{name}: {got}");
        assert!(got.contains("Status: failed"), "{name}: {got}");
        assert!(got.contains("Exit Code: 7"), "{name}: {got}");
        assert!(got.contains("available in a file:"), "{name}: {got}");
    }
    assert_eq!(job.state.read().unwrap().output, payload);

    // The status header of a still-running job precedes the output section
    // the limiter keys on, and the view of a running job has no exit code.
    let running = Arc::new(BackgroundJob::new(
        "job_run".into(),
        "sleep 30".into(),
        None,
        None,
    ));
    running.append_output(b"partial");
    toolset.jobs.lock().unwrap().push(running.clone());
    let view = toolset.view_background_job(&ViewBackgroundJobArgs {
        job_id: "job_run".into(),
    });
    assert!(view.output.contains("Status: running\n"), "{}", view.output);
    assert!(!view.output.contains("Exit Code:"), "{}", view.output);
    assert!(
        view.output.ends_with("--- Output ---\npartial"),
        "{}",
        view.output
    );
    assert!(toolset
        .view_background_job(&ViewBackgroundJobArgs {
            job_id: "nope".into()
        })
        .output
        .contains("Job not found: nope"));
    assert!(toolset
        .stop_job(&StopBackgroundJobArgs {
            job_id: "nope".into()
        })
        .await
        .output
        .contains("Job not found: nope"));

    let _ = executor
        .dispatch(
            &Context::background().without_cancel(),
            &ruagent_hooks::types::EventType::SESSION_END,
            &mut ruagent_hooks::types::Input {
                session_id: session,
                ..Default::default()
            },
        )
        .await;
}

// Edge cases Go doesn't cover.
#[tokio::test]
async fn run_background_job_edge_cases() {
    let (toolset, _dir) = new_test_tool();
    let ctx = Context::background();

    let result = toolset
        .run_background_job(
            &ctx,
            RunBackgroundJobArgs {
                cmd: "   ".into(),
                cwd: String::new(),
            }
            .into(),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(
        result
            .output
            .contains(r#"missing or empty "cmd" parameter"#),
        "{}",
        result.output
    );
    assert_eq!(toolset.job_counter.load(Ordering::SeqCst), 0);

    // A cwd that doesn't exist fails the spawn instead of the call.
    let result = toolset
        .run_background_job(
            &ctx,
            RunBackgroundJobArgs {
                cmd: "echo x".into(),
                cwd: "missing-dir".into(),
            }
            .into(),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert!(result.is_error, "{}", result.output);
    assert!(
        result.output.contains("Error starting background command:"),
        "{}",
        result.output
    );
    assert_eq!(toolset.job_counter.load(Ordering::SeqCst), 1);
    assert!(toolset.jobs.lock().unwrap().is_empty());

    // A `cwd` is honoured: the command sees the resolved directory.
    let sub = tempfile::tempdir().unwrap();
    let result = toolset
        .run_background_job(
            &ctx,
            RunBackgroundJobArgs {
                cmd: "pwd -P".into(),
                cwd: sub.path().to_string_lossy().into_owned(),
            }
            .into(),
            &NoopRuntime,
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{}", result.output);
    assert!(
        result
            .output
            .contains(&format!("Working directory: {}", sub.path().display())),
        "{}",
        result.output
    );
    let job = only_job(&toolset);
    toolset_wait_done(&job).await;
    assert_eq!(
        job.output().trim(),
        sub.path().canonicalize().unwrap().to_string_lossy()
    );
    // Stop on a finished job reports "not running"; shutdown Stop is a no-op.
    assert!(
        toolset
            .stop_job(&StopBackgroundJobArgs {
                job_id: job.id.clone()
            })
            .await
            .is_error
    );
    toolset.stop(&ctx).await.unwrap();

    // Output is capped at 10MB per job and flagged as truncated: `yes a`
    // yields "a\n" pairs, so half as many bytes make exactly 10MB of 'a'.
    let result = run(&toolset, "yes a | head -c 20971520 | tr -d '\\n'").await;
    assert!(!result.is_error, "{}", result.output);
    let big = only_job_after(&toolset, 1);
    toolset_wait_done(&big).await;
    assert_eq!(
        big.state.read().unwrap().output.len(),
        MAX_BACKGROUND_JOB_OUTPUT_BYTES
    );
    assert!(big.output().chars().all(|c| c == 'a'));
    let view = toolset.view_background_job(&ViewBackgroundJobArgs {
        job_id: big.id.clone(),
    });
    assert!(
        view.output.ends_with("[Output truncated at 10MB limit]"),
        "{}",
        &view.output[view.output.len() - 60..]
    );
    let recall = format_background_job_recall(&big, STATUS_COMPLETED, 0, &big.output());
    assert!(recall.len() <= 50 * 1024, "{}", recall.len());
    assert!(
        recall.contains("finished with status completed (exit code 0)"),
        "{recall}"
    );
    // The truncation notice closes the bounded tail.
    assert!(
        recall.ends_with("[Output truncated at 10MB limit]"),
        "{}",
        &recall[recall.len() - 60..]
    );
}

fn only_job_after(toolset: &ToolSet, index: usize) -> Arc<BackgroundJob> {
    toolset.jobs.lock().unwrap()[index].clone()
}
