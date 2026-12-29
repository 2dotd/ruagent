use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ruagent_core::tools::{FunctionCall, Tool, ToolCall};

use crate::animation::{self, Scheduler, TickMsg};
use crate::core::layout::Model;
use crate::dialog::common::dialog::{CloseAllDialogsMsg, CloseDialogMsg, Dialog, OpenDialogMsg};
use crate::dialog::elicitation::ElicitationDialog;
use crate::dialog::exit_confirmation::new_exit_confirmation_dialog;
use crate::dialog::readonly_scroll_dialog::{ReadOnlyScrollDialog, ReadOnlyScrollDialogSize};
use crate::dialog::side_query::{new_side_query_dialog, SideQueryRunner};
use crate::dialog::toolconfirmation::{new_tool_confirmation_dialog, ToolCallConfirmationEvent};
use crate::messages::WheelCoalescedMsg;
use crate::service::EmbeddedSessionState;
use crate::tea::{
    Cmd, Key, KeyMod, KeyPressMsg, Mouse, MouseMotionMsg, Msg, WindowSizeMsg, KEY_UP,
};

use super::{new_with_animation, DialogManager, Manager};

#[derive(Debug, Clone, PartialEq, Eq)]
struct FakeEvent {
    id: i32,
}

#[test]
fn manager_background_dialog() {
    let _theme = crate::styles::test_lock();
    let mut mgr = DialogManager::new_inner(None);

    assert!(!mgr.open());
    assert!(!mgr.top_is_background());
    assert!(mgr.top_background_event().is_none());
    assert!(mgr.top_dialog().is_none());

    let modal = new_exit_confirmation_dialog();
    let modal_ptr = std::ptr::addr_of!(*modal) as *const () as usize;
    mgr.handle_open(OpenDialogMsg {
        model: modal,
        originating_event: None,
    });
    assert!(mgr.open());
    assert!(!mgr.top_is_background());
    assert!(mgr.top_background_event().is_none());
    assert_eq!(
        std::ptr::addr_of!(*mgr.top_dialog().unwrap()) as *const () as usize,
        modal_ptr
    );

    let bg = Box::new(ElicitationDialog::new_inner("Pick a value", None, None, ""));
    let bg_ptr = std::ptr::addr_of!(*bg) as *const () as usize;
    mgr.handle_open(OpenDialogMsg {
        model: bg,
        originating_event: Some(Box::new(FakeEvent { id: 42 })),
    });
    assert!(mgr.top_is_background());
    assert_eq!(
        mgr.top_background_event()
            .and_then(|m| m.downcast_ref::<FakeEvent>()),
        Some(&FakeEvent { id: 42 })
    );
    assert_eq!(
        std::ptr::addr_of!(*mgr.top_dialog().unwrap()) as *const () as usize,
        bg_ptr
    );

    mgr.handle_close();
    assert!(mgr.open());
    assert!(!mgr.top_is_background());
    assert!(mgr.top_background_event().is_none());
    assert_eq!(
        std::ptr::addr_of!(*mgr.top_dialog().unwrap()) as *const () as usize,
        modal_ptr
    );

    mgr.handle_close();
    assert!(!mgr.open());
    assert!(!mgr.top_is_background());
    assert!(mgr.top_background_event().is_none());
    assert!(mgr.top_dialog().is_none());
}

#[test]
fn manager_has_dialog() {
    let _theme = crate::styles::test_lock();
    let mut mgr = DialogManager::new_inner(None);
    let is_exit = |d: &dyn Dialog| d.is_exit_confirmation();

    assert!(!mgr.has_dialog(&is_exit));

    mgr.handle_open(OpenDialogMsg {
        model: new_exit_confirmation_dialog(),
        originating_event: None,
    });
    assert!(mgr.has_dialog(&is_exit));

    mgr.handle_open(OpenDialogMsg {
        model: Box::new(ElicitationDialog::new_inner("cover", None, None, "")),
        originating_event: None,
    });
    assert!(!mgr.top_is_exit_confirmation());
    assert!(mgr.has_dialog(&is_exit));
    assert!(!mgr.has_dialog(&|_| false));
}

#[test]
fn take_background_dialogs_preserves_order_and_other_layers() {
    let _theme = crate::styles::test_lock();
    let mut mgr = DialogManager::new_inner(None);
    let modal = new_exit_confirmation_dialog();
    let modal_ptr = std::ptr::addr_of!(*modal) as *const () as usize;
    let one = Box::new(ElicitationDialog::new_inner("one", None, None, ""));
    let one_ptr = std::ptr::addr_of!(*one) as *const () as usize;
    let two = Box::new(ElicitationDialog::new_inner("two", None, None, ""));
    let two_ptr = std::ptr::addr_of!(*two) as *const () as usize;

    mgr.handle_open(OpenDialogMsg {
        model: one,
        originating_event: Some(Box::new(FakeEvent { id: 1 })),
    });
    mgr.handle_open(OpenDialogMsg {
        model: modal,
        originating_event: None,
    });
    mgr.handle_open(OpenDialogMsg {
        model: two,
        originating_event: Some(Box::new(FakeEvent { id: 2 })),
    });
    mgr.drag.active = true;

    let removed = mgr.take_background_dialogs(&|_| true);
    assert_eq!(removed.len(), 2);
    assert_eq!(
        std::ptr::addr_of!(*removed[0].model) as *const () as usize,
        one_ptr
    );
    assert_eq!(
        removed[0]
            .originating_event
            .as_ref()
            .and_then(|m| m.downcast_ref::<FakeEvent>()),
        Some(&FakeEvent { id: 1 })
    );
    assert_eq!(
        std::ptr::addr_of!(*removed[1].model) as *const () as usize,
        two_ptr
    );
    assert_eq!(
        removed[1]
            .originating_event
            .as_ref()
            .and_then(|m| m.downcast_ref::<FakeEvent>()),
        Some(&FakeEvent { id: 2 })
    );
    assert_eq!(
        std::ptr::addr_of!(*mgr.top_dialog().unwrap()) as *const () as usize,
        modal_ptr
    );
    assert!(!mgr.drag.active);
    assert!(mgr.take_background_dialogs(&|_| true).is_empty());
}

#[test]
fn take_background_dialogs_retains_unmatched_attention() {
    let _theme = crate::styles::test_lock();
    let mut mgr = DialogManager::new_inner(None);
    mgr.handle_open(OpenDialogMsg {
        model: Box::new(ElicitationDialog::new_inner("one", None, None, "")),
        originating_event: Some(Box::new(FakeEvent { id: 1 })),
    });
    mgr.handle_open(OpenDialogMsg {
        model: Box::new(ElicitationDialog::new_inner("two", None, None, "")),
        originating_event: Some(Box::new(FakeEvent { id: 2 })),
    });
    let removed = mgr.take_background_dialogs(&|ev| {
        ev.downcast_ref::<FakeEvent>() == Some(&FakeEvent { id: 1 })
    });
    assert_eq!(removed.len(), 1);
    assert_eq!(
        removed[0]
            .originating_event
            .as_ref()
            .and_then(|m| m.downcast_ref::<FakeEvent>()),
        Some(&FakeEvent { id: 1 })
    );
    assert_eq!(
        mgr.top_background_event()
            .and_then(|m| m.downcast_ref::<FakeEvent>()),
        Some(&FakeEvent { id: 2 })
    );
}

struct DialogScrollbarClock {
    now: Mutex<SystemTime>,
}

impl DialogScrollbarClock {
    fn new(now: SystemTime) -> Self {
        Self {
            now: Mutex::new(now),
        }
    }
}

impl Scheduler for DialogScrollbarClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }

    fn tick(&self, delay: Duration, deliver: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>) -> Cmd {
        let now_lock = &self.now;
        let next = {
            let mut guard = now_lock.lock().unwrap();
            *guard += delay;
            *guard
        };
        Cmd::from_fn(move || Some(deliver(next)))
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)] // serializes theme readers
async fn manager_reveals_scrollbar_after_adjusted_pointer_and_scroll() {
    let _theme = crate::styles::test_lock();
    let d = ReadOnlyScrollDialog::new(
        ReadOnlyScrollDialogSize {
            width_percent: 80,
            min_width: 20,
            max_width: 60,
            height_percent: 80,
            height_max: 20,
        },
        Box::new(|_, _| vec![String::new(); 60]),
    );
    let clock = animation::Runtime::with_scheduler(Arc::new(DialogScrollbarClock::new(
        UNIX_EPOCH + Duration::from_secs(1),
    )));
    let mut mgr_box = new_with_animation(Arc::clone(&clock));
    let mgr = mgr_box
        .as_any_mut()
        .downcast_mut::<DialogManager>()
        .unwrap();
    let _ = mgr.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 30,
    }));
    let _ = mgr.update(Box::new(OpenDialogMsg {
        model: Box::new(d),
        originating_event: None,
    }));
    mgr.stack[0].offset_x = 3;
    mgr.stack[0].offset_y = 2;
    let _ = mgr.get_layers();
    let (row, _) = mgr.stack[0].dialog.position();
    let x = mgr.stack[0]
        .dialog
        .active_scrollview()
        .unwrap()
        .scrollbar_x()
        + 3;
    let y = row + 7;

    let hidden = mgr.view();
    let cmd = mgr.update(Box::new(MouseMotionMsg(Mouse {
        x,
        y,
        ..Default::default()
    })));
    assert_eq!(hidden, mgr.view());

    let msg = cmd.run().await.expect("tick msg");
    let tick = msg.downcast_ref::<TickMsg>().expect("TickMsg");
    let (tick, accepted) = clock.accept(tick.clone());
    assert!(accepted);
    let _ = mgr.update(Box::new(tick));
    let mut cmd = clock.continue_();
    let partial = mgr.view();
    assert_ne!(hidden, partial);

    while !cmd.is_none() {
        let msg = cmd.run().await.expect("tick msg");
        let tick = msg.downcast_ref::<TickMsg>().expect("TickMsg");
        let (tick, accepted) = clock.accept(tick.clone());
        assert!(accepted);
        let _ = mgr.update(Box::new(tick));
        cmd = clock.continue_();
    }
    let full = mgr.view();
    assert_ne!(partial, full);

    let cmd = mgr.update(Box::new(MouseMotionMsg(Mouse {
        x: x - 10,
        y,
        ..Default::default()
    })));
    let msg = cmd.run().await.expect("tick msg");
    let tick = msg.downcast_ref::<TickMsg>().expect("TickMsg");
    let (tick, accepted) = clock.accept(tick.clone());
    assert!(accepted);
    let _ = mgr.update(Box::new(tick));
    let mut cmd = clock.continue_();
    assert_ne!(hidden, mgr.view());
    assert_ne!(full, mgr.view());

    let _ = mgr.update(Box::new(WheelCoalescedMsg {
        x: x - 10,
        y,
        delta: 1,
    }));
    assert!(
        mgr.stack[0]
            .dialog
            .active_scrollview()
            .unwrap()
            .scroll_offset()
            > 0
    );
    while !cmd.is_none() {
        let msg = cmd.run().await.expect("tick msg");
        let tick = msg.downcast_ref::<TickMsg>().expect("TickMsg");
        let (tick, accepted) = clock.accept(tick.clone());
        assert!(accepted);
        let _ = mgr.update(Box::new(tick));
        cmd = clock.continue_();
    }
    assert!(!clock.has_active());
}

#[tokio::test]
#[allow(clippy::await_holding_lock)] // serializes theme readers
async fn manager_routes_ticks_and_teardown_to_tool_confirmation() {
    let _theme = crate::styles::test_lock();
    let clock = animation::Runtime::with_scheduler(Arc::new(DialogScrollbarClock::new(
        UNIX_EPOCH + Duration::from_secs(1),
    )));
    let mut mgr_box = new_with_animation(Arc::clone(&clock));
    let mgr = mgr_box
        .as_any_mut()
        .downcast_mut::<DialogManager>()
        .unwrap();
    let _ = mgr.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 40,
    }));

    let args: Vec<String> = (0..40).map(|i| format!("\"key_{i:02}\": {i}")).collect();
    let args_json = format!("{{{}}}", args.join(","));

    let open = |mgr: &mut DialogManager, clock: &Arc<animation::Runtime>, args_json: &str| {
        let _ = mgr.update(Box::new(OpenDialogMsg {
            model: new_tool_confirmation_dialog(
                Arc::clone(clock),
                ToolCallConfirmationEvent {
                    tool_call: ToolCall {
                        id: "x".to_string(),
                        kind: String::new(),
                        function: FunctionCall {
                            name: "write".to_string(),
                            arguments: args_json.to_string(),
                        },
                        ..Default::default()
                    },
                    tool_definition: Tool {
                        name: "write".to_string(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Arc::new(EmbeddedSessionState::default()),
                Vec::new(),
            ),
            originating_event: None,
        }));
        let _ = mgr.view();
        let _ = mgr.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
        assert!(clock.has_active());
    };

    open(mgr, &clock, &args_json);
    let mut cmd = clock.ensure_running();
    for _ in 0..200 {
        if cmd.is_none() {
            break;
        }
        let msg = cmd.run().await.expect("tick msg");
        let tick = msg.downcast_ref::<TickMsg>().expect("TickMsg");
        let (tick, accepted) = clock.accept(tick.clone());
        assert!(accepted);
        let _ = mgr.update(Box::new(tick));
        cmd = clock.continue_();
    }
    assert!(!clock.has_active());

    let _ = mgr.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
    assert!(clock.has_active());
    let _ = mgr.update(Box::new(OpenDialogMsg {
        model: new_exit_confirmation_dialog(),
        originating_event: None,
    }));
    assert!(!clock.has_active());
    let _ = mgr.update(Box::new(CloseDialogMsg::default()));

    let _ = mgr.update(Box::new(KeyPressMsg(Key::new(KEY_UP, KeyMod::NONE))));
    assert!(clock.has_active());
    let _ = mgr.update(Box::new(CloseDialogMsg::default()));
    assert!(!clock.has_active());

    open(mgr, &clock, &args_json);
    let _ = mgr.update(Box::new(CloseAllDialogsMsg));
    assert!(!clock.has_active());
}

#[tokio::test]
async fn manager_dismisses_side_query() {
    use ruagent_core::context::Context;
    use tokio::sync::oneshot;

    for (name, dismiss) in [("pop", true), ("close all", false)] {
        let mut mgr_box = super::new();
        let mgr = mgr_box
            .as_any_mut()
            .downcast_mut::<DialogManager>()
            .unwrap();

        let (started_tx, started_rx) = oneshot::channel();
        let started_tx = Arc::new(Mutex::new(Some(started_tx)));
        let runner: SideQueryRunner = Arc::new(move |ctx, _, _| {
            let started_tx = Arc::clone(&started_tx);
            Box::pin(async move {
                if let Some(tx) = started_tx.lock().unwrap().take() {
                    let _ = tx.send(ctx.clone());
                }
                ctx.cancel.cancelled().await;
                Ok(())
            })
        });

        let query = new_side_query_dialog(&Context::background(), "question", runner, None);
        let init_cmd = mgr.update(Box::new(OpenDialogMsg {
            model: query,
            originating_event: None,
        }));

        let _work_handle = tokio::spawn(async move {
            if let Some(mut msg) = init_cmd.run().await {
                if let Some(batch) = msg.downcast_mut::<crate::tea::BatchMsg>() {
                    if let Some(work) = batch.0.drain(..1).next() {
                        let _ = work.run().await;
                    }
                }
            }
        });
        // Directly test via DialogManager: `new_side_query_dialog` starts on `init()`,
        // and `CloseDialogMsg` / `CloseAllDialogsMsg` cancels `ctx`.
        let ctx = tokio::time::timeout(Duration::from_secs(2), started_rx)
            .await
            .expect(name)
            .expect(name);

        let _ = mgr.update(Box::new(CloseDialogMsg {
            elicitation_id: "stale".to_string(),
        }));
        assert!(
            !ctx.is_cancelled(),
            "{name}: unmatched close must not cancel"
        );

        let _ = mgr.update(Box::new(OpenDialogMsg {
            model: new_exit_confirmation_dialog(),
            originating_event: None,
        }));
        assert!(!ctx.is_cancelled(), "{name}: covering must not cancel");

        if dismiss {
            let _ = mgr.update(Box::new(CloseDialogMsg::default()));
            assert!(!ctx.is_cancelled(), "{name}: popping cover must not cancel");
            let _ = mgr.update(Box::new(CloseDialogMsg::default()));
        } else {
            let _ = mgr.update(Box::new(CloseAllDialogsMsg));
        }

        assert!(ctx.is_cancelled(), "{name}: dismissal must cancel");
        assert!(!mgr.open(), "{name}");
    }
}

#[test]
fn manager_moves_scrollbar_animation_with_working_dir_section() {
    use crate::dialog::working_dir_picker::{
        new_working_dir_picker_dialog, DirSection, WorkingDirPickerDialog,
    };
    use crate::messages::WheelCoalescedMsg;
    use crate::tea::KEY_TAB;

    let _guard = crate::styles::test_lock();
    let favorites: Vec<String> = (0..40).map(|i| format!("/pinned/{i:02}")).collect();
    let clock = animation::Runtime::with_scheduler(Arc::new(DialogScrollbarClock::new(
        UNIX_EPOCH + Duration::from_secs(1),
    )));
    let mut mgr_box = super::new_with_animation(Arc::clone(&clock));
    let mgr = mgr_box
        .as_any_mut()
        .downcast_mut::<DialogManager>()
        .unwrap();

    let _ = mgr.update(Box::new(WindowSizeMsg {
        width: 80,
        height: 30,
    }));
    let d = new_working_dir_picker_dialog(Vec::new(), favorites, None, "/");
    let _ = mgr.update(Box::new(OpenDialogMsg {
        model: d,
        originating_event: None,
    }));
    let _ = mgr.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::SHIFT))));
    let _ = mgr.view();

    {
        let top = mgr
            .top_dialog()
            .unwrap()
            .as_any_mut()
            .downcast_mut::<WorkingDirPickerDialog>()
            .unwrap();
        assert_eq!(top.section, DirSection::Pinned);
        assert!(
            top.pinned_scroll.needs_scrollbar(),
            "the fixture must overflow"
        );
    }

    let _ = mgr.update(Box::new(WheelCoalescedMsg {
        delta: 1,
        x: 0,
        y: 0,
    }));
    {
        let top = mgr
            .top_dialog()
            .unwrap()
            .as_any_mut()
            .downcast_mut::<WorkingDirPickerDialog>()
            .unwrap();
        assert!(top.pinned_scroll.scroll_offset() > 0);
    }
    assert!(
        clock.has_active(),
        "the active section reveals its scrollbar"
    );

    let _ = mgr.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::NONE))));
    {
        let top = mgr
            .top_dialog()
            .unwrap()
            .as_any_mut()
            .downcast_mut::<WorkingDirPickerDialog>()
            .unwrap();
        assert_eq!(top.section, DirSection::Browse);
    }
    assert!(
        !clock.has_active(),
        "leaving a section releases its scrollbar ticks"
    );

    let _ = mgr.update(Box::new(KeyPressMsg(Key::new(KEY_TAB, KeyMod::SHIFT))));
    let _ = mgr.update(Box::new(WheelCoalescedMsg {
        delta: 1,
        x: 0,
        y: 0,
    }));
    assert!(clock.has_active());
    mgr.clear_scrollbar_pointer();
    assert!(
        !clock.has_active(),
        "pane and focus changes clear the active section"
    );
}
