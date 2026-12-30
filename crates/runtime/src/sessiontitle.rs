//! Port of docker-agent `pkg/sessiontitle/generator.go` (+ `session.TitleMessageText`).
//!
//! Deviation: Go clones each model with MaxTokens/NoThinking/GeneratingTitle
//! options (`provider.Clone`); core `Provider` has no clone-with-options
//! yet, so calls go to the model as configured. No OTel span.
//!
//! `automatic.go` (Source/Attempt/Prepare) lives in [`automatic`].

pub mod automatic;

pub use automatic::{prepare, Attempt, Source};

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use ruagent_core::chat::{Message, MessagePartType, MessageRole};
use ruagent_core::provider::Provider;
use ruagent_core::{Context, Error, Result};

const SYSTEM_PROMPT: &str = "You are a helpful AI assistant that generates concise, descriptive titles for conversations. You will be given up to 2 recent user messages and asked to create a single-line title that captures the main topic. Never use newlines or line breaks in your response.";
const USER_PROMPT_PREFIX: &str = "Based on the following recent user messages from a conversation with an AI assistant, generate a short, descriptive title (maximum 50 characters) that captures the main topic or purpose of the conversation. Return ONLY the title text on a single line, nothing else. Do not include any newlines, explanations, or formatting.\n\nRecent user messages:\n";
const REFINE_SYSTEM_PROMPT: &str = "You are a helpful AI assistant that maintains concise, descriptive titles for conversations. Given the current title, the original user request, and recent user and assistant messages, decide whether the current title still accurately captures the main topic. If it is still accurate, reply with KEEP. Otherwise, reply with a single-line replacement title (maximum 50 characters) and nothing else. Never use newlines, quotes, or explanations.";
const REFINE_KEEP_TOKEN: &str = "KEEP";

/// Go `MaxAutoCandidates`.
pub const MAX_AUTO_CANDIDATES: usize = 2;
/// Go `titleMaxTokens` (applied once provider cloning lands).
pub const TITLE_MAX_TOKENS: i64 = 128;
const TITLE_GENERATION_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_INITIAL_USER_MESSAGES: usize = 4;
const MAX_INITIAL_MESSAGE_RUNES: usize = 400;
const MAX_REFINE_TITLE_RUNES: usize = 100;
const MAX_REFINE_ANCHOR_RUNES: usize = 400;
const MAX_REFINE_RECENT_MESSAGES: usize = 6;
const MAX_REFINE_MESSAGE_RUNES: usize = 350;
const MAX_REFINE_TOTAL_RUNES: usize = 1600;

/// Go `Completer`: a one-shot prompt outside the model providers.
#[async_trait]
pub trait Completer: Send + Sync {
    fn name(&self) -> String;
    async fn complete(&self, ctx: &Context, system: &str, prompt: &str) -> Result<String>;
}

/// Go `Generator`.
pub struct Generator {
    models: Vec<Arc<dyn Provider>>,
    completers: Vec<Arc<dyn Completer>>,
}

/// Go `session.TitleMessageText`. Assistant content is cut at the first
/// tool-call marker (Go `chat.VisibleAssistantContent`), so hidden tool-call
/// payloads never reach the title generator.
pub fn title_message_text(msg: &Message) -> String {
    let mut text = msg.content.trim().to_string();
    if text.is_empty() {
        text = msg
            .multi_content
            .iter()
            .filter(|p| p.kind.is_none() || p.kind == Some(MessagePartType::Text))
            .map(|p| p.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
    }
    if msg.role == MessageRole::Assistant {
        if let Some((visible, _)) = text.split_once("<tool_call>") {
            text = visible.trim().to_string();
        }
    }
    text
}

/// Go `BuildInitialMessages`.
pub fn build_initial_messages(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(title_message_text)
        .filter(|t| !t.is_empty())
        .collect()
}

impl Generator {
    /// Go `New`: `None` without usable candidates.
    pub fn new(models: Vec<Arc<dyn Provider>>) -> Option<Self> {
        (!models.is_empty()).then(|| Self {
            models,
            completers: Vec::new(),
        })
    }

    /// Go `NewFromCompleters`.
    pub fn from_completers(completers: Vec<Arc<dyn Completer>>) -> Option<Self> {
        (!completers.is_empty()).then(|| Self {
            models: Vec::new(),
            completers,
        })
    }

    pub fn supports_refinement(&self) -> bool {
        !self.models.is_empty()
    }

    fn candidate_count(&self) -> usize {
        self.models.len() + self.completers.len()
    }

    pub async fn generate(
        &self,
        ctx: &Context,
        session_id: &str,
        user_messages: &[String],
    ) -> Result<String> {
        self.generate_n(ctx, session_id, user_messages, self.candidate_count())
            .await
    }

    /// Go `GenerateAuto`: caps candidates at [`MAX_AUTO_CANDIDATES`].
    pub async fn generate_auto(
        &self,
        ctx: &Context,
        session_id: &str,
        user_messages: &[String],
    ) -> Result<String> {
        self.generate_n(
            ctx,
            session_id,
            user_messages,
            self.candidate_count().min(MAX_AUTO_CANDIDATES),
        )
        .await
    }

    async fn generate_n(
        &self,
        ctx: &Context,
        session_id: &str,
        msgs: &[String],
        n: usize,
    ) -> Result<String> {
        let bounded = bound_initial_user_messages(msgs);
        if n == 0 || bounded.is_empty() {
            return Ok(String::new());
        }
        self.run_candidates(ctx, session_id, n, build_prompt(&bounded))
            .await
    }

    async fn run_candidates(
        &self,
        ctx: &Context,
        session_id: &str,
        n: usize,
        prompt: Vec<Message>,
    ) -> Result<String> {
        let ctx = ctx.child();
        let timer = {
            let c = ctx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(TITLE_GENERATION_TIMEOUT).await;
                c.cancel.cancel();
            })
        };
        let mut errs = Vec::new();
        let mut out = None;
        for idx in 0..n {
            if ctx.is_cancelled() {
                out = Some(Err(Error::Cancelled));
                break;
            }
            match self.attempt(&ctx, idx, &prompt).await {
                Ok((t, name)) => {
                    tracing::debug!(session_id, title = %t, model = %name, "Generated session title");
                    out = Some(Ok(t));
                    break;
                }
                Err(e) => {
                    tracing::debug!(session_id, attempt = idx + 1, error = %e, "Title generation attempt failed");
                    errs.push(e.to_string());
                }
            }
        }
        timer.abort();
        out.unwrap_or_else(|| {
            Err(Error::Other(anyhow::anyhow!(
                "all {n} title model(s) failed: {}",
                errs.join("\n")
            )))
        })
    }

    async fn attempt(
        &self,
        ctx: &Context,
        idx: usize,
        prompt: &[Message],
    ) -> Result<(String, String)> {
        if let Some(m) = self.models.get(idx) {
            return Ok((generate_once(ctx, m, prompt).await?, m.id().to_string()));
        }
        let c = &self.completers[idx - self.models.len()];
        Ok((
            complete_once(ctx, c.as_ref(), &prompt[1].content).await?,
            c.name(),
        ))
    }

    /// Go `Refine`: `(title, changed)`.
    pub async fn refine(
        &self,
        ctx: &Context,
        session_id: &str,
        current: &str,
        messages: &[Message],
    ) -> Result<(String, bool)> {
        let current = current.trim();
        if !self.supports_refinement() || current.is_empty() {
            return Ok((String::new(), false));
        }
        let mut original = String::new();
        let mut recent = Vec::new();
        for m in messages {
            if m.role != MessageRole::User && m.role != MessageRole::Assistant {
                continue;
            }
            let text = title_message_text(m);
            if text.is_empty() {
                continue;
            }
            if m.role == MessageRole::User && original.is_empty() {
                original = truncate_runes(&text, MAX_REFINE_ANCHOR_RUNES);
            }
            recent.push(Message::new(m.role, text));
        }
        let recent = bound_refine_messages(recent);
        if original.is_empty() && recent.is_empty() {
            return Ok((current.into(), false));
        }
        let prompt = build_refine_prompt(
            &truncate_runes(current, MAX_REFINE_TITLE_RUNES),
            &original,
            &recent,
        );
        let cand = self
            .run_candidates(
                ctx,
                session_id,
                self.models.len().min(MAX_AUTO_CANDIDATES),
                prompt,
            )
            .await?;
        Ok(parse_refine_response(current, &cand))
    }
}

/// Go `completeOnce`: one completer attempt, sanitised.
async fn complete_once(ctx: &Context, c: &dyn Completer, prompt: &str) -> Result<String> {
    let name = c.name();
    let raw = c
        .complete(ctx, SYSTEM_PROMPT, prompt)
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("completer {name:?}: {e}")))?;
    let t = sanitize_title(&raw);
    if t.is_empty() {
        return Err(Error::Other(anyhow::anyhow!(
            "empty title output from completer {name:?}"
        )));
    }
    Ok(t)
}

/// Go `generateOnce`: one model attempt, sanitised. Deviation: providers
/// cannot be cloned with title-specific options, so the model runs as is.
async fn generate_once(ctx: &Context, m: &Arc<dyn Provider>, prompt: &[Message]) -> Result<String> {
    let id = m.id().to_string();
    let wrap = |e: Error| Error::Other(anyhow::anyhow!("model {id:?}: {e}"));
    let stream = m
        .create_chat_completion_stream(ctx, prompt, &[])
        .await
        .map_err(wrap)?;
    let raw = drain_stream(stream).await.map_err(wrap)?;
    let t = sanitize_title(&raw);
    if t.is_empty() {
        return Err(Error::Other(anyhow::anyhow!(
            "empty title output from model {id:?}"
        )));
    }
    Ok(t)
}

/// Go `drainStream`: the concatenated delta content.
async fn drain_stream(mut stream: ruagent_core::provider::MessageStream) -> Result<String> {
    let mut raw = String::new();
    while let Some(r) = stream.next().await {
        if let Some(c) = r?.choices.first() {
            raw.push_str(&c.delta.content);
        }
    }
    Ok(raw)
}

/// Go `buildPrompt`.
fn build_prompt(msgs: &[String]) -> Vec<Message> {
    vec![
        Message::system(SYSTEM_PROMPT),
        Message::user(build_user_prompt(msgs)),
    ]
}

/// Go `buildUserPrompt`: the numbered user messages in the title request.
fn build_user_prompt(msgs: &[String]) -> String {
    let mut f = String::new();
    for (i, m) in msgs.iter().enumerate() {
        f.push_str(&format!("{}. {m}\n", i + 1));
    }
    format!("{USER_PROMPT_PREFIX}{f}\n\n")
}

fn build_refine_prompt(current: &str, original: &str, recent: &[Message]) -> Vec<Message> {
    let mut b = format!("Current title: {current}\n\n");
    if !original.is_empty() {
        b.push_str(&format!("Original request:\n{original}\n\n"));
    }
    if !recent.is_empty() {
        b.push_str("Recent conversation:\n");
        for m in recent {
            let label = if m.role == MessageRole::Assistant {
                "Assistant"
            } else {
                "User"
            };
            b.push_str(&format!("{label}: {}\n", m.content));
        }
        b.push('\n');
    }
    b.push_str(&format!(
        "If the current title is still accurate, respond with exactly: {REFINE_KEEP_TOKEN}\n"
    ));
    b.push_str("Otherwise, return ONLY a new short, descriptive title (maximum 50 characters) on a single line.");
    vec![Message::system(REFINE_SYSTEM_PROMPT), Message::user(b)]
}

/// Go `parseRefineResponse`.
pub fn parse_refine_response(current: &str, candidate: &str) -> (String, bool) {
    let normalized = candidate.trim_matches(|c| "\"'`.".contains(c)).trim();
    if normalized.eq_ignore_ascii_case(REFINE_KEEP_TOKEN) || candidate.trim() == current.trim() {
        return (current.trim().into(), false);
    }
    (candidate.into(), true)
}

/// Go `boundInitialUserMessages`: keeps the original request and the most
/// recent follow-ups.
pub fn bound_initial_user_messages(msgs: &[String]) -> Vec<String> {
    let mut sel: Vec<String> = Vec::new();
    for m in msgs {
        let t = m.trim();
        if t.is_empty() {
            continue;
        }
        if sel.len() == MAX_INITIAL_USER_MESSAGES {
            sel.remove(1);
        }
        sel.push(t.into());
    }
    sel.iter()
        .map(|t| truncate_runes(t, MAX_INITIAL_MESSAGE_RUNES))
        .collect()
}

fn bound_refine_messages(mut msgs: Vec<Message>) -> Vec<Message> {
    if msgs.len() > MAX_REFINE_RECENT_MESSAGES {
        msgs.drain(..msgs.len() - MAX_REFINE_RECENT_MESSAGES);
    }
    let mut remaining = MAX_REFINE_TOTAL_RUNES;
    let mut kept = Vec::new();
    for m in msgs.iter().rev() {
        if remaining == 0 {
            break;
        }
        let t = truncate_runes(&m.content, MAX_REFINE_MESSAGE_RUNES.min(remaining));
        if t.is_empty() {
            continue;
        }
        remaining = remaining.saturating_sub(t.chars().count());
        kept.push(Message::new(m.role, t));
    }
    kept.reverse();
    kept
}

/// Go `truncateRunes`: longer strings keep `max-1` runes plus "…".
pub fn truncate_runes(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let mut left = max;
    let mut last = 0;
    for (i, _) in s.char_indices() {
        if left == 0 {
            return format!("{}…", &s[..last]);
        }
        last = i;
        left -= 1;
    }
    s.into()
}

/// Go `sanitizeTitle`: first non-empty trimmed line, without `\r`.
pub fn sanitize_title(t: &str) -> String {
    t.split('\n')
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.replace('\r', ""))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeProvider, Script, StreamBuilder};

    fn title(t: &str) -> Script {
        Script::Stream(
            StreamBuilder::new()
                .add_content(t)
                .add_stop_with_usage(1, 1),
        )
    }

    #[test]
    fn no_candidates_is_none() {
        assert!(Generator::new(vec![]).is_none());
        assert!(Generator::from_completers(vec![]).is_none());
    }

    // Go TestNew_ImageOutputCandidateFallsThroughOnFailure
    // (generator_test.go), adapted: Rust `Provider` carries no output-
    // capability config, so the "image-output candidate" is a failing
    // candidate — the pinned invariant is that New keeps it eligible and a
    // failed attempt falls through to the next model.
    #[tokio::test]
    async fn image_output_candidate_falls_through_on_failure() {
        let img = FakeProvider::with_scripts(
            "google/image-primary",
            vec![Script::fail_with(|| {
                Error::Provider("image-output title attempt failed".into())
            })],
        );
        let safe = FakeProvider::with_scripts("safe/fallback", vec![title("Safe Title")]);
        let g = Generator::new(vec![img.clone(), safe.clone()]).unwrap();
        let t = g
            .generate(&Context::background(), "sess-1", &["hello".into()])
            .await
            .unwrap();
        assert_eq!(t, "Safe Title");
        assert_eq!((img.call_count(), safe.call_count()), (1, 1));
    }

    // Go TestNew_AllImageOutputCandidatesRemainEligible (generator_test.go),
    // adapted like above: every candidate stays eligible, the first failure
    // falls through to the second.
    #[tokio::test]
    async fn all_image_output_candidates_remain_eligible() {
        let img1 = FakeProvider::with_scripts(
            "google/image-one",
            vec![Script::fail_with(|| {
                Error::Provider("image-output title attempt failed".into())
            })],
        );
        let img2 = FakeProvider::with_scripts("google/image-two", vec![title("Image Model Title")]);
        let g = Generator::new(vec![img1.clone(), img2.clone()]).unwrap();
        let t = g
            .generate(&Context::background(), "sess-1", &["hello".into()])
            .await
            .unwrap();
        assert_eq!(t, "Image Model Title");
        assert_eq!((img1.call_count(), img2.call_count()), (1, 1));
    }

    // Go TestNew_KeepsUndeclaredAndExplicitFalseCandidates
    // (generator_test.go), adapted: capability declarations are unrepresentable
    // in Rust, so the port pins what New guarantees — candidates are kept in
    // order and an untried candidate is never called when an earlier one wins.
    #[tokio::test]
    async fn keeps_undeclared_and_explicit_false_candidates() {
        let undeclared =
            FakeProvider::with_scripts("safe/undeclared", vec![title("Ordinary Title")]);
        let declared_false =
            FakeProvider::with_scripts("safe/declared-false", vec![title("Fallback Title")]);
        let g = Generator::new(vec![undeclared.clone(), declared_false.clone()]).unwrap();
        let t = g
            .generate(&Context::background(), "sess-1", &["hello".into()])
            .await
            .unwrap();
        assert_eq!(t, "Ordinary Title");
        assert_eq!(undeclared.call_count(), 1);
        assert_eq!(declared_false.call_count(), 0);
    }

    // Go TestVisibleAssistantContentSuppressesToolPayloads (via
    // session.TitleMessageText's assistant-role cut).
    #[test]
    fn assistant_text_suppresses_tool_payloads() {
        for (content, want) in [
            ("safe answer", "safe answer"),
            (r#"<tool_call>{"arguments":"PRIVATE"#, ""),
            (
                r#"safe prefix<tool_call>{"arguments":"PRIVATE"#,
                "safe prefix",
            ),
            ("safe<tool_call>hidden</tool_call>also hidden", "safe"),
        ] {
            let msg = Message::assistant(content);
            assert_eq!(title_message_text(&msg), want);
            // The same content is untouched for non-assistant roles.
            let user = Message::user(content);
            assert_eq!(title_message_text(&user), content);
        }
    }

    #[tokio::test]
    async fn falls_back_on_create_recv_and_empty_errors() {
        for first in [
            Script::fail_with(|| Error::Provider("exit status 1".into())),
            Script::Stream(StreamBuilder::new().add_error("boom")),
            title("   \n  "),
        ] {
            let p = FakeProvider::with_scripts("primary/boom", vec![first]);
            let f = FakeProvider::with_scripts("fallback/ok", vec![title("My Title")]);
            let g = Generator::new(vec![p.clone(), f.clone()]).unwrap();
            let t = g
                .generate(&Context::background(), "s", &["hi".into()])
                .await
                .unwrap();
            assert_eq!(t, "My Title");
            assert_eq!((p.call_count(), f.call_count()), (1, 1));
        }
    }

    #[tokio::test]
    async fn all_fail_reports_each_model() {
        let p = FakeProvider::with_scripts(
            "primary/boom",
            vec![Script::fail_with(|| {
                Error::Provider("exit status 1".into())
            })],
        );
        let f = FakeProvider::with_scripts(
            "fallback/nope",
            vec![Script::fail_with(|| {
                Error::Provider("connection refused".into())
            })],
        );
        let g = Generator::new(vec![p, f]).unwrap();
        let e = g
            .generate(&Context::background(), "s", &["hi".into()])
            .await
            .unwrap_err()
            .to_string();
        for want in [
            "all 2 title model(s) failed",
            "model \"primary/boom\"",
            "exit status 1",
            "model \"fallback/nope\"",
            "connection refused",
        ] {
            assert!(e.contains(want), "{e}");
        }
        let g = Generator::new(vec![FakeProvider::new("p/m")]).unwrap();
        assert_eq!(
            g.generate(&Context::background(), "s", &["  ".into()])
                .await
                .unwrap(),
            ""
        );
    }

    #[tokio::test]
    async fn generate_auto_caps_candidates() {
        let fail = || Script::fail_with(|| Error::Provider("x".into()));
        let p1 = FakeProvider::with_scripts("a/1", vec![fail()]);
        let p2 = FakeProvider::with_scripts("a/2", vec![fail()]);
        let p3 = FakeProvider::with_scripts("a/3", vec![title("Third")]);
        let g = Generator::new(vec![p1.clone(), p2.clone(), p3.clone()]).unwrap();
        assert!(g
            .generate_auto(&Context::background(), "s", &["q".into()])
            .await
            .is_err());
        assert_eq!(
            (p1.call_count(), p2.call_count(), p3.call_count()),
            (1, 1, 0)
        );
        assert_eq!(
            g.generate(&Context::background(), "s", &["q".into()])
                .await
                .unwrap(),
            "Third"
        );
    }

    struct Cli {
        name: &'static str,
        answer: std::result::Result<String, String>,
        seen: std::sync::Mutex<Vec<(String, String)>>,
    }
    #[async_trait]
    impl Completer for Cli {
        fn name(&self) -> String {
            self.name.into()
        }
        async fn complete(&self, _: &Context, s: &str, p: &str) -> Result<String> {
            self.seen.lock().unwrap().push((s.into(), p.into()));
            match &self.answer {
                Ok(a) => Ok(a.clone()),
                Err(e) => Err(Error::Provider(e.clone())),
            }
        }
    }

    #[tokio::test]
    async fn completers_and_refinement_support() {
        let c = Arc::new(Cli {
            name: "cli",
            answer: Ok("Fix the login bug\nextra".into()),
            seen: Default::default(),
        });
        let g = Generator::from_completers(vec![c.clone()]).unwrap();
        assert!(!g.supports_refinement());
        let t = g
            .generate(
                &Context::background(),
                "s",
                &["the login form rejects valid passwords".into()],
            )
            .await
            .unwrap();
        assert_eq!(t, "Fix the login bug");
        let (sys, prompt) = c.seen.lock().unwrap()[0].clone();
        assert_eq!(sys, SYSTEM_PROMPT);
        assert!(prompt.contains("1. the login form rejects valid passwords"));

        let bad = Arc::new(Cli {
            name: "first",
            answer: Err("exit status 1".into()),
            seen: Default::default(),
        });
        let empty = Arc::new(Cli {
            name: "second",
            answer: Ok(" ".into()),
            seen: Default::default(),
        });
        let g = Generator::from_completers(vec![bad.clone(), empty]).unwrap();
        let e = g
            .generate(&Context::background(), "s", &["q".into()])
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("all 2 title model(s) failed"), "{e}");
        assert!(
            e.contains("completer \"first\": provider: exit status 1"),
            "{e}"
        );
        assert!(
            e.contains("empty title output from completer \"second\""),
            "{e}"
        );

        // Go TestGenerator_Generate_CompleterFallsBackAndReportsEachFailure,
        // final phase: a failing completer falls through to a working one and
        // the call counts pin the attempt order.
        let working = Arc::new(Cli {
            name: "third",
            answer: Ok("Greeting".into()),
            seen: Default::default(),
        });
        let g = Generator::from_completers(vec![bad.clone(), working.clone()]).unwrap();
        assert_eq!(
            g.generate(&Context::background(), "s", &["hello".into()])
                .await
                .unwrap(),
            "Greeting"
        );
        assert_eq!(bad.seen.lock().unwrap().len(), 2);
        assert_eq!(working.seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn refine_keep_or_replace() {
        // Go TestGenerator_RefineBoundsContextAndParsesKeepOrReplacement:
        // tool messages never reach the refine prompt; the first user message
        // anchors "Original request" and later user/assistant turns are recent.
        let msgs = vec![
            Message::user("build a parser"),
            Message::assistant("sure"),
            Message::new(MessageRole::Tool, "MUST_NOT_APPEAR"),
            Message::user("actually switch to fixing SQLite locks"),
        ];
        let p = FakeProvider::with_scripts("p/m", vec![title("keep.")]);
        let g = Generator::new(vec![p.clone()]).unwrap();
        let (t, changed) = g
            .refine(&Context::background(), "s", " Parser ", &msgs)
            .await
            .unwrap();
        assert_eq!((t.as_str(), changed), ("Parser", false));
        // Clone: the MutexGuard must not live across the later .await points.
        let prompt = p.calls.lock().unwrap()[0][1].content.clone();
        assert!(prompt.starts_with("Current title: Parser\n\nOriginal request:\nbuild a parser"));
        assert!(prompt.contains("Assistant: sure"));
        assert!(prompt.contains("User: actually switch to fixing SQLite locks"));
        assert!(
            !prompt.contains("MUST_NOT_APPEAR"),
            "tool messages stay out of the refine prompt"
        );

        let p = FakeProvider::with_scripts("p/m", vec![title("Lexer work")]);
        let g = Generator::new(vec![p]).unwrap();
        assert_eq!(
            g.refine(&Context::background(), "s", "Parser", &msgs)
                .await
                .unwrap(),
            ("Lexer work".into(), true)
        );
        assert_eq!(
            g.refine(&Context::background(), "s", "", &msgs)
                .await
                .unwrap(),
            (String::new(), false)
        );
    }

    #[test]
    fn bounding_and_sanitizing() {
        assert_eq!(truncate_runes("abcdef", 3), "ab…");
        assert_eq!(truncate_runes("abc", 3), "abc");
        assert_eq!(truncate_runes("héllo", 0), "");
        assert_eq!(truncate_runes("日本語テキスト", 3), "日本…");
        let msgs: Vec<String> = (1..=6).map(|i| format!("m{i}")).collect();
        assert_eq!(
            bound_initial_user_messages(&msgs),
            vec!["m1", "m4", "m5", "m6"]
        );
        assert_eq!(sanitize_title("\n  Title\r here \nnext"), "Title here");
        assert_eq!(sanitize_title(""), "");
        assert_eq!(parse_refine_response("A", "`KEEP`"), ("A".into(), false));
        let m = Message {
            role: MessageRole::User,
            multi_content: vec![ruagent_core::chat::MessagePart {
                kind: Some(MessagePartType::Text),
                text: " part ".into(),
                image_url: None,
                file: None,
                document: None,
            }],
            ..Default::default()
        };
        assert_eq!(
            build_initial_messages(&[m, Message::assistant("x")]),
            vec!["part"]
        );
    }
}
