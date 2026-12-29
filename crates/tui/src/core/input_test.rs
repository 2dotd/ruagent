//! Port of `core/input/input_test.go`. Go's `synctest` bubble becomes a
//! paused tokio clock: sleeps and blink deadlines both read it.

use std::time::Duration;

use tokio::time::{sleep, Instant};

use super::{expose, Area, BlinkMsg, Cursor, Text};
use crate::tea::{msg, Cmd, Key, KeyPressMsg, Msg, PasteMsg, WindowSizeMsg};

/// Go `applyTick`: waits for the blink event `cmd` schedules and applies
/// it to `active`.
async fn apply_tick(cmd: Cmd, active: &mut dyn Cursor) -> Cmd {
    let fut = cmd.0.expect("a blink command");
    let m: Msg = fut.await.expect("a blink message");
    let tick = m.downcast_ref::<BlinkMsg>().expect("a BlinkMsg");
    tick.apply(Some(active))
}

#[tokio::test(start_paused = true)]
async fn rapid_edits_and_focus_changes() {
    let (mut first, mut second) = (Text::new_text(), Text::new_text());
    let _ = first.focus();
    let mut pending = expose(None, Some(&mut first));
    for ch in "abc".chars() {
        sleep(Duration::from_millis(100)).await;
        let cmd = first.update(&msg(KeyPressMsg(Key::rune(ch))));
        assert!(cmd.is_none(), "typing should not emit a blink command");
    }
    let typed = Instant::now();
    pending = apply_tick(pending, &mut first).await;
    assert_eq!(typed.elapsed(), Duration::from_millis(200));
    assert!(first.virtual_cursor(), "rapid edits extend the same cycle");

    first.blur();
    let _ = second.focus();
    let other = expose(Some(&mut first), Some(&mut second));
    assert!(!first.virtual_cursor());
    assert!(second.virtual_cursor());

    sleep(Duration::from_millis(100)).await;
    second.blur();
    let _ = first.focus();
    let mut resumed = expose(Some(&mut second), Some(&mut first));
    assert_eq!(first.value(), "abc");
    assert!(
        apply_tick(pending, &mut first).await.is_none(),
        "old ticks from the same input stay retired"
    );
    assert!(
        apply_tick(other, &mut first).await.is_none(),
        "old ticks from another input stay retired"
    );
    assert!(first.virtual_cursor());
    assert!(!second.virtual_cursor());

    resumed = apply_tick(resumed, &mut first).await;
    assert!(!first.virtual_cursor());
    let _ = first.update(&msg(PasteMsg {
        content: String::new(),
    }));
    assert_eq!(first.value(), "abc");
    assert!(
        first.virtual_cursor(),
        "even an empty paste wakes the caret"
    );
    sleep(Duration::from_millis(200)).await;
    let _ = first.update(&msg(WindowSizeMsg {
        width: 80,
        height: 24,
    }));
    let _ = apply_tick(resumed, &mut first).await;
    assert!(
        !first.virtual_cursor(),
        "non-input messages do not extend the deadline"
    );
}

#[tokio::test(start_paused = true)]
async fn direct_area_edits_wake_cursor() {
    let mut area = Area::new_area();
    let _ = area.focus();
    let exposed = expose(None, Some(&mut area));
    let mut pending = apply_tick(exposed, &mut area).await;
    assert!(!area.virtual_cursor());
    area.reset();
    area.insert_string("");
    area.set_value("");
    area.move_to_end();
    assert!(
        !area.virtual_cursor(),
        "no-op mutations do not wake the caret"
    );

    area.insert_string("ab\ncd");
    assert!(area.virtual_cursor());
    pending = apply_tick(pending, &mut area).await;
    assert!(!area.virtual_cursor());

    area.cursor_up();
    assert!(area.virtual_cursor());
    pending = apply_tick(pending, &mut area).await;
    assert!(!area.virtual_cursor());

    area.set_value("ab\nef");
    assert!(area.virtual_cursor());
    pending = apply_tick(pending, &mut area).await;
    assert!(!area.virtual_cursor());

    area.reset();
    assert!(area.virtual_cursor());
    let _ = expose(Some(&mut area), None);
    area.insert_string("inactive");
    assert!(
        !area.virtual_cursor(),
        "mutations of a covered input must not show its caret"
    );
    assert!(apply_tick(pending, &mut area).await.is_none());
}
