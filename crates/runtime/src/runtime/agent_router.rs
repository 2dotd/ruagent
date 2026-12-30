//! Port of docker-agent `pkg/runtime/agent_router.go`: the runtime's current
//! agent plus the stack of active `transfer_task` delegations, so the
//! current agent follows the innermost transfer and returns to the agent
//! that was current (or set meanwhile) when the last one ends.

use std::sync::Mutex;

use crate::session::Session;

/// Go `activeTransfer`.
#[derive(Debug, Clone)]
struct ActiveTransfer {
    id: u64,
    session_id: String,
    agent: String,
}

#[derive(Debug, Default)]
struct RouterState {
    current: String,
    next_transfer: u64,
    transfer_base: String,
    transfers: Vec<ActiveTransfer>,
}

/// Go `agentRouter`.
#[derive(Debug, Default)]
pub struct AgentRouter {
    state: Mutex<RouterState>,
}

impl AgentRouter {
    /// Go `newAgentRouter`.
    pub fn new(initial: impl Into<String>) -> Self {
        Self {
            state: Mutex::new(RouterState {
                current: initial.into(),
                ..Default::default()
            }),
        }
    }

    /// Go `Name`.
    pub fn name(&self) -> String {
        self.state.lock().unwrap().current.clone()
    }

    /// Go `Set`: during a transfer the change applies once it returns.
    pub fn set(&self, name: &str) {
        let mut s = self.state.lock().unwrap();
        if s.transfers.is_empty() {
            s.current = name.into();
        } else {
            s.transfer_base = name.into();
        }
    }

    /// Go `pushTransfer`: the target becomes current until popped.
    pub fn push_transfer(&self, session_id: &str, target: &str) -> u64 {
        let mut s = self.state.lock().unwrap();
        if s.transfers.is_empty() {
            s.transfer_base = s.current.clone();
        }
        s.next_transfer += 1;
        let id = s.next_transfer;
        s.transfers.push(ActiveTransfer {
            id,
            session_id: session_id.into(),
            agent: target.into(),
        });
        s.current = target.into();
        id
    }

    /// Go `popTransfer`: `(restored agent, transfers remain)`.
    pub fn pop_transfer(&self, id: u64, fallback: &str) -> (String, bool) {
        let mut s = self.state.lock().unwrap();
        let Some(idx) = s.transfers.iter().position(|t| t.id == id) else {
            return (s.current.clone(), !s.transfers.is_empty());
        };
        s.transfers.remove(idx);
        if let Some(next) = s.transfers.last().map(|t| t.agent.clone()) {
            s.current = next.clone();
            return (next, true);
        }
        let base = if s.transfer_base.is_empty() {
            fallback.to_string()
        } else {
            std::mem::take(&mut s.transfer_base)
        };
        s.current = base.clone();
        (base, false)
    }

    /// Go `transferring`.
    pub fn transferring(&self) -> bool {
        !self.state.lock().unwrap().transfers.is_empty()
    }

    /// Go `isActiveTransfer`.
    pub fn is_active_transfer(&self, session_id: &str) -> bool {
        !session_id.is_empty()
            && self
                .state
                .lock()
                .unwrap()
                .transfers
                .iter()
                .any(|t| t.session_id == session_id)
    }

    /// Go `handoffSession`: a handoff inside a transferred session retargets
    /// that transfer.
    pub fn handoff_session(&self, sess: &mut Session, target: &str) -> bool {
        if target.is_empty() {
            return false;
        }
        let mut s = self.state.lock().unwrap();
        if !sess.try_agent_handoff(target) {
            return false;
        }
        let n = s.transfers.len();
        if let Some(i) = s.transfers.iter().rposition(|t| t.session_id == sess.id) {
            s.transfers[i].agent = target.into();
            if i == n - 1 {
                s.current = target.into();
            }
        }
        true
    }
}
