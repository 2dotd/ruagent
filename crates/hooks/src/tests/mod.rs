//! Ports of `pkg/hooks/*_test.go`. One module per Go test file.

mod helpers;

mod aggregate_test;
mod builtin_test;
mod contract_widening_test;
mod contracts_test;
mod dedup_test;
mod dispatch_test;
mod edge_cases_test;
mod evaluator_handler_test;
mod failure_test;
mod handler_test;
mod hooks_test;
mod model_handler_test;
mod pipeline_test;
mod prompt_file_guard_test;
mod result_meta_test;
mod routing_test;
mod skill_guard_test;
mod tool_documents_json_test;
mod tool_phases_test;
