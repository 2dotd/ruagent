//! Port of `pkg/telemetry/genai/metrics.go` (+ the cache counter and sandbox
//! histogram of `runtime.go` / `sandbox.go`): GenAI client metrics, created
//! once from the global meter provider.

use std::sync::OnceLock;

use opentelemetry::global;
use opentelemetry::metrics::{Counter, Histogram};

use super::span_util::INSTRUMENTATION_NAME;

const BUCKETS_DURATION: [f64; 14] = [
    0.01, 0.02, 0.04, 0.08, 0.16, 0.32, 0.64, 1.28, 2.56, 5.12, 10.24, 20.48, 40.96, 81.92,
];

const BUCKETS_TOKEN_USAGE: [f64; 14] = [
    1.0, 4.0, 16.0, 64.0, 256.0, 1024.0, 4096.0, 16384.0, 65536.0, 262144.0, 1048576.0, 4194304.0,
    16777216.0, 67108864.0,
];

pub(crate) struct Instruments {
    pub(crate) operation_duration: Histogram<f64>,
    pub(crate) time_to_first_chunk: Histogram<f64>,
    pub(crate) time_per_chunk: Histogram<f64>,
    pub(crate) token_usage: Histogram<u64>,
    pub(crate) cache_requests: Counter<u64>,
    pub(crate) sandbox_duration: Histogram<f64>,
}

fn duration(name: &'static str, description: &'static str) -> Histogram<f64> {
    global::meter(INSTRUMENTATION_NAME)
        .f64_histogram(name)
        .with_unit("s")
        .with_description(description)
        .with_boundaries(BUCKETS_DURATION.to_vec())
        .build()
}

/// Go `getInstruments`.
pub(crate) fn instruments() -> &'static Instruments {
    static INST: OnceLock<Instruments> = OnceLock::new();
    INST.get_or_init(|| {
        let meter = global::meter(INSTRUMENTATION_NAME);
        Instruments {
            operation_duration: duration(
                "gen_ai.client.operation.duration",
                "GenAI operation duration.",
            ),
            time_to_first_chunk: duration(
                "gen_ai.client.operation.time_to_first_chunk",
                "Time to receive the first chunk of a streaming GenAI response.",
            ),
            time_per_chunk: duration(
                "gen_ai.client.operation.time_per_output_chunk",
                "Time between consecutive output chunks of a streaming GenAI response.",
            ),
            token_usage: meter
                .u64_histogram("gen_ai.client.token.usage")
                .with_unit("{token}")
                .with_description(
                    "Number of tokens used in a GenAI client request, broken down by token type.",
                )
                .with_boundaries(BUCKETS_TOKEN_USAGE.to_vec())
                .build(),
            cache_requests: meter
                .u64_counter("cagent.cache.requests")
                .with_unit("{request}")
                .with_description("Number of response-cache lookups, broken down by hit/miss.")
                .build(),
            sandbox_duration: duration(
                "cagent.sandbox.exec.duration",
                "Time the host side spent waiting for a sandbox exec invocation to complete.",
            ),
        }
    })
}
