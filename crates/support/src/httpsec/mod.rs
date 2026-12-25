//! Port of Go's `pkg/httpsec` — HTTP security primitives for serving commands.
//!
//! Go file → Rust module map:
//! - `httpsec.go` (`ParseOrigins`/`OriginMatcher`/`validateOrigin`) → [`origin`]
//! - `host.go` (`LoopbackHost`/`isLoopbackHost`/`ValidateListenerAuth`) → [`host`] (next slice)
//! - `httpsec.go` (`BearerAuth`) → [`auth`] (next slice)
//!
//! Go's `TestPackageDoesNotDependOnEcho` (asserts the package pulls in no web
//! framework) has no direct Rust analog to port: the non-test dependencies of
//! this module are `http`, `tower-layer`, `tower-service`, `subtle`, and the
//! crate's existing `regex` — no web framework. `axum` appears only as a
//! dev-dependency for a single composition test.

mod origin;

pub use origin::{parse_origins, OriginMatcher};
