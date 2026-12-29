//! Port of `runtime.go` `checkBrowserConfig` / `checkHooks`, `toolsets.go`
//! `checkBrowserToolset` / `checkRemoteMCP` / `checkMemory`, `rag.go`
//! `checkRAG` and `small_off.go` `checkOpenAPI` + the profile tables.
//!
//! This is the security boundary of the browser build: config that strict
//! loading would accept but that needs a host process, local files or git is
//! rejected when the session is created instead of being skipped with a
//! warning at load time.

use std::collections::BTreeMap;

use ruagent_config::latest::{AgentConfig, Config, HooksConfig, Toolset};

/// Go `browserWorkingDir`: what relative paths resolve against; no
/// filesystem behind it.
pub const BROWSER_WORKING_DIR: &str = "/";

/// Go build profiles (`docker_agent_wasm_small` tag → `Small`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Default,
    Small,
    /// Default plus `docker_agent_wasm_rag`.
    DefaultWithRag,
}

impl Profile {
    /// Go `browserBuiltinHooks`: builtins that run no process and touch
    /// neither the filesystem nor git.
    pub fn builtin_hooks(self) -> Vec<&'static str> {
        use ruagent_hooks::builtins as b;
        match self {
            Profile::Small => b::portable_builtin_names(),
            _ => vec![
                b::ADD_CONTEXT,
                b::ADD_DATE,
                b::ADD_ENVIRONMENT_INFO,
                b::LIMIT_LARGE_TOOL_RESULTS,
                b::MAX_ITERATIONS,
                b::REDACT_SECRETS,
            ],
        }
    }

    fn has_openapi(self) -> bool {
        self != Profile::Small
    }

    fn has_rag(self) -> bool {
        self == Profile::DefaultWithRag
    }
}

/// Go `checkRemoteMCP`: only remote servers; stdio and catalog refs need a
/// host process and local-only fields would be ignored silently.
pub fn check_remote_mcp(ts: &Toolset) -> Result<(), String> {
    if !ts.command.is_empty() || !ts.args.is_empty() {
        return Err("stdio MCP servers need a host process; only remote servers are supported in the browser".into());
    }
    if !ts.r#ref.is_empty() {
        return Err("MCP catalog references need the Docker MCP gateway; only remote servers are supported in the browser".into());
    }
    if ts.remote.url.is_empty() {
        return Err("mcp toolset requires remote.url in the browser".into());
    }
    if !ts.working_dir.is_empty()
        || !ts.env.is_empty()
        || !ts.config.is_null()
        || !ts.version.is_empty()
        || !ts.path.is_empty()
    {
        return Err(
            "working_dir, env, config, version and path only apply to local MCP servers".into(),
        );
    }
    Ok(())
}

/// Go `checkMemory`: memories live in the session.
pub fn check_memory(ts: &Toolset) -> Result<(), String> {
    if !ts.path.is_empty() {
        return Err("memory path: local files are not available in the browser; memories are kept in memory for the session".into());
    }
    Ok(())
}

/// Go `checkOpenAPI`: only specs fetched over http(s).
///
/// Deviation: Go expands `${...}` in the URL with the JavaScript expander
/// first; the Rust check expands `${env.X}`/`${X}` from the session env.
pub fn check_openapi(ts: &Toolset, env: &BTreeMap<String, String>) -> Result<(), String> {
    let spec = expand_env(&ts.url, env);
    let ok = url::Url::parse(&spec).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty())
    });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "openapi url {spec:?}: only http(s) specs can be fetched in the browser"
        ))
    }
}

fn expand_env(s: &str, env: &BTreeMap<String, String>) -> String {
    let re = regex::Regex::new(r"\$\{(?:env\.)?([A-Za-z_][A-Za-z0-9_]*)\}").unwrap();
    re.replace_all(s, |c: &regex::Captures| {
        env.get(&c[1]).cloned().unwrap_or_default()
    })
    .into_owned()
}

/// Go `checkRAG` (`docker_agent_wasm_rag`): docs must select session
/// documents; nothing is persisted and there is no VCS checkout.
pub fn check_rag(ts: &Toolset, documents: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let Some(cfg) = &ts.rag_config else {
        return Err("rag toolset requires a rag_config block".into());
    };
    let mut errs = Vec::new();
    if cfg.respect_vcs == Some(true) {
        errs.push("respect_vcs: there is no VCS checkout in the browser".to_string());
    }
    let check_docs = |loc: &str, docs: &[String], errs: &mut Vec<String>| {
        let abs = ruagent_rag::manager::get_absolute_paths(BROWSER_WORKING_DIR, docs);
        if let Err(e) =
            ruagent_rag::documents::select_documents(BROWSER_WORKING_DIR, &abs, documents)
        {
            errs.push(format!("{loc}: {e}"));
        }
    };
    check_docs("docs", &cfg.docs, &mut errs);
    for (i, s) in cfg.strategies.iter().enumerate() {
        let loc = format!("strategies[{i}]");
        check_docs(&format!("{loc}.docs"), &s.docs, &mut errs);
        if !s.database.as_string().is_empty() {
            errs.push(format!("{loc}.database: nothing is persisted in the browser; documents are indexed in memory for the session"));
        }
        if s.params
            .get("respect_vcs")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            errs.push(format!(
                "{loc}.respect_vcs: there is no VCS checkout in the browser"
            ));
        }
    }
    join(errs)
}

fn join(errs: Vec<String>) -> Result<(), String> {
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("\n"))
    }
}

/// Go `checkBrowserToolset`. Toolset types the profile does not register
/// are left to strict loading, like Go's `_off` stubs.
pub fn check_browser_toolset(
    ts: &Toolset,
    env: &BTreeMap<String, String>,
    documents: &BTreeMap<String, Vec<u8>>,
    profile: Profile,
) -> Result<(), String> {
    match ts.r#type.as_str() {
        "mcp" => check_remote_mcp(ts),
        "memory" => check_memory(ts),
        "openapi" if profile.has_openapi() => check_openapi(ts, env),
        "rag" if profile.has_rag() => check_rag(ts, documents),
        _ => Ok(()),
    }
}

/// Go `checkHooks`: only browser builtin hooks.
pub fn check_hooks(cfg: Option<&HooksConfig>, loc: &str, profile: Profile) -> Vec<String> {
    let allowed = profile.builtin_hooks();
    let mut errs = Vec::new();
    for (event, matchers) in HooksConfig::events(cfg) {
        for matcher in &matchers.0 {
            for (i, hook) in matcher.hooks.0.iter().enumerate() {
                let kind = if hook.r#type.is_empty() {
                    "command"
                } else {
                    hook.r#type.as_str()
                };
                if kind != "builtin" {
                    errs.push(format!("{loc}.{event}[{i}]: {kind} hooks are not supported in the browser; use builtin hooks"));
                } else if !allowed.contains(&hook.command.as_str()) {
                    errs.push(format!("{loc}.{event}[{i}]: builtin {:?} is not available in the browser (supported: [{}])", hook.command, allowed.join(" ")));
                }
            }
        }
    }
    errs
}

fn check_agent(
    a: &AgentConfig,
    env: &BTreeMap<String, String>,
    documents: &BTreeMap<String, Vec<u8>>,
    profile: Profile,
) -> Vec<String> {
    let loc = format!("agents.{}", a.name);
    let mut errs = Vec::new();
    if !a.add_prompt_files.is_empty() {
        errs.push(format!(
            "{loc}.add_prompt_files: local files are not available in the browser"
        ));
    }
    if a.cache
        .as_ref()
        .is_some_and(|c| c.enabled && !c.path.is_empty())
    {
        errs.push(format!(
            "{loc}.cache.path: local files are not available in the browser"
        ));
    }
    for (j, ts) in a.toolsets.iter().enumerate() {
        if let Err(e) = check_browser_toolset(ts, env, documents, profile) {
            errs.push(format!("{loc}.toolsets[{j}]: {e}"));
        }
    }
    errs.extend(check_hooks(
        a.hooks.as_ref(),
        &format!("{loc}.hooks"),
        profile,
    ));
    errs
}

/// Go `checkBrowserConfig`: every problem is reported (Go `errors.Join`).
pub fn check_browser_config(
    cfg: &Config,
    agent_name: &str,
    env: &BTreeMap<String, String>,
    documents: &BTreeMap<String, Vec<u8>>,
    profile: Profile,
) -> Result<(), String> {
    if !agent_name.is_empty() && !cfg.agents.0.iter().any(|a| a.name == agent_name) {
        return Err(format!("agent {agent_name:?} not found"));
    }
    join(
        cfg.agents
            .0
            .iter()
            .flat_map(|a| check_agent(a, env, documents, profile))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn cfg(yaml: &str) -> Config {
        ruagent_config::latest::parse(yaml.as_bytes()).unwrap()
    }

    fn check(yaml: &str, profile: Profile) -> Result<(), String> {
        check_browser_config(&cfg(yaml), "", &BTreeMap::new(), &BTreeMap::new(), profile)
    }

    // Go TestOpenSessionRejectsUnsupportedConfig, key rows.
    #[test]
    fn rejects_host_only_config() {
        let rows = [
            (
                "toolsets: [{type: mcp, command: npx}]",
                "stdio MCP servers need a host process",
            ),
            (
                "toolsets: [{type: mcp, ref: docker:x}]",
                "MCP catalog references",
            ),
            (
                "toolsets: [{type: memory, path: m.db}]",
                "memory path: local files",
            ),
            (
                "toolsets: [{type: openapi, url: ./spec.yaml}]",
                "only http(s) specs",
            ),
            (
                "add_prompt_files: [AGENTS.md]",
                "add_prompt_files: local files",
            ),
            (
                "cache: {enabled: true, path: c.json}",
                "cache.path: local files",
            ),
            (
                "hooks: {turn_start: [{type: command, command: ls}]}",
                "command hooks are not supported",
            ),
            (
                "hooks: {turn_start: [{type: builtin, command: add_git_status}]}",
                "builtin \"add_git_status\" is not available",
            ),
        ];
        for (agent, want) in rows {
            let yaml = format!("agents:\n  root:\n    model: openai/gpt-4o\n    {agent}\n");
            let err = check(&yaml, Profile::Default).unwrap_err();
            assert!(err.contains(want), "{agent}: {err}");
            assert!(err.starts_with("agents.root."), "{err}");
        }
        // Config parsing already rejects an MCP toolset with neither command,
        // remote nor ref; the browser check still guards the bare struct.
        let bare = Toolset {
            r#type: "mcp".into(),
            ..Default::default()
        };
        assert_eq!(
            check_remote_mcp(&bare).unwrap_err(),
            "mcp toolset requires remote.url in the browser"
        );
        let mut local = bare.clone();
        local.remote.url = "https://x".into();
        local.working_dir = "/w".into();
        assert!(check_remote_mcp(&local)
            .unwrap_err()
            .contains("only apply to local MCP servers"));
    }

    // Go TestOpenSessionAcceptsRemoteMCPAndBuiltinHooks.
    #[test]
    fn accepts_remote_mcp_and_browser_hooks() {
        let yaml = "agents:\n  root:\n    model: openai/gpt-4o\n    toolsets: [{type: mcp, remote: {url: 'https://x/mcp'}}, {type: openapi, url: 'https://${env.HOST}/o.json'}]\n    hooks: {turn_start: [{type: builtin, command: add_date}]}\n";
        let env = BTreeMap::from([("HOST".to_string(), "api.example.com".to_string())]);
        check_browser_config(&cfg(yaml), "root", &env, &BTreeMap::new(), Profile::Default).unwrap();
        // add_context is a default-profile builtin only.
        let ctx = "agents:\n  root:\n    model: openai/gpt-4o\n    hooks: {turn_start: [{type: builtin, command: add_context}]}\n";
        check(ctx, Profile::Default).unwrap();
        assert!(check(ctx, Profile::Small).is_err());
        // Small leaves openapi to strict loading.
        check("agents:\n  root:\n    model: openai/gpt-4o\n    toolsets: [{type: openapi, url: ./x}]\n", Profile::Small).unwrap();
    }

    #[test]
    fn unknown_agent_and_errors_are_joined() {
        let c = cfg("agents:\n  root:\n    model: openai/gpt-4o\n    add_prompt_files: [a]\n    toolsets: [{type: memory, path: x}]\n");
        assert_eq!(
            check_browser_config(
                &c,
                "nope",
                &BTreeMap::new(),
                &BTreeMap::new(),
                Profile::Default
            )
            .unwrap_err(),
            "agent \"nope\" not found"
        );
        let err =
            check_browser_config(&c, "", &BTreeMap::new(), &BTreeMap::new(), Profile::Default)
                .unwrap_err();
        assert_eq!(err.lines().count(), 2);
    }

    // Go TestRAG* (rag_test.go), key rows.
    #[test]
    fn rag_requires_session_documents_and_no_persistence() {
        let docs = BTreeMap::from([("guide/a.md".to_string(), b"x".to_vec())]);
        let ts = |rag: &str| -> Toolset {
            let c = cfg(&format!("agents:\n  root:\n    model: openai/gpt-4o\n    toolsets: [{{type: rag, rag_config: {rag}}}]\n"));
            c.agents.0[0].toolsets[0].clone()
        };
        check_rag(&ts("{docs: [guide]}"), &docs).unwrap();
        assert!(check_rag(&ts("{docs: [other]}"), &docs)
            .unwrap_err()
            .contains("selects none"));
        assert!(check_rag(&ts("{docs: [guide], respect_vcs: true}"), &docs)
            .unwrap_err()
            .contains("no VCS checkout"));
        let err = check_rag(&ts("{docs: [guide], strategies: [{type: chunked-embeddings, docs: [guide], database: ./db.sqlite}]}"), &docs).unwrap_err();
        assert!(err.contains("strategies[0].database"), "{err}");
        let mut no_cfg = ts("{docs: [guide]}");
        no_cfg.rag_config = None;
        assert_eq!(
            check_rag(&no_cfg, &docs).unwrap_err(),
            "rag toolset requires a rag_config block"
        );
        // Without the rag profile the toolset is left to strict loading.
        check_browser_toolset(
            &ts("{docs: [other]}"),
            &BTreeMap::new(),
            &docs,
            Profile::Default,
        )
        .unwrap();
    }
}
