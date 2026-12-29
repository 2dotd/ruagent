//! Port of docker-agent `pkg/runtime/hooks_wiring_test.go`
//! (`TestHooksExecWiresAgentFlagsToBuiltins`), plus port-added checks of
//! the working directory the executors run in.
//!
//! `TestModelHookFactoryIsRegistered` needs `RegisterModelHook`, which takes
//! the provider registry; it lands with the model switcher.
//! `hooks_isolation_test.go` needs teamloader workspaces and
//! `WithAutoInjector`, neither of which the runtime crate has.

use std::sync::Arc;

use ruagent_core::Context;
use ruagent_hooks::{EventType, Input as HInput};

use crate::agent::Agent;
use crate::runtime::hooks::{HookDispatcher, HookResult, Input};
use crate::runtime::LocalRuntime;
use crate::team::Team;
use crate::testutil::FakeProvider;

fn runtime_for(a: Arc<Agent>) -> (LocalRuntime, Arc<Agent>) {
    let rt = LocalRuntime::builder(Team::new(vec![a.clone()]))
        .with_session_compaction(false)
        .build()
        .unwrap();
    (rt, a)
}

#[tokio::test]
async fn hooks_exec_wires_agent_flags_to_builtins() {
    struct Case {
        name: &'static str,
        add_date: bool,
        add_prompt_files: Vec<String>,
        add_environment_info: bool,
        want_only_limiter: bool,
        want_turn_start: bool,
        want_sess_start: bool,
    }
    let case = |name| Case {
        name,
        add_date: false,
        add_prompt_files: Vec::new(),
        add_environment_info: false,
        want_only_limiter: false,
        want_turn_start: false,
        want_sess_start: false,
    };
    let cases = [
        Case {
            want_only_limiter: true,
            ..case("no flags: only large-result limiter")
        },
        Case {
            add_date: true,
            want_turn_start: true,
            ..case("AddDate wires turn_start")
        },
        Case {
            add_prompt_files: vec!["PROMPT.md".into()],
            want_turn_start: true,
            ..case("AddPromptFiles wires turn_start")
        },
        Case {
            add_environment_info: true,
            want_sess_start: true,
            ..case("AddEnvironmentInfo wires session_start")
        },
        Case {
            add_date: true,
            add_prompt_files: vec!["PROMPT.md".into()],
            add_environment_info: true,
            want_turn_start: true,
            want_sess_start: true,
            ..case("all flags route to their respective events")
        },
    ];

    for tc in cases {
        let a = Agent::builder("root", "instructions")
            .with_model(FakeProvider::new("test/mock-model"))
            .with_add_date(tc.add_date)
            .with_add_prompt_files(tc.add_prompt_files.clone())
            .with_add_environment_info(tc.add_environment_info)
            .build();
        let (rt, a) = runtime_for(a);
        let exec = rt
            .hooks_exec(&a)
            .unwrap_or_else(|| panic!("{}: no executor", tc.name));

        // hooks_exec is read-only after build, so calling it twice returns
        // the same executor.
        assert!(
            std::ptr::eq(exec, rt.hooks_exec(&a).unwrap()),
            "{}: hooks_exec must be stable across calls",
            tc.name
        );
        assert!(
            exec.has(&EventType::TOOL_RESPONSE_TRANSFORM),
            "{}: large-result limiter must be wired for every agent",
            tc.name
        );
        if tc.want_only_limiter {
            assert!(!exec.has(&EventType::TURN_START), "{}", tc.name);
            assert!(!exec.has(&EventType::SESSION_START), "{}", tc.name);
            continue;
        }
        assert_eq!(
            tc.want_turn_start,
            exec.has(&EventType::TURN_START),
            "{}: turn_start activation must match flags",
            tc.name
        );
        assert_eq!(
            tc.want_sess_start,
            exec.has(&EventType::SESSION_START),
            "{}: session_start activation must match flags",
            tc.name
        );

        // Smoke dispatch of the builtins on the runtime's private registry.
        let dir = tempfile::tempdir().unwrap();
        if tc.want_turn_start {
            let mut input = HInput {
                session_id: "test-session".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                ..Default::default()
            };
            let res = exec
                .dispatch(&Context::background(), &EventType::TURN_START, &mut input)
                .await
                .unwrap();
            assert!(res.allowed, "{}: turn_start dispatch must succeed", tc.name);
        }
        if tc.want_sess_start {
            let mut input = HInput {
                session_id: "test-session".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                source: "startup".into(),
                ..Default::default()
            };
            let res = exec
                .dispatch(
                    &Context::background(),
                    &EventType::SESSION_START,
                    &mut input,
                )
                .await
                .unwrap();
            assert!(
                res.allowed,
                "{}: session_start dispatch must succeed",
                tc.name
            );
        }
    }
}

/// Port-added: Go `WithWorkingDir` sets the directory the executors run
/// in, and `NewLocalRuntime` defaults it to the process cwd.
#[tokio::test]
async fn working_dir_defaults_to_cwd_and_reaches_prompt_file_hooks() {
    let a = Agent::builder("root", "")
        .with_model(FakeProvider::new("test/mock-model"))
        .build();
    let (rt, _) = runtime_for(a);
    assert_eq!(
        rt.working_dir(),
        std::env::current_dir().unwrap().to_string_lossy()
    );

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("PROMPT.md"), "project rules").unwrap();
    let a = Agent::builder("root", "")
        .with_model(FakeProvider::new("test/mock-model"))
        .with_add_prompt_files(vec!["PROMPT.md".into()])
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a.clone()]))
        .with_working_dir(dir.path().to_string_lossy())
        .build()
        .unwrap();
    assert_eq!(rt.working_dir(), dir.path().to_string_lossy());

    // The hook input carries no cwd: the executor fills in its own.
    let res = rt
        .inner
        .hooks
        .as_ref()
        .unwrap()
        .dispatch(&Context::background(), &a, "turn_start", Input::default())
        .await
        .expect("add_prompt_files has an opinion");
    assert!(
        res.additional_context.contains("project rules"),
        "{}",
        res.additional_context
    );
}

/// Port-added: an explicit `with_hooks` dispatcher replaces the built
/// executors (Rust test seam).
#[tokio::test]
async fn explicit_hook_dispatcher_replaces_the_built_executors() {
    struct NoHooks;
    #[async_trait::async_trait]
    impl HookDispatcher for NoHooks {
        async fn dispatch(&self, _: &Context, _: &Agent, _: &str, _: Input) -> Option<HookResult> {
            None
        }
    }
    let a = Agent::builder("root", "")
        .with_model(FakeProvider::new("test/mock-model"))
        .build();
    let rt = LocalRuntime::builder(Team::new(vec![a.clone()]))
        .with_hooks(Arc::new(NoHooks))
        .build()
        .unwrap();
    assert!(rt.hooks_exec(&a).is_none());
}
