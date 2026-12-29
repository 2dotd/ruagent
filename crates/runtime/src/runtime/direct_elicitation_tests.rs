//! `with_elicitation_handler` (Go `WithElicitationHandler`): a toolset
//! elicitation during a run reaches the configured handler.

use std::sync::{Arc, Mutex};

use ruagent_core::tools::{ToolCall, ToolCallResult};
use ruagent_core::{Context, Result};
use ruagent_tools::elicitation::{
    scoped_elicitation_handler, ElicitParams, ElicitationAction, ElicitationHandler,
    ElicitationResult,
};

use crate::agent::Agent;
use crate::runtime::{LocalRuntime, Runtime};
use crate::session::Session;
use crate::team::Team;
use crate::testutil::{tool_with_handler, FakeProvider, Script, StreamBuilder};

struct Asker(Arc<Mutex<Vec<ElicitationAction>>>);

#[async_trait::async_trait]
impl ruagent_core::tools::ToolHandler for Asker {
    async fn call(
        &self,
        ctx: &Context,
        _: &ToolCall,
        _: &dyn ruagent_core::tools::ToolRuntime,
    ) -> Result<ToolCallResult> {
        let params = ElicitParams {
            message: "continue?".into(),
            ..Default::default()
        };
        let action = scoped_elicitation_handler(ctx, params)
            .await
            .map(|r| r.action)
            .unwrap_or(ElicitationAction::Cancel);
        self.0.lock().unwrap().push(action);
        Ok(ToolCallResult::success("asked"))
    }
}

#[tokio::test]
async fn run_tools_elicit_through_the_direct_handler() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let tool = tool_with_handler("ask", true, Arc::new(Asker(seen.clone())));
    let p = FakeProvider::with_scripts(
        "p/m",
        vec![
            Script::Stream(
                StreamBuilder::new()
                    .add_tool_call_name("c1", "ask")
                    .add_tool_call_arguments("c1", "{}")
                    .add_tool_call_stop_with_usage(3, 2),
            ),
            Script::Stream(
                StreamBuilder::new()
                    .add_content("ok")
                    .add_stop_with_usage(3, 2),
            ),
        ],
    );
    let a = Agent::builder("root", "")
        .with_model(p)
        .with_tools([tool])
        .build();
    let handler: ElicitationHandler = Arc::new(|_, req| {
        Box::pin(async move {
            assert_eq!(req.message, "continue?");
            Ok(ElicitationResult {
                action: ElicitationAction::Accept,
                ..Default::default()
            })
        })
    });
    let rt = LocalRuntime::builder(Team::new(vec![a]))
        .with_session_compaction(false)
        .with_elicitation_handler(Some(handler))
        .build()
        .unwrap();
    let sess = Session::new().with_user_message("go").shared();
    let mut rx = rt.run_stream(&Context::background(), sess);
    while rx.recv().await.is_some() {}
    assert_eq!(*seen.lock().unwrap(), [ElicitationAction::Accept]);
}
