//! Port of `pkg/tools/lifecycle/classify.go`.

use std::io::ErrorKind;

use super::{Error, Sentinel};

const CLASSIFIED: [Sentinel; 8] = [
    Sentinel::ServerUnavailable,
    Sentinel::ServerCrashed,
    Sentinel::InitTimeout,
    Sentinel::InitNotification,
    Sentinel::CapabilityMissing,
    Sentinel::AuthRequired,
    Sentinel::SessionMissing,
    Sentinel::Transport,
];

const TRANSIENT: [Sentinel; 6] = [
    Sentinel::Transport,
    Sentinel::ServerUnavailable,
    Sentinel::ServerCrashed,
    Sentinel::InitTimeout,
    Sentinel::InitNotification,
    Sentinel::SessionMissing,
];

/// Maps a transport-level error to one of the sentinels, wrapping it so
/// [`Error::is`] matches both. Already-classified and unknown errors are
/// returned unchanged. Go's `exec.ErrNotFound`/`os.ErrNotExist`/`io.EOF` map
/// to `io::ErrorKind::{NotFound, UnexpectedEof}`; Go's `net.Error` maps to
/// the socket-level `io::ErrorKind`s.
pub fn classify(err: &Error) -> Error {
    if CLASSIFIED.iter().any(|s| err.is(*s)) {
        return err.clone();
    }
    match err.io_kind() {
        Some(ErrorKind::NotFound | ErrorKind::UnexpectedEof) => {
            return Error::wrap(Sentinel::ServerUnavailable, err.clone())
        }
        Some(
            ErrorKind::ConnectionRefused
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::NotConnected
            | ErrorKind::AddrNotAvailable
            | ErrorKind::BrokenPipe
            | ErrorKind::TimedOut
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable,
        ) => return Error::wrap(Sentinel::Transport, err.clone()),
        _ => {}
    }
    classify_by_message(err)
}

/// Substring fallback for SDKs that stringify their errors.
fn classify_by_message(err: &Error) -> Error {
    let msg = err.to_string();
    let lower = msg.to_lowercase();
    let sentinel = if lower.contains("failed to send initialized notification") {
        Sentinel::InitNotification
    } else if lower.contains("session missing") || lower.contains("session not found") {
        Sentinel::SessionMissing
    } else if lower.contains("connection reset")
        || lower.contains("connection refused")
        || lower.contains("broken pipe")
        || msg.contains("EOF")
    {
        Sentinel::Transport
    } else if lower.contains("invalid_token") || lower.contains("invalid token") {
        // RFC 6750 §3.1 code; bare "unauthorized" is deliberately not matched.
        Sentinel::AuthRequired
    } else {
        return err.clone();
    };
    Error::wrap(sentinel, err.clone())
}

/// Wraps a sentinel that warrants a retry.
pub fn is_transient(err: Option<&Error>) -> bool {
    err.is_some_and(|e| TRANSIENT.iter().any(|s| e.is(*s)))
}

/// Wraps a sentinel that must NOT be retried.
pub fn is_permanent(err: Option<&Error>) -> bool {
    err.is_some_and(|e| e.is(Sentinel::CapabilityMissing) || e.is(Sentinel::AuthRequired))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn io_err(kind: ErrorKind) -> Error {
        io::Error::new(kind, "x").into()
    }

    #[test]
    fn exec_not_found() {
        let wrapped = Error::context("start command", io_err(ErrorKind::NotFound));
        let got = classify(&wrapped);
        assert!(got.is(Sentinel::ServerUnavailable));
        assert_eq!(got.io_kind(), Some(ErrorKind::NotFound));
    }

    #[test]
    fn eof() {
        assert!(classify(&io_err(ErrorKind::UnexpectedEof)).is(Sentinel::ServerUnavailable));
    }

    #[test]
    fn net_error() {
        assert!(classify(&io_err(ErrorKind::ConnectionRefused)).is(Sentinel::Transport));
    }

    #[test]
    fn init_notification() {
        let got = classify(&Error::msg("failed to send initialized notification: bad"));
        assert!(got.is(Sentinel::InitNotification));
    }

    #[test]
    fn session_missing_by_message() {
        assert!(classify(&Error::msg("session not found")).is(Sentinel::SessionMissing));
    }

    #[test]
    fn transport_by_message() {
        for msg in [
            "connection reset by peer",
            "connection refused",
            "write tcp ...: broken pipe",
            "unexpected EOF",
        ] {
            assert!(
                classify(&Error::msg(msg)).is(Sentinel::Transport),
                "msg={msg:?}"
            );
        }
    }

    #[test]
    fn already_classified_passes() {
        let input = Error::context("wrapped", Sentinel::AuthRequired.into());
        let got = classify(&input);
        assert!(got.is(Sentinel::AuthRequired));
        assert!(got.is_same(&input));
    }

    #[test]
    fn invalid_token() {
        for msg in [
            r#"401 Unauthorized: {"error":"invalid_token","error_description":"Invalid access token"}"#,
            "server rejected token: invalid token",
            "INVALID_TOKEN: token expired",
        ] {
            let got = classify(&Error::msg(msg));
            assert!(got.is(Sentinel::AuthRequired), "msg={msg:?}");
            assert!(is_permanent(Some(&got)), "msg={msg:?}: must be permanent");
        }
    }

    #[test]
    fn bare_unauthorized_is_not_auth() {
        assert!(!classify(&Error::msg("401 Unauthorized")).is(Sentinel::AuthRequired));
    }

    #[test]
    fn invalid_token_idempotent() {
        let inner = Error::msg("invalid_token: expired");
        let second = classify(&classify(&inner));
        assert!(second.is(Sentinel::AuthRequired));
        assert!(second.is_same(&inner));
        assert_eq!(
            second.to_string(),
            "authentication required: invalid_token: expired"
        );
    }

    #[test]
    fn unknown_passthrough() {
        let input = Error::msg("totally unrelated");
        assert!(classify(&input).is_same(&input));
    }

    #[test]
    fn classified_message_includes_both() {
        let got = classify(&Error::foreign(io::Error::new(
            ErrorKind::UnexpectedEof,
            "EOF",
        )));
        assert!(got.to_string().contains("server unavailable"));
        assert!(got.to_string().contains("EOF"));
    }

    #[test]
    fn transient() {
        let cases: [(&str, Option<Error>, bool); 10] = [
            ("transport", Some(Sentinel::Transport.into()), true),
            (
                "unavailable",
                Some(Sentinel::ServerUnavailable.into()),
                true,
            ),
            ("crashed", Some(Sentinel::ServerCrashed.into()), true),
            ("init-timeout", Some(Sentinel::InitTimeout.into()), true),
            ("init-notif", Some(Sentinel::InitNotification.into()), true),
            ("session", Some(Sentinel::SessionMissing.into()), true),
            (
                "capability",
                Some(Sentinel::CapabilityMissing.into()),
                false,
            ),
            ("auth", Some(Sentinel::AuthRequired.into()), false),
            ("nil", None, false),
            ("unknown", Some(Error::msg("x")), false),
        ];
        for (name, err, want) in cases {
            assert_eq!(is_transient(err.as_ref()), want, "case={name}");
        }
    }

    #[test]
    fn permanent() {
        assert!(is_permanent(Some(&Sentinel::AuthRequired.into())));
        assert!(is_permanent(Some(&Sentinel::CapabilityMissing.into())));
        assert!(!is_permanent(Some(&Sentinel::Transport.into())));
        assert!(!is_permanent(None));
    }

    #[test]
    fn edge_empty_and_unicode_messages_pass_through() {
        for msg in ["", "ошибка соединения 💥"] {
            let e = Error::msg(msg);
            assert!(classify(&e).is_same(&e));
        }
    }
}
