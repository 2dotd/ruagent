//! Run-translator construction, protocol declaration and usage integration.
//!
//! Go keeps these concerns in `server.go`, `version.go`, `usage.go` and the
//! translator. Centralizing translator construction here makes every server
//! path use the same RUN_STARTED declaration and a fresh usage accumulator.

// Resume and abandon construction is compiled and tested before interrupt
// routing starts invoking those paths from the core.
#![allow(dead_code)]

use crate::agui::translator::{PausedCalls, Translator};

/// How an HTTP request starts or continues a runtime stream.
#[derive(Debug, Clone)]
pub enum RunStart {
    New,
    Resume {
        paused: PausedCalls,
        resumed_tool_call: String,
    },
    Abandon {
        paused: PausedCalls,
    },
}

/// Constructs the translator for every server path. `Translator` owns the
/// per-request usage accumulator, so interrupted and resumed requests report
/// only the model calls made in their own stream.
pub fn new_run_translator(
    session_id: &str,
    thread_id: &str,
    run_id: &str,
    start: RunStart,
) -> Translator {
    match start {
        RunStart::New => Translator::new(session_id, thread_id, run_id),
        RunStart::Resume {
            paused,
            resumed_tool_call,
        } => Translator::new_resume(session_id, thread_id, run_id, paused, &resumed_tool_call),
        RunStart::Abandon { paused } => {
            Translator::new_abandon(session_id, thread_id, run_id, paused)
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use ruagent_core::chat::{FinishReason, Usage as ChatUsage};
    use ruagent_runtime::runtime::event::{
        AgentContext, Event as RuntimeEvent, MessageUsage, Usage,
    };
    use ruagent_runtime::runtime::loop_steps::TURN_END_REASON_NORMAL;

    use super::*;
    use crate::agui::events::Event;
    use crate::agui::version::PROTOCOL_VERSION;

    fn usage_event(session: &str, model: &str, input: i64, output: i64) -> RuntimeEvent {
        RuntimeEvent::token_usage(
            session,
            "root",
            Usage {
                last_message: Some(MessageUsage {
                    model: model.into(),
                    usage: ChatUsage {
                        input_tokens: input,
                        output_tokens: output,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    }

    fn finish(translator: &mut Translator) -> Vec<Event> {
        translator.translate(RuntimeEvent::stream_stopped(
            "session",
            "root",
            TURN_END_REASON_NORMAL,
            None,
        ))
    }

    fn started(events: &[Event]) -> &crate::agui::version::RunStartedEvent {
        events
            .iter()
            .find_map(|event| match event {
                Event::RunStarted(event) => Some(event),
                _ => None,
            })
            .unwrap()
    }

    // Go TestVersion_EveryRunStartedDeclaresIt: new, resume and abandoned
    // requests all go through the same version-wrapped RUN_STARTED event.
    #[test]
    fn every_server_run_started_declares_protocol_version() {
        let starts = [
            RunStart::New,
            RunStart::Resume {
                paused: PausedCalls::default(),
                resumed_tool_call: String::new(),
            },
            RunStart::Abandon {
                paused: PausedCalls::default(),
            },
        ];
        for (index, start) in starts.into_iter().enumerate() {
            let mut translator =
                new_run_translator("session", "thread", &format!("run-{index}"), start);
            let events = finish(&mut translator);
            let event = started(&events);
            assert_eq!(event.protocol_version, PROTOCOL_VERSION);
            assert_eq!(event.event.run_id, format!("run-{index}"));
        }
    }

    // Go TestTranslator_UsageOmitsUnreportedCounts's through-runtime half.
    #[test]
    fn runtime_usage_reaches_the_terminal_wire() {
        let mut translator = new_run_translator("session", "thread", "run", RunStart::New);
        translator.translate(RuntimeEvent::token_usage(
            "session",
            "root",
            Usage {
                last_message: Some(MessageUsage {
                    model: "test/mock-model".into(),
                    usage: ChatUsage {
                        input_tokens: 12,
                        output_unreported: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                ..Default::default()
            },
        ));
        let events = finish(&mut translator);
        let usage = match events.last().unwrap() {
            Event::RunFinished(event) => &event.usage,
            event => panic!("unexpected terminal event: {event:?}"),
        };
        assert_eq!(
            serde_json::to_value(usage).unwrap(),
            serde_json::json!([{"provider":"test","model":"mock-model","inputTokens":12}])
        );
    }

    // Go TestUsage_SubAgentsAndResume: sub-session responses belong to the
    // request that observed them; a resumed request starts a fresh sum.
    #[test]
    fn sub_agents_are_counted_and_resume_starts_fresh_usage() {
        let mut interrupted = new_run_translator("session", "thread", "run-1", RunStart::New);
        interrupted.translate(usage_event("session", "test/mock-model", 2, 3));
        interrupted.translate(usage_event("child", "test/mock-model", 4, 5));
        let first = interrupted.interrupt(Vec::new());
        let first_usage = match first.last().unwrap() {
            Event::RunFinished(event) => &event.usage,
            event => panic!("unexpected terminal event: {event:?}"),
        };
        assert_eq!(first_usage[0].input_tokens, Some(6));
        assert_eq!(first_usage[0].output_tokens, Some(8));

        let mut resumed = new_run_translator(
            "session",
            "thread",
            "run-2",
            RunStart::Resume {
                paused: PausedCalls::default(),
                resumed_tool_call: String::new(),
            },
        );
        resumed.translate(usage_event("session", "test/mock-model", 1, 2));
        let second = finish(&mut resumed);
        let second_usage = match second.last().unwrap() {
            Event::RunFinished(event) => &event.usage,
            event => panic!("unexpected terminal event: {event:?}"),
        };
        assert_eq!(second_usage[0].input_tokens, Some(1));
        assert_eq!(second_usage[0].output_tokens, Some(2));
    }

    // Go TestUsage_OnRunError: usage survives a terminal model error.
    #[test]
    fn run_error_carries_usage() {
        let mut translator = new_run_translator("session", "thread", "run", RunStart::New);
        translator.translate(usage_event("session", "test/mock-model", 4, 9));
        let events = translator.translate(RuntimeEvent::stream_stopped(
            "session",
            "root",
            TURN_END_REASON_NORMAL,
            Some(FinishReason::Length),
        ));
        let usage = match events.last().unwrap() {
            Event::RunError(event) => &event.usage,
            event => panic!("unexpected terminal event: {event:?}"),
        };
        assert_eq!(usage[0].input_tokens, Some(4));
        assert_eq!(usage[0].output_tokens, Some(9));
    }

    // Go TestUsage_Compaction's server half: the summary model call and the
    // response after it share the terminal sum; snapshot-only refreshes do
    // not add a response.
    #[test]
    fn compaction_usage_is_included_once() {
        let mut translator = new_run_translator("session", "thread", "run", RunStart::New);
        translator.translate(RuntimeEvent::SessionSummary {
            ctx: AgentContext::new("root"),
            session_id: "session".into(),
            summary: "summary".into(),
            first_kept_entry: 0,
            cost: 0.0,
            model: "test/mock-model".into(),
            usage: Some(ChatUsage {
                input_tokens: 50,
                output_tokens: 9,
                cached_input_tokens: 5,
                ..Default::default()
            }),
        });
        translator.translate(RuntimeEvent::token_usage(
            "session",
            "root",
            Usage {
                snapshot_only: true,
                last_message: Some(MessageUsage {
                    model: "test/mock-model".into(),
                    usage: ChatUsage {
                        input_tokens: 999,
                        output_tokens: 999,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                ..Default::default()
            },
        ));
        translator.translate(usage_event("session", "test/mock-model", 3, 7));
        let events = finish(&mut translator);
        let usage = match events.last().unwrap() {
            Event::RunFinished(event) => &event.usage,
            event => panic!("unexpected terminal event: {event:?}"),
        };
        assert_eq!(usage[0].input_tokens, Some(58));
        assert_eq!(usage[0].output_tokens, Some(16));
        assert_eq!(usage[0].cached_input_tokens, Some(5));
    }
}
