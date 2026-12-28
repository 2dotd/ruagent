//! Port of the Go standard library's redirect loop
//! (`net/http` `Client.do` + `makeHeadersCopier` + `defaultCheckRedirect`,
//! `/usr/local/go/src/net/http/client.go:502-870`) with the fetch toolset's
//! `CheckRedirect` (domain allow/block) folded into the per-hop policy hook.
//!
//! Go's `Client.Timeout` is a total-chain deadline; this port applies the
//! remaining budget per hop and fails a hop that exceeds it (documented
//! deviation — fetch.go sets no total-chain semantics of its own, and a
//! per-hop bound is strictly safer).
//!
//! Go's stdlib also strips a small sensitive-header allow-list
//! (Authorization, Cookie, …) on cross-origin redirects; fetch's
//! `CheckRedirect` strips *every* expanded caller header on any cross-host
//! redirect, which subsumes it for caller-supplied credentials. The
//! identity headers fetch sets (User-Agent, version) are not sensitive in
//! Go either, so they survive.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, REFERER};
use reqwest::{Client, Response};
use url::Url;

use super::go_host;

/// Go `defaultCheckRedirect`'s cap: `via` (every request sent so far,
/// including the one that produced this redirect) reaching 10 stops the loop.
const MAX_VIA: usize = 10;

/// Go `redirectBehavior`: only these 3xx statuses redirect. 301/302/303 stay
/// GET (fetch only sends GET anyway); 307/308 re-send the body, which for
/// fetch's bodiless requests is a no-op.
fn is_redirect(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// Outcome of [`send_with_redirects`]: the final response plus the URL whose
/// request produced it (Go's `resp.Request.URL`, used in error messages).
pub struct RedirectOutcome {
    pub response: Response,
    pub final_url: Url,
}

/// Per-hop policy hook — fetch's `CheckRedirect` domain allow/block plus the
/// SSRF guard. Errors surface wrapped as Go's `Get "{loc}": {msg}`.
pub type RedirectPolicy<'a> = &'a (dyn Fn(&Url) -> Result<(), String> + Send + Sync);

/// Send `template` (the fully-headed first request: Accept, identity,
/// caller headers) and follow redirects exactly like Go's `Client.Do` with
/// fetch's `CheckRedirect`:
///
/// 1. `via` grows with every sent request; `via.len() >= 10` stops the loop
///    before the 11th request (`Get "{loc}": stopped after 10 redirects`).
/// 2. Cross-host redirects (`go_host(via[0]) != go_host(next)`, the *first*
///    request's host:port — Go compares against `via[0]`, not the previous
///    hop, so a chain A→B→A re-attaches the caller headers on the way back)
///    strip every expanded caller header from the next request.
/// 3. `policy(next)` re-checks the domain allow/block lists (and the SSRF
///    guard) on every hop.
///
/// `caller_keys` holds the lowercased keys of the expanded caller headers —
/// exactly the set Go's `CheckRedirect` deletes via `req.Header.Del(k)`.
/// `caller_referer` is a Referer the caller set on the original request:
/// Go's header copier re-copies it on every hop and `refererForURL` keeps
/// it; without one, each hop derives Referer from the previous request URL
/// (skipped on an https→http downgrade).
#[allow(clippy::too_many_arguments)]
pub async fn send_with_redirects(
    client: &Client,
    timeout: Duration,
    template: &reqwest::Request,
    first_url: &Url,
    caller_keys: &BTreeSet<String>,
    caller_referer: Option<&str>,
    policy: RedirectPolicy<'_>,
) -> Result<RedirectOutcome, String> {
    let template_headers = template.headers().clone();
    let method = template.method().clone();
    let mut via: Vec<Url> = Vec::new();
    let mut current = first_url.clone();
    // Set once a cross-host hop strips the caller headers; the next request
    // is built with them removed.
    let mut strip_callers = false;
    let started = Instant::now();

    loop {
        // Go: reqs = append(reqs, req); then send.
        via.push(current.clone());

        // Go's Client.Timeout is the remaining chain budget per hop.
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err(format!(
                "Get {:?}: Client.Timeout exceeded while awaiting headers",
                current.as_str()
            ));
        }

        // Go's headerCopier rebuilds every hop's headers from the ORIGINAL
        // request, so caller headers reappear on same-host hops and only
        // cross-host hops strip them.
        let mut headers = template_headers.clone();
        if strip_callers {
            for key in caller_keys {
                headers.remove(key.as_str());
            }
            strip_callers = false;
        }
        if via.len() > 1 {
            // Go: refererForURL(reqs[len-1].URL, req.URL, explicit):
            // https→http drops the Referer; an explicit one wins; otherwise
            // the previous request's URL becomes it.
            let prev = via[via.len() - 2].clone();
            let downgrade = prev.scheme() == "https" && current.scheme() == "http";
            if !downgrade && caller_referer.is_none() {
                headers.insert(REFERER, prev.as_str().parse().expect("URL header value"));
            }
        }

        let request = client
            .clone()
            .request(method.clone(), current.clone())
            .timeout(remaining)
            .headers(headers)
            .build()
            .map_err(|e| format!("Get {:?}: {e}", current.as_str()))?;
        let response = client
            .execute(request)
            .await
            .map_err(|e| format!("Get {:?}: {e}", current.as_str()))?;

        if !is_redirect(response.status()) {
            return Ok(RedirectOutcome {
                response,
                final_url: current,
            });
        }
        // Go: a 3xx without Location is returned to the caller as-is.
        let Some(loc) = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
        else {
            return Ok(RedirectOutcome {
                response,
                final_url: current,
            });
        };

        // Go: req.URL.Parse(loc) — the previous request's URL is the base.
        let next = current.join(loc).map_err(|e| {
            format!(
                "Get {:?}: failed to parse Location header {loc:?}: {e}",
                current.as_str()
            )
        })?;

        // Go: checkRedirect(req, reqs) — fetch's CheckRedirect, in order:
        // cap, cross-host header strip, domain policy.
        if via.len() >= MAX_VIA {
            return Err(format!("Get {loc:?}: stopped after {MAX_VIA} redirects"));
        }
        if go_host(&via[0]) != go_host(&next) {
            strip_callers = true;
        }
        policy(&next).map_err(|e| format!("Get {loc:?}: {e}"))?;

        current = next;
    }
}

/// A Referer the caller set on the original request, if any.
pub fn caller_referer(headers: &HeaderMap) -> Option<String> {
    headers
        .get(REFERER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}
