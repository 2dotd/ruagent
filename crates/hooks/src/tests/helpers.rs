//! Shared test helpers (Go `helpers_other_test.go` / `helpers_windows_test.go`
//! plus fakes used across test files).

use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_config::latest::StructuredOutput;
use ruagent_core::context::Context;

use crate::config::{Config, Hook, HOOK_TYPE_BUILTIN, HOOK_TYPE_COMMAND};
use crate::handler::{builtin_fn, Registry};
use crate::model_handler::ModelClient;
use crate::types::{EventType, Input, Output};

pub fn ctx() -> Context {
    Context::background()
}

pub fn cmd_hook(command: &str) -> Hook {
    Hook {
        r#type: HOOK_TYPE_COMMAND.into(),
        command: command.into(),
        ..Default::default()
    }
}

pub fn builtin(name: &str, args: &[&str]) -> Hook {
    Hook {
        r#type: HOOK_TYPE_BUILTIN.into(),
        command: name.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

/// Go `configWithFlatHook`, generalised to every event: tool-matched
/// events get a `*` matcher, the rest a flat hook list.
pub fn config_with_hooks(event: &EventType, hooks: Vec<Hook>) -> Config {
    let mut cfg = Config::default();
    add_hooks(&mut cfg, event, hooks);
    cfg
}

pub fn config_with_flat_hook(event: &EventType, hook: Hook) -> Config {
    config_with_hooks(event, vec![hook])
}

/// Appends `hooks` to `event` on `cfg` (a `*` matcher for tool events).
pub fn add_hooks(cfg: &mut Config, event: &EventType, hooks: Vec<Hook>) {
    macro_rules! push {
        ($($f:ident),*) => {
            match event.as_str() {
                $( stringify!($f) => PushHooks::push_hooks(&mut cfg.$f, hooks), )*
                other => panic!("unknown event {other}"),
            }
        };
    }
    push!(
        prompt_file_guard, skill_content_guard, pre_tool_use, post_tool_use, permission_request,
        session_start, user_prompt_submit, user_steering_messages_submit, user_followup_submit,
        turn_start, turn_end, before_llm_call, after_llm_call, session_end, pre_compact,
        subagent_stop, on_user_input, stop, notification, on_error, on_max_iterations,
        on_agent_switch, on_session_resume, on_tool_approval_decision, before_compaction,
        after_compaction, tool_response_transform, tool_input_transform, tool_guard,
        before_agent_run, after_agent_complete, worktree_create
    );
}
trait PushHooks {
    fn push_hooks(&mut self, hooks: Vec<Hook>);
}

impl PushHooks for ruagent_config::latest::HookDefinitions {
    fn push_hooks(&mut self, hooks: Vec<Hook>) {
        self.0.extend(hooks);
    }
}

impl PushHooks for ruagent_config::latest::HookMatcherConfigs {
    fn push_hooks(&mut self, hooks: Vec<Hook>) {
        self.0.push(crate::config::MatcherConfig {
            matcher: "*".into(),
            hooks: hooks.into(),
            ..Default::default()
        });
    }
}

/// Registry with one builtin backed by a sync closure.
pub fn registry_with(
    name: &str,
    f: impl Fn(&Context, &Input, &[String]) -> anyhow::Result<Option<Output>> + Send + Sync + 'static,
) -> Arc<Registry> {
    let r = Registry::new();
    register(&r, name, f);
    Arc::new(r)
}

pub fn register(
    r: &Registry,
    name: &str,
    f: impl Fn(&Context, &Input, &[String]) -> anyhow::Result<Option<Output>> + Send + Sync + 'static,
) {
    let f = Arc::new(f);
    r.register_builtin(
        name,
        builtin_fn(move |ctx, input, args| {
            let f = f.clone();
            async move { f(&ctx, &input, &args) }
        }),
    )
    .unwrap();
}

/// A builtin that waits until its context is cancelled.
pub fn register_wait(r: &Registry, name: &str) {
    r.register_builtin(
        name,
        builtin_fn(|ctx: Context, _, _| async move {
            ctx.cancelled().await;
            anyhow::bail!("context canceled")
        }),
    )
    .unwrap();
}

/// Go `fakeClient`: a recording [`ModelClient`].
#[derive(Default)]
pub struct FakeClient {
    pub reply: String,
    pub err: Option<String>,
    pub state: Mutex<FakeState>,
}

#[derive(Default, Clone)]
pub struct FakeState {
    pub calls: usize,
    pub model: String,
    pub system: String,
    pub user: String,
    pub schema: Option<StructuredOutput>,
}

impl FakeClient {
    pub fn replying(reply: &str) -> Arc<FakeClient> {
        Arc::new(FakeClient {
            reply: reply.into(),
            ..Default::default()
        })
    }
    #[allow(dead_code)]
    pub fn failing(err: &str) -> Arc<FakeClient> {
        Arc::new(FakeClient {
            err: Some(err.into()),
            ..Default::default()
        })
    }
    pub fn seen(&self) -> FakeState {
        self.state.lock().unwrap().clone()
    }
}

#[async_trait]
impl ModelClient for FakeClient {
    async fn ask(
        &self,
        _: &Context,
        model: &str,
        system: &str,
        user: &str,
        schema: Option<&StructuredOutput>,
    ) -> anyhow::Result<String> {
        {
            let mut s = self.state.lock().unwrap();
            s.calls += 1;
            s.model = model.into();
            s.system = system.into();
            s.user = user.into();
            s.schema = schema.cloned();
        }
        match &self.err {
            Some(e) => Err(anyhow::anyhow!("{e}")),
            None => Ok(self.reply.clone()),
        }
    }
}

// --- Shell helpers: POSIX on unix, PowerShell on Windows (as in Go). ---

/// Go `emitContextEnvPwdCmd`: prints a JSON envelope whose
/// additional_context is the env values plus cwd joined with ":".
pub fn emit_context_env_pwd_cmd(vars: &[&str]) -> String {
    if cfg!(windows) {
        let mut parts: Vec<String> = vars.iter().map(|v| format!("$env:{v}")).collect();
        parts.push("(Get-Location).Path".into());
        return format!(
            "@{{hook_specific_output=@{{additional_context=(@({}) -join ':')}}}} | ConvertTo-Json -Compress",
            parts.join(", ")
        );
    }
    let mut args: Vec<String> = vars.iter().map(|v| format!("\"${v}\"")).collect();
    args.push("\"$(pwd)\"".into());
    let format = vec!["%s"; args.len()].join(":");
    format!(
        "printf '{{\"hook_specific_output\":{{\"additional_context\":\"{format}\"}}}}' {}",
        args.join(" ")
    )
}

/// Go `printStdinJSONFieldCmd`; `None` (skip) when jq is missing on unix.
pub fn print_stdin_json_field_cmd(field: &str) -> Option<String> {
    if cfg!(windows) {
        return Some(format!("([Console]::In.ReadToEnd() | ConvertFrom-Json).{field}"));
    }
    ruagent_support::shellpath::look_path("jq")?;
    Some(format!("cat | jq -r '.{field}'"))
}

/// Go `stderrExit2Cmd`.
pub fn stderr_exit2_cmd(msg: &str) -> String {
    if cfg!(windows) {
        return format!("[Console]::Error.WriteLine('{msg}'); exit 2");
    }
    format!("echo '{msg}' >&2; exit 2")
}

/// Go `assertSamePath`.
pub fn assert_same_path(want: &Path, got: &Path) {
    let w = std::fs::canonicalize(want).unwrap();
    let g = std::fs::canonicalize(got).unwrap();
    if cfg!(windows) {
        assert!(
            w.to_string_lossy().eq_ignore_ascii_case(&g.to_string_lossy()),
            "paths differ: want {w:?}, got {g:?}"
        );
    } else {
        assert_eq!(w, g);
    }
}
