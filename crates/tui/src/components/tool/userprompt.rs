//! Port of `docker-agent/pkg/tui/components/tool/userprompt/userprompt.go`.

use std::sync::{Arc, Mutex};

use crate::animation::Runtime;
use crate::components::toolcommon::{new_base, no_args_renderer, Renderer};
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::Message;

pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: Renderer = Arc::new(no_args_renderer);
    Box::new(new_base(ar, msg, session_state, render))
}
