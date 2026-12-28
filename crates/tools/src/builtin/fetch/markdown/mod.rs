//! Port of `github.com/JohannesKaufmann/html-to-markdown/v2` v2.5.2
//! `ConvertString` (base + commonmark plugins, default options), the
//! MARKDOWN converter docker-agent's fetch toolset uses
//! (`formatHandlers["markdown"].convertFromHTML = htmlToMarkdown`).
//!
//! Go flow: `ConvertString` → `ConvertReader` (`html.Parse`) →
//! `ConvertNode` (pre-render, render, post-render). `html.Parse` on a
//! `strings.Reader` never fails, and with the frozen plugin set
//! `ConvertNode` cannot fail either (no validation errors, render handlers
//! registered, base plugin present), so the only error this port can
//! produce is invalid UTF-8 in the output — which the html5ever parser
//! (U+FFFD replacement, like Go's `golang.org/x/net/html`) makes
//! unreachable in practice.

mod base;
mod collapse;
mod commonmark;
mod converter;
mod dom;
mod domutils;
mod escape;
mod textutils;
mod url;

use converter::Converter;

/// Go `htmltomarkdown.ConvertString`.
pub fn convert_string(html: &str) -> Result<String, ConvertError> {
    // Go: converter.NewConverter(base.NewBasePlugin(), commonmark.NewCommonmarkPlugin()).
    // Handlers are sorted per read in Go; a single stable sort after
    // registration yields the same order (see converter docs).
    let mut conv = Converter::new();
    base::init(&mut conv);
    commonmark::init(&mut conv);
    conv.finalize();

    // Go: html.Parse(strings.NewReader(htmlInput)).
    let doc = dom::parse(html);
    // Go: conv.ConvertNode(doc).
    let output = converter::convert_node(&conv, &doc);
    String::from_utf8(output).map_err(|e| ConvertError(e.to_string()))
}

/// Error returned when conversion fails (Go's `error` return). docker-agent's
/// `htmlToMarkdown` falls back to the raw HTML on error.
#[derive(Debug)]
pub struct ConvertError(pub String);

impl std::fmt::Display for ConvertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for ConvertError {}

#[cfg(test)]
#[path = "gt_tests.rs"]
mod gt_tests;
