//! Load-time advisory warnings. Go passes an injected `*slog.Logger` so tests
//! can capture them; here the checks return [`Warning`]s, which `load` logs.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct Warning {
    pub message: &'static str,
    pub attrs: Vec<(&'static str, String)>,
}

impl Warning {
    pub(crate) fn log(&self) {
        tracing::warn!("{self}");
    }
}

/// slog text-handler shape: `level=WARN msg="..." key=value ...`.
impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "level=WARN msg={:?}", self.message)?;
        for (k, v) in &self.attrs {
            if v.is_empty() || v.contains([' ', '"', '=']) {
                write!(f, " {k}={v:?}")?;
            } else {
                write!(f, " {k}={v}")?;
            }
        }
        Ok(())
    }
}

/// Joins warnings into one text block (Go test helper `captureWarnings`).
pub fn render(ws: &[Warning]) -> String {
    ws.iter().map(|w| format!("{w}\n")).collect()
}
