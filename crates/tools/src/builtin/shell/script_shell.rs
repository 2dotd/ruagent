//! Port of `pkg/tools/builtin/shell/script_shell.go` (+ `ScriptCreator`):
//! fixed shell commands exposed as tools, arguments passed as env vars.
//!
//! Deviations from Go:
//! - `ScriptShellToolConfig.required` is a `Vec`, so Go's nil-vs-empty
//!   distinction is gone: an empty list omits `required` from the schema.
//!   Go's "nil means every arg is required" default only fed validation,
//!   where it can never fail, so dropping it changes nothing.
//! - Go formats argument values with `%v`; [`go_value`] covers the JSON
//!   shapes (integral floats print without a fraction, arrays as `[a b]`,
//!   objects as `map[k:v]`).
//! - The OTel span attributes are not ported.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ruagent_config::latest::{ScriptShellToolConfig, Toolset};
use ruagent_core::context::Context;
use ruagent_core::tools::{Tool, ToolCall, ToolCallResult, ToolHandler, ToolRuntime, ToolSet};
use ruagent_core::Result;
use serde_json::{json, Map, Value};
use tokio::io::AsyncReadExt;

use crate::capabilities::Instructable;
use crate::support::shellpath::detect_shell;

/// Go `ScriptToolSet`.
pub struct ScriptToolSet {
    working_dir: String,
    shell_tools: BTreeMap<String, ScriptShellToolConfig>,
    /// `KEY=VALUE`; `None` inherits the host env (Go's nil slice).
    env: Option<Vec<String>>,
}

impl std::fmt::Debug for ScriptToolSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptToolSet")
            .field("tools", &self.shell_tools.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl ScriptToolSet {
    /// Go `NewScript`.
    pub fn new(
        shell_tools: BTreeMap<String, ScriptShellToolConfig>,
        env: Option<Vec<String>>,
    ) -> std::result::Result<Arc<Self>, String> {
        Self::build(shell_tools, env, String::new())
    }

    fn build(
        shell_tools: BTreeMap<String, ScriptShellToolConfig>,
        env: Option<Vec<String>>,
        working_dir: String,
    ) -> std::result::Result<Arc<Self>, String> {
        if env.iter().flatten().any(|e| e.contains('\0')) {
            return Err("toolset environment contains a NUL byte".into());
        }
        for (name, tool) in &shell_tools {
            validate_config(name, tool)?;
        }
        Ok(Arc::new(Self {
            working_dir,
            shell_tools,
            env,
        }))
    }

    /// Go `CreateScriptToolSet`: host env first, expanded toolset env last
    /// (wins on key collisions).
    pub async fn create(
        ctx: &Context,
        toolset: &Toolset,
        working_dir: &str,
        env: &dyn ruagent_platform::environment::Provider,
    ) -> std::result::Result<Arc<Self>, String> {
        if toolset.shell.is_empty() {
            return Err("shell is required for script toolset".into());
        }
        let values = ruagent_platform::environment::to_values(&toolset.env);
        let expanded = ruagent_platform::environment::expand_all(ctx, &values, env)
            .await
            .map_err(|e| format!("failed to expand the tool's environment variables: {e}"))?;
        let mut all: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
        all.extend(expanded);
        Self::build(toolset.shell.clone(), Some(all), working_dir.to_string())
    }

    /// Go `execute`.
    async fn execute(
        &self,
        ctx: &Context,
        rt: &dyn ToolRuntime,
        cfg: &ScriptShellToolConfig,
        call: &ToolCall,
    ) -> Result<ToolCallResult> {
        let params: Map<String, Value> = if call.function.arguments.is_empty() {
            Map::new()
        } else {
            serde_json::from_str(&call.function.arguments).map_err(|e| {
                ruagent_core::Error::Other(anyhow::anyhow!("invalid arguments: {e}"))
            })?
        };

        let working_dir = crate::workingdir::resolve(
            &ruagent_support::path::expand_working_dir(
                "script shell working_dir",
                &cfg.working_dir,
            ),
            &self.working_dir,
        );

        let (shell, prefix) = detect_shell();
        let mut cmd = tokio::process::Command::new(&shell);
        cmd.args(&prefix).arg(&cfg.cmd);
        if !working_dir.is_empty() {
            cmd.current_dir(Path::new(&working_dir));
        }
        if let Some(env) = &self.env {
            cmd.env_clear();
            for kv in env {
                if let Some((k, v)) = kv.split_once('=') {
                    cmd.env(k, v);
                }
            }
        }
        // Per-tool env overrides the toolset env. Only `${env.X}` expands:
        // `$X` stays literal because values may contain `$` (issue #2615).
        for (key, raw) in &cfg.env {
            let val = ruagent_support::path::expand_env_refs(raw);
            if val.contains('\0') {
                return Ok(ToolCallResult::error(format!(
                    "configured environment variable {key:?} contains a NUL byte"
                )));
            }
            cmd.env(key, val);
        }
        for (key, value) in &params {
            // Only declared args are forwarded: a hallucinated LD_PRELOAD or
            // PATH must never reach the spawned process.
            if value.is_null() || !cfg.args.contains_key(key) {
                continue;
            }
            let s = go_value(value);
            if s.contains('\0') {
                return Ok(ToolCallResult::error(format!(
                    "argument {key:?} contains a NUL byte"
                )));
            }
            cmd.env(key, s);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let (status, output) = match run(ctx, rt, cmd).await {
            Ok(v) => v,
            Err((e, output)) => {
                return Ok(ToolCallResult::error(format!(
                    "Error executing command '{}': {e}\nOutput: {output}",
                    cfg.cmd
                )))
            }
        };
        if !status.success() {
            return Ok(ToolCallResult::error(format!(
                "Error executing command '{}': {}\nOutput: {output}",
                cfg.cmd,
                super::exit_text(&status)
            )));
        }
        Ok(ToolCallResult::success(output))
    }
}

/// Spawns `cmd`, streaming combined stdout/stderr to the runtime (Go
/// `newCommandOutput`), and kills it when `ctx` is cancelled
/// (`exec.CommandContext`).
async fn run(
    ctx: &Context,
    rt: &dyn ToolRuntime,
    mut cmd: tokio::process::Command,
) -> std::result::Result<(std::process::ExitStatus, String), (String, String)> {
    let mut child = cmd.spawn().map_err(|e| (e.to_string(), String::new()))?;
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let pipes: Vec<Box<dyn tokio::io::AsyncRead + Unpin + Send>> = [
        child.stdout.take().map(|p| Box::new(p) as _),
        child.stderr.take().map(|p| Box::new(p) as _),
    ]
    .into_iter()
    .flatten()
    .collect();
    for mut pipe in pipes {
        let (out, tx) = (out.clone(), tx.clone());
        tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                out.lock().unwrap().extend_from_slice(&buf[..n]);
                let _ = tx.send(buf[..n].to_vec());
            }
        });
    }
    drop(tx);

    let mut open = true;
    let status = loop {
        tokio::select! {
            chunk = rx.recv(), if open => match chunk {
                Some(c) => rt.emit_output(ctx, &String::from_utf8_lossy(&c)).await,
                None => open = false,
            },
            st = child.wait(), if !open => break st,
            _ = ctx.cancelled() => {
                let _ = child.kill().await;
                break child.wait().await;
            }
        }
    };
    let output = String::from_utf8_lossy(&out.lock().unwrap()).into_owned();
    match status {
        Ok(s) => Ok((s, output)),
        Err(e) => Err((e.to_string(), output)),
    }
}

/// Go `validateConfig`.
fn validate_config(name: &str, tool: &ScriptShellToolConfig) -> std::result::Result<(), String> {
    let mut missing = Vec::new();
    let mut js_env_refs = Vec::new();
    ruagent_platform::environment::os_expand(&tool.cmd, |var| {
        if tool.args.contains_key(var) || tool.env.contains_key(var) {
        } else if var.starts_with("env.") {
            // `${env.X}` looks like the config-wide JS template syntax, but
            // cmd is a shell script: report it with the fix.
            js_env_refs.push(var.to_string());
        } else {
            missing.push(var.to_string());
        }
        String::new()
    });
    if let Some(r) = js_env_refs.first() {
        let bare = r.trim_start_matches("env.");
        return Err(format!(
            "tool '{name}' uses ${{{r}}} in cmd; cmd is a shell script, so declare the variable under the tool's env (e.g. env: {{{bare}: \"${{{r}}}\"}}) and reference it as ${bare}"
        ));
    }
    if !missing.is_empty() {
        return Err(format!(
            "tool '{name}' uses undefined args: [{}]",
            missing.join(" ")
        ));
    }
    // An arg and an env entry with the same key would race on the process
    // environment; reject the ambiguity.
    if let Some(key) = tool.env.keys().find(|k| tool.args.contains_key(*k)) {
        return Err(format!(
            "tool '{name}' declares '{key}' both in args and env; rename one"
        ));
    }
    if let Some(req) = tool.required.iter().find(|r| !tool.args.contains_key(*r)) {
        return Err(format!(
            "tool '{name}' has required arg '{req}' which is not defined in args"
        ));
    }
    Ok(())
}

/// Go `defaultPropertyTypes`: properties without a `type` get `default_type`.
fn default_property_types(
    properties: &BTreeMap<String, Value>,
    default_type: &str,
) -> Map<String, Value> {
    properties
        .iter()
        .map(|(k, v)| {
            let v = match v {
                Value::Object(prop) if prop.get("type").is_none_or(Value::is_null) => {
                    let mut prop = prop.clone();
                    prop.insert("type".into(), default_type.into());
                    Value::Object(prop)
                }
                other => other.clone(),
            };
            (k.clone(), v)
        })
        .collect()
}

/// Go `fmt.Sprintf("%v", value)` for a decoded JSON value.
pub fn go_value(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".into(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i.to_string(),
            (_, Some(u), _) => u.to_string(),
            (_, _, Some(f)) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{f:.0}"),
            (_, _, Some(f)) => f.to_string(),
            _ => n.to_string(),
        },
        Value::Array(a) => format!("[{}]", a.iter().map(go_value).collect::<Vec<_>>().join(" ")),
        // Go prints map keys sorted; serde_json may preserve insertion order.
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{k}:{}", go_value(&o[k])))
                .collect();
            format!("map[{}]", parts.join(" "))
        }
    }
}

impl Instructable for ScriptToolSet {
    /// Go `Instructions`; tools and args in sorted order.
    fn instructions(&self) -> String {
        let mut sb = String::from("## Custom Shell Tools\n\n");
        for (name, tool) in &self.shell_tools {
            sb.push_str(&format!("### {name}\n"));
            if tool.description.is_empty() {
                sb.push_str(&format!("Runs: `{}`\n", tool.cmd));
            } else {
                sb.push_str(&format!("{}\n", tool.description));
            }
            for (arg, def) in &tool.args {
                let description = def.get("description").and_then(Value::as_str).unwrap_or("");
                let required = if tool.required.contains(arg) {
                    " (required)"
                } else {
                    ""
                };
                if description.is_empty() {
                    sb.push_str(&format!("- `{arg}`{required}\n"));
                } else {
                    sb.push_str(&format!("- `{arg}`: {description}{required}\n"));
                }
            }
            sb.push('\n');
        }
        sb
    }
}

struct ScriptHandler {
    set: Arc<ScriptToolSet>,
    cfg: ScriptShellToolConfig,
}

#[async_trait]
impl ToolHandler for ScriptHandler {
    async fn call(
        &self,
        ctx: &Context,
        call: &ToolCall,
        rt: &dyn ToolRuntime,
    ) -> Result<ToolCallResult> {
        self.set.execute(ctx, rt, &self.cfg, call).await
    }
}

#[async_trait]
impl ToolSet for ScriptToolSet {
    async fn tools(&self, _: &Context) -> Result<Vec<Tool>> {
        // Handlers outlive this borrow, so they hold a snapshot of the set.
        let set = Arc::new(Self {
            working_dir: self.working_dir.clone(),
            shell_tools: BTreeMap::new(),
            env: self.env.clone(),
        });
        let mut out = Vec::with_capacity(self.shell_tools.len());
        for (name, cfg) in &self.shell_tools {
            let description = if cfg.description.is_empty() {
                format!("Execute shell command: {}", cfg.cmd)
            } else {
                cfg.description.clone()
            };
            let mut schema = json!({
                "type": "object",
                "properties": default_property_types(&cfg.args, "string"),
            });
            if !cfg.required.is_empty() {
                schema["required"] = json!(cfg.required);
            }
            let parameters = ruagent_core::schema::schema_to_map(&schema)
                .map(Value::Object)
                .map_err(|e| {
                    ruagent_core::Error::Other(anyhow::anyhow!(
                        "invalid schema for tool {name}: {e}"
                    ))
                })?;
            out.push(Tool {
                name: name.clone(),
                category: "shell".into(),
                description,
                parameters,
                output_schema: json!({"type": "string"}),
                handler: Some(Arc::new(ScriptHandler {
                    set: set.clone(),
                    cfg: cfg.clone(),
                })),
                ..Default::default()
            });
        }
        Ok(out)
    }

    fn provide(self: Arc<Self>, cap: TypeId) -> Option<Box<dyn Any + Send + Sync>> {
        crate::provide_caps!(self, cap, dyn Instructable, Self)
    }
}

#[cfg(test)]
#[path = "script_shell_tests.rs"]
mod tests;
