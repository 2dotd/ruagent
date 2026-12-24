//! Port of Go `time.ParseDuration` and `time.Duration.String`. Config values
//! are written in Go duration syntax ("1m30s") and may be negative (validation
//! rejects them with a message), so durations are signed nanoseconds.

const NS: i64 = 1;
const US: i64 = 1_000 * NS;
const MS: i64 = 1_000 * US;
const SEC: i64 = 1_000 * MS;
const MIN: i64 = 60 * SEC;
const HOUR: i64 = 60 * MIN;

/// A Go `time.Duration`: signed nanoseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GoDuration(pub i64);

impl GoDuration {
    pub const ZERO: GoDuration = GoDuration(0);

    pub const fn from_secs(s: i64) -> Self {
        GoDuration(s.saturating_mul(SEC))
    }

    pub const fn from_nanos(n: i64) -> Self {
        GoDuration(n)
    }

    pub const fn nanos(self) -> i64 {
        self.0
    }

    pub fn is_zero(&self) -> bool {
        self.0 == 0
    }

    /// Converts to `std::time::Duration`; negative values clamp to zero.
    pub fn to_std(self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.0.max(0) as u64)
    }

    pub fn from_std(d: std::time::Duration) -> Self {
        GoDuration(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
    }

    /// Go `time.ParseDuration`. Error text matches Go (`time: invalid duration "x"`).
    pub fn parse(s: &str) -> Result<Self, String> {
        parse_duration(s).map(GoDuration)
    }
}

impl std::fmt::Display for GoDuration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&format_duration(self.0))
    }
}

fn quote(s: &str) -> String {
    format!("{s:?}")
}

fn unit_of(u: &str) -> Option<i64> {
    Some(match u {
        "ns" => NS,
        "us" | "µs" | "μs" => US,
        "ms" => MS,
        "s" => SEC,
        "m" => MIN,
        "h" => HOUR,
        _ => return None,
    })
}

fn parse_duration(orig: &str) -> Result<i64, String> {
    let invalid = || format!("time: invalid duration {}", quote(orig));
    let mut s = orig;
    let mut neg = false;
    if let Some(c) = s.chars().next() {
        if c == '-' || c == '+' {
            neg = c == '-';
            s = &s[1..];
        }
    }
    if s == "0" {
        return Ok(0);
    }
    if s.is_empty() {
        return Err(invalid());
    }
    let mut total: u64 = 0;
    while !s.is_empty() {
        // Leading integer part.
        let int_end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let int_part = &s[..int_end];
        s = &s[int_end..];
        let mut frac_part = "";
        if let Some(rest) = s.strip_prefix('.') {
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            frac_part = &rest[..end];
            s = &rest[end..];
        }
        if int_part.is_empty() && frac_part.is_empty() {
            return Err(invalid());
        }
        let unit_end = s
            .find(|c: char| c == '.' || c.is_ascii_digit())
            .unwrap_or(s.len());
        let unit_str = &s[..unit_end];
        s = &s[unit_end..];
        if unit_str.is_empty() {
            return Err(format!("time: missing unit in duration {}", quote(orig)));
        }
        let unit = unit_of(unit_str).ok_or_else(|| {
            format!(
                "time: unknown unit {} in duration {}",
                quote(unit_str),
                quote(orig)
            )
        })? as u64;
        let v: u64 = if int_part.is_empty() {
            0
        } else {
            int_part.parse::<u64>().map_err(|_| invalid())?
        };
        let mut part = v.checked_mul(unit).ok_or_else(invalid)?;
        if !frac_part.is_empty() {
            let mut scale = 1f64;
            let mut f: u64 = 0;
            for c in frac_part.chars() {
                if f > (1 << 63) / 10 {
                    break;
                }
                f = f * 10 + c.to_digit(10).unwrap() as u64;
                scale *= 10.0;
            }
            part = part
                .checked_add((f as f64 * (unit as f64 / scale)) as u64)
                .ok_or_else(invalid)?;
        }
        total = total.checked_add(part).ok_or_else(invalid)?;
        if total > (1u64 << 63) - 1 + neg as u64 {
            return Err(invalid());
        }
    }
    if neg {
        Ok((total as i128).wrapping_neg() as i64)
    } else {
        Ok(total as i64)
    }
}

/// Go `time.Duration.String`.
fn format_duration(d: i64) -> String {
    let neg = d < 0;
    let mut u = d.unsigned_abs();
    let mut out = String::new();
    if u < SEC as u64 {
        if u == 0 {
            return "0s".into();
        }
        let (prec, unit) = if u < US as u64 {
            (0, "ns")
        } else if u < MS as u64 {
            (3, "µs")
        } else {
            (6, "ms")
        };
        out.push_str(&fmt_frac(u, prec));
        out.push_str(unit);
    } else {
        let mut secs_part = fmt_frac(u % (MIN as u64), 9);
        secs_part.push('s');
        u /= MIN as u64;
        if u > 0 {
            let mins = u % 60;
            u /= 60;
            secs_part = format!("{mins}m{secs_part}");
            if u > 0 {
                secs_part = format!("{u}h{secs_part}");
            }
        }
        out = secs_part;
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

/// Formats v / 10^prec trimming trailing zeros of the fraction (Go `fmtFrac`+`fmtInt`).
fn fmt_frac(v: u64, prec: u32) -> String {
    let div = 10u64.pow(prec);
    let int = v / div;
    let frac = v % div;
    if frac == 0 {
        return int.to_string();
    }
    let mut f = format!("{frac:0width$}", width = prec as usize);
    while f.ends_with('0') {
        f.pop();
    }
    format!("{int}.{f}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_matches_go() {
        let cases: &[(&str, i64)] = &[
            ("0", 0),
            ("5s", 5 * SEC),
            ("30s", 30 * SEC),
            ("1478s", 1478 * SEC),
            ("-5s", -5 * SEC),
            ("+5s", 5 * SEC),
            ("-0", 0),
            ("5.0s", 5 * SEC),
            ("5.6s", 5 * SEC + 600 * MS),
            ("5.s", 5 * SEC),
            (".5s", 500 * MS),
            ("1.004s", SEC + 4 * MS),
            ("10ns", 10),
            ("11us", 11 * US),
            ("12µs", 12 * US),
            ("13ms", 13 * MS),
            ("15m", 15 * MIN),
            ("16h", 16 * HOUR),
            ("3h30m", 3 * HOUR + 30 * MIN),
            ("10.5s4m", 4 * MIN + 10 * SEC + 500 * MS),
            ("-2m3.4s", -(2 * MIN + 3 * SEC + 400 * MS)),
            (
                "1h2m3s4ms5us6ns",
                HOUR + 2 * MIN + 3 * SEC + 4 * MS + 5 * US + 6,
            ),
            ("9223372036854775807ns", i64::MAX),
            ("-9223372036854775808ns", i64::MIN),
        ];
        for (s, want) in cases {
            assert_eq!(GoDuration::parse(s).unwrap().0, *want, "parse {s}");
        }
    }

    #[test]
    fn parse_errors_match_go() {
        for s in [
            "",
            "3",
            "-",
            "s",
            ".",
            "-.",
            ".s",
            "+.s",
            "1d",
            "9223372036854775808ns",
        ] {
            assert!(GoDuration::parse(s).is_err(), "expected error for {s:?}");
        }
        assert_eq!(
            GoDuration::parse("abc").unwrap_err(),
            "time: invalid duration \"abc\""
        );
        assert_eq!(
            GoDuration::parse("3").unwrap_err(),
            "time: missing unit in duration \"3\""
        );
        assert_eq!(
            GoDuration::parse("1d").unwrap_err(),
            "time: unknown unit \"d\" in duration \"1d\""
        );
    }

    #[test]
    fn string_matches_go() {
        let cases: &[(i64, &str)] = &[
            (0, "0s"),
            (1, "1ns"),
            (1100, "1.1µs"),
            (2200 * US, "2.2ms"),
            (3300 * MS, "3.3s"),
            (4 * MIN + 5 * SEC, "4m5s"),
            (4 * MIN + 5001 * MS, "4m5.001s"),
            (5 * HOUR + 6 * MIN + 7001 * MS, "5h6m7.001s"),
            (8 * MIN + 1, "8m0.000000001s"),
            (MIN, "1m0s"),
            (HOUR, "1h0m0s"),
            (30 * SEC, "30s"),
            (-SEC, "-1s"),
            (i64::MAX, "2562047h47m16.854775807s"),
            (i64::MIN, "-2562047h47m16.854775808s"),
        ];
        for (d, want) in cases {
            assert_eq!(GoDuration(*d).to_string(), *want);
        }
    }
}
