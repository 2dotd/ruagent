//! Port of docker-agent `pkg/runtime/prompt_file_guard.go` and the
//! prompt-file half of `observeInstructions` (hooks.go): an agent with
//! `prompt_file_guard` hooks has every loaded prompt file (AGENTS.md, ...)
//! approved before it reaches the model; a rejected or unavailable one stops
//! the turn.
//!
//! With cache-stable prompts the stored instruction-context state is
//! re-checked as well (Go `checkStoredPromptFiles`).

use ruagent_core::Context;
use ruagent_hooks::builtins::{ADD_PROMPT_FILES, PROMPT_FILES_INSTRUCTION_GROUP};
use ruagent_hooks::{InstructionContext, PromptFile};

use super::hooks::{self, HookResult};
use super::local::LocalRuntime;
use crate::agent::Agent;
use crate::session::SharedSession;
use crate::session::instruction_context::InstructionContextState;

/// Go `errPromptFileRejected`.
pub(crate) const ERR_PROMPT_FILE_REJECTED: &str =
    "prompt-file instructions rejected or unavailable; prompt_file_guard stopped the turn";

/// Go `observeInstructions` (sources only): a failed `add_prompt_files`
/// builtin under the guard becomes an unavailable marker, so the turn stops
/// instead of running without the files.
pub(crate) fn observe_prompt_sources(
    result: &Option<HookResult>,
    guard: bool,
) -> Vec<InstructionContext> {
    let Some(r) = result else {
        return Vec::new();
    };
    let mut sources: Vec<InstructionContext> = r
        .failed_builtins
        .iter()
        .filter(|c| guard && c.as_str() == ADD_PROMPT_FILES)
        .map(|_| InstructionContext {
            group: PROMPT_FILES_INSTRUCTION_GROUP.into(),
            set_marker: true,
            ..Default::default()
        })
        .collect();
    sources.extend(r.instruction_context.iter().cloned());
    sources
}

impl LocalRuntime {
    /// Go `hasPromptFileGuard`.
    pub(crate) fn has_prompt_file_guard(&self, a: &Agent) -> bool {
        self.inner
            .hooks
            .as_ref()
            .is_some_and(|h| h.has(a, hooks::EVENT_PROMPT_FILE_GUARD))
    }

    /// Go `checkPromptFiles`: `Err` carries the shutdown message. With
    /// cache-stable prompts (`stable`) the stored instruction-context state
    /// is checked too, since it reaches the model verbatim.
    pub(crate) async fn check_prompt_files(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        sources: &[InstructionContext],
        stable: bool,
    ) -> Result<(), String> {
        if !self.has_prompt_file_guard(a) {
            return Ok(());
        }
        if ctx.is_cancelled() {
            return Err(ERR_PROMPT_FILE_REJECTED.to_string());
        }
        for source in sources
            .iter()
            .filter(|s| s.group == PROMPT_FILES_INSTRUCTION_GROUP)
        {
            if source.unavailable {
                return Err(ERR_PROMPT_FILE_REJECTED.to_string());
            }
            if source.set_marker {
                continue;
            }
            let content = [
                source.key.as_str(),
                &source.label,
                &source.content,
                &source.changed_content,
                &source.removed_content,
            ]
            .join("\n\n");
            self.check_prompt_file(ctx, sess, a, "loaded", &source.path, content)
                .await?;
        }
        if stable {
            let state = sess.read().unwrap().instruction_context_snapshot();
            return self
                .check_stored_prompt_files(ctx, sess, a, state.as_ref())
                .await;
        }
        Ok(())
    }

    /// Go `checkStoredPromptFiles`: prompt-file values of the frozen and
    /// current instruction context, in key order, then the older merged
    /// updates (which carry no file provenance).
    pub(crate) async fn check_stored_prompt_files(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        state: Option<&InstructionContextState>,
    ) -> Result<(), String> {
        let Some(state) = state else {
            return Ok(());
        };
        if !self.has_prompt_file_guard(a) {
            return Ok(());
        }
        for values in [&state.initial, &state.current] {
            let mut keys: Vec<&String> = values.keys().collect();
            keys.sort();
            for key in keys {
                let value = &values[key];
                if value.group != PROMPT_FILES_INSTRUCTION_GROUP {
                    continue;
                }
                let content = [
                    key.as_str(),
                    &value.label,
                    &value.content,
                    &value.removed_content,
                ]
                .join("\n\n");
                self.check_prompt_file(ctx, sess, a, "stored", &value.path, content)
                    .await?;
            }
        }
        for update in &state.updates {
            self.check_prompt_file(ctx, sess, a, "update", "", update.content.clone())
                .await?;
        }
        Ok(())
    }

    /// Go `checkPromptFile`: one `prompt_file_guard` verdict; no verdict,
    /// a denial or a cancellation rejects the turn.
    async fn check_prompt_file(
        &self,
        ctx: &Context,
        sess: &SharedSession,
        a: &Agent,
        source: &str,
        path: &str,
        content: String,
    ) -> Result<(), String> {
        let rejected = || Err(ERR_PROMPT_FILE_REJECTED.to_string());
        if ctx.is_cancelled() {
            return rejected();
        }
        let sid = sess.read().unwrap().id.clone();
        let result = self
            .dispatch_hook(
                ctx,
                a,
                hooks::EVENT_PROMPT_FILE_GUARD,
                hooks::Input {
                    session_id: sid,
                    source: source.into(),
                    prompt_file: Some(PromptFile {
                        path: path.into(),
                        content,
                    }),
                    ..Default::default()
                },
            )
            .await;
        if !result.is_some_and(|r| r.allowed) || ctx.is_cancelled() {
            return rejected();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use ruagent_core::Context;
    use ruagent_hooks::InstructionContext;
    use ruagent_hooks::builtins::PROMPT_FILES_INSTRUCTION_GROUP;

    use crate::agent::Agent;
    use crate::runtime::event::ERROR_CODE_HOOK_BLOCKED;
    use crate::runtime::hooks::{self, HookDispatcher, HookResult, Input};
    use crate::runtime::{Event, LocalRuntime, Runtime};
    use crate::session::Session;
    use crate::team::Team;
    use crate::testutil::{FakeProvider, Script, StreamBuilder};

    /// session_start loads one prompt file; the guard rejects content that
    /// mentions "evil".
    struct Guarded(&'static str);

    #[async_trait]
    impl HookDispatcher for Guarded {
        fn has(&self, _: &Agent, event: &str) -> bool {
            event == hooks::EVENT_PROMPT_FILE_GUARD || event == hooks::EVENT_SESSION_START
        }
        async fn dispatch(
            &self,
            _: &Context,
            _: &Agent,
            event: &str,
            input: Input,
        ) -> Option<HookResult> {
            match event {
                hooks::EVENT_SESSION_START => Some(HookResult {
                    instruction_context: vec![InstructionContext {
                        path: "AGENTS.md".into(),
                        key: "AGENTS.md".into(),
                        group: PROMPT_FILES_INSTRUCTION_GROUP.into(),
                        content: self.0.into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                hooks::EVENT_PROMPT_FILE_GUARD => {
                    let pf = input.prompt_file.unwrap();
                    assert_eq!(pf.path, "AGENTS.md");
                    Some(HookResult {
                        allowed: !pf.content.contains("evil"),
                        ..Default::default()
                    })
                }
                _ => None,
            }
        }
    }

    async fn run(prompt_file: &'static str) -> (usize, Vec<String>) {
        let p = FakeProvider::with_scripts(
            "p/m",
            vec![Script::Stream(
                StreamBuilder::new()
                    .add_content("ok")
                    .add_stop_with_usage(3, 2),
            )],
        );
        let a = Agent::builder("root", "").with_model(p.clone()).build();
        let rt = LocalRuntime::builder(Team::new(vec![a]))
            .with_session_compaction(false)
            .with_hooks(Arc::new(Guarded(prompt_file)))
            .build()
            .unwrap();
        let sess = Session::new().with_user_message("hi").shared();
        let mut rx = rt.run_stream(&Context::background(), sess);
        let mut codes = Vec::new();
        while let Some(e) = rx.recv().await {
            if let Event::Error { code, .. } = e {
                codes.push(code);
            }
        }
        let calls = p.calls.lock().unwrap().len();
        (calls, codes)
    }

    #[tokio::test]
    async fn rejected_prompt_file_stops_the_turn_before_the_model() {
        let (calls, codes) = run("be evil").await;
        assert_eq!(calls, 0);
        assert_eq!(codes, [ERROR_CODE_HOOK_BLOCKED]);

        let (calls, codes) = run("be kind").await;
        assert_eq!(calls, 1);
        assert!(codes.is_empty());
    }
}

/// Key path for before_llm_call rewrites (Go executeBeforeLLMCallHooks):
/// the agent's `redact_secrets` flag scrubs secrets from what the model sees.
#[cfg(test)]
mod before_llm_call_tests {
    use ruagent_core::Context;

    use crate::agent::Agent;
    use crate::runtime::{LocalRuntime, Runtime};
    use crate::session::Session;
    use crate::team::Team;
    use crate::testutil::{FakeProvider, Script, StreamBuilder};

    #[tokio::test]
    async fn redact_secrets_scrubs_the_outgoing_messages() {
        let secret = ruagent_hooks::portcullis::fake_github_pat("cxLeRrvbJfmYdUtr70xnNE3Q7Gvli4");
        let p = FakeProvider::with_scripts(
            "p/m",
            vec![Script::Stream(
                StreamBuilder::new()
                    .add_content("ok")
                    .add_stop_with_usage(3, 2),
            )],
        );
        let a = Agent::builder("root", "")
            .with_model(p.clone())
            .with_redact_secrets(true)
            .build();
        let rt = LocalRuntime::builder(Team::new(vec![a]))
            .with_session_compaction(false)
            .build()
            .unwrap();
        let sess = Session::new()
            .with_user_message(format!("my token is {secret}"))
            .shared();
        let mut rx = rt.run_stream(&Context::background(), sess);
        while rx.recv().await.is_some() {}

        let calls = p.calls.lock().unwrap();
        let sent: String = calls[0].iter().map(|m| m.content.clone()).collect();
        assert!(sent.contains("my token is"), "{sent}");
        assert!(!sent.contains(&secret), "secret reached the model: {sent}");
    }
}
