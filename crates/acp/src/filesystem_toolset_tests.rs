//! Important-path tests for the ACP `FilesystemToolset` (Go
//! filesystem_test.go, filesystem_capabilities_test.go,
//! filesystem_policy_test.go): capability-gated tool exposure, client
//! round-trips, workspace containment before any RPC, edit semantics.
//! A child of `prompt_tests` to share its peer fixture.

use ruagent_core::tools::{NoopRuntime, ToolCall, ToolCallResult, ToolSet};
use ruagent_tools::builtin::filesystem::{FilesystemToolSet, Opts};

use super::*;
use crate::filesystem_toolset::{AcpSessionId, FilesystemToolset};
use crate::sdk::types_gen::FileSystemCapabilities;

struct Fx {
    fx: RunAgentFixture,
    toolset: Arc<FilesystemToolset>,
    dir: tempfile::TempDir,
    ctx: Context,
}

fn fixture(read: bool, write: bool) -> Fx {
    let fx = RunAgentFixture::new(Arc::new(FakeRuntime {
        events: Vec::new(),
        on_run_stream: None,
        resume_calls: Mutex::new(Vec::new()),
    }));
    fx.agent
        .sessions
        .lock()
        .unwrap()
        .insert(TEST_SESSION_ID.to_string(), Arc::clone(&fx.sess));
    *fx.agent.client_fs.lock().unwrap() = FileSystemCapabilities {
        read_text_file: read,
        write_text_file: write,
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let wd = dir.path().canonicalize().unwrap();
    let wd = wd.to_str().unwrap().to_string();
    let base = FilesystemToolSet::new(&wd, Opts::default());
    let toolset = FilesystemToolset::new(base, Arc::downgrade(&fx.agent), wd);
    let ctx = Context::background().with_value(AcpSessionId(TEST_SESSION_ID.to_string()));
    Fx {
        fx,
        toolset,
        dir,
        ctx,
    }
}

impl Fx {
    fn wd(&self) -> String {
        self.dir
            .path()
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string()
    }

    async fn tool(&self, name: &str) -> Option<Tool> {
        self.toolset
            .tools(&self.ctx)
            .await
            .unwrap()
            .into_iter()
            .find(|t| t.name == name)
    }

    /// Run `name` with `args` while answering the client requests it
    /// sends with `reply(method, params)`; returns the result and the
    /// requests seen.
    async fn call(
        &mut self,
        name: &str,
        args: Value,
        reply: impl Fn(&str, &Value) -> Value,
    ) -> (ToolCallResult, Vec<(String, Value)>) {
        let handler = self
            .tool(name)
            .await
            .unwrap_or_else(|| panic!("{name} exposed"))
            .handler
            .expect("ACP handler");
        let call = ToolCall::function("call-1", name, args.to_string());
        let ctx = self.ctx.clone();
        let task =
            tokio::spawn(async move { handler.call(&ctx, &call, &NoopRuntime).await.unwrap() });
        let mut seen = Vec::new();
        loop {
            tokio::select! {
                line = self.fx.lines.recv() => {
                    let msg: Value = serde_json::from_str(&line.expect("peer open")).unwrap();
                    let (Some(id), Some(method)) = (msg.get("id"), msg["method"].as_str()) else {
                        continue;
                    };
                    let result = reply(method, &msg["params"]);
                    seen.push((method.to_string(), msg["params"].clone()));
                    let response = json!({"jsonrpc": "2.0", "id": id, "result": result});
                    self.fx
                        ._peer_write
                        .write_all(format!("{response}\n").as_bytes())
                        .await
                        .unwrap();
                }
                () = wait_task(&task) => {
                    return (task.await.unwrap(), seen);
                }
            }
        }
    }
}

async fn wait_task<T>(task: &tokio::task::JoinHandle<T>) {
    while !task.is_finished() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Go `TestFilesystemCapabilities` (filesystem_capabilities_test.go:27):
/// client-backed tools appear only for the advertised capabilities; the
/// rest of the builtin toolset stays local.
#[tokio::test]
async fn capabilities_gate_client_tools() {
    for (read, write) in [(false, false), (true, false), (false, true), (true, true)] {
        let fx = fixture(read, write);
        let names: Vec<String> = fx
            .toolset
            .tools(&fx.ctx)
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        let has = |n: &str| names.iter().any(|name| name == n);
        assert_eq!(has("read_file"), read, "{read}/{write}");
        assert_eq!(has("read_multiple_files"), read, "{read}/{write}");
        assert_eq!(has("write_file"), write, "{read}/{write}");
        assert_eq!(has("edit_file"), read && write, "{read}/{write}");
        assert!(has("list_directory"), "{read}/{write}");
    }
}

/// Go `TestFilesystemToolset_ReadFileForwardsLineRange`
/// (filesystem_test.go:284): the resolved absolute path and the range go
/// to the client; its content is the tool output.
#[tokio::test]
async fn read_file_forwards_line_range() {
    let mut fx = fixture(true, false);
    let wd = fx.wd();
    let (result, seen) = fx
        .call(
            "read_file",
            json!({"path": "notes.txt", "line": 2, "limit": 3}),
            |_, _| json!({"content": "unsaved buffer"}),
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(result.output, "unsaved buffer");
    assert_eq!(seen.len(), 1);
    let (method, params) = &seen[0];
    assert_eq!(method, "fs/read_text_file");
    assert_eq!(params["path"], format!("{wd}/notes.txt"));
    assert_eq!(params["line"], 2);
    assert_eq!(params["limit"], 3);
    assert_eq!(params["sessionId"], TEST_SESSION_ID);
}

/// Go `TestFilesystemPolicyRejectsBeforeRPC` / `TestResolvePath`: escapes
/// and invalid ranges fail without any client request.
#[tokio::test]
async fn rejects_escapes_and_invalid_ranges_before_rpc() {
    let mut fx = fixture(true, true);
    for (tool, args, want) in [
        (
            "read_file",
            json!({"path": "../escape.txt"}),
            "escapes the working directory",
        ),
        (
            "write_file",
            json!({"path": "/etc/passwd", "content": "x"}),
            "escapes the working directory",
        ),
        ("read_file", json!({"path": "a.txt", "line": 0}), "Error:"),
    ] {
        let (result, seen) = fx
            .call(tool, args, |m, _| panic!("unexpected client request {m}"))
            .await;
        assert!(result.is_error, "{tool}");
        assert!(result.output.contains(want), "{tool}: {}", result.output);
        assert!(seen.is_empty(), "{tool}");
    }
}

/// Go `TestFilesystemToolset_EditFileAppliesNonEmptyEdit` /
/// `TestFilesystemToolset_EditFileRejectsEmptyOldText`
/// (filesystem_test.go:506-560): edit reads the client buffer and writes
/// the result back; an empty oldText never writes.
#[tokio::test]
async fn edit_file_round_trip_and_empty_old_text() {
    let mut fx = fixture(true, true);
    let (result, seen) = fx
        .call(
            "edit_file",
            json!({"path": "a.txt", "edits": [{"oldText": "world", "newText": "there"}]}),
            |method, _| match method {
                "fs/read_text_file" => json!({"content": "hello world"}),
                _ => json!({}),
            },
        )
        .await;
    assert!(!result.is_error, "{}", result.output);
    assert_eq!(result.output, "File edited successfully");
    let methods: Vec<&str> = seen.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(methods, ["fs/read_text_file", "fs/write_text_file"]);
    assert_eq!(seen[1].1["content"], "hello there");

    let (result, seen) = fx
        .call(
            "edit_file",
            json!({"path": "a.txt", "edits": [{"oldText": "", "newText": "x"}]}),
            |method, _| match method {
                "fs/read_text_file" => json!({"content": "hello"}),
                m => panic!("unexpected {m}"),
            },
        )
        .await;
    assert!(result.is_error);
    assert!(
        result.output.contains("oldText must not be empty"),
        "{}",
        result.output
    );
    assert_eq!(seen.len(), 1);
}
