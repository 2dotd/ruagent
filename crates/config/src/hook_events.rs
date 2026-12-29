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

    // Adapted port of Go TestDocumentedEventContracts
    // (pkg/hooks/events/contracts_test.go). Go renders the table below from
    // `All()` and asserts docs/configuration/hooks/index.md contains it, so
    // contract changes force a docs update. ruagent has no user-facing hooks
    // doc to sync, so the same drift protection is pinned against a golden
    // string transcribed from Go's contracts.go: any change to a contract
    // name, order, or the Sequential/CanBlock/FailClosed/Context/Rewrite
    // flags breaks this test.
    #[test]
    fn documented_event_contracts() {
        let mut table =
            String::from("| Event | Execution | Can block | Failure default | Context | Rewrite |\n| --- | --- | --- | --- | --- | --- |\n");
        for c in all() {
            let execution = if c.sequential() {
                "sequential"
            } else {
                "parallel"
            };
            let block = if c.can_block { "yes" } else { "no" };
            let failure = if c.fail_closed { "block" } else { "warn" };
            let context = if c.context { "yes" } else { "no" };
            let rewrite = match c.rewrite {
                Rewrite::None => "—",
                Rewrite::ToolInput => "tool input",
                Rewrite::Messages => "messages",
                Rewrite::ToolResponse => "tool response",
            };
            table.push_str(&format!(
                "| `{}` | {execution} | {block} | {failure} | {context} | {rewrite} |\n",
                c.name
            ));
        }
        assert_eq!(table, GO_CONTRACT_TABLE);
    }

    /// The event-contract table Go's docs/configuration/hooks/index.md must
    /// contain (rendered from contracts.go, in `All()` order).
    const GO_CONTRACT_TABLE: &str = "\
| Event | Execution | Can block | Failure default | Context | Rewrite |
| --- | --- | --- | --- | --- | --- |
| `pre_tool_use` | sequential | yes | block | no | tool input |
| `post_tool_use` | parallel | yes | warn | no | — |
| `permission_request` | parallel | yes | warn | no | — |
| `session_start` | parallel | no | warn | yes | — |
| `user_prompt_submit` | parallel | yes | warn | yes | — |
| `user_steering_messages_submit` | parallel | yes | warn | yes | — |
| `user_followup_submit` | parallel | yes | warn | yes | — |
| `turn_start` | parallel | no | warn | yes | — |
| `turn_end` | parallel | no | warn | no | — |
| `before_llm_call` | sequential | yes | warn | no | messages |
| `after_llm_call` | parallel | no | warn | no | — |
| `session_end` | parallel | no | warn | no | — |
| `pre_compact` | parallel | yes | warn | yes | — |
| `subagent_stop` | parallel | no | warn | no | — |
| `on_user_input` | parallel | no | warn | no | — |
| `stop` | parallel | no | warn | no | — |
| `notification` | parallel | no | warn | no | — |
| `on_error` | parallel | no | warn | no | — |
| `on_max_iterations` | parallel | no | warn | no | — |
| `on_agent_switch` | parallel | no | warn | no | — |
| `on_session_resume` | parallel | no | warn | no | — |
| `on_tool_approval_decision` | parallel | no | warn | no | — |
| `before_compaction` | parallel | yes | warn | no | — |
| `after_compaction` | parallel | no | warn | no | — |
| `tool_response_transform` | sequential | no | warn | no | tool response |
| `tool_input_transform` | sequential | yes | warn | no | tool input |
| `tool_guard` | parallel | yes | block | no | — |
| `worktree_create` | parallel | yes | warn | yes | — |
| `before_agent_run` | parallel | yes | block | no | — |
| `after_agent_complete` | parallel | yes | block | no | — |
| `skill_content_guard` | parallel | yes | block | no | — |
| `prompt_file_guard` | parallel | yes | block | no | — |
";
}
