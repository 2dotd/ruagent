//! Port of `pkg/runtime/compactor/compactor_test.go` (24 `func Test`s).
//!
//! Go's `fakeProvider` (rebuild returns itself) becomes [`identity_clone`]
//! over `testutil::FakeProvider`; `RunAgent` closures share state through
//! mutexes because the callback is `'static`.

use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use ruagent_config::GoDuration;
use ruagent_config::latest::StreamIdleTimeout;
use ruagent_core::chat::{Message as ChatMessage, MessageRole, Usage};
use ruagent_core::provider::Provider;
use ruagent_core::tools::{FunctionCall, ToolCall};
use ruagent_core::{Context, Result};
use ruagent_support::modelerrors::{BoxError, ContextOverflowError, OverflowKind};

use super::*;
use crate::session::Message;
use crate::testutil::FakeProvider;

fn msg(role: MessageRole, content: &str) -> Item {
    Item::message(Message {
        message: ChatMessage {
            role,
            content: content.into(),
            ..Default::default()
        },
        ..Default::default()
    })
}

fn fake(id: &str) -> Arc<dyn Provider> {
    FakeProvider::new(id)
}

/// Go `fakeProvider.BaseConfig().RebuildProvider` returning itself.
pub(super) fn identity_clone() -> CloneModelFn {
    Arc::new(|_, p, _| Box::pin(async move { Ok(p) }))
}

type RunFn = dyn Fn(&Arc<Agent>, &SharedSession) -> Result<()> + Send + Sync;

/// Wraps a synchronous closure as a [`RunAgentFn`].
fn run_agent(
    f: impl Fn(&Arc<Agent>, &SharedSession) -> Result<()> + Send + Sync + 'static,
) -> RunAgentFn {
    let f: Arc<RunFn> = Arc::new(f);
    Arc::new(move |_ctx, a, s| {
        let f = f.clone();
        Box::pin(async move { f(&a, &s) }) as BoxFuture<'static, Result<()>>
    })
}

fn add_assistant(cs: &SharedSession, m: ChatMessage) {
    cs.write().unwrap().add_message(Message::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            ..m
        },
    ));
}

fn summary_reply(cs: &SharedSession) {
    add_assistant(
        cs,
        ChatMessage {
            content: "the summary".into(),
            ..Default::default()
        },
    );
}

fn args(sess: Session, a: Arc<Agent>, limit: i64, run: RunAgentFn) -> LlmArgs {
    LlmArgs {
        session: Some(sess.shared()),
        agent: Some(a),
        context_limit: limit,
        run_agent: Some(run),
        clone_model: Some(identity_clone()),
        ..Default::default()
    }
}

fn root_agent(id: &str) -> Arc<Agent> {
    Agent::builder("root", "instr").with_model(fake(id)).build()
}

fn overflow_error() -> ruagent_core::Error {
    let underlying: BoxError = "maximum context length exceeded".into();
    modelerrors::to_error(ContextOverflowError::new(Some(underlying)))
}

/// Go `TestExtractMessages` (6 subtests).
#[test]
fn test_extract_messages() {
    let cost_item = Item::message(Message {
        message: ChatMessage {
            role: MessageRole::User,
            content: "hello".into(),
            cost: 1.5,
            cache_control: true,
            ..Default::default()
        },
        ..Default::default()
    });
    let cases: Vec<(&str, Vec<Item>, i64, &str, usize)> = vec![
        (
            "empty session returns system and user prompt only",
            vec![],
            100_000,
            "",
            0,
        ),
        (
            "system messages are filtered out",
            vec![
                msg(MessageRole::System, "system instruction"),
                msg(MessageRole::User, "hello"),
                msg(MessageRole::Assistant, "hi"),
            ],
            100_000,
            "",
            2,
        ),
        (
            "messages fit within context limit",
            vec![
                msg(MessageRole::User, "msg1"),
                msg(MessageRole::Assistant, "msg2"),
                msg(MessageRole::User, "msg3"),
                msg(MessageRole::Assistant, "msg4"),
            ],
            100_000,
            "",
            4,
        ),
        (
            // The two small messages form the kept tail; of the two ~20k
            // candidates only the newest fits ≈ 0.75×32k − prompts.
            "older messages dropped when they exceed the summarization budget",
            vec![
                msg(MessageRole::User, &"a".repeat(80_000)),
                msg(MessageRole::Assistant, &"b".repeat(80_000)),
                msg(MessageRole::User, "second message"),
                msg(MessageRole::Assistant, "second response"),
            ],
            32_000,
            "",
            1,
        ),
        (
            "additional prompt is appended",
            vec![msg(MessageRole::User, "hello")],
            100_000,
            "focus on code quality",
            1,
        ),
        (
            "cost and cache control are cleared",
            vec![cost_item],
            100_000,
            "",
            1,
        ),
    ];
    for (name, items, limit, additional, want) in cases {
        let sess = Session::new().with_messages(items);
        let (result, _, _) = extract_messages(&sess, limit, additional, 0, "now");

        assert!(result.len() >= want + 2, "{name}");
        assert_eq!(result[0].role, MessageRole::System, "{name}");
        assert_eq!(result[0].content, compaction::SYSTEM_PROMPT, "{name}");
        let last = result.last().unwrap();
        assert_eq!(last.role, MessageRole::User, "{name}");
        let mut expected = compaction::USER_PROMPT.to_string();
        if !additional.is_empty() {
            expected.push_str("\n\n");
            expected.push_str(additional);
        }
        assert_eq!(last.content, expected, "{name}");
        let conversation = &result[1..result.len() - 1];
        assert_eq!(conversation.len(), want, "{name}");
        for m in conversation {
            assert_eq!(m.cost, 0.0, "{name}");
            assert!(!m.cache_control, "{name}");
        }
    }
}

/// Go `TestExtractMessages_KeepsRecentMessages`.
#[test]
fn test_extract_messages_keeps_recent_messages() {
    let mut items = Vec::new();
    for _ in 0..10 {
        items.push(msg(MessageRole::User, &"x".repeat(20_000)));
        items.push(msg(MessageRole::Assistant, &"y".repeat(20_000)));
    }
    let sess = Session::new().with_messages(items);
    let (result, first_kept, _) = extract_messages(&sess, 200_000, "", 0, "now");

    let compacted = result.len() - 2;
    assert!(compacted < 20, "some messages should have been kept aside");
    assert!(compacted > 0, "some messages should be compacted");
    assert!(first_kept > 0, "firstKeptEntry should be > 0");
    assert!(
        first_kept < sess.messages.len(),
        "firstKeptEntry should be within bounds"
    );
}

/// Go `TestComputeFirstKeptEntry` (2 subtests).
#[test]
fn test_compute_first_kept_entry() {
    assert_eq!(
        compute_first_kept_entry(&Session::new(), 100_000),
        0,
        "empty session returns 0"
    );

    let sess = Session::new().with_messages(vec![
        msg(MessageRole::System, "sys"),
        msg(MessageRole::User, "hi"),
        msg(MessageRole::Assistant, "hello"),
    ]);
    assert_eq!(
        compute_first_kept_entry(&sess, 100_000),
        sess.messages.len(),
        "short conversation: split at end (compact everything)"
    );
}

/// Go `TestLastAssistantContentAfter` (5 subtests).
#[test]
fn test_last_assistant_content_after() {
    let cases = vec![
        (
            "no messages after seed",
            vec![msg(MessageRole::Assistant, "seed reply")],
            1,
            "",
        ),
        (
            "seed assistant reply is never picked up",
            vec![
                msg(MessageRole::Assistant, "stale reply"),
                msg(MessageRole::User, "summarize"),
            ],
            2,
            "",
        ),
        (
            "summary is trimmed",
            vec![
                msg(MessageRole::User, "summarize"),
                msg(MessageRole::Assistant, "  summary \n"),
            ],
            1,
            "summary",
        ),
        (
            "whitespace-only trailing reply does not hide an earlier summary",
            vec![
                msg(MessageRole::User, "summarize"),
                msg(MessageRole::Assistant, "real summary"),
                msg(MessageRole::Tool, "tool result"),
                msg(MessageRole::Assistant, "\n \t"),
            ],
            1,
            "real summary",
        ),
        (
            "all whitespace-only replies yield no summary",
            vec![
                msg(MessageRole::User, "summarize"),
                msg(MessageRole::Assistant, " "),
                msg(MessageRole::Assistant, "\n"),
            ],
            1,
            "",
        ),
    ];
    for (name, items, seed_len, want) in cases {
        let sess = Session::new().with_messages(items);
        assert_eq!(
            last_assistant_content_after(&sess, seed_len),
            want,
            "{name}"
        );
    }
}

/// Go `TestGatherCompactionInput_NoPriorSummary`.
#[test]
fn test_gather_compaction_input_no_prior_summary() {
    let sess = Session::new().with_messages(vec![
        msg(MessageRole::System, "sys"),
        msg(MessageRole::User, "u1"),
        msg(MessageRole::Assistant, "a1"),
        msg(MessageRole::System, "sys2"),
        msg(MessageRole::User, "u2"),
    ]);
    let (messages, indices, count) = sess.compaction_input();
    assert_eq!(messages.len(), 3);
    assert_eq!(indices, vec![1, 2, 4]);
    assert_eq!(first_kept_session_index(&indices, count, 0), 1);
    assert_eq!(first_kept_session_index(&indices, count, 1), 2);
    assert_eq!(first_kept_session_index(&indices, count, 2), 4);
    // Past the end: the compact-everything sentinel.
    assert_eq!(
        first_kept_session_index(&indices, count, 3),
        sess.messages.len()
    );
}

/// Go `TestGatherCompactionInput_WithPriorSummary`.
#[test]
fn test_gather_compaction_input_with_prior_summary() {
    let mut items = Vec::new();
    for i in 0..4 {
        items.push(msg(MessageRole::User, &format!("u{i}")));
        items.push(msg(MessageRole::Assistant, &format!("a{i}")));
    }
    items.push(msg(MessageRole::User, "u4-kept"));
    items.push(msg(MessageRole::Assistant, "a4-kept"));
    items.push(Item::summary("prior summary", 8));
    for i in 5..7 {
        items.push(msg(MessageRole::User, &format!("u{i}")));
        items.push(msg(MessageRole::Assistant, &format!("a{i}")));
    }
    let sess = Session::new().with_messages(items);

    let (messages, indices, count) = sess.compaction_input();
    assert_eq!(messages.len(), 7);
    assert_eq!(messages[0].role, MessageRole::User);
    assert!(
        messages[0]
            .content
            .contains("Session Summary: prior summary")
    );
    assert_eq!(indices, vec![10, 8, 9, 11, 12, 13, 14]);

    // Keeping the last two messages maps to items[13], not items[5].
    assert_eq!(first_kept_session_index(&indices, count, 5), 13);
    // Keeping everything maps the synthetic message back to its summary.
    assert_eq!(first_kept_session_index(&indices, count, 0), 10);
    // Out-of-range split: compact everything, keep nothing.
    assert_eq!(
        first_kept_session_index(&indices, count, messages.len()),
        sess.messages.len()
    );
}

/// Go `TestFirstKeptSessionIndex_SplitZeroOnEmptyInputUsesSafeSentinel`.
#[test]
fn test_first_kept_session_index_split_zero_on_empty_input_uses_safe_sentinel() {
    let sess = Session::new();
    let count = sess.messages.len();
    assert_eq!(first_kept_session_index(&[], count, 0), count);
}

/// Go `TestGatherCompactionInputConcurrent`: the snapshot read plus the
/// boundary computation stay race-free against concurrent appends.
#[test]
fn test_gather_compaction_input_concurrent() {
    let sess = Session::new().shared();
    std::thread::scope(|scope| {
        for _ in 0..100 {
            let s = sess.clone();
            scope.spawn(move || {
                s.write().unwrap().add_message(Message::user("u"));
            });
            let s = sess.clone();
            scope.spawn(move || {
                let (_, indices, count) = s.read().unwrap().compaction_input();
                let _ = first_kept_session_index(&indices, count, 0);
            });
        }
    });
    assert_eq!(sess.read().unwrap().messages.len(), 100);
}

/// Go `TestGatherCompactionInput_OutOfRangeSentinelMatchesSnapshotCount`.
#[test]
fn test_gather_compaction_input_out_of_range_sentinel_matches_snapshot_count() {
    let mut sess = Session::new().with_messages(vec![
        msg(MessageRole::User, "u1"),
        msg(MessageRole::Assistant, "a1"),
    ]);
    let (_, indices, count) = sess.compaction_input();
    let snapshot_count = sess.messages.len();
    assert_eq!(count, snapshot_count);

    // A message "races in" after the snapshot was taken.
    sess.add_message(Message::user("late arrival"));
    assert_eq!(sess.messages.len(), snapshot_count + 1);

    let got = first_kept_session_index(&indices, count, indices.len());
    assert_eq!(got, snapshot_count);
    assert_ne!(got, sess.messages.len());
}

/// Go `TestGatherCompactionInput_PriorSummaryWithoutFirstKeptEntry`.
#[test]
fn test_gather_compaction_input_prior_summary_without_first_kept_entry() {
    let sess = Session::new().with_messages(vec![
        msg(MessageRole::User, "old"),
        msg(MessageRole::Assistant, "old-reply"),
        Item::summary("prior summary", 0),
        msg(MessageRole::User, "new"),
        msg(MessageRole::Assistant, "new-reply"),
    ]);
    let (messages, indices, _) = sess.compaction_input();
    assert_eq!(messages.len(), 3);
    assert_eq!(indices, vec![2, 3, 4]);
}

/// Go `TestRunLLM_SmallContextWindow` (#2871): budgets scale with the
/// window so the summarizer always sees real conversation.
#[tokio::test]
async fn test_run_llm_small_context_window() {
    let big = "x".repeat(4_000);
    let mut sess = Session::new().with_user_message("please do the big task");
    for i in 0..8 {
        let id = format!("tc{i}");
        sess.add_message(Message::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                tool_calls: vec![ToolCall {
                    id: id.clone(),
                    function: FunctionCall {
                        name: "shell".into(),
                        arguments: r#"{"cmd":"ls"}"#.into(),
                    },
                    ..Default::default()
                }],
                ..Default::default()
            },
        ));
        sess.add_message(Message::agent(
            "root",
            ChatMessage {
                role: MessageRole::Tool,
                tool_call_id: id,
                content: big.clone(),
                ..Default::default()
            },
        ));
    }
    let total = sess.messages.len();
    let count = Arc::new(Mutex::new(0usize));
    let seen = count.clone();
    let result = run_llm(
        &Context::background(),
        args(
            sess,
            root_agent("fake/model"),
            8_192,
            run_agent(move |_, cs| {
                // Non-system messages minus the trailing compaction prompt.
                *seen.lock().unwrap() = cs.read().unwrap().get_all_messages().len() - 1;
                summary_reply(cs);
                Ok(())
            }),
        ),
    )
    .await
    .unwrap()
    .expect("a summary");

    assert!(
        *count.lock().unwrap() > 0,
        "summarizer must receive conversation messages even on small context windows"
    );
    assert_eq!(result.summary, "the summary");
    assert!(
        result.first_kept_entry < total,
        "a recent tail must be kept verbatim"
    );
    assert!(result.first_kept_entry > 0);
}

/// Go `TestRunLLM_ReportsModelAndUsage`.
#[tokio::test]
async fn test_run_llm_reports_model_and_usage() {
    let mut sess = Session::new().with_user_message("please do the task");
    sess.add_message(Message::agent("root", ChatMessage::assistant("done")));
    let result = run_llm(
        &Context::background(),
        args(
            sess,
            root_agent("fake/model"),
            8_192,
            run_agent(|_, cs| {
                add_assistant(
                    cs,
                    ChatMessage {
                        content: "the summary".into(),
                        model: "fake/model".into(),
                        usage: Some(Usage {
                            input_tokens: 123,
                            output_tokens: 45,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                );
                Ok(())
            }),
        ),
    )
    .await
    .unwrap()
    .expect("a summary");
    assert_eq!(result.model, "fake/model");
    assert_eq!(result.usage.input_tokens, 123);
    assert_eq!(result.usage.output_tokens, 45);
}

/// Go `TestRunLLM_CompactionSessionInheritsWorkspace`.
#[tokio::test]
async fn test_run_llm_compaction_session_inherits_workspace() {
    let mut sess = Session::new()
        .with_user_message("please do the task")
        .with_working_dir("/work/project");
    sess.add_message(Message::agent("root", ChatMessage::assistant("done")));
    let wd = Arc::new(Mutex::new(String::new()));
    let seen = wd.clone();
    run_llm(
        &Context::background(),
        args(
            sess,
            root_agent("fake/model"),
            8_192,
            run_agent(move |_, cs| {
                *seen.lock().unwrap() = cs.read().unwrap().working_dir.clone();
                summary_reply(cs);
                Ok(())
            }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(*wd.lock().unwrap(), "/work/project");
}

/// Go `TestRunLLM_NoConversationFits_NoOps`.
#[tokio::test]
async fn test_run_llm_no_conversation_fits_no_ops() {
    let sess = Session::new().with_messages(vec![msg(MessageRole::User, &"x".repeat(200_000))]);
    let called = Arc::new(Mutex::new(false));
    let flag = called.clone();
    let result = run_llm(
        &Context::background(),
        args(
            sess,
            root_agent("fake/model"),
            8_192,
            run_agent(move |_, _| {
                *flag.lock().unwrap() = true;
                Ok(())
            }),
        ),
    )
    .await
    .unwrap();
    assert!(
        result.is_none(),
        "compaction must be a no-op when nothing fits the budget"
    );
    assert!(
        !*called.lock().unwrap(),
        "the summarizer must not run on an empty conversation"
    );
}

/// Go `TestRunLLM_DoesNotDuplicateSystemPrompt`.
#[tokio::test]
async fn test_run_llm_does_not_duplicate_system_prompt() {
    let sess = Session::new().with_messages(vec![msg(MessageRole::User, "please summarize")]);
    let count = Arc::new(Mutex::new(0usize));
    let seen = count.clone();
    let result = run_llm(
        &Context::background(),
        args(
            sess,
            Agent::builder("test", "parent prompt")
                .with_model(fake("fake/model"))
                .build(),
            100_000,
            run_agent(move |a, cs| {
                let n = cs
                    .read()
                    .unwrap()
                    .get_messages(a)
                    .iter()
                    .filter(|m| {
                        m.role == MessageRole::System && m.content == compaction::SYSTEM_PROMPT
                    })
                    .count();
                *seen.lock().unwrap() = n;
                cs.write()
                    .unwrap()
                    .add_message(Message::agent("", ChatMessage::assistant("summary")));
                Ok(())
            }),
        ),
    )
    .await
    .unwrap();
    assert!(result.is_some());
    assert_eq!(
        *count.lock().unwrap(),
        1,
        "compaction sub-run should see the compaction system prompt exactly once"
    );
}

/// Go `TestRunLLM_ModelSelection` (2 subtests, #3241).
#[tokio::test]
async fn test_run_llm_model_selection() {
    async fn run(a: Arc<Agent>) -> String {
        let id = Arc::new(Mutex::new(String::new()));
        let seen = id.clone();
        let sess = Session::new().with_messages(vec![msg(MessageRole::User, "please summarize")]);
        let result = run_llm(
            &Context::background(),
            args(
                sess,
                a,
                100_000,
                run_agent(move |child, cs| {
                    *seen.lock().unwrap() = child.model().unwrap().id().to_string();
                    summary_reply(cs);
                    Ok(())
                }),
            ),
        )
        .await
        .unwrap();
        assert!(result.is_some());
        let out = id.lock().unwrap().clone();
        out
    }

    let dedicated = Agent::builder("root", "instr")
        .with_model(fake("primary/big"))
        .with_compaction_model(fake("compaction/small"))
        .build();
    assert_eq!(
        run(dedicated).await,
        "compaction/small",
        "uses dedicated compaction model"
    );

    let own = Agent::builder("root", "instr")
        .with_model(fake("primary/big"))
        .build();
    assert_eq!(
        run(own).await,
        "primary/big",
        "falls back to agent's own model"
    );
}

/// Go `TestRunLLM_RequiresRunAgent`.
#[tokio::test]
async fn test_run_llm_requires_run_agent() {
    let e = run_llm(
        &Context::background(),
        LlmArgs {
            session: Some(Session::new().shared()),
            agent: Some(Agent::new("test", "test")),
            context_limit: 100_000,
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("RunAgent"), "{e}");
}

/// Go `TestRunLLM_RequiresContextLimit`.
#[tokio::test]
async fn test_run_llm_requires_context_limit() {
    let e = run_llm(
        &Context::background(),
        LlmArgs {
            session: Some(Session::new().shared()),
            agent: Some(Agent::new("test", "test")),
            context_limit: 0,
            run_agent: Some(run_agent(|_, _| {
                Err(modelerrors::to_error(std::io::Error::other(
                    "should not be called",
                )))
            })),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("ContextLimit"), "{e}");
}

/// Go `TestRunLLMCloneFailureLeavesSessionIntact`: a missing rebuilder
/// (Go `ErrNoRebuilder`) and a failing rebuild both fail before the summary
/// runtime runs, leaving the session untouched.
#[tokio::test]
async fn test_run_llm_clone_failure_leaves_session_intact() {
    const SYNTHETIC: &str = "synthetic reconstruction failure";
    for failure in [false, true] {
        let clone: Option<CloneModelFn> = failure.then(|| -> CloneModelFn {
            Arc::new(|_, _, _| {
                Box::pin(async { Err(modelerrors::to_error(std::io::Error::other(SYNTHETIC))) })
            })
        });
        let sess = Session::new()
            .with_messages(vec![Item::message(Message::user("keep history"))])
            .shared();
        let before = sess.read().unwrap().messages.clone();
        let ran = Arc::new(Mutex::new(false));
        let flag = ran.clone();
        let result = run_llm(
            &Context::background(),
            LlmArgs {
                session: Some(sess.clone()),
                agent: Some(
                    Agent::builder("root", "")
                        .with_model(fake("test/broken"))
                        .build(),
                ),
                context_limit: 100_000,
                run_agent: Some(run_agent(move |_, _| {
                    *flag.lock().unwrap() = true;
                    Ok(())
                })),
                clone_model: clone,
                ..Default::default()
            },
        )
        .await;
        let e = result.unwrap_err().to_string();
        let want = if failure { SYNTHETIC } else { ERR_NO_REBUILDER };
        assert!(e.contains(want), "{e}");
        assert!(!*ran.lock().unwrap(), "summary runtime must not run");
        assert_eq!(before, sess.read().unwrap().messages);
    }
}

/// Go `overflowTestSession`.
fn overflow_test_session() -> Session {
    let big = "x".repeat(7_000);
    let mut sess = Session::new();
    for i in 0..20 {
        sess.add_message(Message::user(format!("step {i}")));
        sess.add_message(Message::agent("root", ChatMessage::assistant(big.clone())));
    }
    sess
}

/// Go `conversationTokens`: estimated conversation size handed to the
/// summarizer (system messages and the trailing prompt excluded).
fn conversation_tokens(cs: &SharedSession) -> i64 {
    let msgs = cs.read().unwrap().get_all_messages();
    msgs.iter()
        .enumerate()
        .filter(|(i, m)| m.message.role != MessageRole::System && *i != msgs.len() - 1)
        .map(|(_, m)| compaction::estimate_message_tokens(&m.message))
        .sum()
}

/// Go `TestRunLLM_RetriesSmallerAfterSummaryOverflow`.
#[tokio::test]
async fn test_run_llm_retries_smaller_after_summary_overflow() {
    const WINDOW: i64 = 8_000;
    let sizes = Arc::new(Mutex::new(Vec::<i64>::new()));
    let seen = sizes.clone();
    let result = run_llm(
        &Context::background(),
        args(
            overflow_test_session(),
            root_agent("fake/model"),
            1_000_000,
            run_agent(move |_, cs| {
                let size = conversation_tokens(cs);
                seen.lock().unwrap().push(size);
                if size > WINDOW {
                    add_assistant(
                        cs,
                        ChatMessage {
                            cost: 0.25,
                            usage: Some(Usage {
                                input_tokens: 7,
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    );
                    return Err(overflow_error());
                }
                add_assistant(
                    cs,
                    ChatMessage {
                        content: "the summary".into(),
                        cost: 1.0,
                        usage: Some(Usage {
                            input_tokens: 100,
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                );
                Ok(())
            }),
        ),
    )
    .await
    .unwrap()
    .expect("a summary");

    let sizes = sizes.lock().unwrap();
    assert_eq!(result.summary, "the summary");
    assert!(sizes.len() > 1);
    for w in sizes.windows(2) {
        assert!(
            w[1] <= w[0] / 2,
            "each retry must halve the conversation: {sizes:?}"
        );
    }
    assert!(*sizes.last().unwrap() <= WINDOW);
    let failed = (sizes.len() - 1) as f64;
    assert!(
        (result.cost - (1.0 + 0.25 * failed)).abs() < 1e-9,
        "failed attempts' cost must not be dropped: {}",
        result.cost
    );
    assert_eq!(
        result.usage.input_tokens,
        100 + 7 * (sizes.len() as i64 - 1)
    );
}

/// Go `TestRunLLM_SummaryOverflowRetriesAreBounded`.
#[tokio::test]
async fn test_run_llm_summary_overflow_retries_are_bounded() {
    let sess = overflow_test_session().shared();
    let calls = Arc::new(Mutex::new(0usize));
    let seen = calls.clone();
    let e = run_llm(
        &Context::background(),
        LlmArgs {
            session: Some(sess.clone()),
            agent: Some(root_agent("fake/model")),
            context_limit: 1_000_000,
            run_agent: Some(run_agent(move |_, _| {
                *seen.lock().unwrap() += 1;
                Err(overflow_error())
            })),
            clone_model: Some(identity_clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        modelerrors::overflow_kind_of(&e),
        Some(OverflowKind::Tokens)
    );
    assert_eq!(*calls.lock().unwrap(), 1 + MAX_SUMMARY_OVERFLOW_RETRIES);
    assert_eq!(
        sess.read().unwrap().messages.len(),
        40,
        "a failed compaction must not modify the session"
    );
}

/// Go `TestRunLLM_NonOverflowErrorIsNotRetried` (2 subtests).
#[tokio::test]
async fn test_run_llm_non_overflow_error_is_not_retried() {
    type MakeErr = fn() -> ruagent_core::Error;
    let cases: [(&str, MakeErr, Option<OverflowKind>); 2] = [
        (
            "generic error",
            || modelerrors::to_error(std::io::Error::other("boom")),
            None,
        ),
        (
            "wire overflow",
            || {
                let underlying: BoxError = "request too large".into();
                modelerrors::to_error(ContextOverflowError {
                    underlying: Some(underlying),
                    kind: Some(OverflowKind::Wire),
                })
            },
            Some(OverflowKind::Wire),
        ),
    ];
    for (name, make, kind) in cases {
        let calls = Arc::new(Mutex::new(0usize));
        let seen = calls.clone();
        let e = run_llm(
            &Context::background(),
            args(
                overflow_test_session(),
                root_agent("fake/model"),
                1_000_000,
                run_agent(move |_, _| {
                    *seen.lock().unwrap() += 1;
                    Err(make())
                }),
            ),
        )
        .await
        .unwrap_err();
        // Go ErrorIs: the original failure stays in the chain.
        let want = make().to_string();
        assert!(e.to_string().contains(&want), "{name}: {e}");
        assert_eq!(modelerrors::overflow_kind_of(&e), kind, "{name}");
        assert_eq!(*calls.lock().unwrap(), 1, "{name}");
    }
}

/// Go `priorSummarySession`.
fn prior_summary_session(summary: &str) -> Session {
    let big = "x".repeat(7_000);
    let mut items = vec![Item::summary(summary, 0)];
    for i in 0..20 {
        items.push(msg(MessageRole::User, &format!("step {i}")));
        items.push(msg(MessageRole::Assistant, &big));
    }
    Session::new().with_messages(items)
}

/// Go `TestRunLLM_OverflowRetryKeepsPriorSummary` (2 subtests).
#[tokio::test]
async fn test_run_llm_overflow_retry_keeps_prior_summary() {
    let cases = [
        (
            "summary fits the retry budget",
            "IMPORTANT old facts".to_string(),
            true,
        ),
        // Larger than any retry budget: plain truncation instead of an
        // oversized request.
        (
            "summary larger than the retry budget",
            format!("IMPORTANT old facts {}", "y".repeat(140_000)),
            false,
        ),
    ];
    for (name, summary, want_kept) in cases {
        let attempts = Arc::new(Mutex::new(Vec::<bool>::new()));
        let seen = attempts.clone();
        let result = run_llm(
            &Context::background(),
            args(
                prior_summary_session(&summary),
                root_agent("fake/model"),
                1_000_000,
                run_agent(move |_, cs| {
                    let saw = cs
                        .read()
                        .unwrap()
                        .get_all_messages()
                        .iter()
                        .any(|m| m.message.content.contains("IMPORTANT old facts"));
                    let mut a = seen.lock().unwrap();
                    a.push(saw);
                    if a.len() == 1 {
                        return Err(overflow_error());
                    }
                    drop(a);
                    summary_reply(cs);
                    Ok(())
                }),
            ),
        )
        .await
        .unwrap();
        assert!(result.is_some(), "{name}");
        let attempts = attempts.lock().unwrap();
        assert_eq!(attempts.len(), 2, "{name}");
        assert!(
            attempts[0],
            "{name}: the first attempt sends the whole conversation"
        );
        assert_eq!(attempts[1], want_kept, "{name}");
    }
}

/// Go `TestRunLLM_StreamIdleTimeout` (5 subtests). Go asserts the clone
/// preserved the model's own `StreamIdleTimeout` through its rebuild; that
/// rebuild is the model crate's `provider::clone` (tested there), so here the
/// cloner records which model it rebuilt and the child agent must carry the
/// file-level timeout and the cloned model.
#[tokio::test]
async fn test_run_llm_stream_idle_timeout() {
    let minute = Some(StreamIdleTimeout(GoDuration::from_nanos(60_000_000_000)));
    let disabled = Some(StreamIdleTimeout::disabled());
    let cases = [
        ("unset", None, false),
        ("parent model and file", minute, false),
        ("disabled file", disabled, false),
        ("disabled parent model", minute, false),
        ("disabled compaction model", minute, true),
    ];
    for (name, file, dedicated) in cases {
        let summary_model = fake("fake/summary");
        let rebuilt = fake("fake/summary-clone");
        let mut b = Agent::builder("root", "").with_stream_idle_timeout(file);
        b = if dedicated {
            b.with_model(fake("fake/parent"))
                .with_compaction_model(summary_model.clone())
        } else {
            b.with_model(summary_model.clone())
        };
        let cloned_from = Arc::new(Mutex::new(String::new()));
        let from = cloned_from.clone();
        let out = rebuilt.clone();
        let clone: CloneModelFn = Arc::new(move |_, p, opts| {
            assert!(opts.compacting && !opts.structured_output);
            *from.lock().unwrap() = p.id().to_string();
            let out = out.clone();
            Box::pin(async move { Ok(out) })
        });
        let child_view = Arc::new(Mutex::new((None, String::new())));
        let seen = child_view.clone();
        let result = run_llm(
            &Context::background(),
            LlmArgs {
                session: Some(
                    Session::new()
                        .with_messages(vec![msg(MessageRole::User, "summarize")])
                        .shared(),
                ),
                agent: Some(b.build()),
                context_limit: 100_000,
                run_agent: Some(run_agent(move |child, cs| {
                    *seen.lock().unwrap() = (
                        child.stream_idle_timeout(),
                        child.model().unwrap().id().to_string(),
                    );
                    summary_reply(cs);
                    Ok(())
                })),
                clone_model: Some(clone),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(result.is_some(), "{name}");
        let (timeout, model) = child_view.lock().unwrap().clone();
        assert_eq!(timeout, file, "{name}");
        assert_eq!(model, "fake/summary-clone", "{name}");
        assert_eq!(*cloned_from.lock().unwrap(), "fake/summary", "{name}");
    }
}
