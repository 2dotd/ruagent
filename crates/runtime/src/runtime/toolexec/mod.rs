//! Port of docker-agent `pkg/runtime/toolexec`.

pub mod client_executed;
pub mod confirm;
pub mod dispatcher;
pub mod loop_detector;
pub mod model_override;
pub mod permissions;
#[cfg(test)]
mod permissions_test;

pub use client_executed::{ClientExecutedApproval, APPROVAL_SOURCE_CLIENT_EXECUTED};
pub use confirm::{ActionError, ConfirmationDeniedError, StopRunError};
pub use dispatcher::{
    Approval, ApprovalRequest, CallOutcome, Dispatcher, Emitter, ResumeChannel, RuntimeToolHandler,
};
pub use loop_detector::{LoopDetector, LoopState};
pub use model_override::resolve_model_override;
pub use permissions::{
    NamedChecker, PermissionChecker, PermissionDecision, PermissionOutcome, PermissionReason, Tier,
    decide,
};
