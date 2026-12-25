//! Faithful port of `net/http.CrossOriginProtection`'s zero-value
//! [`Check`](https://github.com/golang/go/blob/go1.26/src/net/http/csrf.go)
//! and [`AddTrustedOrigin`] logic — the CSRF decision docker-agent's
//! `pkg/server/security.go` `sameOrigin()` middleware applies (it copies
//! the request, forces Method=POST, then calls Check).
//!
//! DEVIATIONS (both unreachable for docker-agent, which uses the zero
//! value and never configures them):
//! - `AddInsecureBypassPattern` (ServeMux-based bypass) is omitted —
//!   docker-agent registers no bypass patterns, so `isRequestExempt`
//!   reduces to the trusted-origin check.
//! - `SetDenyHandler` is omitted — docker-agent never sets one, so the
//!   rejection path is the default 403 (rendered by the `security`
//!   middleware, not here).

use std::collections::HashSet;
use std::sync::Mutex;

use super::url;

/// Go's two CSRF rejection errors, with the exact message texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckError {
    /// "cross-origin request detected from Sec-Fetch-Site header"
    CrossOriginRequest,
    /// "cross-origin request detected, and/or browser is out of date:
    /// Sec-Fetch-Site is missing, and Origin does not match Host"
    CrossOriginRequestFromOldBrowser,
}

impl CheckError {
    /// The Go error text (used verbatim in the 403 body).
    pub fn message(&self) -> &'static str {
        match self {
            CheckError::CrossOriginRequest => {
                "cross-origin request detected from Sec-Fetch-Site header"
            }
            CheckError::CrossOriginRequestFromOldBrowser => {
                "cross-origin request detected, and/or browser is out of date: Sec-Fetch-Site is missing, and Origin does not match Host"
            }
        }
    }
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Go `http.CrossOriginProtection` (zero value + trusted origins).
#[derive(Debug, Default)]
pub struct CrossOriginProtection {
    /// Go `trusted map[string]bool` guarded by an RWMutex.
    trusted: Mutex<HashSet<String>>,
}

impl CrossOriginProtection {
    /// Go `NewCrossOriginProtection()` — empty trusted set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `AddTrustedOrigin`: validate then remember the origin.
    ///
    /// Error texts match Go's `fmt.Errorf("invalid origin %q: ...")`
    /// wrappings; the parse error renders exactly as Go's `url.Error`.
    pub fn add_trusted_origin(&self, origin: &str) -> Result<(), String> {
        let parsed = url::parse_url(origin)
            .map_err(|e| format!("invalid origin {origin:?}: {e}"))?;
        if parsed.scheme.is_empty() {
            return Err(format!("invalid origin {origin:?}: scheme is required"));
        }
        if parsed.host_empty {
            return Err(format!("invalid origin {origin:?}: host is required"));
        }
        if !parsed.path_empty || !parsed.raw_query_empty || !parsed.fragment_empty {
            return Err(format!(
                "invalid origin {origin:?}: path, query, and fragment are not allowed"
            ));
        }
        self.lock_trusted().insert(origin.to_string());
        Ok(())
    }

    /// Go `Check(req)`.
    ///
    /// `host` is the request Host header (empty when absent — Go's
    /// `req.Host` has the same zero value); `sec_fetch_site`/`origin`
    /// are header values (None == absent, which Go's `Header.Get`
    /// renders as "").
    pub fn check(
        &self,
        method: &str,
        host: &str,
        sec_fetch_site: Option<&str>,
        origin: Option<&str>,
    ) -> Result<(), CheckError> {
        match method {
            "GET" | "HEAD" | "OPTIONS" => {
                // Safe methods are always allowed.
                return Ok(());
            }
            _ => {}
        }

        match sec_fetch_site.unwrap_or("") {
            // No Sec-Fetch-Site header: fall through to the Origin check.
            "" => {}
            "same-origin" | "none" => return Ok(()),
            _ => {
                if self.is_request_exempt(origin) {
                    return Ok(());
                }
                return Err(CheckError::CrossOriginRequest);
            }
        }

        let origin = origin.unwrap_or("");
        if origin.is_empty() {
            // Neither header: same-origin or non-browser request.
            return Ok(());
        }

        // Go: `if o, err := url.Parse(origin); err == nil && o.Host ==
        // req.Host` — the scheme-blind fail-open for old browsers.
        if let Ok(origin_host) = url::parse_host_bytes(origin) {
            if origin_host == host.as_bytes() {
                return Ok(());
            }
        }

        if self.is_request_exempt(Some(origin)) {
            return Ok(());
        }
        Err(CheckError::CrossOriginRequestFromOldBrowser)
    }

    /// Go `isRequestExempt` minus the (unregistered) bypass ServeMux:
    /// the request's Origin is in the trusted set.
    fn is_request_exempt(&self, origin: Option<&str>) -> bool {
        let origin = origin.unwrap_or("");
        !origin.is_empty() && self.lock_trusted().contains(origin)
    }

    fn lock_trusted(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        // Go's sync.RWMutex never poisons; recover instead of panicking.
        self.trusted.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests;