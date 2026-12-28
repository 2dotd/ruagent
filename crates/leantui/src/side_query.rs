//! Port of `docker-agent/pkg/leantui/side_query.go`.

use ruagent_core::context::Context;

use crate::leantui::Model;
use crate::ui::render::render_assistant_lines;
use crate::ui::style::st_muted;

/// Carries a finished `/btw` answer back to the main loop (`sideQueryDone`).
#[derive(Debug, Clone)]
pub struct SideQueryDone {
    pub generation: u64,
    pub answer: String,
    pub err: Option<String>,
}

impl Model {
    /// Runs `/btw`: an isolated, tool-free request (`handleSideQuestion`).
    ///
    /// `App::prepare_side_query` is not yet ported in `ruagent-app` (its
    /// `side_query.rs` currently provides `ERR_BTW_UNAVAILABLE`), so when
    /// `app` and `post` are present we surface that same error message.
    pub(crate) fn handle_side_question(&mut self, _ctx: &Context, question: &str) {
        if question.is_empty() {
            self.add_notice("", "Usage: /btw <question>", st_muted());
            return;
        }
        if self.app.is_none() || self.post.is_none() {
            self.add_notice("", "/btw is not available here", st_muted());
            return;
        }
        // Go: m.app.PrepareSideQuery(ctx) -> ERR_BTW_UNAVAILABLE for runtimes without support.
        self.add_notice("✗ ", "/btw is not available for this runtime", crate::ui::style::st_error());
    }

    /// Applies a finished `/btw` answer to the transcript (`handleSideQueryDone`).
    #[allow(dead_code)]
    pub(crate) fn handle_side_query_done(&mut self, e: SideQueryDone) {
        use std::sync::atomic::Ordering;

        // The session was replaced while the question was in flight.
        if e.generation != self.event_generation.load(Ordering::Relaxed) {
            return;
        }
        if let Some(err) = e.err {
            self.add_notice("✗ ", &format!("Side question failed: {err}"), crate::ui::style::st_error());
            return;
        }
        let answer = e.answer;
        self.screen.transcript.add_block(move |w| {
            let mut lines = vec![st_muted().render("btw")];
            lines.extend(render_assistant_lines(&answer, w));
            lines
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    fn transcript_text(m: &mut Model) -> String {
        let state = m
            .session_state
            .clone()
            .map(|s| s as Arc<dyn ruagent_tui::service::SessionStateReader>);
        m.screen
            .transcript
            .lines(80, std::time::Duration::ZERO, false, state, &[])
            .join("\n")
    }

    // TestBtwWithoutQuestionShowsUsage
    #[test]
    fn btw_without_question_shows_usage() {
        let mut m = Model::bare(24);
        assert!(m.handle_slash(&Context::background(), "/btw", crate::update::BusySubmitMode::Steer));
        assert!(transcript_text(&mut m).contains("Usage: /btw <question>"));
    }

    // TestSideQueryDoneRendersAnswer
    #[test]
    fn side_query_done_renders_answer() {
        let mut m = Model::bare(24);
        let generation = m.event_generation.load(Ordering::Relaxed);
        m.handle_side_query_done(SideQueryDone {
            generation,
            answer: "the **answer**".into(),
            err: None,
        });
        let text = transcript_text(&mut m);
        assert!(text.contains("btw"));
        assert!(text.contains("answer"));
    }

    // TestSideQueryDoneReportsFailure
    #[test]
    fn side_query_done_reports_failure() {
        let mut m = Model::bare(24);
        let generation = m.event_generation.load(Ordering::Relaxed);
        m.handle_side_query_done(SideQueryDone {
            generation,
            answer: String::new(),
            err: Some("boom".into()),
        });
        assert!(transcript_text(&mut m).contains("Side question failed: boom"));
    }

    // TestSideQueryDoneDroppedAfterSessionChange
    #[test]
    fn side_query_done_dropped_after_session_change() {
        let mut m = Model::bare(24);
        let generation = m.event_generation.load(Ordering::Relaxed);
        m.event_generation.fetch_add(1, Ordering::Relaxed);
        m.handle_side_query_done(SideQueryDone {
            generation,
            answer: "stale".into(),
            err: None,
        });
        assert_eq!(m.screen.transcript.block_count(), 0);
    }
}
