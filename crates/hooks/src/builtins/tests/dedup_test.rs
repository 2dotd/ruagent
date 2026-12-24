//! Port of `dedup_test.go`.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::support::*;
use crate::builtins::{apply_agent_defaults, AgentDefaults, ADD_DATE};
use crate::config::{Config, Hook, HOOK_TYPE_BUILTIN};
use crate::executor::Executor;
use crate::types::{EventType, Input};

#[tokio::test]
async fn agent_defaults_deduplicate_identical_hooks() {
    let date = || Hook {
        r#type: HOOK_TYPE_BUILTIN.into(),
        command: ADD_DATE.into(),
        ..Default::default()
    };
    let cases = [
        ("identical", date(), 1),
        (
            "empty collections",
            Hook {
                args: Vec::new(),
                env: BTreeMap::new(),
                ..date()
            },
            1,
        ),
        (
            "named",
            Hook {
                name: "my date".into(),
                ..date()
            },
            2,
        ),
    ];
    for (name, hook, want) in cases {
        let cfg = apply_agent_defaults(
            Some(Config {
                turn_start: vec![hook].into(),
                ..Default::default()
            }),
            &AgentDefaults {
                add_date: true,
                ..Default::default()
            },
        );
        let exec = Executor::with_registry(cfg.as_ref(), "", None, Some(Arc::new(registry())));
        for _ in 0..2 {
            let result = exec
                .dispatch(&ctx(), &EventType::TURN_START, &mut Input::default())
                .await
                .unwrap();
            assert_eq!(result.instruction_context.len(), want, "{name}");
        }
    }
}
