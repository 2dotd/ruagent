//! Port of docker-agent `pkg/sessiontitle/automatic.go`.
//!
//! Deviations:
//! - Go's private `refiner`/`autoGenerator` interfaces are runtime type
//!   assertions on the `Source` value; Rust trait objects cannot downcast,
//!   so the capabilities fold into [`Source`] default methods
//!   (`supports_refinement` false, `refine` a no-op, `generate_auto`
//!   delegating to `generate`) — behavior-identical for every implementor:
//!   `Generator` overrides all three, plain sources keep Go's fallbacks.
//! - Go's typed-nil check `gen == (*Generator)(nil)` is unrepresentable in
//!   Rust; `prepare` takes `Option<&dyn Source>` covering the untyped-nil
//!   case, and a constructed `Generator` is always usable.
//! - Go's `Attempt` holds a captured closure; Rust stores the snapshot
//!   (start state, messages, refine flag) plus a borrow of the source and
//!   re-derives the call in [`Attempt::generate`].

use async_trait::async_trait;
use ruagent_core::chat::Message as ChatMessage;
use ruagent_core::{Context, Result};

use crate::session::store::Store;
use crate::session::{Session, TitleSource, TitleState};

use super::{build_initial_messages, Generator};

/// Go `sessiontitle.Source`: generates titles from user messages. Go's
/// private `refiner`/`autoGenerator` interfaces ride along as default methods
/// so `Prepare` can probe capabilities without trait-object downcasting;
/// [`Generator`] overrides all three.
#[async_trait]
pub trait Source: Send + Sync {
    /// Go `Source.Generate`.
    async fn generate(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[String],
    ) -> Result<String>;

    /// Go `refiner.SupportsRefinement`: false unless the source refines.
    fn supports_refinement(&self) -> bool {
        false
    }

    /// Go `refiner.Refine`: `(title, changed)`. Only invoked when
    /// [`Source::supports_refinement`] is true.
    async fn refine(
        &self,
        _ctx: &Context,
        _session_id: &str,
        _current: &str,
        _messages: &[ChatMessage],
    ) -> Result<(String, bool)> {
        Ok((String::new(), false))
    }

    /// Go `autoGenerator.GenerateAuto`; the default delegates to
    /// [`Source::generate`], matching Go's fallback for non-autoGenerator
    /// sources.
    async fn generate_auto(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[String],
    ) -> Result<String> {
        self.generate(ctx, session_id, messages).await
    }
}

#[async_trait]
impl Source for Generator {
    async fn generate(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[String],
    ) -> Result<String> {
        Generator::generate(self, ctx, session_id, messages).await
    }

    fn supports_refinement(&self) -> bool {
        Generator::supports_refinement(self)
    }

    async fn refine(
        &self,
        ctx: &Context,
        session_id: &str,
        current: &str,
        messages: &[ChatMessage],
    ) -> Result<(String, bool)> {
        Generator::refine(self, ctx, session_id, current, messages).await
    }

    async fn generate_auto(
        &self,
        ctx: &Context,
        session_id: &str,
        messages: &[String],
    ) -> Result<String> {
        Generator::generate_auto(self, ctx, session_id, messages).await
    }
}

/// Go `sessiontitle.Attempt`: captures the title state and conversation used
/// by a background job.
pub struct Attempt<'a> {
    start: TitleState,
    gen: &'a dyn Source,
    messages: Vec<ChatMessage>,
    /// Go takes the refine branch when `state.Source == TitleSourceAuto`
    /// (which `auto_title_turn` only reaches when the source refines).
    refine: bool,
}

/// Go `sessiontitle.Prepare`: snapshots the conversation only when a title
/// is eligible. `None` when no source, no eligible turn, or fewer conversation
/// turns than the eligibility threshold.
pub fn prepare<'a>(sess: &Session, gen: Option<&'a dyn Source>) -> Option<Attempt<'a>> {
    let gen = gen?;
    let state = sess.title_state();
    let turn = state.auto_title_turn(gen.supports_refinement());
    if turn == 0 {
        return None;
    }
    let (messages, turns) = sess.title_conversation_messages();
    if turns < turn {
        return None;
    }
    Some(Attempt {
        refine: state.source == TitleSource::Auto,
        start: state,
        gen,
        messages,
    })
}

impl<'a> Attempt<'a> {
    /// Go `Attempt.Start`: the state snapshot the claim must still match.
    pub fn start(&self) -> &TitleState {
        &self.start
    }

    /// Go `Attempt.Generate`: spends the attempt before provider I/O. The
    /// caller checks job ownership again before saving the result. Returns
    /// `(TitleState::default(), "")` when the claim did not apply or the
    /// context is already cancelled; `(claim, "")` when generation failed.
    pub async fn generate(
        &self,
        ctx: &Context,
        sess: &mut Session,
        store: Option<&dyn Store>,
    ) -> (TitleState, String) {
        let session_id = sess.id.clone();
        let (claim, ok) = match sess.claim_auto_title(store, self.start.clone()).await {
            Ok(v) => v,
            Err(e) => {
                tracing::error!(
                    session_id = %session_id,
                    error = %e,
                    "Failed to claim title attempt"
                );
                (TitleState::default(), false)
            }
        };
        if !ok || ctx.is_cancelled() {
            return (TitleState::default(), String::new());
        }
        let generated = if self.refine {
            // Go: `!changed` keeps the stored title, and the refine error is
            // still returned (the caller treats any error as failure).
            let (mut title, changed) = match self
                .gen
                .refine(ctx, &session_id, &self.start.title, &self.messages)
                .await
            {
                Ok(v) => v,
                Err(e) => {
                    if !ctx.is_cancelled() {
                        tracing::error!(
                            session_id = %session_id,
                            error = %e,
                            "Failed to generate session title"
                        );
                    }
                    return (claim, String::new());
                }
            };
            if !changed {
                title = self.start.title.clone();
            }
            Ok(title)
        } else {
            self.gen
                .generate_auto(ctx, &session_id, &build_initial_messages(&self.messages))
                .await
        };
        match generated {
            Err(e) => {
                if !ctx.is_cancelled() {
                    tracing::error!(
                        session_id = %session_id,
                        error = %e,
                        "Failed to generate session title"
                    );
                }
                (claim, String::new())
            }
            Ok(title) => (claim, title),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;

    use super::*;
    use crate::session::Message;
    use crate::testutil::{FakeProvider, Script, StreamBuilder};
    use ruagent_core::Error;

    fn title_script(t: &str) -> Script {
        Script::Stream(
            StreamBuilder::new()
                .add_content(t)
                .add_stop_with_usage(1, 1),
        )
    }

    /// A model-backed [`Generator`] plus its provider handle for call
    /// assertions.
    fn model_gen(title: &str) -> (Generator, Arc<FakeProvider>) {
        let p = FakeProvider::with_scripts("p/m", vec![title_script(title)]);
        (Generator::new(vec![p.clone()]).unwrap(), p)
    }

    /// Plain source without refinement; records `generate` arguments (pins
    /// Go's non-autoGenerator fallback through the default `generate_auto`).
    struct Recording {
        calls: Mutex<Vec<(String, Vec<String>)>>,
    }
    #[async_trait]
    impl Source for Recording {
        async fn generate(
            &self,
            _ctx: &Context,
            session_id: &str,
            messages: &[String],
        ) -> Result<String> {
            self.calls
                .lock()
                .unwrap()
                .push((session_id.into(), messages.to_vec()));
            Ok("Recorded Title".into())
        }
    }

    fn user_session(users: usize) -> Session {
        let mut s = Session::new();
        for i in 0..users {
            s.add_message(Message::user(format!("question {i}")));
        }
        s
    }

    /// Drives a session into a titled Auto-source state via claim+save.
    async fn auto_state(sess: &mut Session) {
        let (claim, ok) = sess
            .claim_auto_title(None, sess.title_state())
            .await
            .unwrap();
        assert!(ok);
        let (_, applied) = sess
            .save_auto_title(None, claim, "Auto Title")
            .await
            .unwrap();
        assert!(applied);
    }

    // Edge extras — automatic.go has no Go test file; pin Prepare's gating
    // and Generate's claim/save contract.
    #[tokio::test]
    async fn prepare_eligibility() {
        let empty = Session::new();
        assert!(prepare(&empty, None).is_none());
        let rec = Recording {
            calls: Default::default(),
        };
        // turn=1 (Unset + empty title) but zero user turns: ineligible.
        assert!(prepare(&empty, Some(&rec)).is_none());
        let s = user_session(1);
        let a = prepare(&s, Some(&rec)).unwrap();
        assert_eq!(a.start().auto_attempts, 0);
        assert!(!a.refine);

        // Manual title: never eligible.
        let mut manual = user_session(1);
        manual.set_title("Named");
        assert!(prepare(&manual, Some(&rec)).is_none());

        // Auto title + non-refining source: auto_title_turn(false) is 0.
        let mut auto = user_session(1);
        auto_state(&mut auto).await;
        assert!(prepare(&auto, Some(&rec)).is_none());

        // Auto title + refining source: needs AUTO_TITLE_REFINEMENT_TURN user turns.
        let (g, _) = model_gen("x");
        let mut few = user_session(2);
        // (few has an Unset title here; drive it to Auto for the turn gate.)
        auto_state(&mut few).await;
        assert!(prepare(&few, Some(&g)).is_none());
        let mut many = user_session(3);
        auto_state(&mut many).await;
        let a = prepare(&many, Some(&g)).unwrap();
        assert!(a.refine);

        // Attempts exhausted: no longer eligible even with turns to spare.
        let mut spent = user_session(3);
        auto_state(&mut spent).await;
        let mut start = spent.title_state();
        for _ in 0..2 {
            let (c, ok) = spent.claim_auto_title(None, start).await.unwrap();
            assert!(ok);
            start = c;
        }
        assert!(prepare(&spent, Some(&g)).is_none());

        // Refined state: refinement completes the auto lifecycle.
        let mut refined = user_session(3);
        auto_state(&mut refined).await;
        let start = refined.title_state();
        let (claim, ok) = refined.claim_auto_title(None, start).await.unwrap();
        assert!(ok);
        let (_, applied) = refined
            .save_auto_title(None, claim, "Another")
            .await
            .unwrap();
        assert!(applied);
        assert!(refined.title_state().refined);
        assert!(prepare(&refined, Some(&g)).is_none());
    }

    #[tokio::test]
    async fn generate_spends_attempt_then_saves() {
        let rec = Recording {
            calls: Default::default(),
        };
        let mut s = user_session(1);
        let a = prepare(&s, Some(&rec)).unwrap();
        let (claim, title) = a.generate(&Context::background(), &mut s, None).await;
        assert_eq!(title, "Recorded Title");
        assert_eq!(claim.auto_attempts, 1);
        // The attempt is spent on the session itself.
        assert_eq!(s.title_state().auto_attempts, 1);
        // generate_auto's default fed build_initial_messages + the session id.
        // Clone out: the guard must not be live across the awaits below.
        let calls = rec.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, s.id);
        assert_eq!(calls[0].1, vec!["question 0".to_string()]);
        // Save path: the claim applies once; the pre-generate state is stale.
        let (st, applied) = s
            .save_auto_title(None, claim.clone(), &title)
            .await
            .unwrap();
        assert!(applied);
        assert_eq!(st.title, "Recorded Title");
        assert_eq!(st.source, TitleSource::Auto);
        let (_, applied) = s
            .save_auto_title(None, a.start().clone(), &title)
            .await
            .unwrap();
        assert!(!applied);
    }

    #[tokio::test]
    async fn generate_failures_return_claim_or_default() {
        let p = FakeProvider::with_scripts(
            "p/m",
            vec![Script::fail_with(|| Error::Provider("boom".into()))],
        );
        let g = Generator::new(vec![p]).unwrap();
        let mut s = user_session(1);
        let a = prepare(&s, Some(&g)).unwrap();
        let (claim, title) = a.generate(&Context::background(), &mut s, None).await;
        assert_eq!(title, "");
        assert_eq!(claim.auto_attempts, 1);
        assert_eq!(s.title_state().auto_attempts, 1);

        // Cancelled context: Go claims BEFORE checking ctx.Err(), so the
        // attempt is still spent while the returned state stays empty.
        let mut s2 = user_session(1);
        let a2 = prepare(&s2, Some(&g)).unwrap();
        let ctx = Context::background();
        ctx.cancel.cancel();
        let (state, title) = a2.generate(&ctx, &mut s2, None).await;
        assert_eq!(state, TitleState::default());
        assert_eq!(title, "");
        assert_eq!(s2.title_state().auto_attempts, 1);
    }

    #[tokio::test]
    async fn generate_refine_path_keeps_or_replaces() {
        let mut s = user_session(3);
        auto_state(&mut s).await;
        // Model echoes the current title → KEEP → the stored title stands.
        let (g, p) = model_gen("Auto Title");
        let a = prepare(&s, Some(&g)).unwrap();
        assert!(a.refine);
        let (claim, title) = a.generate(&Context::background(), &mut s, None).await;
        assert_eq!(title, "Auto Title");
        assert_eq!(claim.auto_attempts, 2); // 1 for auto_state + 1 for this generate
                                            // The refine prompt carries the current title and conversation.
        let prompt = p.calls.lock().unwrap()[0][1].content.clone();
        assert!(prompt.starts_with("Current title: Auto Title"), "{prompt}");
        assert!(prompt.contains("question 0"), "{prompt}");

        // A replacement flows through unchanged.
        let mut s2 = user_session(3);
        auto_state(&mut s2).await;
        let (g2, _) = model_gen("Brand New Title");
        let a2 = prepare(&s2, Some(&g2)).unwrap();
        let (_, title) = a2.generate(&Context::background(), &mut s2, None).await;
        assert_eq!(title, "Brand New Title");
    }
}
