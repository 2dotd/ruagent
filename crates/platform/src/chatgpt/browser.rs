//! Port of docker-agent `pkg/browser/browser.go`: opens a URL in the
//! system browser via the platform helper (`open` on macOS, `xdg-open` on
//! Linux, `rundll32 url.dll,FileProtocolHandler` on Windows).

use std::process::Command;

use ruagent_core::Context;

use super::error::Error;

/// Go `browser.Open`: validate, then start the platform opener and reap the
/// child in the background so it does not linger as a zombie.
pub fn open_browser(ctx: &Context, url_to_open: &str) -> Result<(), Error> {
    validate(url_to_open)?;
    if ctx.is_cancelled() {
        return Err(Error::Cancelled);
    }

    let (program, args): (&str, Vec<String>) = match std::env::consts::OS {
        "windows" => (
            "rundll32",
            vec![
                "url.dll,FileProtocolHandler".to_string(),
                url_to_open.to_string(),
            ],
        ),
        "macos" => ("open", vec![url_to_open.to_string()]),
        "linux" => ("xdg-open", vec![url_to_open.to_string()]),
        other => {
            return Err(Error::Message(format!("unsupported platform: {other}")));
        }
    };

    let mut command = Command::new(program);
    command.args(&args);
    // Go's exec.CommandContext kills the child when ctx is cancelled before
    // Start; the wait below is fire-and-forget.
    let child = command
        .spawn()
        .map_err(|e| super::error::wrap_io("failed to open browser", e))?;
    // Reap in a detached thread (Go: `go func() { _ = command.Wait() }()`).
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
    Ok(())
}

/// Go `browser.validate`: rejects inputs that are unsafe to hand to the
/// platform "open" helper. Those helpers receive the URL as a positional
/// argument, so a value beginning with "-" would be parsed as a
/// command-line flag rather than a URL (argument injection). A parseable
/// URL with a non-empty scheme is required; any scheme the OS knows how to
/// dispatch is allowed (including custom deep-link schemes).
fn validate(raw: &str) -> Result<(), Error> {
    if raw.is_empty() {
        return Err(Error::Message("empty URL".into()));
    }
    if raw.starts_with('-') {
        return Err(Error::Message(format!(
            "refusing to open URL that looks like a command-line flag: {raw:?}"
        )));
    }
    let parsed =
        url::Url::parse(raw).map_err(|e| Error::Message(format!("invalid URL {raw:?}: {e}")))?;
    if parsed.scheme().is_empty() {
        return Err(Error::Message(format!(
            "URL must include a scheme (e.g. https://): {raw:?}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_option_like_urls() {
        // Go browser_test.go: argument-injection guard.
        assert!(validate("").is_err(), "empty URL");
        assert!(validate("-foo").is_err(), "flag-like URL");
        assert!(validate("--version").is_err(), "flag-like URL");
        assert!(validate("/absolute/path").is_err(), "scheme-less URL");
    }

    #[test]
    fn validate_accepts_any_known_scheme() {
        // Custom schemes such as docker-desktop:// stay allowed (deep links).
        assert!(validate("https://auth.openai.com/oauth/authorize?x=1").is_ok());
        assert!(validate("docker-desktop://login").is_ok());
        assert!(validate("HTTP://EXAMPLE.COM").is_ok());
    }

    #[test]
    fn open_browser_rejects_before_spawning() {
        // Cancelled contexts and bad URLs never reach the platform helper.
        let ctx = Context::background();
        ctx.cancel.cancel();
        let err = open_browser(&ctx, "https://example.com").expect_err("cancelled");
        assert!(super::super::error::is_cancelled(&err));

        let err = open_browser(&Context::background(), "-flag").expect_err("flag-like");
        assert!(err.to_string().contains("command-line flag"));
    }
}
