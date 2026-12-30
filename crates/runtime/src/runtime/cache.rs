//! Port of docker-agent `pkg/runtime/cache.go`: an agent's response cache.
//! A run whose last user message has a cached answer replays it without
//! calling the model; a stopped turn stores its answer.
//!
//! Deviations:
//! - Go stores through a `cache_response` stop-hook builtin that
//!   `applyCacheDefault` appends to every caching agent's hooks; the Rust
//!   runtime stores directly where the stop hooks fire (same trigger, same
//!   inputs), so embedder hook registries need no builtin.
//! - Go's `WithResponseCacheBypass` (per-session embedder predicate) and the
//!   OTel cache-lookup spans are not ported.

use ruagent_core::Context;
use ruagent_core::chat::{Message as ChatMessage, MessagePartType, MessageRole};

use super::event::{Event, EventSink};
use super::hooks;
use super::local::LocalRuntime;
use super::structured_output::structured_output_enabled;
use crate::agent::Agent;
use crate::session::SharedSession;

/// Go `BuiltinCacheResponse`.
pub const BUILTIN_CACHE_RESPONSE: &str = "cache_response";

/// Go `promptHasAttachments`: the latest user message carries non-text parts;
/// such prompts never hit or fill the cache.
fn prompt_has_attachments(sess: &SharedSession) -> bool {
    sess.read()
        .unwrap()
        .get_all_messages()
        .iter()
        .rev()
        .find(|m| m.message.role == MessageRole::User)
        .is_some_and(|m| {
            m.message
                .multi_content
                .iter()
                .any(|p| p.kind != Some(MessagePartType::Text))
        })
}

impl LocalRuntime {
    /// Go `skipsResponseCache`: a session whose answers the text of the
    /// question does not determine.
    fn skips_response_cache(&self, sess: &SharedSession) -> bool {
        prompt_has_attachments(sess)
            || self
                .inner
                .response_cache_bypass
                .as_ref()
                .is_some_and(|bypass| {
                    let id = sess.read().unwrap().id.clone();
                    bypass(&id)
                })
    }

    /// Go `tryReplayCachedResponse`: on a hit, the cached answer is recorded
    /// as the agent's reply and the stop hooks run; the model is skipped.
    pub(crate) async fn try_replay_cached_response(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        events: &EventSink,
    ) -> bool {
        let Some(cache) = a.cache() else {
            return false;
        };
        if self.skips_response_cache(sess) {
            return false;
        }
        let question = sess.read().unwrap().get_last_user_message_content();
        if question.is_empty() {
            return false;
        }
        let Some(mut cached) = cache.lookup(&question).filter(|c| !c.is_empty()) else {
            return false;
        };
        if cached.contains("<tool_call>") {
            return false;
        }
        if structured_output_enabled(sess, a) {
            match a.structured_output_tool() {
                Err(_) => return false,
                Ok(Some(ot)) => match ot.validate(&cached) {
                    Ok(v) => cached = v,
                    Err(e) => {
                        tracing::debug!(agent = a.name(), error = %e, "Response cache hit is not valid structured output; treating as miss");
                        return false;
                    }
                },
                Ok(None) => {}
            }
        }

        tracing::debug!(
            agent = a.name(),
            "Response cache hit; replaying cached answer"
        );
        let model = self
            .effective_model_id(a)
            .map(|m| m.to_string())
            .unwrap_or_default();
        events.emit(Event::agent_info(
            a.name(),
            &model,
            a.description(),
            a.welcome_message(),
            0,
        ));
        let message_id = uuid::Uuid::new_v4().to_string();
        let sid = sess.read().unwrap().id.clone();
        events.emit(Event::agent_choice(a.name(), &sid, &cached, &message_id));
        self.add_agent_message(
            sess,
            a,
            ChatMessage {
                message_id,
                role: MessageRole::Assistant,
                content: cached.clone(),
                created_at: self.now_rfc3339(),
                model,
                ..Default::default()
            },
            events,
        )
        .await;
        self.execute_stop_hooks(ctx, sess, a, &cached).await;
        true
    }

    /// Go `executeStopHooks` plus the `cache_response` builtin it carries
    /// for caching agents.
    pub(crate) async fn execute_stop_hooks(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        response: &str,
    ) {
        let (sid, question) = {
            let s = sess.read().unwrap();
            (s.id.clone(), s.get_last_user_message_content())
        };
        self.dispatch_hook(
            ctx,
            a,
            hooks::EVENT_STOP,
            hooks::Input {
                session_id: sid,
                agent_name: a.name().into(),
                stop_response: response.to_string(),
                last_user_message: question.clone(),
                ..Default::default()
            },
        )
        .await;
        // Go `cacheResponseBuiltin`.
        if let Some(cache) = a.cache() {
            if !question.is_empty()
                && !response.trim().is_empty()
                && !self.skips_response_cache(sess)
            {
                cache.store(&question, response);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ruagent_core::Context;
    use ruagent_platform::cache::{Cache, Config};

    use crate::agent::Agent;
    use crate::runtime::{LocalRuntime, Runtime};
    use crate::session::Session;
    use crate::team::Team;
    use crate::testutil::{FakeProvider, Script, StreamBuilder};

    /// Key path: the first run calls the model and fills the cache; the same
    /// question again is answered from the cache without a model call.
    #[tokio::test]
    async fn cached_answer_replays_without_calling_the_model() {
        let cache = Cache::new(Config {
            enabled: true,
            ..Default::default()
        })
        .unwrap()
        .unwrap();
        let p = FakeProvider::with_scripts(
            "p/m",
            vec![Script::Stream(
                StreamBuilder::new()
                    .add_content("forty-two")
                    .add_stop_with_usage(3, 2),
            )],
        );
        let a = Agent::builder("root", "")
            .with_model(p.clone())
            .with_cache(Some(Arc::new(cache)))
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![a]))
            .with_session_compaction(false)
            .build()
            .unwrap();

        for _ in 0..2 {
            let sess = Session::new().with_user_message("the answer?").shared();
            let mut rx = rt.run_stream(&Context::background(), sess.clone());
            while rx.recv().await.is_some() {}
            assert_eq!(
                sess.read().unwrap().get_last_assistant_message_content(),
                "forty-two"
            );
        }
        assert_eq!(
            p.calls.lock().unwrap().len(),
            1,
            "second run is a cache hit"
        );
    }
}
