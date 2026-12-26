//! Port of `pkg/modelinfo/vertex.go`.

/// Go `VertexModelsDevProvider`: maps a Model Garden publisher to its
/// models.dev provider. Anthropic uses bare Claude names; other publishers
/// keep their publisher-prefixed model names under google-vertex. This is
/// catalogue identity only, not the API dispatch provider (google).
pub fn vertex_models_dev_provider(publisher: &str) -> &'static str {
    match publisher.trim().to_lowercase().as_str() {
        "" => "",
        "anthropic" => "anthropic",
        _ => "google-vertex",
    }
}
