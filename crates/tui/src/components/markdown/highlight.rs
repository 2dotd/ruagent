//! Public syntax highlighting for callers outside the markdown renderer
//! (Go: `chroma` lexers + `styles.ChromaStyle()`, e.g. the agent picker's
//! YAML viewer in `cmd/root/agent_picker.go`).

use super::codeblock::{chroma_to_lipgloss, highlight_token_types};

/// Colorizes `src` as `lang` with the active theme; `None` when no lexer
/// matches.
pub fn highlight(src: &str, lang: &str) -> Option<String> {
    let tokens = highlight_token_types(src, lang)?;
    let style = crate::styles::chroma_style();
    Some(
        tokens
            .into_iter()
            .map(|(t, text)| chroma_to_lipgloss(t, &style).render(&text))
            .collect(),
    )
}
