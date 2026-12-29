//! Port of `docker-agent/pkg/tui/dialog/tour_offer_test.go`.

use crate::dialog::common::dialog::CloseDialogMsg;
use crate::dialog::internal::testutil;
use crate::styles;
use crate::tea::{self, KeyMod, KeyPressMsg, KEY_ENTER, KEY_ESCAPE};

use super::{new_tour_offer_dialog, TourOfferChoice, TourOfferResultMsg};

// `tourOfferChoice` runs a key press through the dialog and returns the
// reported choice, requiring that the dialog also closes.
fn tour_offer_choice(key: KeyPressMsg) -> TourOfferChoice {
    let mut d = new_tour_offer_dialog(false);
    d.set_size(100, 40);

    let cmd = d.update(tea::msg(key));
    let msgs = testutil::collect_msgs(cmd);
    assert_eq!(msgs.len(), 2);
    assert_eq!(
        *msgs[0].downcast_ref::<CloseDialogMsg>().unwrap(),
        CloseDialogMsg::default()
    );
    let result = msgs[1]
        .downcast_ref::<TourOfferResultMsg>()
        .expect("expected TourOfferResultMsg");
    result.choice
}

#[test]
fn test_tour_offer_dialog_choices() {
    let tests = [
        (
            "enter accepts",
            KeyPressMsg::new(KEY_ENTER, KeyMod::NONE),
            TourOfferChoice::Accepted,
        ),
        (
            "y accepts",
            KeyPressMsg::rune('y'),
            TourOfferChoice::Accepted,
        ),
        (
            "n declines for now",
            KeyPressMsg::rune('n'),
            TourOfferChoice::Later,
        ),
        (
            "esc declines for now",
            KeyPressMsg::new(KEY_ESCAPE, KeyMod::NONE),
            TourOfferChoice::Later,
        ),
        (
            "d declines forever",
            KeyPressMsg::rune('d'),
            TourOfferChoice::Never,
        ),
    ];
    for (name, key, want) in tests {
        assert_eq!(tour_offer_choice(key), want, "{name}");
    }
}

#[test]
fn test_tour_offer_dialog_ignores_other_keys() {
    let mut d = new_tour_offer_dialog(false);
    d.set_size(100, 40);

    let cmd = d.update(tea::msg(KeyPressMsg::rune('x')));
    assert!(cmd.is_none());
}

#[test]
fn test_tour_offer_dialog_view() {
    let _g = styles::test_lock();
    let mut d = new_tour_offer_dialog(false);
    d.set_size(100, 40);

    let view = d.view();
    assert!(view.contains("Welcome to docker agent"));
    assert!(view.contains("take the tour"));
    assert!(!view.contains("usage data"));

    let mut with_notice = new_tour_offer_dialog(true);
    with_notice.set_size(100, 40);
    assert!(with_notice.view().contains("usage data"));
}

// TestIsCommandPalette:
#[test]
fn test_is_command_palette() {
    let mut cp = crate::dialog::new_command_palette_dialog(Vec::new());
    let mut other = new_tour_offer_dialog(false);
    assert!(crate::dialog::is_command_palette(cp.as_mut()));
    assert!(!crate::dialog::is_command_palette(other.as_mut()));
}
