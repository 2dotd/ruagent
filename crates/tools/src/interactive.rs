//! Port of `pkg/tools/interactive.go`.

use ruagent_core::context::Context;
use ruagent_core::Error;

use crate::errors::find;
use crate::start_errors::{PartialStartError, TotalStartError};

#[derive(Debug, Clone, Copy)]
struct NoInteractivePrompts;

/// Go `WithoutInteractivePrompts`: flows needing user input must fail fast.
pub fn without_interactive_prompts(ctx: &Context) -> Context {
    ctx.with_value(NoInteractivePrompts)
}

/// Go `InteractivePromptsAllowed`; defaults to true.
pub fn interactive_prompts_allowed(ctx: &Context) -> bool {
    ctx.value::<NoInteractivePrompts>().is_none()
}

/// Go `AuthorizationRequiredError`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthorizationRequiredError {
    pub url: String,
}

impl std::fmt::Display for AuthorizationRequiredError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} requires interactive OAuth authorization", self.url)
    }
}

impl std::error::Error for AuthorizationRequiredError {}

impl From<AuthorizationRequiredError> for Error {
    fn from(e: AuthorizationRequiredError) -> Self {
        Error::Other(anyhow::Error::new(e))
    }
}

/// Go `IsAuthorizationRequired`: aggregate errors count only when auth-only.
/// Probe order (partial, total, plain) matches Go.
pub fn is_authorization_required(err: &Error) -> bool {
    if let Some(p) = find::<PartialStartError>(err) {
        return p.auth_only;
    }
    if let Some(t) = find::<TotalStartError>(err) {
        return t.auth_only;
    }
    find::<AuthorizationRequiredError>(err).is_some()
}

/// Go `OAuthDeclinedError`: a deliberate user decline; never retry immediately.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OAuthDeclinedError {
    pub url: String,
}

impl std::fmt::Display for OAuthDeclinedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.url.is_empty() {
            f.write_str("OAuth authorization was declined or cancelled by the user")
        } else {
            write!(
                f,
                "OAuth authorization to {} was declined or cancelled by the user",
                self.url
            )
        }
    }
}

impl std::error::Error for OAuthDeclinedError {}

impl From<OAuthDeclinedError> for Error {
    fn from(e: OAuthDeclinedError) -> Self {
        Error::Other(anyhow::Error::new(e))
    }
}

/// Go `IsOAuthDeclined`.
pub fn is_oauth_declined(err: &Error) -> bool {
    find::<OAuthDeclinedError>(err).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(e: Error) -> Error {
        anyhow::Error::new(e).context("starting").into()
    }

    // Port of TestIsAuthorizationRequiredProbeOrder (outcome per row).
    #[test]
    fn is_authorization_required_probe_order() {
        let rows: Vec<(&str, Error, bool)> = vec![
            (
                "partial auth",
                PartialStartError {
                    auth_only: true,
                    ..Default::default()
                }
                .into(),
                true,
            ),
            ("partial mixed", PartialStartError::default().into(), false),
            (
                "total auth",
                TotalStartError {
                    auth_only: true,
                    ..Default::default()
                }
                .into(),
                true,
            ),
            ("total mixed", TotalStartError::default().into(), false),
            (
                "authorization",
                AuthorizationRequiredError::default().into(),
                true,
            ),
            ("unrelated", Error::Config("unrelated".into()), false),
        ];
        for (name, err, want) in rows {
            assert_eq!(is_authorization_required(&wrap(err)), want, "{name}");
        }
    }

    // A partial error wrapping an auth cause still answers by auth_only.
    #[test]
    fn partial_mixed_hides_inner_auth() {
        let p = PartialStartError::new([
            AuthorizationRequiredError::default().into(),
            Error::Cancelled,
        ]);
        assert!(!is_authorization_required(&p.into()));
    }

    #[test]
    fn interactive_prompts_flag() {
        let ctx = Context::background();
        assert!(interactive_prompts_allowed(&ctx));
        assert!(!interactive_prompts_allowed(&without_interactive_prompts(
            &ctx
        )));
        assert!(!interactive_prompts_allowed(
            &without_interactive_prompts(&ctx).child()
        ));
    }

    #[test]
    fn messages_match_go() {
        assert_eq!(
            AuthorizationRequiredError {
                url: "https://a".into()
            }
            .to_string(),
            "https://a requires interactive OAuth authorization"
        );
        assert_eq!(
            OAuthDeclinedError::default().to_string(),
            "OAuth authorization was declined or cancelled by the user"
        );
        assert_eq!(
            OAuthDeclinedError {
                url: "https://a".into()
            }
            .to_string(),
            "OAuth authorization to https://a was declined or cancelled by the user"
        );
        assert!(is_oauth_declined(&wrap(
            OAuthDeclinedError::default().into()
        )));
        assert!(!is_oauth_declined(&Error::Cancelled));
    }
}
