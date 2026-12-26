//! Port of `pkg/tui/components/tool/writefile`: shows the (home-
//! shortened-free) target path only.

use std::sync::{Arc, Mutex};

use ruagent_tools::builtin::filesystem::types::WriteFileArgs;

use crate::animation::Runtime;
use crate::components::toolcommon;
use crate::core::layout::Model;
use crate::service::SessionStateReader;
use crate::types::Message;

/// Go's `writefile.New`.
pub fn new(
    ar: Arc<Runtime>,
    msg: Arc<Mutex<Message>>,
    session_state: Arc<dyn SessionStateReader>,
) -> Box<dyn Model> {
    let render: toolcommon::Renderer = toolcommon::simple_renderer(toolcommon::extract_field::<
        WriteFileArgs,
        _,
    >(|args: WriteFileArgs| args.path));
    Box::new(toolcommon::new_base(ar, msg, session_state, render))
}
