//! Port of docker-agent `pkg/runtime/toolexec`.

pub mod dispatcher;
pub mod loop_detector;
pub mod permissions;

pub use dispatcher::{
    Approval, ApprovalRequest, CallOutcome, Dispatcher, Emitter, ResumeChannel,
    RuntimeToolHandler,
};
pub use loop_detector::{LoopDetector, LoopState};
pub use permissions::{
    decide, NamedChecker, PermissionChecker, PermissionDecision, PermissionOutcome,
    PermissionReason, Tier,
};
