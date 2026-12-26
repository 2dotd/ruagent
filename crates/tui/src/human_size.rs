//! Port of the `units.HumanSize` helper docker-agent imports from
//! `github.com/docker/go-units` (decimal, base-1000 sizes with 4
//! significant digits, e.g. `11B`, `1.5kB`, `2.746MB`). Consumers in
//! `pkg/tui`: the API tool renderer, the file picker dialog and the
//! editor attachment labels — all inside `crates/tui`, so the helper
//! lives here rather than in `ruagent-support`.

/// `decimapAbbrs` (go-units spelling): decimal unit abbreviations.
const DECIMAL_ABBRS: [&str; 9] = ["B", "kB", "MB", "GB", "TB", "PB", "EB", "ZB", "YB"];

/// `units.HumanSize`: human-readable size with 4 significant digits.
pub fn human_size(size: f64) -> String {
    human_size_with_precision(size, 4)
}

/// `units.HumanSizeWithPrecision`.
pub fn human_size_with_precision(size: f64, precision: usize) -> String {
    let (value, unit) = get_size_and_unit(size, 1000.0);
    format!("{}{}", format_g(value, precision), unit)
}

/// `units.getSizeAndUnit` with the decimal base and abbreviations.
fn get_size_and_unit(size: f64, base: f64) -> (f64, &'static str) {
    let mut value = size;
    let mut index = 0;
    let units_limit = DECIMAL_ABBRS.len() - 1;
    while value >= base && index < units_limit {
        value /= base;
        index += 1;
    }
    (value, DECIMAL_ABBRS[index])
}

/// Emulates Go's `fmt.Sprintf("%.*g", precision, v)` for the fixed-
/// notation branch (`-4 <= exp < precision`), which is the only
/// reachable branch for non-negative byte sizes: after the unit
/// division the value is in `[1, 1000)` (or the original value is an
/// integer below 1000). Trailing zeros are stripped like `%g`.
///
/// Deviation: the `%e` branch (exp < -4 or exp >= precision) is not
/// implemented — unreachable for `len()`-derived sizes, and no Go test
/// in docker-agent covers it.
fn format_g(value: f64, precision: usize) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let exp = value.abs().log10().floor() as i32;
    let decimals = (precision as i32 - 1 - exp).max(0) as usize;
    let s = format!("{:.*}", decimals, value);
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spot checks of `units.HumanSize` on the inputs docker-agent
    /// produces (byte counts) plus the go-units doc examples.
    #[test]
    fn human_size_matches_go_percent_g() {
        assert_eq!(human_size(0.0), "0B");
        assert_eq!(human_size(11.0), "11B");
        assert_eq!(human_size(999.0), "999B");
        assert_eq!(human_size(1000.0), "1kB");
        assert_eq!(human_size(1500.0), "1.5kB");
        assert_eq!(human_size(1234.0), "1.234kB");
        assert_eq!(human_size(2746000.0), "2.746MB");
        assert_eq!(human_size(1_000_000_000.0), "1GB");
        // 4 significant digits cap: the double nearest 12.345 is
        // 12.3450000000000006… (above the midpoint), so Go's %.4g —
        // verified against go — rounds up to 12.35.
        assert_eq!(human_size_with_precision(12345.0, 4), "12.35kB");
        assert_eq!(human_size_with_precision(12345.0, 6), "12.345kB");
    }
}
