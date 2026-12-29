use std::sync::Arc;

use ruagent_core::chat::{
    ArtifactRootKind, Document, DocumentSource, Message as ChatMessage, MessagePart,
    MessagePartType, MessageRole,
};
use ruagent_core::context::Context;
use ruagent_runtime::runtime::event::Event;
use ruagent_runtime::session::{Item, Message as SessionMessage, Session};

use crate::animation::Runtime as AnimationRuntime;
use crate::core::layout::{Model as _, Sizeable as _};
use crate::tea;
use crate::types::{AssistantMedia, MessageType};

use super::super::app::{ChatApp, ResolvedGeneratedFile};
use super::super::chat::{ChatPage, Page as _};
use super::super::generated_media::{display_safe_path, GeneratedMediaResolvedMsg};
use super::{new_session_state, MockChatApp};

fn minimal_png_bytes() -> Vec<u8> {
    // Valid 1x1 RGBA PNG
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ]
}

fn workspace_image_part(name: &str, rel_path: &str, owner: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(Document {
            name: name.to_string(),
            mime_type: "image/png".to_string(),
            source: DocumentSource {
                artifact_path: rel_path.to_string(),
                artifact_root: Some(ArtifactRootKind::Workspace),
                artifact_owner_session_id: owner.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }),
    }
}

#[tokio::test]
async fn message_added_text_and_workspace_image_join_same_turn() {
    let mock = MockChatApp {
        can_resolve_generated_files: true,
        ..Default::default()
    };
    mock.resolved_files.lock().unwrap().insert(
        "out/cat.png".to_string(),
        Ok(ResolvedGeneratedFile {
            path: "/work/app/out/cat.png".to_string(),
            data: minimal_png_bytes(),
        }),
    );
    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let sess = app.session().unwrap();
    let sess_id = sess.read().unwrap().id.clone();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );

    let msg = SessionMessage::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            message_id: "m1".to_string(),
            content: "Here is your image.".to_string(),
            multi_content: vec![workspace_image_part("cat.png", "out/cat.png", &sess_id)],
            ..Default::default()
        },
    );
    let cmd = p.handle_message_added(&sess_id, "root", Some(&msg));
    assert!(!cmd.is_none());
    assert!(p.has_received_assistant_content);
    assert_eq!(p.messages.message_type_count(MessageType::Assistant), 1);

    let (_media, reqs) = p.generated_image_media(&sess_id, "m1", &msg.message.multi_content);
    assert!(reqs.is_empty(), "duplicate key must not re-request");
}

#[test]
fn generated_image_media_skips_non_image_and_ownerless_parts() {
    let mock = MockChatApp::default();
    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let sess = app.session().unwrap();
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );

    let parts = vec![
        workspace_image_part("missing_owner.png", "a.png", ""),
        MessagePart {
            kind: Some(MessagePartType::Document),
            text: String::new(),
            image_url: None,
            file: None,
            document: Some(Document {
                name: "notes.txt".to_string(),
                mime_type: "text/plain".to_string(),
                source: DocumentSource {
                    artifact_path: "notes.txt".to_string(),
                    artifact_root: Some(ArtifactRootKind::Workspace),
                    artifact_owner_session_id: "s1".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        },
        MessagePart {
            kind: Some(MessagePartType::Document),
            text: String::new(),
            image_url: None,
            file: None,
            document: Some(Document {
                name: "unknown_root.png".to_string(),
                mime_type: "image/png".to_string(),
                source: DocumentSource {
                    artifact_path: "u.png".to_string(),
                    artifact_root: None,
                    artifact_owner_session_id: "s1".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        },
    ];

    let (media, reqs) = p.generated_image_media("s1", "m1", &parts);
    assert_eq!(media.len(), 1);
    assert_eq!(media[0].id, 0);
    assert!(reqs.is_empty());
}

#[test]
fn display_safe_path_rejects_control_characters() {
    assert!(display_safe_path("/work/app/image.png"));
    assert!(!display_safe_path("/work/app/bad\x1bpath.png"));
    assert!(!display_safe_path("/work/app/bad\npath.png"));
    assert!(!display_safe_path("/work/app/bad\x7fpath.png"));
}

#[test]
fn collect_restored_generated_media_on_init() {
    let mock = MockChatApp {
        can_resolve_generated_files: true,
        ..Default::default()
    };
    let sess = mock.session().unwrap();
    let sess_id = sess.read().unwrap().id.clone();
    {
        let mut guard = sess.write().unwrap();
        guard.messages.push(Item::message(SessionMessage::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                message_id: "restored-1".to_string(),
                multi_content: vec![workspace_image_part("pic.png", "pic.png", &sess_id)],
                ..Default::default()
            },
        )));
    }
    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let mut p = ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    );
    let cmd = p.init();
    assert!(!cmd.is_none());
    let _ = tea::msg(GeneratedMediaResolvedMsg { media: vec![] });
}

// --- Remaining `generated_media_test.go` cases. ---
//
// Go wraps the messages component to record `AppendAssistantMedia*` and
// `UpdateAssistantMedia`; the Rust page owns a concrete messages model, so
// placeholders are read back from its list state and updates from the
// `GeneratedMediaResolvedMsg` handed to `UpdateAssistantMedia`.

type Refs = Arc<std::sync::Mutex<Vec<super::super::app::GeneratedFileRef>>>;

/// Go `resolverTestRuntime`: canned per-path outcomes plus a ref log.
fn resolver_app(results: Vec<(&str, Vec<u8>, &str)>, sess: Option<Session>) -> (MockChatApp, Refs) {
    let refs: Refs = Arc::default();
    let log = Arc::clone(&refs);
    let table: std::collections::HashMap<String, (Vec<u8>, String)> = results
        .into_iter()
        .map(|(k, d, p)| (k.to_string(), (d, p.to_string())))
        .collect();
    let mut mock = MockChatApp {
        can_resolve_generated_files: true,
        resolve_fn: Some(Box::new(move |_, r| {
            log.lock().unwrap().push(r.clone());
            table
                .get(&r.path)
                .map(|(data, path)| ResolvedGeneratedFile {
                    data: data.clone(),
                    path: path.clone(),
                })
                .ok_or_else(|| "generated file unavailable".to_string())
        })),
        ..Default::default()
    };
    if let Some(s) = sess {
        mock.session = Some(Arc::new(std::sync::RwLock::new(s)));
    }
    (mock, refs)
}

fn media_page(mock: MockChatApp) -> ChatPage {
    let app: Arc<dyn ChatApp> = Arc::new(mock);
    let sess = app.session().unwrap();
    ChatPage::new(
        AnimationRuntime::new(),
        &Context::background(),
        Some(app),
        new_session_state(&sess),
        vec![],
    )
}

fn text_part(text: &str) -> MessagePart {
    MessagePart {
        kind: Some(MessagePartType::Text),
        text: text.to_string(),
        image_url: None,
        file: None,
        document: None,
    }
}

fn assistant_added(owner: &str, parts: Vec<MessagePart>) -> Event {
    let msg = SessionMessage::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            multi_content: parts,
            ..Default::default()
        },
    );
    Event::message_added(owner, &msg, "root")
}

fn runtime_event(p: &mut ChatPage, ev: Event) -> (bool, tea::Cmd) {
    p.handle_runtime_event(&tea::msg(ev))
}

/// Media lists of every assistant message, in list order (Go `mediaCalls`).
fn media_calls(p: &ChatPage) -> Vec<Vec<AssistantMedia>> {
    p.messages
        .messages
        .iter()
        .map(|m| m.lock().unwrap().assistant_media.clone())
        .filter(|m| !m.is_empty())
        .collect()
}

async fn collect_msgs(cmd: tea::Cmd) -> Vec<tea::Msg> {
    let Some(msg) = cmd.run().await else {
        return Vec::new();
    };
    match msg.downcast::<tea::BatchMsg>() {
        Ok(batch) => {
            let mut out = Vec::new();
            for inner in batch.0 {
                out.extend(Box::pin(collect_msgs(inner)).await);
            }
            out
        }
        Err(msg) => vec![msg],
    }
}

/// Go `resolveMedia`: runs the armed commands and extracts the media result.
async fn resolve_media(cmd: tea::Cmd) -> GeneratedMediaResolvedMsg {
    assert!(!cmd.is_none(), "an async resolution command must be armed");
    for msg in collect_msgs(cmd).await {
        if let Some(r) = msg.downcast_ref::<GeneratedMediaResolvedMsg>() {
            return r.clone();
        }
        if let Some(routed) = msg.downcast_ref::<crate::messages::RoutedMsg>() {
            if let Some(r) = routed.inner.downcast_ref::<GeneratedMediaResolvedMsg>() {
                return r.clone();
            }
        }
    }
    panic!("the armed commands produced no GeneratedMediaResolvedMsg");
}

async fn has_resolution(cmd: tea::Cmd) -> bool {
    collect_msgs(cmd)
        .await
        .iter()
        .any(|m| m.downcast_ref::<GeneratedMediaResolvedMsg>().is_some())
}

#[tokio::test]
async fn message_added_labels_use_final_persisted_document_name() {
    let owner = "sess-final-name";
    let (mock, _) = resolver_app(
        vec![
            (
                "assets/red-panda-terminal.png",
                minimal_png_bytes(),
                "/workspace/assets/red-panda-terminal.png",
            ),
            (
                "assets/red-panda-terminal-1.png",
                minimal_png_bytes(),
                "/workspace/assets/red-panda-terminal-1.png",
            ),
        ],
        None,
    );
    let mut p = media_page(mock);
    let (handled, cmd) = runtime_event(
        &mut p,
        assistant_added(
            owner,
            vec![
                text_part("Here is your red panda coding at a terminal:"),
                workspace_image_part(
                    "red-panda-terminal.png",
                    "assets/red-panda-terminal.png",
                    owner,
                ),
                workspace_image_part(
                    "red-panda-terminal-1.png",
                    "assets/red-panda-terminal-1.png",
                    owner,
                ),
            ],
        ),
    );
    assert!(handled);
    let calls = media_calls(&p);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].len(), 2);
    assert_eq!(
        r#"Generated image "red-panda-terminal.png" is unavailable."#,
        calls[0][0].fallback
    );
    assert_eq!(
        r#"Generated image "red-panda-terminal-1.png" is unavailable."#,
        calls[0][1].fallback
    );

    let resolved = resolve_media(cmd).await;
    assert_eq!(resolved.media.len(), 2);
    let first = &resolved.media[0];
    assert_eq!("red-panda-terminal.png", first.image.as_ref().unwrap().name);
    assert_eq!(
        r#"Generated image "red-panda-terminal.png" saved to: /workspace/assets/red-panda-terminal.png"#,
        first.fallback
    );
    let suffixed = &resolved.media[1];
    assert_eq!(
        "red-panda-terminal-1.png",
        suffixed.image.as_ref().unwrap().name
    );
    assert_eq!(
        r#"Generated image "red-panda-terminal-1.png" saved to: /workspace/assets/red-panda-terminal-1.png"#,
        suffixed.fallback
    );
    let _ = p.update(tea::msg(resolved));
}

#[tokio::test]
async fn message_added_media_only_turn_replaces_spinner() {
    let owner = "sess-media-only";
    let (mock, _) = resolver_app(
        vec![("cat.png", minimal_png_bytes(), "/workspace/cat.png")],
        None,
    );
    let mut p = media_page(mock);

    let _ = p.messages.add_user_message("draw a cat");
    let _ = runtime_event(&mut p, Event::stream_started(owner, "root"));
    assert_eq!(
        1,
        p.messages.message_type_count(MessageType::Spinner),
        "a real pending spinner must exist before the media arrives"
    );

    let (handled, cmd) = runtime_event(
        &mut p,
        assistant_added(
            owner,
            vec![workspace_image_part("cat.png", "cat.png", owner)],
        ),
    );
    assert!(handled);
    assert_eq!(
        0,
        p.messages.message_type_count(MessageType::Spinner),
        "a media-only turn must replace the pending spinner immediately"
    );
    assert_eq!(1, p.messages.message_type_count(MessageType::Assistant));
    assert_eq!(media_calls(&p).len(), 1);
    assert!(p.has_received_assistant_content);

    let resolved = resolve_media(cmd).await;
    assert!(resolved.media[0].image.is_some());
}

#[tokio::test]
async fn message_added_preserves_media_order() {
    let owner = "sess-order";
    let (mock, _) = resolver_app(
        vec![
            ("first.png", minimal_png_bytes(), "/workspace/first.png"),
            ("second.png", minimal_png_bytes(), "/workspace/second.png"),
        ],
        None,
    );
    let mut p = media_page(mock);
    let (handled, cmd) = runtime_event(
        &mut p,
        assistant_added(
            owner,
            vec![
                text_part("two images"),
                workspace_image_part("first.png", "first.png", owner),
                workspace_image_part("second.png", "second.png", owner),
            ],
        ),
    );
    assert!(handled);
    let calls = media_calls(&p);
    assert_eq!(calls[0].len(), 2);

    let resolved = resolve_media(cmd).await;
    assert_eq!(resolved.media.len(), 2);
    assert_eq!("first.png", resolved.media[0].image.as_ref().unwrap().name);
    assert_eq!("second.png", resolved.media[1].image.as_ref().unwrap().name);
    assert_eq!(
        calls[0][0].id, resolved.media[0].id,
        "resolved items must target their placeholders in order"
    );
    assert_eq!(calls[0][1].id, resolved.media[1].id);
}

#[test]
fn message_added_nil_message_is_no_op() {
    let (mock, refs) = resolver_app(vec![], None);
    let mut p = media_page(mock);
    let _ = runtime_event(&mut p, Event::stream_started("sess-remote", "root"));
    let spinners = p.messages.message_type_count(MessageType::Spinner);

    let mut ev = assistant_added("sess-remote", vec![]);
    if let Event::MessageAdded { message, .. } = &mut ev {
        **message = None;
    }
    let (handled, _) = runtime_event(&mut p, ev);
    assert!(handled);
    assert!(media_calls(&p).is_empty());
    assert_eq!(
        spinners,
        p.messages.message_type_count(MessageType::Spinner)
    );
    assert!(!p.has_received_assistant_content);
    assert!(refs.lock().unwrap().is_empty());
}

#[test]
fn message_added_no_resolver_capability_is_no_op() {
    let mut p = media_page(MockChatApp::default());
    let (handled, cmd) = runtime_event(
        &mut p,
        assistant_added(
            "sess-no-cap",
            vec![workspace_image_part("cat.png", "cat.png", "sess-no-cap")],
        ),
    );
    assert!(handled);
    assert!(cmd.is_none());
    assert!(media_calls(&p).is_empty());
}

#[tokio::test]
async fn message_added_unresolvable_falls_back_to_filename_only() {
    let owner = "sess-missing";
    let (mock, _) = resolver_app(vec![], None);
    let mut p = media_page(mock);
    let (handled, cmd) = runtime_event(
        &mut p,
        assistant_added(
            owner,
            vec![workspace_image_part("cat.png", "missing-file.png", owner)],
        ),
    );
    assert!(handled);
    let resolved = resolve_media(cmd).await;
    let media = &resolved.media[0];
    assert!(media.image.is_none());
    assert_eq!(
        r#"Generated image "cat.png" is unavailable."#,
        media.fallback
    );
    assert!(!media.fallback.contains(owner));
    assert!(!media.fallback.contains("missing-file.png"));
    assert!(!media.fallback.contains("workspace"));
    assert!(!media.fallback.contains("unavailable:"));
}

#[tokio::test]
async fn message_added_undecodable_falls_back_to_canonical_path() {
    let owner = "sess-corrupt";
    let (mock, _) = resolver_app(
        vec![(
            "cat.png",
            b"not really a png".to_vec(),
            "/workspace/cat.png",
        )],
        None,
    );
    let mut p = media_page(mock);
    let (handled, cmd) = runtime_event(
        &mut p,
        assistant_added(
            owner,
            vec![workspace_image_part("cat.png", "cat.png", owner)],
        ),
    );
    assert!(handled);
    let media = resolve_media(cmd).await.media.remove(0);
    assert!(
        media.image.is_none(),
        "undecodable bytes must not be handed to the renderer"
    );
    assert_eq!(
        r#"Generated image "cat.png" saved to: /workspace/cat.png"#,
        media.fallback
    );
}

#[tokio::test]
async fn message_added_control_char_path_stays_unavailable() {
    let owner = "sess-hostile-path";
    let (mock, _) = resolver_app(
        vec![(
            "cat.png",
            b"not a png".to_vec(),
            "/workspace/\x1b[31mcat.png",
        )],
        None,
    );
    let mut p = media_page(mock);
    let (_, cmd) = runtime_event(
        &mut p,
        assistant_added(
            owner,
            vec![workspace_image_part("cat.png", "cat.png", owner)],
        ),
    );
    let fallback = resolve_media(cmd).await.media.remove(0).fallback;
    assert_eq!(r#"Generated image "cat.png" is unavailable."#, fallback);
    assert!(!fallback.contains('\x1b'));
}

#[tokio::test]
async fn message_added_sanitizes_hostile_display_name() {
    let owner = "sess-hostile";
    let (mock, _) = resolver_app(vec![], None);
    let mut p = media_page(mock);
    let (_, cmd) = runtime_event(
        &mut p,
        assistant_added(
            owner,
            vec![workspace_image_part(
                "../evil/<img>\x1b[31mname.png",
                "cat.png",
                owner,
            )],
        ),
    );
    let fallback = resolve_media(cmd).await.media.remove(0).fallback;
    assert!(!fallback.contains(".."));
    assert!(!fallback.contains("<img>"));
    assert!(!fallback.contains('\x1b'));
    assert!(fallback.contains("name.png"));
}

#[test]
fn message_added_ignores_non_generated_and_non_image_parts() {
    let owner = "sess-skip";
    let (mock, refs) = resolver_app(vec![], None);
    let mut p = media_page(mock);

    let mut pdf = workspace_image_part("doc.pdf", "doc.pdf", owner);
    pdf.document.as_mut().unwrap().mime_type = "application/pdf".to_string();
    let attached = MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(Document {
            name: "attached.png".to_string(),
            mime_type: "image/png".to_string(),
            source: DocumentSource {
                inline_data: minimal_png_bytes(),
                ..Default::default()
            },
            ..Default::default()
        }),
    };
    let ownerless = MessagePart {
        kind: Some(MessagePartType::Document),
        text: String::new(),
        image_url: None,
        file: None,
        document: Some(Document {
            name: "legacy.png".to_string(),
            mime_type: "image/png".to_string(),
            source: DocumentSource {
                artifact_path: "legacy.png".to_string(),
                ..Default::default()
            },
            ..Default::default()
        }),
    };
    let (handled, cmd) = runtime_event(
        &mut p,
        assistant_added(
            owner,
            vec![text_part("just text"), attached, ownerless, pdf],
        ),
    );
    assert!(handled);
    assert!(cmd.is_none());
    assert!(media_calls(&p).is_empty());
    assert!(refs.lock().unwrap().is_empty());
}

/// Go also covers `ArtifactRoot: "external"`; Rust's `ArtifactRootKind`
/// has no unknown variant, so both shapes are the `None` root here.
#[test]
fn message_added_unknown_root_ref_stays_unavailable() {
    let owner = "sess-legacy";
    let (mock, refs) = resolver_app(vec![], None);
    let mut p = media_page(mock);
    let mut part = workspace_image_part("cat.png", "cat.png", owner);
    part.document.as_mut().unwrap().source.artifact_root = None;

    let effects = p.update_effects(tea::msg(assistant_added(owner, vec![part])));
    let calls = media_calls(&p);
    assert_eq!(calls.len(), 1);
    let media = &calls[0][0];
    assert_eq!(0, media.id, "an unknown-root item is final");
    assert!(media.image.is_none());
    assert_eq!(
        r#"Generated image "cat.png" is unavailable."#,
        media.fallback
    );
    assert!(effects.local.is_none(), "no resolution may be armed");
    assert!(refs.lock().unwrap().is_empty());
}

#[test]
fn message_added_non_assistant_role_is_no_op() {
    let owner = "sess-role";
    let (mock, _) = resolver_app(vec![], None);
    let mut p = media_page(mock);
    let msg = SessionMessage::agent(
        "root",
        ChatMessage {
            role: MessageRole::Tool,
            multi_content: vec![workspace_image_part("cat.png", "cat.png", owner)],
            ..Default::default()
        },
    );
    let (handled, cmd) = runtime_event(&mut p, Event::message_added(owner, &msg, "root"));
    assert!(handled);
    assert!(cmd.is_none());
    assert!(media_calls(&p).is_empty());
}

#[test]
fn message_added_cancelled_stream_is_no_op() {
    let owner = "sess-cancelled";
    let (mock, _) = resolver_app(vec![], None);
    let mut p = media_page(mock);
    p.stream_cancelled = true;
    let (handled, cmd) = runtime_event(
        &mut p,
        assistant_added(
            owner,
            vec![workspace_image_part("cat.png", "cat.png", owner)],
        ),
    );
    assert!(handled);
    assert!(cmd.is_none());
    assert!(media_calls(&p).is_empty());
}

/// Go `restoredMediaSession`: the SECOND assistant message carries media.
fn restored_media_session(owner: &str) -> Session {
    let mut sess = Session::new();
    sess.id = owner.to_string();
    let assistant = |content: &str, parts: Vec<MessagePart>| {
        Item::message(SessionMessage::agent(
            "root",
            ChatMessage {
                role: MessageRole::Assistant,
                content: content.to_string(),
                multi_content: parts,
                ..Default::default()
            },
        ))
    };
    sess.messages = vec![
        Item::message(SessionMessage::user("draw a cat")),
        assistant("Working on it.", vec![]),
        assistant(
            "Here is your cat:",
            vec![
                text_part("Here is your cat:"),
                workspace_image_part("cat.png", "cat.png", owner),
            ],
        ),
        assistant("Anything else?", vec![]),
    ];
    sess
}

#[tokio::test]
async fn init_restored_session_resolves_generated_media() {
    let owner = "sess-restored";
    let (mock, refs) = resolver_app(
        vec![("cat.png", minimal_png_bytes(), "/workspace/cat.png")],
        Some(restored_media_session(owner)),
    );
    let mut p = media_page(mock);
    let cmd = p.init();
    assert_eq!(3, p.messages.message_type_count(MessageType::Assistant));
    assert!(
        refs.lock().unwrap().is_empty(),
        "restoring must not resolve synchronously"
    );

    let media = resolve_media(cmd).await.media.remove(0);
    let refs = refs.lock().unwrap().clone();
    assert_eq!(
        refs,
        vec![super::super::app::GeneratedFileRef {
            owner_session_id: owner.to_string(),
            root: Some(ArtifactRootKind::Workspace),
            path: "cat.png".to_string(),
        }]
    );
    assert!(media.image.is_some());
    assert_eq!(
        r#"Generated image "cat.png" saved to: /workspace/cat.png"#,
        media.fallback
    );
}

#[test]
fn collect_restored_generated_media_targets_owning_message() {
    let owner = "sess-positions";
    let sess = restored_media_session(owner);
    let (mock, _) = resolver_app(vec![], Some(sess.clone()));
    let mut p = media_page(mock);
    let (restored, requests) = p.collect_restored_generated_media(&sess);
    let restored = restored.expect("media");
    assert_eq!(restored.len(), 1);
    assert_eq!(
        restored[&2].len(),
        1,
        "keyed to the carrying message's session position"
    );
    assert_eq!(
        r#"Generated image "cat.png" is unavailable."#,
        restored[&2][0].fallback
    );
    assert_eq!(requests.len(), 1);
    assert_eq!(restored[&2][0].id, requests[0].id);
}

#[tokio::test]
async fn collect_restored_generated_media_no_capability() {
    let sess = restored_media_session("sess-remote-restore");
    let mock = MockChatApp {
        session: Some(Arc::new(std::sync::RwLock::new(sess.clone()))),
        ..Default::default()
    };
    let mut p = media_page(mock);
    let (restored, requests) = p.collect_restored_generated_media(&sess);
    assert!(restored.is_none());
    assert!(requests.is_empty());

    let cmd = p.init();
    assert_eq!(3, p.messages.message_type_count(MessageType::Assistant));
    assert!(!has_resolution(cmd).await);
}

#[tokio::test]
async fn message_added_returns_resolution_only_as_local_work() {
    let (mock, refs) = resolver_app(vec![], None);
    let mut p = media_page(mock);
    let effects = p.update_effects(tea::msg(assistant_added(
        "owner",
        vec![workspace_image_part("cat.png", "cat.png", "owner")],
    )));
    assert_eq!(
        media_calls(&p).len(),
        1,
        "placeholder is inserted during Update"
    );
    assert!(refs.lock().unwrap().is_empty());
    assert!(
        !effects.local.is_none(),
        "hidden pages must dispatch resolution"
    );
    assert!(
        !has_resolution(effects.visible).await,
        "resolution must not be duplicated in visible effects"
    );
    assert!(refs.lock().unwrap().is_empty());
    let resolved = resolve_media(effects.local).await;
    let _ = p.update_effects(tea::msg(resolved));
    assert_eq!(1, refs.lock().unwrap().len());
}

#[tokio::test]
async fn local_media_result_cannot_replace_reloaded_placeholder() {
    let (mock, _) = resolver_app(
        vec![("cat.png", minimal_png_bytes(), "/workspace/cat.png")],
        None,
    );
    let mut old = media_page(mock);
    old.set_routing_id("same-tab".to_string());
    let event = || {
        assistant_added(
            "owner",
            vec![workspace_image_part("cat.png", "cat.png", "owner")],
        )
    };
    let effects = old.update_effects(tea::msg(event()));
    assert!(!effects.local.is_none());
    let result = resolve_media(effects.local).await;
    super::super::chat::cleanup(&mut old);

    let (mock, _) = resolver_app(
        vec![("cat.png", minimal_png_bytes(), "/workspace/cat.png")],
        None,
    );
    let mut replacement = media_page(mock);
    replacement.set_routing_id("same-tab".to_string());
    let _ = replacement.update_effects(tea::msg(event()));
    let old_id = result.media[0].id;
    let _ = replacement.update_effects(tea::msg(result));
    let _ = replacement.set_size(100, 40);
    assert!(
        replacement.view().contains("unavailable"),
        "old IDs must not replace the new placeholder"
    );
    let calls = media_calls(&replacement);
    assert_eq!(calls.len(), 1);
    assert_ne!(old_id, calls[0][0].id);
    super::super::chat::cleanup(&mut replacement);
}

#[test]
fn canonical_media_replay_reuses_restored_placeholder() {
    let mut sess = restored_media_session("owner");
    if let Some(m) = sess.messages[2].message.as_mut() {
        m.message.message_id = "image-answer".to_string();
    }
    let replay = sess.messages[2].message.clone().unwrap();
    let (mock, _) = resolver_app(vec![], Some(sess.clone()));
    let mut p = media_page(mock);
    let _ = p.init();
    let before = p.messages.message_type_count(MessageType::Assistant);
    let effects = p.update_effects(tea::msg(Event::message_added(&sess.id, &replay, "root")));
    assert_eq!(
        before,
        p.messages.message_type_count(MessageType::Assistant)
    );
    assert!(
        effects.local.is_none(),
        "canonical replay must not resolve a second placeholder"
    );
}

#[test]
fn canonical_media_joins_interleaved_logical_answer() {
    let (mock, _) = resolver_app(vec![], None);
    let mut p = media_page(mock);
    let _ = p.messages.set_size(100, 40);
    let _ = runtime_event(
        &mut p,
        Event::agent_choice("root", "owner", "answer A", "a"),
    );
    let _ = runtime_event(
        &mut p,
        Event::agent_choice("root", "owner", "answer B", "b"),
    );
    let msg = SessionMessage::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            message_id: "a".to_string(),
            content: "answer A".to_string(),
            multi_content: vec![workspace_image_part("a.png", "a.png", "owner")],
            ..Default::default()
        },
    );
    let _ = runtime_event(&mut p, Event::message_added("owner", &msg, "root"));
    let _ = runtime_event(&mut p, Event::message_added("owner", &msg, "root"));
    assert_eq!(2, p.messages.message_type_count(MessageType::Assistant));
    let view = p.messages.view();
    assert!(view.contains("answer A"));
    assert!(view.contains("answer B"));
}

#[tokio::test]
async fn canonical_media_resolve_then_replay_keeps_stable_key() {
    let (mock, _) = resolver_app(vec![("a.png", minimal_png_bytes(), "")], None);
    let mut p = media_page(mock);
    let _ = p.messages.set_size(100, 40);
    let msg = SessionMessage::agent(
        "root",
        ChatMessage {
            role: MessageRole::Assistant,
            message_id: "answer".to_string(),
            multi_content: vec![workspace_image_part("a.png", "a.png", "owner")],
            ..Default::default()
        },
    );
    let effects = p.update_effects(tea::msg(Event::message_added("owner", &msg, "root")));
    let resolved = resolve_media(effects.local).await;
    let _ = p.update_effects(tea::msg(resolved));
    let effects = p.update_effects(tea::msg(Event::message_added("owner", &msg, "root")));
    assert!(effects.local.is_none());
    assert!(
        !p.messages.view().contains("unavailable"),
        "a replay must not append an unavailable fallback beside the resolved image"
    );
}

#[test]
fn canonical_legacy_media_replay_joins_restored_message() {
    let sess = restored_media_session("owner");
    let replay = sess.messages[2].message.clone().unwrap();
    let (mock, _) = resolver_app(vec![], Some(sess.clone()));
    let mut p = media_page(mock);
    let _ = p.init();
    let before = p.messages.message_type_count(MessageType::Assistant);
    let effects = p.update_effects(tea::msg(Event::message_added(&sess.id, &replay, "root")));
    assert_eq!(
        before,
        p.messages.message_type_count(MessageType::Assistant)
    );
    assert!(effects.local.is_none());
}
