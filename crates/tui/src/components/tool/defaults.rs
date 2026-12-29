//! Port of `docker-agent/pkg/tui/components/tool/defaults/defaults.go`:
//! supplies the full builtin tool renderer bundle.

use std::sync::Arc;

use ruagent_tools::builtin::{
    filesystem::{
        TOOL_NAME_DIRECTORY_TREE, TOOL_NAME_EDIT_FILE, TOOL_NAME_LIST_DIRECTORY, TOOL_NAME_READ_FILE,
        TOOL_NAME_READ_MULTIPLE_FILES, TOOL_NAME_SEARCH_FILES_CONTENT, TOOL_NAME_WRITE_FILE,
    },
    handoff::TOOL_NAME_HANDOFF,
    plan::{
        TOOL_NAME_EXPORT_PLAN_TO_FILE, TOOL_NAME_GET_PLAN_STATUS, TOOL_NAME_SET_PLAN_STATUS,
        TOOL_NAME_UPDATE_PLAN_FROM_FILE, TOOL_NAME_WRITE_PLAN,
    },
    shell::TOOL_NAME_SHELL,
    todo::{
        TOOL_NAME_CREATE_TODO, TOOL_NAME_CREATE_TODOS, TOOL_NAME_LIST_TODOS,
        TOOL_NAME_UPDATE_TODOS,
    },
    transfertask::TOOL_NAME_TRANSFER_TASK,
    userprompt::TOOL_NAME_USER_PROMPT,
};

use crate::components::tool::{
    codemode, directorytree, editfile, handoff, listdirectory, plantool, readfile, readmultiplefiles,
    searchfilescontent, shell, todotool, transfertask, userprompt, writefile, Builder, Registry,
};

/// Creates an independent registry with all builtin renderers (`defaults.NewRegistry`).
pub fn new_registry() -> Registry {
    let builders: [(&str, Builder); 21] = [
        (
            "run_tools_with_javascript",
            Arc::new(|ar, msg, ss| Some(codemode::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_TRANSFER_TASK,
            Arc::new(|ar, msg, ss| Some(transfertask::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_HANDOFF,
            Arc::new(|ar, msg, ss| Some(handoff::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_EDIT_FILE,
            Arc::new(|ar, msg, ss| Some(editfile::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_WRITE_FILE,
            Arc::new(|ar, msg, ss| Some(writefile::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_READ_FILE,
            Arc::new(|ar, msg, ss| Some(readfile::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_READ_MULTIPLE_FILES,
            Arc::new(|ar, msg, ss| Some(readmultiplefiles::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_LIST_DIRECTORY,
            Arc::new(|ar, msg, ss| Some(listdirectory::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_DIRECTORY_TREE,
            Arc::new(|ar, msg, ss| Some(directorytree::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_SEARCH_FILES_CONTENT,
            Arc::new(|ar, msg, ss| Some(searchfilescontent::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_SHELL,
            Arc::new(|ar, msg, ss| Some(shell::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_USER_PROMPT,
            Arc::new(|ar, msg, ss| Some(userprompt::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_CREATE_TODO,
            Arc::new(|ar, msg, ss| Some(todotool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_CREATE_TODOS,
            Arc::new(|ar, msg, ss| Some(todotool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_UPDATE_TODOS,
            Arc::new(|ar, msg, ss| Some(todotool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_LIST_TODOS,
            Arc::new(|ar, msg, ss| Some(todotool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_WRITE_PLAN,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_SET_PLAN_STATUS,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_GET_PLAN_STATUS,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_UPDATE_PLAN_FROM_FILE,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
        (
            TOOL_NAME_EXPORT_PLAN_TO_FILE,
            Arc::new(|ar, msg, ss| Some(plantool::new(ar, msg, ss))),
        ),
    ];
    let r = Registry::new();
    for (key, b) in builders {
        r.register_builtin(key, b);
    }
    r.register_cache_invalidator(Arc::new(editfile::render::invalidate_caches));
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
    use ruagent_tools::builtin::plan::{TOOL_NAME_DELETE_PLAN, TOOL_NAME_LIST_PLANS, TOOL_NAME_READ_PLAN};

    use crate::animation::Runtime;
    use crate::components::tool::defaulttool;
    use crate::service::StaticSessionState;
    use crate::styles;
    use crate::types::{tool_call_message, ToolStatus};

    #[test]
    fn test_builtin_routing() {
        let _guard = styles::test_lock();
        let cases: [(&str, &str, &str, Option<serde_json::Value>, Builder); 2] = [
            (
                TOOL_NAME_SHELL,
                r#"{"cmd":"echo hello","timeout":10}"#,
                "hello",
                None,
                Arc::new(|ar, msg, ss| Some(shell::new(ar, msg, ss))),
            ),
            (
                TOOL_NAME_READ_FILE,
                r#"{"path":"test.txt"}"#,
                "body",
                Some(serde_json::json!({"line_count": 42})),
                Arc::new(|ar, msg, ss| Some(readfile::new(ar, msg, ss))),
            ),
        ];

        for (name, args, result, meta, builder) in cases {
            let ar = Runtime::new();
            let state: Arc<dyn crate::service::SessionStateReader> =
                Arc::new(StaticSessionState::default());
            let mut msg = tool_call_message(
                "root",
                ToolCall {
                    function: FunctionCall {
                        name: name.to_string(),
                        arguments: args.to_string(),
                    },
                    ..Default::default()
                },
                Tool {
                    name: name.to_string(),
                    ..Default::default()
                },
                ToolStatus::Completed,
            );
            msg.content = result.to_string();
            msg.tool_result = Some(ToolCallResult {
                output: result.to_string(),
                meta,
                ..Default::default()
            });
            let msg_arc = Arc::new(Mutex::new(msg));
            let mut view = new_registry().new_view(Arc::clone(&ar), Arc::clone(&msg_arc), Arc::clone(&state));
            let mut expected = builder(Arc::clone(&ar), Arc::clone(&msg_arc), Arc::clone(&state)).unwrap();
            let mut generic = defaulttool::new(ar, msg_arc, state);
            view.set_size(120, 0);
            expected.set_size(120, 0);
            generic.set_size(120, 0);
            assert_eq!(expected.view(), view.view());
            assert_ne!(generic.view(), view.view());
        }
    }

    #[test]
    fn test_plan_tools_routing() {
        let _guard = styles::test_lock();
        let cases = [
            (TOOL_NAME_WRITE_PLAN, true),
            (TOOL_NAME_SET_PLAN_STATUS, true),
            (TOOL_NAME_GET_PLAN_STATUS, true),
            (TOOL_NAME_UPDATE_PLAN_FROM_FILE, true),
            (TOOL_NAME_EXPORT_PLAN_TO_FILE, true),
            (TOOL_NAME_READ_PLAN, false),
            (TOOL_NAME_LIST_PLANS, false),
            (TOOL_NAME_DELETE_PLAN, false),
        ];

        for (name, dedicated) in cases {
            let ar = Runtime::new();
            let state: Arc<dyn crate::service::SessionStateReader> =
                Arc::new(StaticSessionState::default());
            let mut msg = tool_call_message(
                "root",
                ToolCall {
                    function: FunctionCall {
                        name: name.to_string(),
                        arguments: r#"{"name":"release"}"#.to_string(),
                    },
                    ..Default::default()
                },
                Tool {
                    name: name.to_string(),
                    ..Default::default()
                },
                ToolStatus::Completed,
            );
            msg.content = r#"{"title":"Release plan","status":"in-progress","revision":3,"content":"Full plan body"}"#.to_string();
            let msg_arc = Arc::new(Mutex::new(msg));
            let mut view = new_registry().new_view(Arc::clone(&ar), Arc::clone(&msg_arc), Arc::clone(&state));
            view.set_size(140, 0);
            let mut expected = if dedicated {
                plantool::new(ar, msg_arc, state)
            } else {
                defaulttool::new(ar, msg_arc, state)
            };
            expected.set_size(140, 0);
            assert_eq!(expected.view(), view.view());
            if dedicated {
                assert!(view.view().contains("rev 3"));
                assert!(!view.view().contains("Full plan body"));
            } else {
                assert!(view.view().contains("Full plan body"));
            }
        }
    }

    #[test]
    fn test_registries_have_independent_builtin_maps() {
        let _guard = styles::test_lock();
        let first = new_registry();
        let second = new_registry();
        let ar = Runtime::new();
        let state: Arc<dyn crate::service::SessionStateReader> =
            Arc::new(StaticSessionState::default());
        let msg = tool_call_message(
            "root",
            ToolCall {
                function: FunctionCall {
                    name: TOOL_NAME_SHELL.to_string(),
                    arguments: r#"{"cmd":"pwd","timeout":10}"#.to_string(),
                },
                ..Default::default()
            },
            Tool {
                name: TOOL_NAME_SHELL.to_string(),
                ..Default::default()
            },
            ToolStatus::Completed,
        );
        let msg_arc = Arc::new(Mutex::new(msg));
        first.register_builtin(
            TOOL_NAME_SHELL,
            Arc::new(|ar, msg, ss| Some(defaulttool::new(ar, msg, ss))),
        );
        let mut generic = defaulttool::new(Arc::clone(&ar), Arc::clone(&msg_arc), Arc::clone(&state));
        let mut builtin = shell::new(Arc::clone(&ar), Arc::clone(&msg_arc), Arc::clone(&state));
        let mut first_view = first.new_view(Arc::clone(&ar), Arc::clone(&msg_arc), Arc::clone(&state));
        let mut second_view = second.new_view(ar, msg_arc, state);
        for v in [&mut generic, &mut builtin, &mut first_view, &mut second_view] {
            v.set_size(100, 0);
        }
        assert_eq!(generic.view(), first_view.view());
        assert_eq!(builtin.view(), second_view.view());
        assert_ne!(first_view.view(), second_view.view());
    }
}
