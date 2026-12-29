//! Port of `pkg/board/tui/view_test.go`.

use ruagent_tui::styles::{self, apply_theme_ref, DEFAULT_THEME_REF};

use super::super::*;
use crate::model::CardStatus;

/// Pins the status→color contract shared with the web board:
/// starting/loading/attaching=blue, running=orange, waiting=green,
/// paused=white, error=red.
#[test]
fn status_color_contract() {
    let _g = styles::test_lock();
    apply_theme_ref(DEFAULT_THEME_REF);
    let st = styles::current();

    let cases = [
        (CardStatus::starting(), st.info),
        (CardStatus::loading(), st.info),
        (CardStatus::attaching(), st.info),
        (CardStatus::running(), st.warning),
        (CardStatus::paused(), st.white),
        (CardStatus::error(), st.error),
        (CardStatus::waiting(), st.success),
        // Unknown statuses fall back to waiting.
        (
            serde_json::from_str::<CardStatus>("\"unknown\"").unwrap(),
            st.success,
        ),
    ];
    for (status, want) in cases {
        assert_eq!(status_color(&status), want, "status {:?}", status.as_str());
    }
}
