//! Port of Go `time.Time.Format` (`time/format.go`: `nextStdChunk`,
//! `appendFormat`, `appendNano`) over a [`jiff::ZonedDateTime`], so models can keep
//! using Go reference layouts (`2006-01-02T15:04:05Z07:00`).

use jiff::ZonedDateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Std {
    LongMonth,
    Month,
    NumMonth,
    ZeroMonth,
    LongWeekDay,
    WeekDay,
    Day,
    UnderDay,
    ZeroDay,
    UnderYearDay,
    ZeroYearDay,
    Hour,
    Hour12,
    ZeroHour12,
    Minute,
    ZeroMinute,
    Second,
    ZeroSecond,
    LongYear,
    Year,
    Pm,
    PmLower,
    Tz,
    Iso8601Tz,
    Iso8601SecondsTz,
    Iso8601ShortTz,
    Iso8601ColonTz,
    Iso8601ColonSecondsTz,
    NumTz,
    NumSecondsTz,
    NumShortTz,
    NumColonTz,
    NumColonSecondsTz,
    /// Fractional seconds: separator, digit count, trim trailing zeros.
    Frac(u8, usize, bool),
}

const LONG_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const LONG_DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn starts_with_lower(s: &[u8]) -> bool {
    s.first().is_some_and(u8::is_ascii_lowercase)
}

fn has(l: &[u8], i: usize, lit: &str) -> bool {
    l.get(i..i + lit.len()) == Some(lit.as_bytes())
}

/// Go `nextStdChunk`: the literal before the next layout token, the token,
/// and the rest. Byte offsets are char boundaries (tokens are ASCII).
fn next_std_chunk(layout: &str) -> (&str, Option<Std>, &str) {
    let l = layout.as_bytes();
    for i in 0..l.len() {
        let token = |std: Std, len: usize| Some((i, std, i + len));
        let hit = match l[i] {
            b'J' if has(l, i, "Jan") => {
                if has(l, i, "January") {
                    token(Std::LongMonth, 7)
                } else if !starts_with_lower(&l[i + 3..]) {
                    token(Std::Month, 3)
                } else {
                    None
                }
            }
            b'M' if has(l, i, "Mon") => {
                if has(l, i, "Monday") {
                    token(Std::LongWeekDay, 6)
                } else if !starts_with_lower(&l[i + 3..]) {
                    token(Std::WeekDay, 3)
                } else {
                    None
                }
            }
            b'M' if has(l, i, "MST") => token(Std::Tz, 3),
            b'0' if l.get(i + 1).is_some_and(|c| (b'1'..=b'6').contains(c)) => {
                let std = [
                    Std::ZeroMonth,
                    Std::ZeroDay,
                    Std::ZeroHour12,
                    Std::ZeroMinute,
                    Std::ZeroSecond,
                    Std::Year,
                ][(l[i + 1] - b'1') as usize];
                token(std, 2)
            }
            b'0' if has(l, i + 1, "02") => token(Std::ZeroYearDay, 3),
            b'1' if l.get(i + 1) == Some(&b'5') => token(Std::Hour, 2),
            b'1' => token(Std::NumMonth, 1),
            b'2' if has(l, i, "2006") => token(Std::LongYear, 4),
            b'2' => token(Std::Day, 1),
            // `_2006` is a literal `_` then the long year.
            b'_' if has(l, i + 1, "2006") => Some((i + 1, Std::LongYear, i + 5)),
            b'_' if l.get(i + 1) == Some(&b'2') => token(Std::UnderDay, 2),
            b'_' if has(l, i + 1, "_2") => token(Std::UnderYearDay, 3),
            b'3' => token(Std::Hour12, 1),
            b'4' => token(Std::Minute, 1),
            b'5' => token(Std::Second, 1),
            b'P' if l.get(i + 1) == Some(&b'M') => token(Std::Pm, 2),
            b'p' if l.get(i + 1) == Some(&b'm') => token(Std::PmLower, 2),
            b'-' => [
                ("-070000", Std::NumSecondsTz),
                ("-07:00:00", Std::NumColonSecondsTz),
                ("-0700", Std::NumTz),
                ("-07:00", Std::NumColonTz),
                ("-07", Std::NumShortTz),
            ]
            .into_iter()
            .find(|(lit, _)| has(l, i, lit))
            .and_then(|(lit, std)| token(std, lit.len())),
            b'Z' => [
                ("Z070000", Std::Iso8601SecondsTz),
                ("Z07:00:00", Std::Iso8601ColonSecondsTz),
                ("Z0700", Std::Iso8601Tz),
                ("Z07:00", Std::Iso8601ColonTz),
                ("Z07", Std::Iso8601ShortTz),
            ]
            .into_iter()
            .find(|(lit, _)| has(l, i, lit))
            .and_then(|(lit, std)| token(std, lit.len())),
            b'.' | b',' if matches!(l.get(i + 1), Some(b'0' | b'9')) => {
                let ch = l[i + 1];
                let mut j = i + 1;
                while j < l.len() && l[j] == ch {
                    j += 1;
                }
                // Only a fractional second when no digit follows the run.
                if l.get(j).is_some_and(u8::is_ascii_digit) {
                    None
                } else {
                    Some((i, Std::Frac(l[i], j - (i + 1), ch == b'9'), j))
                }
            }
            _ => None,
        };
        if let Some((start, std, end)) = hit {
            return (&layout[..start], Some(std), &layout[end..]);
        }
    }
    (layout, None, "")
}

/// Go `appendInt`: zero-padded to `width`, sign first.
fn push_int(out: &mut String, x: i64, width: usize) {
    if x < 0 {
        out.push('-');
    }
    out.push_str(&format!("{:0width$}", x.unsigned_abs()));
}

/// Go `Time.Format`.
pub(crate) fn format(t: &ZonedDateTime, layout: &str) -> String {
    let offset = t.offset().seconds() as i64;
    let abbrev = t
        .time_zone()
        .to_offset_info(t.timestamp())
        .abbreviation()
        .to_string();
    let (year, month, day) = (t.year() as i64, t.month() as i64, t.day() as i64);
    let (hour, minute, second) = (t.hour() as i64, t.minute() as i64, t.second() as i64);
    let nanos = t.subsec_nanosecond() as i64;
    let weekday = t.weekday().to_sunday_zero_offset() as usize;
    let yday = t.day_of_year() as i64;

    let mut out = String::new();
    let mut rest = layout;
    loop {
        let (prefix, std, suffix) = next_std_chunk(rest);
        out.push_str(prefix);
        let Some(std) = std else { break };
        rest = suffix;
        match std {
            Std::Year => push_int(&mut out, year % 100, 2),
            Std::LongYear => push_int(&mut out, year, 4),
            Std::Month => out.push_str(&LONG_MONTHS[month as usize - 1][..3]),
            Std::LongMonth => out.push_str(LONG_MONTHS[month as usize - 1]),
            Std::NumMonth => push_int(&mut out, month, 0),
            Std::ZeroMonth => push_int(&mut out, month, 2),
            Std::WeekDay => out.push_str(&LONG_DAYS[weekday][..3]),
            Std::LongWeekDay => out.push_str(LONG_DAYS[weekday]),
            Std::Day => push_int(&mut out, day, 0),
            Std::UnderDay => {
                if day < 10 {
                    out.push(' ');
                }
                push_int(&mut out, day, 0);
            }
            Std::ZeroDay => push_int(&mut out, day, 2),
            Std::UnderYearDay => {
                if yday < 100 {
                    out.push(' ');
                    if yday < 10 {
                        out.push(' ');
                    }
                }
                push_int(&mut out, yday, 0);
            }
            Std::ZeroYearDay => push_int(&mut out, yday, 3),
            Std::Hour => push_int(&mut out, hour, 2),
            Std::Hour12 | Std::ZeroHour12 => {
                let hr = match hour % 12 {
                    0 => 12,
                    h => h,
                };
                push_int(&mut out, hr, if std == Std::Hour12 { 0 } else { 2 });
            }
            Std::Minute => push_int(&mut out, minute, 0),
            Std::ZeroMinute => push_int(&mut out, minute, 2),
            Std::Second => push_int(&mut out, second, 0),
            Std::ZeroSecond => push_int(&mut out, second, 2),
            Std::Pm => out.push_str(if hour >= 12 { "PM" } else { "AM" }),
            Std::PmLower => out.push_str(if hour >= 12 { "pm" } else { "am" }),
            Std::Tz => {
                if !abbrev.is_empty() {
                    out.push_str(&abbrev);
                } else {
                    let mut zone = offset / 60;
                    if zone < 0 {
                        out.push('-');
                        zone = -zone;
                    } else {
                        out.push('+');
                    }
                    push_int(&mut out, zone / 60, 2);
                    push_int(&mut out, zone % 60, 2);
                }
            }
            Std::Frac(sep, n, trim) => {
                let n = n.min(9);
                if trim && (n == 0 || nanos == 0) {
                    continue;
                }
                let digits = format!("{nanos:09}");
                let mut frac = digits[..n].to_string();
                if trim {
                    frac = frac.trim_end_matches('0').to_string();
                    if frac.is_empty() {
                        continue;
                    }
                }
                out.push(sep as char);
                out.push_str(&frac);
            }
            tz => {
                let iso = matches!(
                    tz,
                    Std::Iso8601Tz
                        | Std::Iso8601SecondsTz
                        | Std::Iso8601ShortTz
                        | Std::Iso8601ColonTz
                        | Std::Iso8601ColonSecondsTz
                );
                if iso && offset == 0 {
                    out.push('Z');
                    continue;
                }
                let colon = matches!(
                    tz,
                    Std::Iso8601ColonTz
                        | Std::NumColonTz
                        | Std::Iso8601ColonSecondsTz
                        | Std::NumColonSecondsTz
                );
                let seconds = matches!(
                    tz,
                    Std::Iso8601SecondsTz
                        | Std::NumSecondsTz
                        | Std::NumColonSecondsTz
                        | Std::Iso8601ColonSecondsTz
                );
                let short = matches!(tz, Std::NumShortTz | Std::Iso8601ShortTz);
                let mut zone = offset / 60;
                let mut abs = offset;
                if zone < 0 {
                    out.push('-');
                    zone = -zone;
                    abs = -abs;
                } else {
                    out.push('+');
                }
                push_int(&mut out, zone / 60, 2);
                if colon {
                    out.push(':');
                }
                if !short {
                    push_int(&mut out, zone % 60, 2);
                }
                if seconds {
                    if colon {
                        out.push(':');
                    }
                    push_int(&mut out, abs % 60, 2);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::{Offset, TimeZone};

    fn at(tz: TimeZone, nanos: i32) -> ZonedDateTime {
        jiff::civil::date(2026, 10, 7)
            .at(23, 4, 5, nanos)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap()
            .with_time_zone(tz)
    }

    // Port-side: the layout tokens Go documents, against values from Go.
    #[test]
    fn go_reference_layouts() {
        let t = at(TimeZone::UTC, 123_456_789);
        for (layout, want) in [
            ("Mon Jan _2 15:04:05 2006", "Wed Oct  7 23:04:05 2026"),
            (
                "Mon Jan _2 15:04:05 MST 2006",
                "Wed Oct  7 23:04:05 UTC 2026",
            ),
            ("02 Jan 06 15:04 -0700", "07 Oct 26 23:04 +0000"),
            (
                "Monday, 02-Jan-06 15:04:05 MST",
                "Wednesday, 07-Oct-26 23:04:05 UTC",
            ),
            ("3:04PM", "11:04PM"),
            ("03:04:05 pm", "11:04:05 pm"),
            ("2006-01-02T15:04:05.000Z07:00", "2026-10-07T23:04:05.123Z"),
            ("15:04:05,999999", "23:04:05,123456"),
            ("002 __2", "280 280"),
            ("1/2", "10/7"),
            ("_2006", "_2026"),
            ("Janet Monster", "Janet Monster"),
            ("2006.0001", "2026.0010"),
        ] {
            assert_eq!(format(&t, layout), want, "{layout}");
        }
    }

    #[test]
    fn fractional_seconds_trim_and_zero() {
        let t = at(TimeZone::UTC, 0);
        assert_eq!(format(&t, "05.999"), "05");
        assert_eq!(format(&t, "05.000"), "05.000");
        let t = at(TimeZone::UTC, 120_000_000);
        assert_eq!(format(&t, "05.999999999"), "05.12");
    }

    #[test]
    fn numeric_offsets() {
        let t = at(
            TimeZone::fixed(Offset::from_seconds(-(5 * 3600 + 30 * 60 + 15)).unwrap()),
            0,
        );
        for (layout, want) in [
            ("-07", "-05"),
            ("-0700", "-0530"),
            ("-07:00", "-05:30"),
            ("-070000", "-053015"),
            ("-07:00:00", "-05:30:15"),
            ("Z07:00", "-05:30"),
        ] {
            assert_eq!(format(&t, layout), want, "{layout}");
        }
    }
}
