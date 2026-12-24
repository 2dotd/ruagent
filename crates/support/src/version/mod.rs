//! Port of docker-agent `pkg/version` (moved from ruagent-cli; owner ru-support). Values are injected at build time via
//! `RUAGENT_VERSION` / `RUAGENT_COMMIT` (Go uses `-ldflags -X`).

pub const APP_NAME: &str = "ruagent";

pub const VERSION: &str = match option_env!("RUAGENT_VERSION") {
    Some(v) => v,
    None => "dev",
};

pub const COMMIT: &str = match option_env!("RUAGENT_COMMIT") {
    Some(c) => c,
    None => "unknown",
};
