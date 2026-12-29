//! The instrumentation wrapper on key paths: chat spans over the stream,
//! capability forwarding, embedding spans and `as_any` delegation.

use std::sync::Arc;

use futures::StreamExt;
use ruagent_core::chat::{MessageDelta, MessageStreamChoice, MessageStreamResponse};
use ruagent_core::Error;
use ruagent_platform::telemetry::genai::testing::install;

use super::*;
use crate::config::environment::MapEnvProvider;
use crate::config::ModelConfigExt;

struct Fake {
    config: Config,
    fail: bool,
}

#[async_trait]
impl Provider for Fake {
    fn id(&self) -> ModelId {
        ModelId::new("openai", self.config.model_config.model.clone())
    }

    fn as_embedding(&self) -> Option<&dyn EmbeddingProvider> {
        Some(self)
    }

    async fn create_chat_completion_stream(
        &self,
        _: &Context,
        _: &[Message],
        _: &[Tool],
    ) -> Result<MessageStream> {
        if self.fail {
            return Err(Error::Status {
                status: 401,
                retry_after: None,
                message: "bad key".into(),
            });
        }
        let chunk = MessageStreamResponse {
            model: "gpt-served".into(),
            choices: vec![MessageStreamChoice {
                index: 0,
                delta: MessageDelta {
                    content: "hi".into(),
                    ..Default::default()
                },
                finish_reason: None,
            }],
            ..Default::default()
        };
        Ok(Box::pin(futures::stream::iter(vec![Ok(chunk)])))
    }
}

#[async_trait]
impl EmbeddingProvider for Fake {
    async fn create_embedding(&self, _: &Context, _: &str) -> Result<EmbeddingResult> {
        Ok(EmbeddingResult {
            embedding: vec![0.0; 4],
            input_tokens: 3,
            ..Default::default()
        })
    }
}

impl ModelProvider for Fake {
    fn base_config(&self) -> &Config {
        &self.config
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn fake(model: &str, fail: bool) -> Box<dyn ModelProvider> {
    let env = Arc::new(MapEnvProvider::new(std::iter::empty::<(&str, &str)>()));
    let cfg = ModelConfig::new("openai", model);
    instrument_provider(Box::new(Fake {
        config: Config::new(cfg, Default::default(), env, ""),
        fail,
    }))
}

#[tokio::test]
async fn chat_embedding_and_error_spans() {
    let rec = install();
    let ctx = Context::background();

    let p = fake("instrument-ok", false);
    assert!(
        p.as_any().downcast_ref::<Fake>().is_some(),
        "as_any reaches the leaf"
    );
    assert!(
        p.as_reranking().is_none(),
        "only the inner capabilities are exposed"
    );
    let mut stream = p
        .create_chat_completion_stream(&ctx, &[], &[])
        .await
        .unwrap();
    while stream.next().await.is_some() {}
    let emb = p.as_embedding().expect("embedding forwarded");
    emb.create_embedding(&ctx, "text").await.unwrap();

    let failing = fake("instrument-fail", true);
    assert!(failing
        .create_chat_completion_stream(&ctx, &[], &[])
        .await
        .is_err());

    let chat = rec.span("chat instrument-ok");
    assert_eq!(chat.ended, 1);
    assert_eq!(
        chat.attr("gen_ai.provider.name").unwrap().as_str(),
        "openai"
    );
    assert_eq!(
        chat.attr("gen_ai.response.model").unwrap().as_str(),
        "gpt-served"
    );
    let embedding = rec.span("embeddings instrument-ok");
    assert_eq!(
        embedding.attr("gen_ai.usage.input_tokens"),
        Some(3i64.into())
    );
    let failed = rec.span("chat instrument-fail");
    assert_eq!(failed.ended, 1);
    assert_eq!(failed.attr("error.type").unwrap().as_str(), "auth");
}
