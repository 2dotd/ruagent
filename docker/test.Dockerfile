# Test environment for ruagent (Rust port of docker-agent).
FROM rust:1.95-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
      git ca-certificates curl jq python3 nodejs npm sqlite3 \
    && rm -rf /var/lib/apt/lists/*
RUN rustup component add clippy rustfmt llvm-tools-preview
# cargo-nextest: per-test isolation, JUnit reports, retries for flaky detection.
RUN case "$(uname -m)" in aarch64|arm64) A=linux-arm ;; *) A=linux ;; esac \
 && curl -LsSf "https://get.nexte.st/latest/$A" | tar zxf - -C /usr/local/cargo/bin \
 && cargo nextest --version
# cargo-llvm-cov: line coverage per crate (docker/run-tests.sh cov).
RUN case "$(uname -m)" in aarch64|arm64) T=aarch64-unknown-linux-gnu ;; *) T=x86_64-unknown-linux-gnu ;; esac \
 && curl -LsSf "https://github.com/taiki-e/cargo-llvm-cov/releases/latest/download/cargo-llvm-cov-$T.tar.gz" \
    | tar zxf - -C /usr/local/cargo/bin \
 && cargo llvm-cov --version
ENV CARGO_TERM_COLOR=always \
    CARGO_TARGET_DIR=/cache/target \
    CARGO_HOME=/usr/local/cargo \
    RUST_BACKTRACE=1
# Tests must never hit real providers.
ENV OPENAI_API_KEY= ANTHROPIC_API_KEY= GOOGLE_API_KEY= MISTRAL_API_KEY= XAI_API_KEY=
WORKDIR /work
