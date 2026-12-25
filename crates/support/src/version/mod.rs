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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_defaults_or_injected_values_are_non_empty() {
        assert_eq!(APP_NAME, "ruagent");
        assert!(!VERSION.is_empty());
        assert!(!COMMIT.is_empty());
        if option_env!("RUAGENT_VERSION").is_none() {
            assert_eq!(VERSION, "dev");
        }
        if option_env!("RUAGENT_COMMIT").is_none() {
            assert_eq!(COMMIT, "unknown");
        }
    }
}
