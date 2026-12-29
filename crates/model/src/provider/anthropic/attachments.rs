//! Document attachment conversion (Go `anthropic/attachments.go` and
//! `Client.convertDoc`). Standard and Beta share the wire shape, so the
//! Go `betaDocumentBlock` remapping has no Rust counterpart.

use base64::Engine;
use ruagent_core::chat::{is_image_mime_type, Document};
use ruagent_platform::attachment::{decide, txt_envelope, Strategy};
use serde_json::{json, Value};

use super::convert::text_block;
use super::Client;
use crate::modelinfo::{caps_with, is_claude, ModelCapabilities};

impl Client {
    /// Go `convertDoc` → `convertDocument`: an explicit `capabilities`
    /// override is authoritative; otherwise any Claude model is assumed to
    /// take images and PDFs when the catalogue says it doesn't.
    pub(crate) fn convert_doc(&self, doc: &Document) -> Vec<Value> {
        let mut caps = self.cfg.resolve_caps();
        if self.cfg.caps_override().is_none()
            && !caps.supports(&doc.mime_type)
            && is_claude(&self.cfg.id())
        {
            caps = caps_with(true, true, false, false);
        }
        convert_document_with_caps(doc, &caps)
    }
}

/// Go `convertDocumentWithCaps`. Go's error return only covers an unknown
/// strategy, which the Rust enum rules out.
pub(crate) fn convert_document_with_caps(doc: &Document, caps: &ModelCapabilities) -> Vec<Value> {
    let (strategy, reason) = decide(doc, caps);
    match strategy {
        Strategy::Drop => {
            tracing::warn!(%reason, doc = %doc.name, "attachment dropped");
            Vec::new()
        }
        Strategy::B64 => {
            let mime = doc.mime_type.to_ascii_lowercase();
            let data = base64::engine::general_purpose::STANDARD.encode(&doc.source.inline_data);
            if is_image_mime_type(&mime) {
                vec![
                    json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}}),
                ]
            } else if mime == "application/pdf" {
                // Strictly PDF: text/plain is a document MIME too but must
                // never be sent as a document block.
                vec![
                    json!({"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": data}}),
                ]
            } else {
                tracing::warn!(mime = %doc.mime_type, doc = %doc.name, "anthropic: unexpected binary MIME in StrategyB64, dropping");
                Vec::new()
            }
        }
        Strategy::Txt => vec![text_block(&txt_envelope(
            &doc.name,
            &doc.mime_type,
            &doc.source.inline_text,
        ))],
    }
}

#[cfg(test)]
mod tests;
