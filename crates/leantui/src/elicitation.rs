//! Port of `docker-agent/pkg/leantui/elicitation.go`: server elicitation queue,
//! key handling, browser opening, and authorization notices.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use ruagent_app::app::App;
use ruagent_core::context::Context;
use ruagent_core::elicitation::ElicitationAction;
use ruagent_support::programstatus::{Session as StatusSession, SessionEvent};
use ruagent_tui::lipgloss::Style;
use serde_json::{Map, Value};

use crate::ui::elicitation::{ElicitationKind, ElicitationModel};
use crate::ui::keys::{Key, KeyType};
use crate::ui::screen::Screen;
use crate::ui::style::{st_error, st_muted, st_success};

/// Abstraction over `App::resume_elicitation` so elicitation tests can
/// run without a full `App` / runtime.
pub trait ElicitationResponder {
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: Map<String, Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()>;
}

impl ElicitationResponder for App {
    fn resume_elicitation(
        &self,
        ctx: &Context,
        action: ElicitationAction,
        content: Map<String, Value>,
        elicitation_id: Option<&str>,
    ) -> Result<()> {
        let rt_action = match action {
            ElicitationAction::Accept => ruagent_runtime::runtime::resume::ElicitationAction::Accept,
            ElicitationAction::Decline => {
                ruagent_runtime::runtime::resume::ElicitationAction::Decline
            }
            ElicitationAction::Cancel => {
                ruagent_runtime::runtime::resume::ElicitationAction::Cancel
            }
        };
        App::resume_elicitation(self, ctx, rt_action, content, elicitation_id)?;
        Ok(())
    }
}

/// Request payload queued by `Event::ElicitationRequest`.
#[derive(Debug, Clone, Default)]
pub struct ElicitationRequest {
    pub elicitation_id: String,
    pub message: String,
    pub mode: String,
    pub schema: Option<Value>,
    pub url: String,
    pub meta: HashMap<String, Value>,
}

/// Queue of pending server elicitation requests (`model.elicitations`).
#[derive(Debug, Default)]
pub struct ElicitationQueue {
    items: Vec<ElicitationRequest>,
}

impl ElicitationQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// `enqueueElicitation`: queues a server prompt; concurrent requests are
    /// answered one at a time, oldest first.
    pub fn enqueue(&mut self, req: ElicitationRequest, screen: &mut Screen) {
        self.items.push(req);
        if screen.elicitation.is_none() {
            self.show_next(screen);
        }
    }

    /// `retireElicitation`: drops a prompt the runtime resolved or cancelled itself.
    pub fn retire(&mut self, id: &str, screen: &mut Screen) {
        if self.items.is_empty() {
            return;
        }
        let head_matches = self.items[0].elicitation_id == id;
        self.items.retain(|e| e.elicitation_id != id);
        if head_matches {
            self.show_next(screen);
        }
    }

    /// Drops all pending prompts (e.g. on `/new` session reset).
    pub fn clear(&mut self, screen: &mut Screen) {
        self.items.clear();
        screen.elicitation = None;
    }

    fn show_next(&self, screen: &mut Screen) {
        screen.elicitation = self.items.first().map(new_elicitation_prompt);
    }

    /// `handleElicitationKey`: applies a key press to the active elicitation prompt.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_key(
        &mut self,
        ctx: &Context,
        k: &Key,
        screen: &mut Screen,
        status_session: &mut StatusSession,
        busy: bool,
        app: Option<&dyn ElicitationResponder>,
        on_interrupt: impl FnOnce(),
        mut on_notice: impl FnMut(&str, &str, Style),
        open_browser: &dyn Fn(&Context, &str) -> Result<()>,
    ) {
        if k.typ == KeyType::CtrlC {
            self.answer(
                ctx,
                ElicitationAction::Cancel,
                BTreeMap::new(),
                screen,
                status_session,
                app,
                &mut on_notice,
            );
            if busy {
                on_interrupt();
            }
            return;
        }
        let Some(prompt) = screen.elicitation.as_mut() else {
            return;
        };
        let result = prompt.handle_key(k);
        let prompt_url = prompt.url.clone();
        let prompt_kind = prompt.kind;
        if result.open_url {
            open_url(ctx, &prompt_url, open_browser, &mut on_notice);
        }
        if !result.done() {
            return;
        }
        let Some(action) = result.action else {
            return;
        };
        if prompt_kind == ElicitationKind::OAuth && action == ElicitationAction::Accept {
            on_notice(
                "",
                &format!("Opening browser to authorize {prompt_url}…"),
                st_muted(),
            );
        }
        self.answer(
            ctx,
            action,
            result.content,
            screen,
            status_session,
            app,
            &mut on_notice,
        );
    }

    /// `answerElicitation`: pops the head request, updates status, advances the
    /// queue, and forwards the response to the app.
    #[allow(clippy::too_many_arguments)]
    pub fn answer(
        &mut self,
        ctx: &Context,
        action: ElicitationAction,
        content: BTreeMap<String, Value>,
        screen: &mut Screen,
        status_session: &mut StatusSession,
        app: Option<&dyn ElicitationResponder>,
        on_notice: &mut impl FnMut(&str, &str, Style),
    ) {
        if self.items.is_empty() {
            screen.elicitation = None;
            return;
        }
        let req = self.items.remove(0);
        status_session.resolve(&SessionEvent::ElicitationRequest {
            session_id: String::new(),
            elicitation_id: req.elicitation_id.clone(),
            meta: req.meta.clone(),
        });
        self.show_next(screen);
        if let Some(app) = app {
            let map: Map<String, Value> = content.into_iter().collect();
            if let Err(err) = app.resume_elicitation(ctx, action, map, Some(&req.elicitation_id)) {
                on_notice(
                    "✗ ",
                    &format!("Failed to answer server request: {err}"),
                    st_error(),
                );
            }
        }
    }
}

pub fn new_elicitation_prompt(e: &ElicitationRequest) -> ElicitationModel {
    if e.meta
        .get("docker-agent/type")
        .and_then(Value::as_str)
        == Some("oauth_flow")
    {
        let server_url = e
            .meta
            .get("docker-agent/server_url")
            .and_then(Value::as_str)
            .unwrap_or("");
        return ElicitationModel::new_oauth(server_url);
    }
    if e.mode == "url" {
        return ElicitationModel::new_url(&e.message, &e.url);
    }
    let title = e
        .meta
        .get("cagent/title")
        .and_then(Value::as_str)
        .unwrap_or("");
    ElicitationModel::new_form(title, &e.message, e.schema.as_ref())
}

pub fn open_url(
    ctx: &Context,
    url: &str,
    open_browser: &dyn Fn(&Context, &str) -> Result<()>,
    on_notice: &mut impl FnMut(&str, &str, Style),
) {
    let detached = ctx.without_cancel();
    if let Err(err) = open_browser(&detached, url) {
        on_notice("✗ ", &format!("Failed to open browser: {err}"), st_error());
    }
}

pub fn default_open_browser(_ctx: &Context, url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = "xdg-open";
    #[cfg(windows)]
    let cmd = "cmd";

    #[cfg(not(windows))]
    {
        std::process::Command::new(cmd).arg(url).spawn()?;
    }
    #[cfg(windows)]
    {
        std::process::Command::new(cmd)
            .args(["/C", "start", "", url])
            .spawn()?;
    }
    Ok(())
}

pub fn handle_authorization(confirmation: &str, mut on_notice: impl FnMut(&str, &str, Style)) {
    if confirmation == "accept" {
        on_notice("✓ ", "Authorization complete.", st_success());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use ruagent_tui::ansi::strip;
    use serde_json::json;

    use super::*;
    use crate::ui::render::render_notice_lines;

    #[derive(Debug, Clone, PartialEq)]
    struct Reply {
        id: String,
        action: ElicitationAction,
        content: Map<String, Value>,
    }

    #[derive(Default)]
    struct MockResponder {
        replies: Mutex<Vec<Reply>>,
    }

    impl MockResponder {
        fn got(&self) -> Vec<Reply> {
            self.replies.lock().unwrap().clone()
        }
    }

    impl ElicitationResponder for MockResponder {
        fn resume_elicitation(
            &self,
            _ctx: &Context,
            action: ElicitationAction,
            content: Map<String, Value>,
            elicitation_id: Option<&str>,
        ) -> Result<()> {
            self.replies.lock().unwrap().push(Reply {
                id: elicitation_id.unwrap_or("").to_string(),
                action,
                content,
            });
            Ok(())
        }
    }

    struct Harness {
        ctx: Context,
        screen: Screen,
        queue: ElicitationQueue,
        status_session: StatusSession,
        responder: MockResponder,
        busy: bool,
        cancelled: bool,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                ctx: Context::background(),
                screen: Screen::new("/tmp/project", "", "type here", None),
                queue: ElicitationQueue::new(),
                status_session: StatusSession::new(),
                responder: MockResponder::default(),
                busy: false,
                cancelled: false,
            }
        }

        fn frame_text(&mut self) -> String {
            let (lines, _, _) = self
                .screen
                .frame(40, 24, Duration::ZERO, self.busy, None, &[]);
            strip(&lines.join("\n"))
        }

        fn handle_key(&mut self, k: Key, browser_fn: &dyn Fn(&Context, &str) -> Result<()>) {
            let busy = self.busy;
            let mut cancelled = false;
            let mut notices: Vec<(String, String, Style)> = Vec::new();
            let screen = &mut self.screen;
            let status_session = &mut self.status_session;
            let responder = &self.responder;
            self.queue.handle_key(
                &self.ctx,
                &k,
                screen,
                status_session,
                busy,
                Some(responder),
                || {
                    cancelled = true;
                },
                |prefix, text, style| {
                    notices.push((prefix.to_string(), text.to_string(), style));
                },
                browser_fn,
            );
            for (p, t, style) in notices {
                self.screen
                    .transcript
                    .add_block(move |w| render_notice_lines(&p, &t, w, style.clone()));
            }
            if cancelled {
                self.cancelled = true;
            }
        }
    }

    fn form_req(id: &str, message: &str, schema: Option<Value>) -> ElicitationRequest {
        ElicitationRequest {
            elicitation_id: id.to_string(),
            message: message.to_string(),
            mode: "form".to_string(),
            schema,
            ..Default::default()
        }
    }

    fn noop_browser(_: &Context, _: &str) -> Result<()> {
        Ok(())
    }

    // TestElicitationFormRoundTrip
    #[test]
    fn elicitation_form_round_trip() {
        let mut h = Harness::new();
        let schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "title": "Name"}
            }
        });

        h.queue
            .enqueue(form_req("e1", "Who are you?", Some(schema)), &mut h.screen);
        assert!(h.screen.elicitation.is_some());
        assert!(h.frame_text().contains("Who are you?"));

        for r in "Ada".chars() {
            h.handle_key(
                Key {
                    typ: KeyType::Rune,
                    runes: vec![r],
                },
                &noop_browser,
            );
        }
        assert!(
            h.screen.editor.is_empty(),
            "typing must go to the form, not the editor"
        );
        h.handle_key(
            Key {
                typ: KeyType::Enter,
                runes: vec![],
            },
            &noop_browser,
        );

        assert!(h.screen.elicitation.is_none());
        let mut expected_content = Map::new();
        expected_content.insert("name".to_string(), json!("Ada"));
        assert_eq!(
            h.responder.got(),
            vec![Reply {
                id: "e1".to_string(),
                action: ElicitationAction::Accept,
                content: expected_content,
            }]
        );
    }

    // TestElicitationsQueueInOrder
    #[test]
    fn elicitations_queue_in_order() {
        let mut h = Harness::new();

        h.queue
            .enqueue(form_req("e1", "first", None), &mut h.screen);
        h.queue
            .enqueue(form_req("e2", "second", None), &mut h.screen);
        assert!(h.frame_text().contains("first"));

        h.handle_key(
            Key {
                typ: KeyType::Esc,
                runes: vec![],
            },
            &noop_browser,
        );
        assert!(h.frame_text().contains("second"));
        h.handle_key(
            Key {
                typ: KeyType::Esc,
                runes: vec![],
            },
            &noop_browser,
        );

        assert!(h.screen.elicitation.is_none());
        assert_eq!(
            h.responder.got(),
            vec![
                Reply {
                    id: "e1".to_string(),
                    action: ElicitationAction::Cancel,
                    content: Map::new(),
                },
                Reply {
                    id: "e2".to_string(),
                    action: ElicitationAction::Cancel,
                    content: Map::new(),
                },
            ]
        );
    }

    // TestElicitationClosedRetiresPrompt
    #[test]
    fn elicitation_closed_retires_prompt() {
        let mut h = Harness::new();

        h.queue
            .enqueue(form_req("e1", "first", None), &mut h.screen);
        h.queue
            .enqueue(form_req("e2", "second", None), &mut h.screen);
        h.queue.retire("e2", &mut h.screen);
        assert!(h.frame_text().contains("first"));

        h.queue.retire("e1", &mut h.screen);
        assert!(h.screen.elicitation.is_none());
        assert!(h.queue.is_empty());
        assert!(h.responder.got().is_empty());
    }

    // TestOAuthElicitationAuthorizes
    #[test]
    fn oauth_elicitation_authorizes() {
        let mut h = Harness::new();
        let mut meta = HashMap::new();
        meta.insert("docker-agent/type".to_string(), json!("oauth_flow"));
        meta.insert(
            "docker-agent/server_url".to_string(),
            json!("https://mcp.example.com"),
        );
        h.queue.enqueue(
            ElicitationRequest {
                elicitation_id: "o1".to_string(),
                message: "needs auth".to_string(),
                meta,
                ..Default::default()
            },
            &mut h.screen,
        );
        assert!(h.frame_text().contains("OAuth authorization required"));

        h.handle_key(
            Key {
                typ: KeyType::Rune,
                runes: vec!['y'],
            },
            &noop_browser,
        );
        assert_eq!(
            h.responder.got(),
            vec![Reply {
                id: "o1".to_string(),
                action: ElicitationAction::Accept,
                content: Map::new(),
            }]
        );
        let frame = h.frame_text();
        let compact = frame.replace('\n', "");
        assert!(frame.contains("Opening browser to authorize"));
        assert!(compact.contains("https://mcp.example.com"));

        handle_authorization("accept", |prefix, text, style| {
            let p = prefix.to_string();
            let t = text.to_string();
            h.screen.transcript.add_block(move |w| {
                render_notice_lines(&p, &t, w, style.clone())
            });
        });
        assert!(h.frame_text().contains("Authorization complete."));
    }

    // TestURLElicitationOpensBrowser
    #[test]
    fn url_elicitation_opens_browser() {
        let mut h = Harness::new();
        let opened = Arc::new(Mutex::new(String::new()));
        let opened_clone = Arc::clone(&opened);
        let browser_fn = move |_ctx: &Context, url: &str| -> Result<()> {
            *opened_clone.lock().unwrap() = url.to_string();
            Ok(())
        };

        h.queue.enqueue(
            ElicitationRequest {
                elicitation_id: "u1".to_string(),
                message: "Sign in".to_string(),
                mode: "url".to_string(),
                url: "https://example.com/login".to_string(),
                ..Default::default()
            },
            &mut h.screen,
        );
        h.handle_key(
            Key {
                typ: KeyType::Rune,
                runes: vec!['o'],
            },
            &browser_fn,
        );
        assert_eq!(*opened.lock().unwrap(), "https://example.com/login");
        assert!(h.screen.elicitation.is_some());

        h.handle_key(
            Key {
                typ: KeyType::Rune,
                runes: vec!['y'],
            },
            &browser_fn,
        );
        assert_eq!(
            h.responder.got(),
            vec![Reply {
                id: "u1".to_string(),
                action: ElicitationAction::Accept,
                content: Map::new(),
            }]
        );
    }

    // TestCtrlCCancelsElicitationAndInterruptsRun
    #[test]
    fn ctrl_c_cancels_elicitation_and_interrupts_run() {
        let mut h = Harness::new();
        h.busy = true;

        h.queue
            .enqueue(form_req("e1", "?", None), &mut h.screen);
        h.handle_key(
            Key {
                typ: KeyType::CtrlC,
                runes: vec![],
            },
            &noop_browser,
        );

        assert_eq!(
            h.responder.got(),
            vec![Reply {
                id: "e1".to_string(),
                action: ElicitationAction::Cancel,
                content: Map::new(),
            }]
        );
        assert!(h.cancelled);
    }

    // TestNewSessionDropsPendingPrompts
    #[test]
    fn new_session_drops_pending_prompts() {
        let mut h = Harness::new();

        h.queue
            .enqueue(form_req("e1", "first", None), &mut h.screen);
        h.queue
            .enqueue(form_req("e2", "second", None), &mut h.screen);
        h.queue.clear(&mut h.screen);

        assert!(h.screen.elicitation.is_none());
        assert!(h.queue.is_empty());
        assert!(h.responder.got().is_empty());
    }
}
