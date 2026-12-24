//! Ports of `pkg/hooks/builtins/*_test.go`. One module per Go test file;
//! `support` holds the shared helpers (Go `lookup`, testhelpers_test.go,
//! capture_stdin_*_test.go). JS/wasm-only files (`*_js_test.go`) have no
//! Rust build and are not ported.

mod support;

mod add_context_test;
mod add_directory_listing_test;
mod add_environment_info_test;
mod add_git_diff_test;
mod add_git_status_test;
mod add_recent_commits_test;
mod add_user_info_test;
mod bound_tool_messages_test;
mod builtins_test;
mod dedup_test;
mod git_test;
mod http_post_test;
mod keep_awake_test;
mod limit_large_tool_results_other_test;
mod max_iterations_test;
mod redact_meta_test;
mod redact_secrets_hook_boundary_test;
mod redact_secrets_test;
mod safer_shell_test;
mod snapshot_test;
mod transform_json_test;
mod unload_test;
