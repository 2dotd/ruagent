//! Port of docker-agent `pkg/hooks/events` contracts. The config layer needs
//! the table to validate `hooks:` blocks; ru-runtime owns hook execution and
//! should reuse this table rather than duplicate it.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rewrite {
    #[default]
    None,
    ToolInput,
    Messages,
    ToolResponse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Contract {
    pub name: &'static str,
    pub tool_matched: bool,
    pub can_block: bool,
    pub fail_closed: bool,
    pub rewrite: Rewrite,
    pub decision: bool,
    pub permission_approval: bool,
    pub metadata: bool,
    pub context: bool,
    pub instructions: bool,
    pub summary: bool,
    pub control: bool,
}

impl Contract {
    pub fn sequential(&self) -> bool {
        self.rewrite != Rewrite::None
    }

    pub fn permission(&self) -> bool {
        self.decision || self.permission_approval
    }
}

const fn c(name: &'static str) -> Contract {
    Contract {
        name,
        tool_matched: false,
        can_block: false,
        fail_closed: false,
        rewrite: Rewrite::None,
        decision: false,
        permission_approval: false,
        metadata: false,
        context: false,
        instructions: false,
        summary: false,
        control: false,
    }
}

pub static CONTRACTS: &[Contract] = &[
    Contract {
        tool_matched: true,
        can_block: true,
        fail_closed: true,
        rewrite: Rewrite::ToolInput,
        decision: true,
        ..c("pre_tool_use")
    },
    Contract {
        tool_matched: true,
        can_block: true,
        ..c("post_tool_use")
    },
    Contract {
        tool_matched: true,
        can_block: true,
        permission_approval: true,
        metadata: true,
        ..c("permission_request")
    },
    Contract {
        context: true,
        instructions: true,
        ..c("session_start")
    },
    Contract {
        can_block: true,
        context: true,
        ..c("user_prompt_submit")
    },
    Contract {
        can_block: true,
        context: true,
        ..c("user_steering_messages_submit")
    },
    Contract {
        can_block: true,
        context: true,
        ..c("user_followup_submit")
    },
    Contract {
        context: true,
        instructions: true,
        ..c("turn_start")
    },
    c("turn_end"),
    Contract {
        can_block: true,
        rewrite: Rewrite::Messages,
        ..c("before_llm_call")
    },
    c("after_llm_call"),
    c("session_end"),
    Contract {
        can_block: true,
        context: true,
        ..c("pre_compact")
    },
    c("subagent_stop"),
    c("on_user_input"),
    c("stop"),
    c("notification"),
    c("on_error"),
    c("on_max_iterations"),
    c("on_agent_switch"),
    c("on_session_resume"),
    c("on_tool_approval_decision"),
    Contract {
        can_block: true,
        summary: true,
        ..c("before_compaction")
    },
    c("after_compaction"),
    Contract {
        tool_matched: true,
        rewrite: Rewrite::ToolResponse,
        ..c("tool_response_transform")
    },
    Contract {
        tool_matched: true,
        can_block: true,
        rewrite: Rewrite::ToolInput,
        ..c("tool_input_transform")
    },
    Contract {
        tool_matched: true,
        can_block: true,
        fail_closed: true,
        decision: true,
        metadata: true,
        ..c("tool_guard")
    },
    Contract {
        can_block: true,
        context: true,
        ..c("worktree_create")
    },
    Contract {
        can_block: true,
        fail_closed: true,
        metadata: true,
        control: true,
        ..c("before_agent_run")
    },
    Contract {
        can_block: true,
        fail_closed: true,
        metadata: true,
        control: true,
        ..c("after_agent_complete")
    },
    Contract {
        can_block: true,
        fail_closed: true,
        ..c("skill_content_guard")
    },
    Contract {
        can_block: true,
        fail_closed: true,
        ..c("prompt_file_guard")
    },
];

pub fn all() -> impl Iterator<Item = &'static Contract> {
    CONTRACTS.iter()
}

pub fn lookup(name: &str) -> Option<Contract> {
    CONTRACTS.iter().find(|c| c.name == name).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_known_and_unknown() {
        let pre = lookup("pre_tool_use").unwrap();
        assert!(pre.tool_matched && pre.can_block && pre.permission() && pre.sequential());
        assert!(lookup("before_agent_run").unwrap().control);
        assert!(lookup("nope").is_none());
        assert_eq!(all().count(), 32);
    }
}
