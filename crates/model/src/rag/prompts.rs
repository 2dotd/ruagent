//! Port of `pkg/rag/prompts/rerank.go`: the reranking prompts shared by the
//! LLM-backed rerankers (OpenAI, Anthropic, Gemini).

use ruagent_core::provider::Document;
use serde_json::Value;

use crate::config::ProviderOpts;

/// Go `BuildRerankDocumentsPrompt`: the query and numbered documents, with
/// source path and metadata for context.
pub fn build_rerank_documents_prompt(query: &str, documents: &[Document]) -> String {
    let mut b = format!("Query:\n{query}\n\nDocuments:\n");
    for (i, doc) in documents.iter().enumerate() {
        b.push_str(&format!("[{i}]"));
        if !doc.source_path.is_empty() || !doc.metadata.is_empty() {
            let mut parts = Vec::new();
            if !doc.source_path.is_empty() {
                parts.push(format!("source: {}", doc.source_path));
            }
            parts.extend(doc.metadata.iter().map(|(k, v)| format!("{k}: {v}")));
            b.push_str(&format!(" ({})", parts.join(", ")));
        }
        b.push_str(&format!(":\n{}\n\n", doc.content));
    }
    b
}

/// Go `BuildRerankSystemPrompt`: `provider_opts.rerank_prompt` (non-blank)
/// replaces the prompt; otherwise the default prompt plus optional criteria
/// and the provider's JSON format instruction.
pub fn build_rerank_system_prompt(
    documents: &[Document],
    criteria: &str,
    provider_opts: &ProviderOpts,
    json_format_instruction: &str,
) -> String {
    if let Some(s) = provider_opts
        .get("rerank_prompt")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return s.to_owned();
    }

    let mut prompt = String::from(
        "You are a reranking model.\n\
Given a search query and a list of documents, you assign each document a relevance score between 0 and 1.\n\
Higher scores mean more relevant.",
    );
    if !criteria.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(criteria);
    }
    let n = documents.len();
    prompt.push_str(&format!(
        "\n\nYou MUST carefully evaluate each document's relevance and assign DIFFERENT scores to reflect varying degrees of relevance.\n\
Not all documents are equally relevant - differentiate between them.\n\
{json_format_instruction}\n\n\
IMPORTANT: You have been given {n} documents, so you MUST return exactly {n} scores in the \"scores\" array.\n\
Each score must be a number between 0 and 1, where 1 is most relevant."
    ));
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc(content: &str, source: &str, meta: &[(&str, &str)]) -> Document {
        Document {
            content: content.into(),
            source_path: source.into(),
            metadata: meta
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            chunk_index: 0,
        }
    }

    // Go ships no rerank prompt tests; these pin the exact text the providers
    // send.
    #[test]
    fn documents_prompt_numbers_documents_with_metadata() {
        let got = build_rerank_documents_prompt(
            "q",
            &[doc("a", "", &[]), doc("b", "src.md", &[("lang", "go")])],
        );
        assert_eq!(
            got,
            "Query:\nq\n\nDocuments:\n[0]:\na\n\n[1] (source: src.md, lang: go):\nb\n\n"
        );
    }

    #[test]
    fn system_prompt_override_criteria_and_count() {
        let docs = [doc("a", "", &[]), doc("b", "", &[])];
        let mut opts = ProviderOpts::new();
        opts.insert("rerank_prompt".into(), json!("custom"));
        assert_eq!(build_rerank_system_prompt(&docs, "c", &opts, "J"), "custom");

        opts.insert("rerank_prompt".into(), json!("   "));
        let got = build_rerank_system_prompt(&docs, "prefer code", &opts, "FORMAT");
        assert!(got.starts_with("You are a reranking model.\n"), "{got}");
        assert!(got.contains("\n\nprefer code\n\n"), "{got}");
        assert!(
            got.contains("differentiate between them.\nFORMAT\n\n"),
            "{got}"
        );
        assert!(
            got.contains("given 2 documents, so you MUST return exactly 2 scores"),
            "{got}"
        );
    }
}
