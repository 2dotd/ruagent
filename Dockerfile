# syntax=docker/dockerfile:1
# Runtime image for the `ruagent` CLI.
#   docker build -t ruagent .
#   docker run --rm ruagent version

ARG RUST_VERSION=1.95
ARG DEBIAN_VERSION=bookworm

FROM rust:${RUST_VERSION}-${DEBIAN_VERSION} AS builder
WORKDIR /src
COPY . .
# Cache mounts keep the registry and build artifacts between builds.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p ruagent-cli --bin ruagent \
 && install -m 0755 target/release/ruagent /usr/local/bin/ruagent

FROM debian:${DEBIAN_VERSION}-slim
# ca-certificates for HTTPS to model providers; git for the git toolset.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates git \
 && rm -rf /var/lib/apt/lists/*
RUN useradd --create-home --uid 1000 ruagent
COPY --from=builder /usr/local/bin/ruagent /usr/local/bin/ruagent
USER ruagent
# Sessions, aliases and settings live in ~/.cagent and ~/.config/cagent;
# mount volumes there to keep them between runs.
RUN mkdir -p /home/ruagent/.cagent /home/ruagent/.config/cagent
WORKDIR /work
ENTRYPOINT ["ruagent"]
CMD ["--help"]
