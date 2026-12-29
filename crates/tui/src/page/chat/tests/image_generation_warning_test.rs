use ruagent_runtime::runtime::event::{AgentContext, Event};

use crate::components::notification::{ShowMsg, Type as NotificationType};
use crate::tea;

use super::new_test_chat_page;

#[tokio::test]
async fn image_generation_warning_uses_notification_banner() {
    let mut p = new_test_chat_page();
    const MESSAGE: &str = "The model returned text but no image for this image-generation request. Try rephrasing the request.";

    let (handled, cmd) = p.handle_runtime_event(&tea::msg(Event::Warning {
        ctx: AgentContext::new("root"),
        session_id: String::new(),
        message: MESSAGE.to_string(),
    }));
    assert!(handled);
    assert!(!cmd.is_none());

    let msg = cmd.0.unwrap().await.unwrap();
    let shown = msg.downcast_ref::<ShowMsg>().expect("ShowMsg");
    assert_eq!(shown.text, MESSAGE);
    assert_eq!(shown.kind, NotificationType::Warning);
}
