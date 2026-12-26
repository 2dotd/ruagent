//! Port of `pkg/tui/components/tool/todotool` (`component.go`): the
//! unified todo tool shows only the tool-call header (icon + name) —
//! the TODOs themselves live in the sidebar.
//!
//! Deviation: Go's `sidebar.go` / `todotool.go` (`renderTodoIcon` +
//! sidebar rendering, 6 tests in `sidebar_test.go`) are deferred to the
//! chat wave — the sidebar depends on the tab component and the live
//! `session::Session`, neither of which exists in this tree yet
//! (Deviation 44).

use std::sync::{Arc, Mutex};

use crate::animation::Runtime;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::Message;

/// Go's `todotool.New`. This component handles create,
/// create_multiple, list, and update operations.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: toolcommon::Renderer = Arc::new(toolcommon::no_args_renderer);
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}
