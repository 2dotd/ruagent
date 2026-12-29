use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use ruagent_core::context::Context;

use crate::core::layout::Model;
use crate::dialog::common::dialog::Dialog;

use super::{SideQueryDialog, SideQueryRunner, SideQueryTickMsg, SIDE_QUERY_FRAME_DURATION};

#[tokio::test]
async fn side_query_dialog_delayed_tick_skips_to_current_frame() {
    let now = Arc::new(Mutex::new(UNIX_EPOCH + Duration::from_secs(1)));
    let runner: SideQueryRunner = Arc::new(|ctx, _, _| {
        Box::pin(async move {
            ctx.cancel.cancelled().await;
            Err("cancelled".to_string())
        })
    });

    let mut d =
        SideQueryDialog::new_inner(&Context::background(), "what is running?", runner, None);
    let now_clone = Arc::clone(&now);
    d.now = Some(Arc::new(move || *now_clone.lock().unwrap()));

    let init_cmd = d.init();
    assert!(!init_cmd.is_none());
    assert!(d.running);
    assert_eq!(d.frame, 0);

    *now.lock().unwrap() += SIDE_QUERY_FRAME_DURATION * 3 + SIDE_QUERY_FRAME_DURATION / 2;
    let owner = d.owner_id();
    let cmd = d.update(Box::new(SideQueryTickMsg { owner }));
    assert!(!cmd.is_none());
    assert_eq!(d.frame, 3);

    *now.lock().unwrap() += SIDE_QUERY_FRAME_DURATION + SIDE_QUERY_FRAME_DURATION / 2;
    let cmd = d.update(Box::new(SideQueryTickMsg { owner }));
    assert!(!cmd.is_none());
    assert_eq!(d.frame, 5);

    d.close();
}
