use std::sync::Arc;

use ruagent_core::context::Context;
use ruagent_core::tools::{FunctionCall, Tool, ToolCall, ToolCallResult};
use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::animation::Runtime as AnimationRuntime;
use crate::ansi;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::messages::RoutedMsg;
use crate::tea::{self, Cmd, Msg};
use crate::types::{ToolStatus, AGENT_RETURN_LABEL};

use super::super::app::ChatApp;
use super::super::chat::{ChatPage, Page as _};
use super::MockChatApp;

fn new_switching_test_page() -> ChatPage {
    let app: Arc<dyn ChatApp> = Arc::new(MockChatApp::default());
    let sess = app.session().unwrap();
    ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        super::new_session_state(&sess),
        vec![],
    )
}

#[test]
fn agent_switching_return_adds_transition() {
    let mut p = new_switching_test_page();

    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: true,
        from_agent: "root".to_string(),
        to_agent: "researcher".to_string(),
    }));
    assert!(handled);

    let (handled, cmd) = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: false,
        from_agent: "researcher".to_string(),
        to_agent: "root".to_string(),
    }));
    assert!(handled);
    assert!(!cmd.is_none());

    let out = ansi::strip(&p.messages.view());
    assert!(out.contains("researcher"));
    assert!(out.contains("root"));
    assert!(out.contains(AGENT_RETURN_LABEL));
}

#[test]
fn agent_switching_start_adds_no_transition() {
    let mut p = new_switching_test_page();

    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: true,
        from_agent: "root".to_string(),
        to_agent: "researcher".to_string(),
    }));
    assert!(handled);
    assert!(!ansi::strip(&p.messages.view()).contains(AGENT_RETURN_LABEL));
}

#[test]
fn agent_switching_stale_stop_adds_nothing() {
    let mut p = new_switching_test_page();

    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: false,
        from_agent: "researcher".to_string(),
        to_agent: "root".to_string(),
    }));
    assert!(handled);
    assert!(!ansi::strip(&p.messages.view()).contains(AGENT_RETURN_LABEL));

    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: true,
        from_agent: "root".to_string(),
        to_agent: "coder".to_string(),
    }));
    assert!(handled);

    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: false,
        from_agent: "researcher".to_string(),
        to_agent: "root".to_string(),
    }));
    assert!(handled);
    assert!(!ansi::strip(&p.messages.view()).contains(AGENT_RETURN_LABEL));

    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: false,
        from_agent: "coder".to_string(),
        to_agent: "root".to_string(),
    }));
    assert!(handled);
    assert!(ansi::strip(&p.messages.view()).contains(AGENT_RETURN_LABEL));
}

#[test]
fn agent_switching_return_after_cancel_stays_silent() {
    let mut p = new_switching_test_page();
    let (handled, _) = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: true,
        from_agent: "root".to_string(),
        to_agent: "researcher".to_string(),
    }));
    assert!(handled);
    p.stream_cancelled = true;

    let (handled, cmd) = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: false,
        from_agent: "researcher".to_string(),
        to_agent: "root".to_string(),
    }));
    assert!(handled);
    assert!(cmd.is_none());
    assert!(!ansi::strip(&p.messages.view()).contains(AGENT_RETURN_LABEL));
}

#[test]
fn child_activity_events_ack_sidebar() {
    let mut p = new_switching_test_page();
    let _ = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: true,
        from_agent: "root".to_string(),
        to_agent: "researcher".to_string(),
    }));

    let events = vec![
        Event::AgentChoiceReasoning {
            ctx: AgentContext::new("researcher"),
            session_id: "s1".to_string(),
            message_id: String::new(),
            content: "thinking…".to_string(),
        },
        Event::AgentChoice {
            ctx: AgentContext::new("researcher"),
            session_id: "s1".to_string(),
            message_id: String::new(),
            content: "found it".to_string(),
        },
        Event::PartialToolCall {
            ctx: AgentContext::new("researcher"),
            tool_call: ToolCall {
                id: "t1".to_string(),
                ..Default::default()
            },
            tool_definition: Some(Tool {
                name: "shell".to_string(),
                ..Default::default()
            }),
        },
    ];
    for ev in events {
        let (handled, _) = p.handle_runtime_event(&tea::msg(ev));
        assert!(handled);
    }
}

#[test]
fn child_activity_ignored_after_cancel() {
    let mut p = new_switching_test_page();
    p.stream_cancelled = true;

    let (handled, cmd) = p.handle_runtime_event(&tea::msg(Event::AgentChoice {
        ctx: AgentContext::new("researcher"),
        session_id: "s1".to_string(),
        message_id: String::new(),
        content: "late chunk".to_string(),
    }));
    assert!(handled);
    assert!(cmd.is_none());
}

#[tokio::test]
async fn schedule_transfer_timers_wraps_in_routed_msg() {
    let mut p = new_switching_test_page();
    p.set_routing_id("tab-1".to_string());
    let res = p.sidebar.set_agent_switching(true, "root", "researcher");
    let timer = res.timers.into_iter().next().unwrap();
    let cmd = p.routed_timer_cmd(crate::components::sidebar::TransferTimer {
        duration: std::time::Duration::from_millis(1),
        msg: timer.msg,
    });
    assert!(!cmd.is_none());
    let msg = cmd.0.unwrap().await.unwrap();
    let routed = msg.downcast_ref::<RoutedMsg>().expect("RoutedMsg");
    assert_eq!(routed.session_id, "tab-1");
}

#[test]
fn agent_switching_returns_local_work_per_update() {
    let mut p = new_switching_test_page();
    p.set_routing_id("tab-1".to_string());

    let start = p.update_effects(tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: true,
        from_agent: "root".to_string(),
        to_agent: "researcher".to_string(),
    }));
    assert!(!start.local.is_none());
    assert!(!p.collecting_effects);

    let stop = p.update_effects(tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: false,
        from_agent: "researcher".to_string(),
        to_agent: "root".to_string(),
    }));
    assert!(!stop.local.is_none());

    let cancelled = p.update_effects(tea::msg(crate::messages::StreamCancelledMsg::default()));
    assert!(cancelled.local.is_none());
}

#[test]
fn compact_work_observed_transfer_and_return() {
    let mut p = new_switching_test_page();
    p.session_state.set_expand_thinking(true);
    let _ = p.messages.set_size(90, 50);
    let _ = p.messages.set_compact_work_log(true);
    let _ = p.messages.add_user_message("request");
    let _ = p.messages.append_reasoning("root", "parent work");
    let call = ToolCall {
        id: "transfer".to_string(),
        function: FunctionCall {
            name: "transfer_task".to_string(),
            arguments: r#"{"agent":"researcher","task":"investigate"}"#.to_string(),
        },
        ..Default::default()
    };
    let _ = p.messages.add_or_update_tool_call(
        "root",
        call.clone(),
        Tool {
            name: "transfer_task".to_string(),
            ..Default::default()
        },
        ToolStatus::Running,
    );
    let _ = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: true,
        from_agent: "root".to_string(),
        to_agent: "researcher".to_string(),
    }));
    let _ = p.messages.append_reasoning("researcher", "child work");
    let _ = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: false,
        from_agent: "researcher".to_string(),
        to_agent: "root".to_string(),
    }));
    let _ = p.handle_runtime_event(&tea::msg(Event::AgentSwitching {
        ctx: AgentContext::new("root"),
        switching: false,
        from_agent: "researcher".to_string(),
        to_agent: "root".to_string(),
    }));
    let _ = p.messages.add_tool_result(
        &crate::components::messages::ToolCallResponseEvent {
            tool_call_id: call.id,
            result: Some(ToolCallResult {
                output: "child result".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        },
        ToolStatus::Completed,
    );
    let _ = p.messages.append_reasoning("root", "resumed work");

    let frame = ansi::strip(&p.messages.view());
    let mut last: Option<usize> = None;
    for text in [
        "parent work",
        "calls",
        "child work",
        AGENT_RETURN_LABEL,
        "resumed work",
    ] {
        let at = frame
            .find(text)
            .unwrap_or_else(|| panic!("missing {text} in:\n{frame}"));
        if let Some(prev) = last {
            assert!(at > prev, "{text} out of order in:\n{frame}");
        }
        assert_eq!(
            frame.matches(text).count(),
            1,
            "{text} duplicated in:\n{frame}"
        );
        last = Some(at);
    }
    assert_eq!(frame.matches("Work [-]").count(), 1, "{frame}");
    assert!(!frame.contains("─►"));
}

/// Runs a (possibly batched) command, following nested batches, and returns
/// the messages it produces (Go `runTimerCmd`).
fn run_timer_cmd(cmd: Cmd) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<Msg>>>> {
    Box::pin(async move {
        let Some(msg) = cmd.run().await else {
            return Vec::new();
        };
        match msg.downcast::<tea::BatchMsg>() {
            Ok(batch) => {
                let mut out = Vec::new();
                for inner in batch.0 {
                    out.extend(run_timer_cmd(inner).await);
                }
                out
            }
            Err(msg) => vec![msg],
        }
    })
}

/// Visible marker of the sidebar transfer box (the box title embedded in the
/// rounded top border).
const TRANSFER_BOX_MARKER: &str = "─ Transfer ";

/// DEVIATION: Go rewraps each timer payload with a 1ms duration under
/// synctest; Rust runs the page's real routed timer commands under tokio's
/// paused clock, which auto-advances to each deadline.
#[tokio::test(start_paused = true)]
async fn routed_timer_expiry_drives_sidebar_on_owner_page() {
    let mut p = new_switching_test_page();
    p.set_routing_id("tab-1".to_string());
    p.session_state.set_current_agent_name("root");

    let (handled, cmd) = p.handle_runtime_event(&tea::msg(Event::agent_switching(
        true,
        "root",
        "researcher",
    )));
    assert!(handled);
    assert!(
        ansi::strip(&p.sidebar.view()).contains(TRANSFER_BOX_MARKER),
        "the outbound box shows on the hop start"
    );

    let routed: Vec<RoutedMsg> = run_timer_cmd(cmd)
        .await
        .into_iter()
        .filter_map(|m| m.downcast::<RoutedMsg>().ok().map(|r| *r))
        .collect();
    assert_eq!(routed.len(), 2, "min and max timers are armed");
    for r in routed {
        assert_eq!(r.session_id, "tab-1");
        let _ = p.update(r.inner);
    }

    assert!(!ansi::strip(&p.sidebar.view()).contains(TRANSFER_BOX_MARKER));
}
