# echolog — not ported (intentional)

`pkg/echolog` (docker-agent): not ported; HTTP request logging belongs to
`crates/server` / `crates/serve` (tower-http `TraceLayer`) when needed.

The Go package is a thin wrapper around `labstack/echo/v4` middleware
(`middleware.RequestLoggerWithConfig`) that logs the URL path only (never the
query string, which may carry secrets). Rust HTTP stacks use `tower-http`
middleware instead of Echo; porting the Echo-specific wrapper has no consumer
in `ruagent-support`. If a redacted request logger is needed server-side,
implement it as a tower layer there.
