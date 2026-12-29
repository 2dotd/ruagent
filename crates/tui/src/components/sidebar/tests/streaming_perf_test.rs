//! Port of `docker-agent/pkg/tui/components/sidebar/streaming_perf_test.go`
//! (benchmarks skipped).

use super::*;
use crate::animation::animationtest::new_clock;
use crate::core::layout::Model as _;
use ruagent_core::tools::ToolCallResult;
use std::time::{Duration, SystemTime};

fn make_streaming_todos(n: usize) -> serde_json::Value {
    let statuses = ["pending", "in-progress", "completed"];
    serde_json::Value::Array(
        (0..n)
            .map(|i| {
                serde_json::json!({
                    "id": format!("todo_{}", i + 1),
                    "description": format!(
                        "Step {}: migrate and validate component {} of the legacy system and document the rollback plan",
                        i + 1,
                        i + 1
                    ),
                    "status": statuses[i % statuses.len()],
                })
            })
            .collect(),
    )
}

fn build_streaming_sidebar(
    n_todos: usize,
) -> (Arc<crate::animation::animationtest::Clock>, Sidebar) {
    let sess = Session::new();
    let ss = Arc::new(SessionState::new(Some(&sess)));
    ss.set_current_agent_name("root");
    let (clock, ar) = new_clock(SystemTime::UNIX_EPOCH + Duration::from_secs(1));
    let mut m = Sidebar::new(ar, ss);
    let _ = m.set_size(40, 30);
    m.set_team_info(vec![
        AgentDetails {
            name: "root".into(),
            provider: "openai".into(),
            model: "gpt-4o".into(),
            description: "Expert developer that plans and executes migrations".into(),
            thinking: String::new(),
        },
        AgentDetails {
            name: "helper".into(),
            provider: "anthropic".into(),
            model: "claude-sonnet-4-0".into(),
            description: "Helper sub-agent".into(),
            thinking: String::new(),
        },
    ]);
    m.set_toolset_info(12, false);
    m.set_token_usage(
        &sess.id,
        "root",
        &Usage {
            input_tokens: 12000,
            output_tokens: 8000,
            context_length: 20000,
            context_limit: 128000,
            cost: 0.42,
            ..Default::default()
        },
    );
    if n_todos > 0 {
        m.set_todos(Some(&ToolCallResult {
            meta: Some(make_streaming_todos(n_todos)),
            ..Default::default()
        }))
        .unwrap();
    }
    m.working_agent = "root".to_string();
    m.spinner_active = true;
    let _ = m.view();
    (clock, m)
}

#[test]
fn test_animation_fast_path_matches_full_rebuild() {
    let _guard = crate::styles::test_lock();
    for n in [0, 1, 5, 50, 120, 300] {
        let (_clock, mut m) = build_streaming_sidebar(n);
        m.invalidate_cache();
        let want = m.view();
        assert!(!*m.layout_dirty.lock().unwrap(), "todos={n}");

        m.invalidate_animation();
        assert!(
            !*m.layout_dirty.lock().unwrap(),
            "todos={n}: animation invalidation must not mark layout dirty"
        );
        assert_eq!(want, m.view(), "todos={n}");
    }
}

#[test]
fn test_animation_fast_path_tracks_spinner_frame() {
    let _guard = crate::styles::test_lock();
    let (_clock, mut m) = build_streaming_sidebar(120);
    m.invalidate_cache();
    let first = m.view();

    let prev = m.spinner.raw_frame().to_string();
    let mut cmd = m.spinner.init();
    assert!(!cmd.is_none());
    while m.spinner.raw_frame() == prev {
        let msg = run_cmd(cmd).expect("tick msg");
        let tick = msg
            .downcast::<crate::animation::TickMsg>()
            .expect("TickMsg");
        let (accepted, ok) = m.ar.accept(*tick);
        assert!(ok);
        let _ = m.spinner.update(Box::new(accepted));
        cmd = m.ar.continue_();
        assert!(!cmd.is_none());
    }
    assert_ne!(
        prev,
        m.spinner.raw_frame(),
        "spinner should advance to a new frame"
    );

    m.invalidate_animation();
    let second = m.view();
    assert_ne!(
        first, second,
        "fast path must re-render the advanced spinner frame"
    );
}
