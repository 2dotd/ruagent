//! Port of `docker-agent/pkg/leantui/program_status.go`.

use std::io::Write;

use ruagent_support::programstatus::{Reporter, Session};

use crate::leantui::Model;

impl Model {
    #[allow(dead_code)]
    pub(crate) fn publish_program_status(&mut self) {
        publish_program_status(
            self.program_status.as_mut(),
            self.program_status_writer
                .as_deref_mut()
                .map(|w| w as &mut dyn Write),
            self.program_status_probe,
            self.program_status_unsupported,
            &self.status_session,
        );
    }
}

/// Publishes the current program status via OSC 7501 when supported (`publishProgramStatus`).
///
/// Takes the output writer directly until `ui::terminal::Terminal` exposes a
/// public writer accessor.
pub fn publish_program_status(
    reporter: Option<&mut Reporter>,
    writer: Option<&mut dyn Write>,
    probe: bool,
    unsupported: bool,
    session: &Session,
) {
    let (Some(reporter), Some(writer)) = (reporter, writer) else {
        return;
    };
    if probe || unsupported {
        return;
    }
    reporter.set(session.status());
    let encoded = reporter.encode();
    if !encoded.is_empty() {
        let _ = writer.write_all(encoded.as_bytes());
        let _ = writer.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_program_status_skips_when_probing_or_unsupported() {
        let mut reporter = Reporter::new();
        let mut session = Session::new();
        session.start("root");

        let mut buf = Vec::new();
        publish_program_status(Some(&mut reporter), Some(&mut buf), true, false, &session);
        assert!(buf.is_empty());

        publish_program_status(Some(&mut reporter), Some(&mut buf), false, true, &session);
        assert!(buf.is_empty());

        publish_program_status(Some(&mut reporter), Some(&mut buf), false, false, &session);
        assert!(!buf.is_empty());
    }
}
