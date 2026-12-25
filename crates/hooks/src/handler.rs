//! Port of `pkg/hooks/handler.go`: the [`Handler`] seam, the hook-type
//! [`Registry`], and the command and builtin handlers.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, LazyLock};

use anyhow::{anyhow, bail, Context as _};
use async_trait::async_trait;
use futures::future::BoxFuture;
use ruagent_core::context::Context;
use ruagent_support::concurrent::Map;
use tokio::io::AsyncWriteExt;

use crate::config::{Hook, HOOK_TYPE_BUILTIN, HOOK_TYPE_COMMAND};
use ruagent_support::{path as pathx, shellpath};
use crate::types::{EventType, Input, Output};

/// Go `Handler`: runs one hook invocation. The executor applies the hook's
/// timeout to `ctx`; handlers must not.
#[async_trait]
pub trait Handler: Send + Sync {
    async fn run(&self, ctx: &Context, input: &[u8]) -> anyhow::Result<HandlerResult>;
}

/// Go `HandlerResult`: process protocol (stdout/exit code) or direct
/// protocol (a pre-parsed `output`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HandlerResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub output: Option<Output>,
}

/// Go `HandlerEnv`: per-executor context exposed to factories. `env: None`
/// inherits the process environment.
#[derive(Debug, Clone, Default)]
pub struct HandlerEnv {
    pub working_dir: String,
    pub env: Option<Vec<String>>,
}

/// Go `HandlerFactory`.
pub type HandlerFactory =
    Arc<dyn Fn(&HandlerEnv, &Hook) -> anyhow::Result<Box<dyn Handler>> + Send + Sync>;

/// Go `BuiltinFunc`: an in-process hook. `Ok(None)` is a successful no-op.
pub type BuiltinFunc = Arc<
    dyn Fn(Context, Input, Vec<String>) -> BoxFuture<'static, anyhow::Result<Option<Output>>>
        + Send
        + Sync,
>;

/// Wraps an async closure as a [`BuiltinFunc`].
pub fn builtin_fn<F, Fut>(f: F) -> BuiltinFunc
where
    F: Fn(Context, Input, Vec<String>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = anyhow::Result<Option<Output>>> + Send + 'static,
{
    Arc::new(move |ctx, input, args| Box::pin(f(ctx, input, args)))
}

/// Context value carrying a builtin hook's resolved environment.
#[derive(Debug, Clone)]
struct HookEnv(Option<Vec<String>>);

/// Go `EnvFromContext`: the env a builtin should give subprocesses, as
/// `KEY=value` entries. `None` means inherit the process environment.
pub fn env_from_context(ctx: &Context) -> Option<Vec<String>> {
    ctx.value::<HookEnv>().and_then(|e| e.0.clone())
}

/// Go `Registry`: hook type -> factory, plus the builtin name table.
pub struct Registry {
    factories: Map<String, HandlerFactory>,
    builtins: Arc<Map<String, BuiltinFunc>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    /// Go `NewRegistry`: command hooks preinstalled; builtin hooks resolve
    /// against this registry's builtin table.
    pub fn new() -> Self {
        let r = Registry {
            factories: Map::new(),
            builtins: Arc::new(Map::new()),
        };
        r.register(HOOK_TYPE_COMMAND, new_command_factory());
        r
    }

    /// Go `Clone`: copies registrations so callbacks can be rebound independently.
    pub fn clone_registry(&self) -> Self {
        let cloned = Registry::new();
        self.factories.range(|k, f| {
            cloned.register(k, f.clone());
            true
        });
        self.builtins.range(|k, f| {
            cloned.builtins.store(k.clone(), f.clone());
            true
        });
        cloned
    }

    pub fn register(&self, hook_type: &str, factory: HandlerFactory) {
        self.factories.store(hook_type.to_string(), factory);
    }

    pub fn lookup(&self, hook_type: &str) -> Option<HandlerFactory> {
        let f = self.factories.load(&hook_type.to_string());
        if f.is_none() && hook_type == HOOK_TYPE_BUILTIN {
            return Some(builtin_factory(self.builtins.clone()));
        }
        f
    }

    /// Go `RegisterBuiltin`: `{type: builtin, command: name}` runs `f`.
    pub fn register_builtin(&self, name: &str, f: BuiltinFunc) -> anyhow::Result<()> {
        if name.is_empty() {
            bail!("builtin hook name must not be empty");
        }
        self.builtins.store(name.to_string(), f);
        Ok(())
    }

    pub fn lookup_builtin(&self, name: &str) -> Option<BuiltinFunc> {
        self.builtins.load(&name.to_string())
    }
}

/// Go `DefaultRegistry`. Runtime-owned builtins belong in a private registry.
pub static DEFAULT_REGISTRY: LazyLock<Arc<Registry>> = LazyLock::new(|| Arc::new(Registry::new()));

static SHELL: LazyLock<(String, Vec<String>)> = LazyLock::new(shellpath::detect_shell);

fn new_command_factory() -> HandlerFactory {
    Arc::new(|env: &HandlerEnv, hook: &Hook| {
        if hook.command.is_empty() {
            bail!("command hook requires a non-empty command");
        }
        let (shell, shell_args) = SHELL.clone();
        Ok(Box::new(CommandHandler {
            working_dir: hook_working_dir(&env.working_dir, &hook.working_dir),
            env: hook_env(env.env.as_deref(), &hook.env),
            shell,
            shell_args,
            command: hook.command.clone(),
        }) as Box<dyn Handler>)
    })
}

/// Go `hookWorkingDir`: absolute override wins, relative joins the base.
pub(crate) fn hook_working_dir(base: &str, over: &str) -> String {
    let over = pathx::expand_working_dir("hook working_dir", over);
    if Path::new(&over).is_absolute() {
        return over;
    }
    if over.is_empty() {
        return base.to_string();
    }
    if base.is_empty() {
        return over;
    }
    Path::new(base).join(over).to_string_lossy().into_owned()
}

/// Go `hookEnv`: layers per-hook overrides (only `${env.X}` expanded) onto
/// the executor env, materialising the process env when the base is empty.
pub(crate) fn hook_env(
    base: Option<&[String]>,
    overrides: &std::collections::BTreeMap<String, String>,
) -> Option<Vec<String>> {
    if overrides.is_empty() {
        return base.map(<[String]>::to_vec);
    }
    let mut env: Vec<String> = match base {
        Some(b) if !b.is_empty() => b.to_vec(),
        _ => std::env::vars().map(|(k, v)| format!("{k}={v}")).collect(),
    };
    for (key, value) in overrides {
        let entry = format!("{key}={}", pathx::expand_env_refs(value));
        match env
            .iter()
            .position(|e| e.split_once('=').is_some_and(|(k, _)| k == key))
        {
            Some(i) => env[i] = entry,
            None => env.push(entry),
        }
    }
    Some(env)
}

/// Runs a hook by exec'ing its command under the OS shell.
struct CommandHandler {
    working_dir: String,
    env: Option<Vec<String>>,
    shell: String,
    shell_args: Vec<String>,
    command: String,
}

#[async_trait]
impl Handler for CommandHandler {
    async fn run(&self, ctx: &Context, input: &[u8]) -> anyhow::Result<HandlerResult> {
        let mut cmd = tokio::process::Command::new(&self.shell);
        cmd.args(&self.shell_args)
            .arg(&self.command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if !self.working_dir.is_empty() {
            cmd.current_dir(&self.working_dir);
        }
        if let Some(env) = &self.env {
            cmd.env_clear();
            for entry in env {
                if let Some((k, v)) = entry.split_once('=') {
                    cmd.env(k, v);
                }
            }
        }
        let mut child = cmd.spawn().with_context(|| format!("exec {}", self.shell))?;
        if let Some(mut stdin) = child.stdin.take() {
            let data = input.to_vec();
            // A hook may exit without reading stdin; a broken pipe is not an error.
            tokio::spawn(async move {
                let _ = stdin.write_all(&data).await;
            });
        }
        let out = tokio::select! {
            out = child.wait_with_output() => out?,
            _ = ctx.cancelled() => bail!("context canceled"),
        };
        Ok(HandlerResult {
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            // Killed by a signal: Go's ExitCode() reports -1.
            exit_code: out.status.code().unwrap_or(-1),
            output: None,
        })
    }
}

fn builtin_factory(builtins: Arc<Map<String, BuiltinFunc>>) -> HandlerFactory {
    Arc::new(move |env: &HandlerEnv, hook: &Hook| {
        if hook.command.is_empty() {
            bail!("builtin hook requires a name in command");
        }
        let f = builtins
            .load(&hook.command)
            .ok_or_else(|| anyhow!("no builtin hook registered as {:?}", hook.command))?;
        Ok(Box::new(BuiltinHandler {
            f,
            args: hook.args.clone(),
            working_dir: hook.working_dir.clone(),
            base_dir: env.working_dir.clone(),
            env: hook_env(env.env.as_deref(), &hook.env),
        }) as Box<dyn Handler>)
    })
}

/// Bridges the JSON-on-stdin protocol to a typed [`BuiltinFunc`].
struct BuiltinHandler {
    f: BuiltinFunc,
    args: Vec<String>,
    working_dir: String,
    base_dir: String,
    env: Option<Vec<String>>,
}

#[async_trait]
impl Handler for BuiltinHandler {
    async fn run(&self, ctx: &Context, input: &[u8]) -> anyhow::Result<HandlerResult> {
        // serde_json keeps integers exact, so Go's UseNumber re-decode of
        // tool_input for tool_input_transform is unnecessary here.
        let mut input: Input = serde_json::from_slice(input).context("decode hook input")?;
        if !self.working_dir.is_empty() {
            input.cwd = hook_working_dir(&self.base_dir, &self.working_dir);
        }
        let ctx = ctx.with_value(HookEnv(self.env.clone()));
        let output = (self.f)(ctx, input, self.args.clone()).await?;
        Ok(HandlerResult {
            output,
            ..Default::default()
        })
    }
}

/// True when `event` is one of the content-guard events.
pub(crate) fn is_content_guard(event: &EventType) -> bool {
    *event == EventType::SKILL_CONTENT_GUARD || *event == EventType::PROMPT_FILE_GUARD
}
