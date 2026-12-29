//! Port of `anthropictest/sticky_test.go`.

use super::truncate;

// Go TestTruncate.
#[test]
fn test_truncate() {
    const REPLY: &str = "event: message_start\ndata: {}\n\nevent: message_delta\ndata: {}\n\nevent: message_stop\ndata: {}\n\n";
    assert_eq!(
        truncate(REPLY, "message_delta"),
        "event: message_start\ndata: {}\n\n"
    );
    assert_eq!(truncate(REPLY, "message_start"), "");
    assert_eq!(truncate(REPLY, "absent"), REPLY);
    assert_eq!(
        truncate(REPLY, "message"),
        REPLY,
        "event names must match exactly"
    );
}
