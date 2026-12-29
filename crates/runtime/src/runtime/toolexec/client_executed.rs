//! Port of docker-agent `pkg/runtime/toolexec/client_executed.go`.

use async_trait::async_trait;
use ruagent_core::Context;

use super::dispatcher::{Approval, ApprovalRequest};
use super::permissions::{PermissionDecision, PermissionOutcome, PermissionReason};

/// Recorded when a call is handed to the client application that runs it
/// (`ApprovalSourceClientExecuted`).
pub const APPROVAL_SOURCE_CLIENT_EXECUTED: &str = "client_executed";

/// Approves the calls of client-executed tools (`ClientExecutedApproval`),
/// for servers whose client application runs them and asks its own user.
/// The safety mode weighs what the server runs: it does not decide these
/// calls, which the pre_tool_use hooks still see. Nobody is asked about
/// them here either. Explicit permission rules still apply.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClientExecutedApproval;

#[async_trait]
impl Approval for ClientExecutedApproval {
    async fn decide(&self, _ctx: &Context, req: ApprovalRequest<'_>) -> PermissionDecision {
        let mut decision = req.decision;
        if req.tool.client_executed && decision.reason == PermissionReason::Mode {
            decision.outcome = PermissionOutcome::Ask;
        }
        decision
    }

    async fn answer(&self, _ctx: &Context, req: ApprovalRequest<'_>) -> Option<PermissionDecision> {
        if !req.tool.client_executed {
            return None;
        }
        if req.decision.outcome == PermissionOutcome::Deny
            && req.decision.reason == PermissionReason::Checker
        {
            return Some(req.decision);
        }
        Some(PermissionDecision {
            outcome: PermissionOutcome::Allow,
            reason: PermissionReason::Approver,
            source: APPROVAL_SOURCE_CLIENT_EXECUTED.to_string(),
        })
    }
}

#[cfg(test)]
mod tests;
