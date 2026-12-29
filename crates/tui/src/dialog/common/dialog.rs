//! Port of `docker-agent/pkg/tui/dialog/common/dialog.go`.

use std::any::Any;

use crate::components::scrollview;
use crate::core::layout::Model;
use crate::tea::Msg;

/// `OpenDialogMsg` opens a new dialog; `originating_event` marks it as a
/// background dialog tied to the active tab.
pub struct OpenDialogMsg {
    pub model: Box<dyn Dialog>,
    pub originating_event: Option<Msg>,
}

/// `CloseDialogMsg` closes the topmost dialog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloseDialogMsg {
    pub elicitation_id: String,
}

/// `CloseAllDialogsMsg` closes every dialog in the stack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CloseAllDialogsMsg;

/// `Broadcastable` marks messages delivered to every dialog in the stack.
pub trait Broadcastable: Send {
    fn broadcast_to_dialogs(&self);
}

/// `Dialog` is a `layout.Model` with a centered screen position.
///
/// The remaining methods mirror the optional interfaces Go detects with
/// type assertions (`activeScrollview`, `ClearScrollbarPointer`,
/// `FixedPosition`, `TitleZoneHeight`, `UsesNativeTextSelection`,
/// `Close`, and `animation.Stopper`).
pub trait Dialog: Model {
    fn position(&mut self) -> (i32, i32);
    fn as_any_mut(&mut self) -> &mut dyn Any;

    fn active_scrollview(&mut self) -> Option<&mut scrollview::Model> {
        None
    }

    fn clear_scrollbar_pointer(&mut self) {}

    fn fixed_position(&self) -> bool {
        false
    }

    fn uses_native_text_selection(&self) -> bool {
        false
    }

    fn title_zone_height(&mut self) -> Option<i32> {
        None
    }

    fn close(&mut self) {}

    fn receives_animation_ticks(&self) -> bool {
        false
    }

    fn plan_ref(&self) -> Option<&str> {
        None
    }

    fn is_login_dialog(&self) -> bool {
        false
    }

    fn is_logout_dialog(&self) -> bool {
        false
    }

    fn is_exit_confirmation(&self) -> bool {
        false
    }

    fn is_command_palette(&self) -> bool {
        false
    }

    fn layer_id(&self) -> Option<&'static str> {
        None
    }
}

/// `CenterPosition` returns `(row, col)` centering a dialog on the screen.
pub fn center_position(
    screen_width: i32,
    screen_height: i32,
    dialog_width: i32,
    dialog_height: i32,
) -> (i32, i32) {
    let col = ((screen_width - dialog_width) / 2).max(0);
    let row = ((screen_height - dialog_height) / 2).max(0);
    (row, col)
}
