//! Port of `script_shell_test.go`, 1:1. The command helpers mirror
//! `helpers_other_test.go`; the tests that spawn a shell are `cfg(unix)`
//! (Go mirrors them for PowerShell in `helpers_windows_test.go`).

use ruagent_core::tools::NoopRuntime;

use super::*;

fn cfg(cmd: &str) -> ScriptShellToolConfig {
    ScriptShellToolConfig {
        cmd: cmd.into(),
        ..Default::default()
    }
}

fn tools_of(pairs: Vec<(&str, ScriptShellToolConfig)>) -> BTreeMap<String, ScriptShellToolConfig> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn args(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn string_arg(description: &str) -> Value {
    json!({"description": description, "type": "string"})
}

async fn all_tools(ts: &ScriptToolSet) -> Vec<Tool> {
    ts.tools(&Context::background()).await.unwrap()
}

async fn call(tool: &Tool, arguments: &str) -> ToolCallResult {
    let call = ToolCall::function("1", &tool.name, arguments);
    tool.handler
        .as_ref()
        .unwrap()
        .call(&Context::background(), &call, &NoopRuntime)
        .await
        .unwrap()
}

#[cfg(unix)]
fn same_path(want: &str, got: &str) {
    let want = std::fs::canonicalize(want).unwrap();
    let got = std::fs::canonicalize(got).unwrap();
    assert_eq!(want, got);
}

/// Go `TestNewScript_Empty`.
#[tokio::test]
async fn new_script_empty() {
    let ts = ScriptToolSet::new(BTreeMap::new(), None).unwrap();
    assert!(all_tools(&ts).await.is_empty());
}

/// Go `TestNewScript_ToolNoArg`.
#[tokio::test]
async fn new_script_tool_no_arg() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "get_ip",
            ScriptShellToolConfig {
                description: "Get public IP".into(),
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap();
    let all = all_tools(&ts).await;
    assert_eq!(all.len(), 1);
    assert_eq!(
        all[0].parameters,
        json!({"type": "object", "properties": {}})
    );
}

/// Go `TestNewScript_Tool`.
#[tokio::test]
async fn new_script_tool() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "github_user_repos",
            ScriptShellToolConfig {
                description: "List GitHub repositories of the provided user".into(),
                args: args(&[(
                    "username",
                    string_arg("GitHub username to get the repository list for"),
                )]),
                required: vec!["username".into()],
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap();
    let all = all_tools(&ts).await;
    assert_eq!(all.len(), 1);
    assert_eq!(
        all[0].parameters,
        json!({
            "type": "object",
            "properties": {
                "username": {
                    "description": "GitHub username to get the repository list for",
                    "type": "string"
                }
            },
            "required": ["username"]
        })
    );
}

/// Go `TestNewScript_Typo`.
#[test]
fn new_script_typo() {
    let err = ScriptToolSet::new(
        tools_of(vec![(
            "docker_images",
            ScriptShellToolConfig {
                description: "List running Docker containers".into(),
                cmd: "docker images $image".into(),
                args: args(&[("img", string_arg("Docker image to list"))]),
                required: vec!["img".into()],
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap_err();
    assert!(
        err.contains("tool 'docker_images' uses undefined args: [image]"),
        "{err}"
    );
}

/// Go `TestNewScript_JSEnvRefInCmd`.
#[test]
fn new_script_js_env_ref_in_cmd() {
    let err = ScriptToolSet::new(
        tools_of(vec![("deploy", cfg("deploy --token ${env.TOKEN}"))]),
        None,
    )
    .unwrap_err();
    assert!(err.contains("uses ${env.TOKEN} in cmd"), "{err}");
    assert!(err.contains(r#"env: {TOKEN: "${env.TOKEN}"}"#), "{err}");
}

/// Go `TestNewScript_ArgEnvCollision`.
#[test]
fn new_script_arg_env_collision() {
    let err = ScriptToolSet::new(
        tools_of(vec![(
            "greet",
            ScriptShellToolConfig {
                cmd: "echo $name".into(),
                args: args(&[("name", json!({"type": "string"}))]),
                required: vec!["name".into()],
                env: [("name".to_string(), "static".to_string())].into(),
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap_err();
    assert!(
        err.contains("declares 'name' both in args and env"),
        "{err}"
    );
}

/// Go `TestNewScript_MissingRequired`.
#[test]
fn new_script_missing_required() {
    let err = ScriptToolSet::new(
        tools_of(vec![(
            "docker_images",
            ScriptShellToolConfig {
                description: "List running Docker containers".into(),
                cmd: "docker images $image".into(),
                args: args(&[("image", string_arg("Docker image to list"))]),
                required: vec!["img".into()],
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap_err();
    assert!(
        err.contains("tool 'docker_images' has required arg 'img' which is not defined in args"),
        "{err}"
    );
}

/// Go `TestNewScript_NumberArg`: JSON numbers reach the script as `3`, not `3.0`.
#[cfg(unix)]
#[tokio::test]
async fn new_script_number_arg() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "repeat",
            ScriptShellToolConfig {
                description: "Repeat a message N times".into(),
                cmd: "for i in $(seq 1 $count); do echo $message; done".into(),
                args: args(&[
                    ("message", string_arg("Message to repeat")),
                    (
                        "count",
                        json!({"description": "Number of repetitions", "type": "number"}),
                    ),
                ]),
                required: vec!["message".into(), "count".into()],
                ..Default::default()
            },
        )]),
        Some(std::env::vars().map(|(k, v)| format!("{k}={v}")).collect()),
    )
    .unwrap();
    let all = all_tools(&ts).await;
    assert_eq!(all.len(), 1);
    let result = call(&all[0], r#"{"message": "hello", "count": 3}"#).await;
    assert!(!result.is_error, "unexpected error: {}", result.output);
    assert_eq!(result.output, "hello\nhello\nhello\n");
}

/// Go `TestScriptShellTool_DropsUndeclaredArgs`.
#[cfg(unix)]
#[tokio::test]
async fn script_shell_tool_drops_undeclared_args() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "echo_name",
            ScriptShellToolConfig {
                cmd: "env".into(),
                args: args(&[("name", string_arg("who to greet"))]),
                required: vec!["name".into()],
                ..Default::default()
            },
        )]),
        Some(vec![]),
    )
    .unwrap();
    let all = all_tools(&ts).await;
    let result = call(
        &all[0],
        r#"{"name": "alice", "LD_PRELOAD": "/tmp/evil.so"}"#,
    )
    .await;
    assert!(!result.is_error, "unexpected error: {}", result.output);
    assert!(result.output.contains("name=alice"), "{}", result.output);
    assert!(!result.output.contains("LD_PRELOAD"));
}

/// Go `TestScriptShellTool_PerToolEnvAndWorkingDir`. Go sets process env
/// vars; the port uses unique names so parallel tests do not collide.
#[cfg(unix)]
#[tokio::test]
async fn script_shell_tool_per_tool_env_and_working_dir() {
    let work_dir = tempfile::tempdir().unwrap();
    let work = work_dir.path().to_str().unwrap().to_string();
    // SAFETY: names unique to this test; nothing else reads them.
    unsafe {
        std::env::set_var("RUAGENT_SCRIPT_TEST_TOKEN", "tok");
        std::env::set_var("RUAGENT_SCRIPT_TEST_DIR", &work);
    }
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "show_env",
            ScriptShellToolConfig {
                cmd: r#"printf '%s|%s|%s' "$TOOL_VALUE" "$TOOL_LITERAL" "$(pwd)""#.into(),
                env: [
                    (
                        "TOOL_VALUE".to_string(),
                        "v-${env.RUAGENT_SCRIPT_TEST_TOKEN}".to_string(),
                    ),
                    ("TOOL_LITERAL".to_string(), "pa$$word".to_string()),
                ]
                .into(),
                working_dir: "${env.RUAGENT_SCRIPT_TEST_DIR}".into(),
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap();
    let all = all_tools(&ts).await;
    let result = call(&all[0], "{}").await;
    assert!(!result.is_error, "unexpected error: {}", result.output);
    let parts: Vec<&str> = result.output.split('|').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0], "v-tok");
    assert_eq!(parts[1], "pa$$word");
    same_path(&work, parts[2].trim());
}

/// Go `TestCreateScriptToolSet_EnvPrecedence`: declared args > per-tool env
/// > toolset env > OS env.
#[cfg(unix)]
#[tokio::test]
async fn create_script_tool_set_env_precedence() {
    // SAFETY: names unique to this test; nothing else reads them.
    unsafe {
        for k in ["OS", "TOOLSET", "TOOL", "ARG"] {
            std::env::set_var(format!("RUAGENT_SCRIPT_PREC_{k}"), "from-os");
        }
    }
    let toolset = Toolset {
        r#type: "script".into(),
        env: [
            ("RUAGENT_SCRIPT_PREC_TOOLSET", "from-toolset"),
            ("RUAGENT_SCRIPT_PREC_TOOL", "from-toolset"),
            ("RUAGENT_SCRIPT_PREC_ARG", "from-toolset"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect(),
        shell: tools_of(vec![(
            "show_env",
            ScriptShellToolConfig {
                cmd: "env".into(),
                env: [(
                    "RUAGENT_SCRIPT_PREC_TOOL".to_string(),
                    "from-tool".to_string(),
                )]
                .into(),
                args: args(&[("RUAGENT_SCRIPT_PREC_ARG", json!({"type": "string"}))]),
                required: vec!["RUAGENT_SCRIPT_PREC_ARG".into()],
                ..Default::default()
            },
        )]),
        ..Default::default()
    };
    let ts = ScriptToolSet::create(
        &Context::background(),
        &toolset,
        "",
        &ruagent_platform::environment::OsEnvProvider,
    )
    .await
    .unwrap();
    let all = all_tools(&ts).await;
    let result = call(&all[0], r#"{"RUAGENT_SCRIPT_PREC_ARG": "from-arg"}"#).await;
    assert!(!result.is_error, "unexpected error: {}", result.output);
    for want in [
        "RUAGENT_SCRIPT_PREC_OS=from-os\n",
        "RUAGENT_SCRIPT_PREC_TOOLSET=from-toolset\n",
        "RUAGENT_SCRIPT_PREC_TOOL=from-tool\n",
        "RUAGENT_SCRIPT_PREC_ARG=from-arg\n",
    ] {
        assert!(result.output.contains(want), "missing {want:?}");
    }
}

/// Go `TestScriptShellTool_PerToolEnvOverridesToolsetEnv`.
#[cfg(unix)]
#[tokio::test]
async fn script_shell_tool_per_tool_env_overrides_toolset_env() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "show_env",
            ScriptShellToolConfig {
                cmd: r#"printf '%s' "$SHARED""#.into(),
                env: [("SHARED".to_string(), "per-tool".to_string())].into(),
                ..Default::default()
            },
        )]),
        Some(vec!["SHARED=toolset".into()]),
    )
    .unwrap();
    let all = all_tools(&ts).await;
    let result = call(&all[0], "{}").await;
    assert!(!result.is_error, "unexpected error: {}", result.output);
    assert_eq!(result.output, "per-tool");
}

/// Go `TestScriptShellTool_RejectsNULInValue`.
#[tokio::test]
async fn script_shell_tool_rejects_nul_in_value() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "echo_name",
            ScriptShellToolConfig {
                cmd: "echo $name".into(),
                args: args(&[("name", string_arg("who to greet"))]),
                required: vec!["name".into()],
                ..Default::default()
            },
        )]),
        Some(vec![]),
    )
    .unwrap();
    let all = all_tools(&ts).await;
    let result = call(&all[0], "{\"name\": \"alice\\u0000extra\"}").await;
    assert!(result.is_error);
    assert!(result.output.contains("NUL byte"), "{}", result.output);
}

/// Go `TestScriptToolSet_InstructionsNoDescription`.
#[test]
fn script_tool_set_instructions_no_description() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "greet",
            ScriptShellToolConfig {
                cmd: "echo hello ${name}".into(),
                args: args(&[("name", json!({"type": "string"}))]),
                required: vec!["name".into()],
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap();
    let instructions = ts.instructions();
    assert!(instructions.contains("greet"));
    assert!(instructions.contains("`name`"));
    assert!(instructions.contains("(required)"));
    assert!(!instructions.contains("`name`: "));
}

/// Go `TestScriptToolSet_InstructionsNilArgDef`.
#[test]
fn script_tool_set_instructions_nil_arg_def() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "greet",
            ScriptShellToolConfig {
                cmd: "echo hello ${name}".into(),
                args: args(&[("name", Value::Null)]),
                required: vec!["name".into()],
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap();
    assert!(ts.instructions().contains("`name`"));
}

/// Go `TestScriptToolSet_InstructionsNonMapArgDef`.
#[test]
fn script_tool_set_instructions_non_map_arg_def() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "greet",
            ScriptShellToolConfig {
                cmd: "echo hello ${name}".into(),
                args: args(&[("name", json!("string"))]),
                required: vec!["name".into()],
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap();
    assert!(ts.instructions().contains("`name`"));
}

/// Go `TestScriptToolSet_DeterministicOrdering`.
#[tokio::test]
async fn script_tool_set_deterministic_ordering() {
    let two = |desc: &str, cmd: &str, a: (&str, &str), b: (&str, &str)| ScriptShellToolConfig {
        description: desc.into(),
        cmd: cmd.into(),
        args: args(&[
            (a.0, json!({"type": "string", "description": a.1})),
            (b.0, json!({"type": "string", "description": b.1})),
        ]),
        required: vec![a.0.into(), b.0.into()],
        ..Default::default()
    };
    let ts = ScriptToolSet::new(
        tools_of(vec![
            (
                "gamma",
                two(
                    "Third tool",
                    "echo $z $a",
                    ("z", "last arg"),
                    ("a", "first arg"),
                ),
            ),
            (
                "alpha",
                two(
                    "First tool",
                    "echo $m $b",
                    ("m", "middle arg"),
                    ("b", "earlier arg"),
                ),
            ),
            (
                "beta",
                ScriptShellToolConfig {
                    description: "Second tool".into(),
                    cmd: "echo beta".into(),
                    ..Default::default()
                },
            ),
        ]),
        None,
    )
    .unwrap();

    let names: Vec<String> = all_tools(&ts).await.into_iter().map(|t| t.name).collect();
    assert_eq!(names, ["alpha", "beta", "gamma"]);

    let ins = ts.instructions();
    let (alpha, beta, gamma) = (
        ins.find("### alpha").unwrap(),
        ins.find("### beta").unwrap(),
        ins.find("### gamma").unwrap(),
    );
    assert!(alpha < beta && beta < gamma);
    let alpha_section = &ins[alpha..beta];
    assert!(alpha_section.find("`b`").unwrap() < alpha_section.find("`m`").unwrap());
    let gamma_section = &ins[gamma..];
    assert!(gamma_section.find("`a`").unwrap() < gamma_section.find("`z`").unwrap());
}

/// Go `TestNewScript_ArgWithoutType`.
#[tokio::test]
async fn new_script_arg_without_type() {
    let ts = ScriptToolSet::new(
        tools_of(vec![(
            "greet",
            ScriptShellToolConfig {
                description: "Greet someone".into(),
                cmd: "echo Hello $name".into(),
                args: args(&[("name", json!({"description": "Name to greet"}))]),
                required: vec!["name".into()],
                ..Default::default()
            },
        )]),
        None,
    )
    .unwrap();
    let all = all_tools(&ts).await;
    assert_eq!(
        all[0].parameters,
        json!({
            "type": "object",
            "properties": {"name": {"description": "Name to greet", "type": "string"}},
            "required": ["name"]
        })
    );
}

/// Go `TestScriptToolSetWorkspace`.
#[cfg(unix)]
#[tokio::test]
async fn script_tool_set_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().to_str().unwrap().to_string();
    let nested = dir.path().join("nested");
    std::fs::create_dir(&nested).unwrap();
    let other = tempfile::tempdir().unwrap();
    let other_path = other.path().to_str().unwrap().to_string();
    for (name, override_, want) in [
        ("default", String::new(), base.clone()),
        (
            "relative",
            "nested".to_string(),
            nested.to_str().unwrap().to_string(),
        ),
        ("absolute", other_path.clone(), other_path.clone()),
    ] {
        let toolset = Toolset {
            shell: tools_of(vec![(
                "where",
                ScriptShellToolConfig {
                    cmd: "pwd".into(),
                    working_dir: override_,
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let ts = ScriptToolSet::create(
            &Context::background(),
            &toolset,
            &base,
            &ruagent_platform::environment::MapEnvProvider::default(),
        )
        .await
        .unwrap();
        let all = all_tools(&ts).await;
        let result = call(&all[0], "").await;
        assert!(!result.is_error, "{name}: {}", result.output);
        same_path(&want, result.output.trim());
    }
}

/// Port-side: Go `%v` formatting of JSON argument values.
#[test]
fn go_value_formats_like_percent_v() {
    assert_eq!(go_value(&json!(3)), "3");
    assert_eq!(go_value(&json!(3.0)), "3");
    assert_eq!(go_value(&json!(0.5)), "0.5");
    assert_eq!(go_value(&json!(true)), "true");
    assert_eq!(go_value(&json!(["a", 1])), "[a 1]");
    assert_eq!(go_value(&json!({"b": 1, "a": "x"})), "map[a:x b:1]");
}
