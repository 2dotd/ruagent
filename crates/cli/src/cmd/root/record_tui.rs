//! Port of `cmd/root/record_tui.go`: under `--record`, the interactive TUI
//! runs wrapped in the test recorder, and a draft tuitest e2e test is written
//! next to the cassette when the session had user input.

use std::io::Write;

use ruagent_tui::recorder::{self, GenerateOptions, Recorder};

/// What [`finish`] needs (Go `recordTUITest` closure state).
pub(super) struct RecordTui {
    pub cassette_path: String,
    pub agent_file: String,
}

/// Go `recordTUITest`'s `wrap`.
pub(super) fn wrap(model: Box<dyn ruagent_tui::tea::Model>) -> Recorder {
    recorder::new(model)
}

/// Go `recordTUITest`'s `finish`.
pub(super) fn finish(out: &mut dyn Write, rec: &mut Recorder, cfg: &RecordTui) {
    if !rec.has_input() {
        return;
    }
    match rec.write_test(GenerateOptions {
        agent_file: cfg.agent_file.clone(),
        cassette_path: cfg.cassette_path.clone(),
        ..Default::default()
    }) {
        Ok(path) => {
            let _ = writeln!(
                out,
                "Generated TUI test: {path} (see its header comment to make it runnable)"
            );
        }
        Err(e) => tracing::error!(error = %e, "Failed to write generated TUI test"),
    }
}
