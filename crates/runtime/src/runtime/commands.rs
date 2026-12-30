//! Command-evaluator seam from docker-agent `pkg/runtime/commands.go`.
//!
//! The runtime owns only the evaluator contract and registration. The JS
//! implementation lives in `jscommands`, keeping that dependency optional for
//! embedders that never use `${...}` slash-command expressions.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use regex::Regex;
use ruagent_config::types::{Command, Commands};
use ruagent_core::tools::{FunctionCall, NoopRuntime, Tool, ToolCall};
use ruagent_core::{Context, Result};

use super::{CurrentAgentInfo, Runtime};
use crate::session::SharedSession;

/// Go `CommandEvaluator`.
pub trait CommandEvaluator: Send + Sync {
    fn evaluate(&self, ctx: &Context, instruction: &str, args: &[String]) -> String;
}

/// Go `CommandEvaluatorFactory`.
pub type CommandEvaluatorFactory =
    Arc<dyn Fn(Vec<Tool>) -> Arc<dyn CommandEvaluator> + Send + Sync>;

static COMMAND_EVALUATOR_FACTORY: RwLock<Option<CommandEvaluatorFactory>> = RwLock::new(None);

/// Go `RegisterCommandEvaluator`. Replacing an existing factory is deliberate:
/// callers can register after runtime construction, and repeated registration
/// is safe and idempotent.
pub fn register_command_evaluator(factory: CommandEvaluatorFactory) {
    *COMMAND_EVALUATOR_FACTORY
        .write()
        .expect("command evaluator factory lock poisoned") = Some(factory);
}

/// Returns the currently registered global factory, if any.
pub fn global_command_evaluator_factory() -> Option<CommandEvaluatorFactory> {
    COMMAND_EVALUATOR_FACTORY
        .read()
        .expect("command evaluator factory lock poisoned")
        .clone()
}

#[cfg(test)]
pub(crate) fn replace_command_evaluator_factory_for_test(
    factory: Option<CommandEvaluatorFactory>,
) -> Option<CommandEvaluatorFactory> {
    let mut slot = COMMAND_EVALUATOR_FACTORY
        .write()
        .expect("command evaluator factory lock poisoned");
    std::mem::replace(&mut *slot, factory)
}

/// Go `commandLookup` + `commandTools` (+ the optional session-scoped
/// `sessionCommandLookup` / `sessionCommandTools` and the per-runtime
/// `CommandEvaluatorFactory`): what the slash-command resolver needs from a
/// runtime. Every [`Runtime`] provides it.
#[async_trait]
pub trait CommandSource: Send + Sync {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo;
    async fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>>;
    fn session_agent_commands(&self, _ctx: &Context, _sess: &SharedSession) -> Option<Commands> {
        None
    }
    async fn session_agent_tools(
        &self,
        _ctx: &Context,
        _sess: &SharedSession,
    ) -> Option<Result<Vec<Tool>>> {
        None
    }
    fn command_evaluator_factory(&self) -> Option<Option<CommandEvaluatorFactory>> {
        None
    }
}

#[async_trait]
impl<T: Runtime + ?Sized> CommandSource for T {
    fn current_agent_info(&self, ctx: &Context) -> CurrentAgentInfo {
        Runtime::current_agent_info(self, ctx)
    }
    async fn current_agent_tools(&self, ctx: &Context) -> Result<Vec<Tool>> {
        Runtime::current_agent_tools(self, ctx).await
    }
    fn session_agent_commands(&self, ctx: &Context, sess: &SharedSession) -> Option<Commands> {
        Some(Runtime::session_agent_commands(self, ctx, Some(sess)))
    }
    async fn session_agent_tools(
        &self,
        ctx: &Context,
        sess: &SharedSession,
    ) -> Option<Result<Vec<Tool>>> {
        Runtime::session_agent_tools(self, ctx, sess).await
    }
    fn command_evaluator_factory(&self) -> Option<Option<CommandEvaluatorFactory>> {
        Runtime::command_evaluator_factory(self)
    }
}

/// Go `globalCommandFactory`.
pub fn global_command_factory() -> Option<CommandEvaluatorFactory> {
    global_command_evaluator_factory()
}

/// Go `commandAgentTools`: the session's request agent's tools when the
/// runtime knows them, else the current agent's.
pub async fn command_agent_tools(
    ctx: &Context,
    rt: &(impl CommandSource + ?Sized),
    sess: Option<&SharedSession>,
) -> Result<Vec<Tool>> {
    if let Some(sess) = sess {
        if let Some(tools) = rt.session_agent_tools(ctx, sess).await {
            return tools;
        }
    }
    rt.current_agent_tools(ctx).await
}

/// Go `LookupSessionCommand`: the command comes from the agent the
/// session's next request starts on when the runtime can tell.
pub fn lookup_session_command(
    ctx: &Context,
    rt: &(impl CommandSource + ?Sized),
    sess: Option<&SharedSession>,
    user_input: &str,
) -> Option<(Command, String)> {
    let input = user_input.strip_prefix('/')?;
    let (name, rest) = input.split_once(' ').unwrap_or((input, ""));
    let commands = sess
        .and_then(|s| rt.session_agent_commands(ctx, s))
        .unwrap_or_else(|| rt.current_agent_info(ctx).commands);
    commands.get(name).map(|c| (c.clone(), rest.to_string()))
}

/// Go `ResolveSessionCommand`: [`resolve_command`] for a command typed in
/// `sess`; the runtime's own evaluator factory wins over the global one.
pub async fn resolve_session_command(
    ctx: &Context,
    rt: &(impl CommandSource + ?Sized),
    sess: Option<&SharedSession>,
    user_input: &str,
) -> String {
    let factory = rt
        .command_evaluator_factory()
        .unwrap_or_else(global_command_factory);
    resolve_session_command_with(ctx, rt, sess, user_input, factory).await
}

/// Matches `${args...}` placeholders (`${args}`, `${args[N]}`,
/// `${args.join(...)}`, `${args.length}`, ...).
fn args_placeholder_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\$\{args[^}]*\}").expect("valid regex"))
}

/// Go `LookupCommand`: parses `user_input` as `/command rest` and returns the
/// configured command and its trailing arguments.
pub fn lookup_command(
    ctx: &Context,
    rt: &(impl CommandSource + ?Sized),
    user_input: &str,
) -> Option<(Command, String)> {
    let input = user_input.strip_prefix('/')?;
    let (name, rest) = input.split_once(' ').unwrap_or((input, ""));
    let commands = rt.current_agent_info(ctx).commands;
    commands.get(name).map(|c| (c.clone(), rest.to_string()))
}

/// Go `ResolveCommand`: expands a /command into its instruction text.
/// JavaScript `${...}` expressions are evaluated first (so tool output is
/// never evaluated as JS — injection), then legacy `!tool(k=v)` commands run
/// and their output is substituted. Agent-only commands (no instruction)
/// return the trailing arguments verbatim; unknown input is returned as is.
pub async fn resolve_command(
    ctx: &Context,
    rt: &(impl CommandSource + ?Sized),
    user_input: &str,
) -> String {
    resolve_command_with(ctx, rt, user_input, global_command_evaluator_factory()).await
}

pub(crate) async fn resolve_command_with(
    ctx: &Context,
    rt: &(impl CommandSource + ?Sized),
    user_input: &str,
    factory: Option<CommandEvaluatorFactory>,
) -> String {
    resolve_session_command_with(ctx, rt, None, user_input, factory).await
}

async fn resolve_session_command_with(
    ctx: &Context,
    rt: &(impl CommandSource + ?Sized),
    sess: Option<&SharedSession>,
    user_input: &str,
    factory: Option<CommandEvaluatorFactory>,
) -> String {
    let Some((command, rest)) = lookup_session_command(ctx, rt, sess, user_input) else {
        return user_input.to_string();
    };
    if command.instruction.is_empty() {
        return rest;
    }
    let mut instruction = command.instruction.clone();
    let args = tokenize(&rest);
    match factory {
        None => {
            if instruction.contains("${") {
                tracing::warn!(
                    "No JavaScript evaluator registered; ${{...}} expressions left unexpanded"
                );
            }
        }
        Some(factory) => match command_agent_tools(ctx, rt, sess).await {
            Ok(tools) => instruction = factory(tools).evaluate(ctx, &instruction, &args),
            Err(err) => {
                tracing::warn!(error = %err, "Failed to get agent tools for JS expression execution")
            }
        },
    }
    instruction = execute_tool_commands(ctx, rt, sess, &instruction).await;
    if !rest.is_empty() && !args_placeholder_regex().is_match(&command.instruction) {
        instruction.push(' ');
        instruction.push_str(&rest);
    }
    instruction
}

/// Go `tokenize`: splits on spaces, honouring single/double quotes (which
/// are stripped).
pub(crate) fn tokenize(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for c in input.chars() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (None, ' ') => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ToolCommand {
    start: usize,
    end: usize,
    tool_name: String,
    args: String,
}

/// Go `parseToolCommands`: finds every `!name(...)` (nested parens and
/// quoted strings allowed inside).
pub(crate) fn parse_tool_commands(instruction: &str) -> Vec<ToolCommand> {
    let b = instruction.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'!' {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        let name_start = i;
        while i < b.len() && is_word_char(b[i]) {
            i += 1;
        }
        if i == name_start || i >= b.len() || b[i] != b'(' {
            continue;
        }
        let Some(end) = find_matching_paren(b, i) else {
            continue;
        };
        out.push(ToolCommand {
            start,
            end,
            tool_name: instruction[name_start..i].to_string(),
            args: instruction[i + 1..end - 1].to_string(),
        });
        i = end;
    }
    out
}

/// Go `isWordChar`: `[A-Za-z0-9_]`.
fn is_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Index just past the `)` matching `b[open]`.
fn find_matching_paren(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 1;
    let mut quote: Option<u8> = None;
    let mut i = open + 1;
    while i < b.len() && depth > 0 {
        let ch = b[i];
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else if ch == b'\\' && i + 1 < b.len() {
                i += 1;
            }
            i += 1;
            continue;
        }
        match ch {
            b'"' | b'\'' => quote = Some(ch),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

async fn execute_tool_commands(
    ctx: &Context,
    rt: &(impl CommandSource + ?Sized),
    sess: Option<&SharedSession>,
    instruction: &str,
) -> String {
    let commands = parse_tool_commands(instruction);
    if commands.is_empty() {
        return instruction.to_string();
    }
    let tools = match command_agent_tools(ctx, rt, sess).await {
        Ok(tools) => tools,
        Err(err) => {
            tracing::warn!(error = %err, "Failed to get agent tools for command execution");
            return instruction.to_string();
        }
    };
    let by_name: HashMap<&str, &Tool> = tools.iter().map(|t| (t.name.as_str(), t)).collect();
    let mut result = instruction.to_string();
    // Reverse order keeps earlier indices valid.
    for cmd in commands.iter().rev() {
        let replacement =
            execute_single_tool_command(ctx, &by_name, &cmd.tool_name, &cmd.args).await;
        result.replace_range(cmd.start..cmd.end, &replacement);
    }
    result
}

const TOOL_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

async fn execute_single_tool_command(
    ctx: &Context,
    tools: &HashMap<&str, &Tool>,
    name: &str,
    args: &str,
) -> String {
    let Some(tool) = tools.get(name) else {
        tracing::warn!(tool = name, "Tool not found for command execution");
        return format!("Error: tool '{name}' not found");
    };
    let Some(handler) = &tool.handler else {
        return format!("Error: tool '{name}' has no handler");
    };
    let Ok(arguments) = serde_json::to_string(&parse_tool_args(args)) else {
        return format!("Error: failed to marshal arguments for '{name}'");
    };
    let call = ToolCall {
        id: format!("cmd_{name}"),
        kind: "function".into(),
        function: FunctionCall {
            name: name.into(),
            arguments,
        },
        ..Default::default()
    };
    let tool_ctx = ctx.child();
    let outcome = tokio::time::timeout(
        TOOL_COMMAND_TIMEOUT,
        handler.call(&tool_ctx, &call, &NoopRuntime),
    )
    .await;
    tool_ctx.cancel.cancel();
    match outcome {
        Ok(Ok(result)) => result.output.trim().to_string(),
        Ok(Err(err)) => format!("Error executing '{name}': {err}"),
        Err(_) => format!("Error executing '{name}': context deadline exceeded"),
    }
}

/// Go `parseToolArgs`: `key=value` pairs separated by spaces; values may be
/// quoted and are typed by [`parse_value`].
pub(crate) fn parse_tool_args(args: &str) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::new();
    if args.trim().is_empty() {
        return out;
    }
    let (mut key, mut value) = (String::new(), String::new());
    let mut quote: Option<char> = None;
    let mut in_value = false;
    let mut flush = |key: &mut String, value: &mut String, in_value: &mut bool| {
        let k = key.trim();
        if !k.is_empty() {
            out.insert(k.to_string(), parse_value(value.trim()));
        }
        key.clear();
        value.clear();
        *in_value = false;
    };
    for c in args.chars() {
        match c {
            '"' | '\'' if quote.is_none() => quote = Some(c),
            _ if Some(c) == quote => quote = None,
            '=' if !in_value && quote.is_none() => in_value = true,
            ' ' if quote.is_none() && in_value => flush(&mut key, &mut value, &mut in_value),
            _ if in_value => value.push(c),
            _ => key.push(c),
        }
    }
    flush(&mut key, &mut value, &mut in_value);
    out
}

/// Go `parseValue`: bool (Go `strconv.ParseBool` spellings), then int64,
/// then float64, else string.
pub(crate) fn parse_value(s: &str) -> serde_json::Value {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => return true.into(),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => return false.into(),
        _ => {}
    }
    if let Ok(i) = s.parse::<i64>() {
        return i.into();
    }
    if let Ok(f) = s.parse::<f64>() {
        if let Some(n) = serde_json::Number::from_f64(f) {
            return serde_json::Value::Number(n);
        }
    }
    serde_json::Value::String(s.to_string())
}

#[cfg(test)]
mod resolve_tests {
    use super::*;
    use ruagent_config::types::Commands;
    use ruagent_core::tools::{ToolCallResult, ToolHandler, ToolRuntime};

    struct Src {
        commands: Commands,
        tools: Vec<Tool>,
    }

    #[async_trait]
    impl CommandSource for Src {
        fn current_agent_info(&self, _ctx: &Context) -> CurrentAgentInfo {
            CurrentAgentInfo {
                name: "test".into(),
                description: "test description".into(),
                commands: self.commands.clone(),
            }
        }
        async fn current_agent_tools(&self, _ctx: &Context) -> Result<Vec<Tool>> {
            Ok(self.tools.clone())
        }
    }

    struct Echo(&'static str);

    #[async_trait]
    impl ToolHandler for Echo {
        async fn call(
            &self,
            _: &Context,
            call: &ToolCall,
            _: &dyn ToolRuntime,
        ) -> Result<ToolCallResult> {
            Ok(ToolCallResult::success(format!(
                "{}{}",
                self.0, call.function.arguments
            )))
        }
    }

    fn src(cmds: &[(&str, Command)], tools: Vec<Tool>) -> Src {
        let mut commands = Commands::default();
        for (n, c) in cmds {
            commands.insert((*n).into(), c.clone());
        }
        Src { commands, tools }
    }

    fn instr(s: &str) -> Command {
        Command {
            instruction: s.into(),
            ..Default::default()
        }
    }

    fn tool(name: &str, prefix: &'static str) -> Tool {
        Tool {
            name: name.into(),
            handler: Some(Arc::new(Echo(prefix))),
            ..Default::default()
        }
    }

    /// Stand-in evaluator: substitutes `${args[N]}` only.
    struct ArgsEval;
    impl CommandEvaluator for ArgsEval {
        fn evaluate(&self, _: &Context, instruction: &str, args: &[String]) -> String {
            let mut out = instruction.to_string();
            for i in 0..4 {
                out = out.replace(&format!("${{args[{i}]}}"), args.get(i).map_or("", |s| s));
            }
            out
        }
    }

    fn resolve(s: &Src, input: &str, js: bool) -> String {
        let factory: Option<CommandEvaluatorFactory> = js.then(|| {
            Arc::new(|_: Vec<Tool>| Arc::new(ArgsEval) as Arc<dyn CommandEvaluator>)
                as CommandEvaluatorFactory
        });
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(resolve_command_with(
                &Context::background(),
                s,
                input,
                factory,
            ))
    }

    // Go TestResolveCommand_SimpleCommand / CommandNotFound / NotACommand.
    #[test]
    fn simple_unknown_and_plain_input() {
        let s = src(&[("test", instr("This is the test instruction"))], vec![]);
        assert_eq!(resolve(&s, "/test", true), "This is the test instruction");
        assert_eq!(resolve(&s, "/unknown", true), "/unknown");
        assert_eq!(resolve(&s, "regular message", true), "regular message");
    }

    // Go TestResolveCommand_NoEvaluatorRegistered.
    #[test]
    fn no_evaluator_leaves_expressions_unexpanded() {
        let s = src(&[("fix", instr("Fix the file ${args[0]}"))], vec![]);
        assert_eq!(
            resolve(&s, "/fix main.go", false),
            "Fix the file ${args[0]}"
        );
    }

    // Go TestResolveCommand_PositionalArgsWithQuotes (tokenize feeds the evaluator).
    #[test]
    fn quoted_positional_args() {
        let s = src(
            &[("search", instr("Search for ${args[0]} in ${args[1]}"))],
            vec![],
        );
        assert_eq!(
            resolve(&s, r#"/search "hello world" ./src"#, true),
            "Search for hello world in ./src"
        );
    }

    // Go TestResolveCommand_ToolCommand / ToolCommandWithQuotedArgs /
    // ToolCommandNotFound / CombinedPositionalAndTool / ExtraArgsAppended.
    #[test]
    fn tool_commands_and_extra_args() {
        let s = src(
            &[
                ("info", instr("Result: !echo_tool()")),
                (
                    "search",
                    instr(r#"Files: !search_tool(query="hello world" path=/tmp)"#),
                ),
                ("fail", instr("Result: !nonexistent_tool()")),
                (
                    "check",
                    instr("Check ${args[0]} with result: !check_tool()"),
                ),
                ("simple", instr("Do the thing")),
            ],
            vec![
                tool("echo_tool", "hello from tool"),
                tool("search_tool", "searched: "),
                tool("check_tool", "check_output"),
            ],
        );
        assert_eq!(resolve(&s, "/info", true), "Result: hello from tool{}");
        let r = resolve(&s, "/search", true);
        assert!(
            r.starts_with("Files: searched: ") && r.contains("hello world"),
            "{r}"
        );
        let r = resolve(&s, "/fail", true);
        assert!(r.contains("Error") && r.contains("not found"), "{r}");
        assert_eq!(
            resolve(&s, "/check myfile.go", true),
            "Check myfile.go with result: check_output{}"
        );
        assert_eq!(
            resolve(&s, "/simple with extra text", true),
            "Do the thing with extra text"
        );
    }

    // Go TestResolveCommand_AgentOnlyForwardsArgs / TestLookupCommand_AgentTarget.
    #[test]
    fn agent_only_command_forwards_args() {
        let cmd = Command {
            agent: "reviewer".into(),
            ..Default::default()
        };
        let s = src(&[("review", cmd)], vec![]);
        assert_eq!(resolve(&s, "/review check main.go", true), "check main.go");
        assert_eq!(resolve(&s, "/review", true), "");
        let (found, rest) = lookup_command(&Context::background(), &s, "/review x").unwrap();
        assert_eq!(found.agent, "reviewer");
        assert_eq!(rest, "x");
        assert!(lookup_command(&Context::background(), &s, "review").is_none());
    }

    // Go TestTokenize / TestParseToolArgs / TestParseValue (key rows).
    #[test]
    fn tokenize_parse_args_and_values() {
        assert!(tokenize("").is_empty());
        assert_eq!(tokenize(r#"a  "b c" 'd e'"#), ["a", "b c", "d e"]);
        let args = parse_tool_args(r#"name=World count=3 ratio=1.5 on=true q="x y""#);
        assert_eq!(args["name"], "World");
        assert_eq!(args["count"], 3);
        assert_eq!(args["ratio"], 1.5);
        assert_eq!(args["on"], true);
        assert_eq!(args["q"], "x y");
        assert!(parse_tool_args("  ").is_empty());
        assert_eq!(parse_value("1"), serde_json::Value::Bool(true));
        assert_eq!(parse_value("-7"), serde_json::json!(-7));
        assert_eq!(parse_value("abc"), "abc");
    }

    // Go TestParseToolCommands / NestedParentheses (key rows).
    #[test]
    fn parse_tool_commands_handles_nesting_and_quotes() {
        let cmds = parse_tool_commands(r#"a !t(x="(y)" z=(1)) b !u() !bad !v("#);
        let names: Vec<_> = cmds.iter().map(|c| c.tool_name.as_str()).collect();
        assert_eq!(names, ["t", "u"]);
        assert_eq!(cmds[0].args, r#"x="(y)" z=(1)"#);
    }
}
