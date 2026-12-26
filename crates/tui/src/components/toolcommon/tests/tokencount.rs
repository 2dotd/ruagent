//! Port of `tokencount_test.go`.

use crate::components::toolcommon::format_cost_usd;

/// `TestFormatCostUSD`.
#[test]
fn test_format_cost_usd() {
    assert_eq!("$0.00", format_cost_usd(0.0));
    assert_eq!("$0.05", format_cost_usd(0.05));
    assert_eq!("$1.23", format_cost_usd(1.234));
    assert_eq!("$-0.05", format_cost_usd(-0.05));
}