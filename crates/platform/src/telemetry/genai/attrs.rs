//! Port of `pkg/telemetry/genai/attrs.go` (+ the `cagent.*` keys from
//! `runtime.go`): OpenTelemetry GenAI semantic-convention names.

pub const ATTR_OPERATION_NAME: &str = "gen_ai.operation.name";
pub const ATTR_PROVIDER_NAME: &str = "gen_ai.provider.name";
pub const ATTR_CONVERSATION_ID: &str = "gen_ai.conversation.id";
pub const ATTR_OUTPUT_TYPE: &str = "gen_ai.output.type";
pub const ATTR_AGENT_NAME: &str = "gen_ai.agent.name";
pub const ATTR_AGENT_ID: &str = "gen_ai.agent.id";
pub const ATTR_AGENT_DESCRIPTION: &str = "gen_ai.agent.description";
pub const ATTR_AGENT_VERSION: &str = "gen_ai.agent.version";
pub const ATTR_WORKFLOW_NAME: &str = "gen_ai.workflow.name";
pub const ATTR_REQUEST_MODEL: &str = "gen_ai.request.model";
pub const ATTR_REQUEST_STREAM: &str = "gen_ai.request.stream";
pub const ATTR_REQUEST_MAX_TOKENS: &str = "gen_ai.request.max_tokens";
pub const ATTR_REQUEST_TEMPERATURE: &str = "gen_ai.request.temperature";
pub const ATTR_REQUEST_TOP_P: &str = "gen_ai.request.top_p";
pub const ATTR_REQUEST_TOP_K: &str = "gen_ai.request.top_k";
pub const ATTR_REQUEST_FREQUENCY_PENALTY: &str = "gen_ai.request.frequency_penalty";
pub const ATTR_REQUEST_PRESENCE_PENALTY: &str = "gen_ai.request.presence_penalty";
pub const ATTR_REQUEST_STOP_SEQUENCES: &str = "gen_ai.request.stop_sequences";
pub const ATTR_REQUEST_CHOICE_COUNT: &str = "gen_ai.request.choice.count";
pub const ATTR_REQUEST_SEED: &str = "gen_ai.request.seed";
pub const ATTR_REQUEST_ENCODING_FORMATS: &str = "gen_ai.request.encoding_formats";
pub const ATTR_RESPONSE_MODEL: &str = "gen_ai.response.model";
pub const ATTR_RESPONSE_ID: &str = "gen_ai.response.id";
pub const ATTR_RESPONSE_FINISH_REASONS: &str = "gen_ai.response.finish_reasons";
pub const ATTR_RESPONSE_TIME_TO_FIRST_CHUNK: &str = "gen_ai.response.time_to_first_chunk";
pub const ATTR_USAGE_INPUT_TOKENS: &str = "gen_ai.usage.input_tokens";
pub const ATTR_USAGE_OUTPUT_TOKENS: &str = "gen_ai.usage.output_tokens";
pub const ATTR_USAGE_CACHE_READ_INPUT_TOKENS: &str = "gen_ai.usage.cache_read.input_tokens";
pub const ATTR_USAGE_CACHE_CREATION_INPUT_TOKENS: &str = "gen_ai.usage.cache_creation.input_tokens";
pub const ATTR_USAGE_REASONING_OUTPUT_TOKENS: &str = "gen_ai.usage.reasoning.output_tokens";
pub const ATTR_TOKEN_TYPE: &str = "gen_ai.token.type";
pub const ATTR_TOOL_NAME: &str = "gen_ai.tool.name";
pub const ATTR_TOOL_CALL_ID: &str = "gen_ai.tool.call.id";
pub const ATTR_TOOL_TYPE: &str = "gen_ai.tool.type";
pub const ATTR_TOOL_DESCRIPTION: &str = "gen_ai.tool.description";
pub const ATTR_TOOL_DEFINITIONS: &str = "gen_ai.tool.definitions";
pub const ATTR_TOOL_CALL_ARGUMENTS: &str = "gen_ai.tool.call.arguments";
pub const ATTR_TOOL_CALL_RESULT: &str = "gen_ai.tool.call.result";
pub const ATTR_INPUT_MESSAGES: &str = "gen_ai.input.messages";
pub const ATTR_OUTPUT_MESSAGES: &str = "gen_ai.output.messages";
pub const ATTR_SYSTEM_INSTRUCTIONS: &str = "gen_ai.system_instructions";
pub const ATTR_PROMPT_NAME: &str = "gen_ai.prompt.name";
pub const ATTR_DATA_SOURCE_ID: &str = "gen_ai.data_source.id";
pub const ATTR_EMBEDDINGS_DIMENSION_COUNT: &str = "gen_ai.embeddings.dimension.count";
pub const ATTR_RETRIEVAL_DOCUMENTS: &str = "gen_ai.retrieval.documents";
pub const ATTR_RETRIEVAL_QUERY_TEXT: &str = "gen_ai.retrieval.query.text";
pub const ATTR_EVALUATION_NAME: &str = "gen_ai.evaluation.name";
pub const ATTR_EVALUATION_SCORE_LABEL: &str = "gen_ai.evaluation.score.label";
pub const ATTR_EVALUATION_SCORE_VALUE: &str = "gen_ai.evaluation.score.value";
pub const ATTR_EVALUATION_EXPLANATION: &str = "gen_ai.evaluation.explanation";
pub const OPERATION_CHAT: &str = "chat";
pub const OPERATION_TEXT_COMPLETION: &str = "text_completion";
pub const OPERATION_GENERATE_CONTENT: &str = "generate_content";
pub const OPERATION_EMBEDDINGS: &str = "embeddings";
pub const OPERATION_CREATE_AGENT: &str = "create_agent";
pub const OPERATION_INVOKE_AGENT: &str = "invoke_agent";
pub const OPERATION_INVOKE_WORKFLOW: &str = "invoke_workflow";
pub const OPERATION_EXECUTE_TOOL: &str = "execute_tool";
pub const OPERATION_RETRIEVAL: &str = "retrieval";
pub const TOKEN_TYPE_INPUT: &str = "input";
pub const TOKEN_TYPE_OUTPUT: &str = "output";
pub const TOKEN_TYPE_CACHE_READ: &str = "cache_read.input";
pub const TOKEN_TYPE_CACHE_CREATION: &str = "cache_creation.input";
pub const TOKEN_TYPE_REASONING: &str = "reasoning.output";
pub const PROVIDER_ANTHROPIC: &str = "anthropic";
pub const PROVIDER_OPENAI: &str = "openai";
pub const PROVIDER_AWS_BEDROCK: &str = "aws.bedrock";
pub const PROVIDER_GCP_VERTEX_AI: &str = "gcp.vertex_ai";
pub const PROVIDER_GCP_GENAI: &str = "gcp.gen_ai";
pub const PROVIDER_AZURE_AI: &str = "azure.ai.inference";
pub const PROVIDER_DMR: &str = "docker.dmr";
pub const ATTR_FALLBACK_PRIMARY_MODEL: &str = "cagent.fallback.primary_model";
pub const ATTR_FALLBACK_FINAL_MODEL: &str = "cagent.fallback.final_model";
pub const ATTR_FALLBACK_ATTEMPTS: &str = "cagent.fallback.attempts";
pub const ATTR_FALLBACK_OUTCOME: &str = "cagent.fallback.outcome";
pub const ATTR_FALLBACK_IN_COOLDOWN: &str = "cagent.fallback.in_cooldown";
pub const ATTR_CACHE_HIT: &str = "cagent.cache.hit";
pub const ATTR_CACHE_BACKING: &str = "cagent.cache.backing";
pub const ATTR_AGENT_NAME_RUNTIME: &str = "cagent.agent.name";
pub const ATTR_RETRIEVAL_RESULT_COUNT: &str = "cagent.retrieval.result_count";
pub const ATTR_SANDBOX_RUNTIME: &str = "cagent.sandbox.runtime";
pub const ATTR_SANDBOX_IMAGE: &str = "cagent.sandbox.image";
pub const ATTR_SANDBOX_CONTAINER: &str = "cagent.sandbox.container";
pub const ATTR_SANDBOX_EXIT_CODE: &str = "cagent.sandbox.exit_code";
pub const FALLBACK_OUTCOME_SUCCESS: &str = "success";
pub const FALLBACK_OUTCOME_FAILED: &str = "failed";
pub const FALLBACK_OUTCOME_CONTEXT_CANCELED: &str = "context_canceled";

/// Go `ProviderNameForConfig`: the semconv `gen_ai.provider.name` for an
/// internal provider name; unknown names pass through.
pub fn provider_name_for_config(internal: &str) -> &str {
    match internal {
        "openai" | "openai_chatcompletions" | "openai_responses" => PROVIDER_OPENAI,
        "anthropic" => PROVIDER_ANTHROPIC,
        "amazon-bedrock" => PROVIDER_AWS_BEDROCK,
        "google" => PROVIDER_GCP_GENAI,
        "vertexai" | "google-vertex" => PROVIDER_GCP_VERTEX_AI,
        "azure" | "azure-openai" => PROVIDER_AZURE_AI,
        "dmr" => PROVIDER_DMR,
        other => other,
    }
}
