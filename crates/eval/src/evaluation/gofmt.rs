//! Go formatting helpers the JSON/report output depends on: `time.Time`
//! (RFC 3339 with minimal fractional digits), `time.Duration` JSON (int64
//! nanoseconds), `Duration.Round` and `Duration.String`.

use chrono::{DateTime, TimeZone, Utc};
use ruagent_config::GoDuration;
use serde::{Deserialize, Deserializer, Serializer};

/// Go `time.Time{}`.
pub fn zero_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(1, 1, 1, 0, 0, 0).unwrap()
}

/// Go `time.Time.MarshalJSON` (RFC3339Nano, trailing zeros trimmed).
pub fn format_time(t: &DateTime<Utc>) -> String {
    let mut out = t.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = t.timestamp_subsec_nanos();
    if nanos > 0 {
        let frac = format!("{nanos:09}");
        out.push('.');
        out.push_str(frac.trim_end_matches('0'));
    }
    out.push('Z');
    out
}

pub(crate) mod time_serde {
    use super::*;

    pub fn serialize<S: Serializer>(t: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format_time(t))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Utc>, D::Error> {
        let s = String::deserialize(d)?;
        DateTime::parse_from_rfc3339(&s)
            .map(|t| t.with_timezone(&Utc))
            .map_err(serde::de::Error::custom)
    }
}

/// Go `time.Duration` JSON: integer nanoseconds.
pub(crate) mod duration_nanos {
    use std::time::Duration;

    use super::*;

    pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_i64(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let n = i64::deserialize(d)?;
        Ok(Duration::from_nanos(n.max(0) as u64))
    }
}

/// Go `Duration.Round(m)`: halfway values round away from zero.
pub fn round_duration(d: std::time::Duration, m: std::time::Duration) -> std::time::Duration {
    let (d, m) = (d.as_nanos(), m.as_nanos());
    if m == 0 {
        return std::time::Duration::from_nanos(d as u64);
    }
    let r = d % m;
    let rounded = if r + r < m { d - r } else { d + (m - r) };
    std::time::Duration::from_nanos(u64::try_from(rounded).unwrap_or(u64::MAX))
}

/// Go `Duration.String`.
pub fn duration_string(d: std::time::Duration) -> String {
    GoDuration::from_std(d).to_string()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn time_format_trims_fraction_like_go() {
        let t = Utc.with_ymd_and_hms(2024, 1, 15, 10, 30, 0).unwrap();
        assert_eq!(format_time(&t), "2024-01-15T10:30:00Z");
        let t = t + chrono::Duration::milliseconds(120);
        assert_eq!(format_time(&t), "2024-01-15T10:30:00.12Z");
        assert_eq!(format_time(&zero_time()), "0001-01-01T00:00:00Z");
    }

    #[test]
    fn round_and_string_match_go() {
        let s = Duration::from_secs(1);
        assert_eq!(round_duration(Duration::from_millis(1499), s), s);
        assert_eq!(round_duration(Duration::from_millis(1500), s), 2 * s);
        assert_eq!(duration_string(Duration::from_secs(42)), "42s");
        assert_eq!(duration_string(Duration::from_secs(120)), "2m0s");
        assert_eq!(duration_string(Duration::ZERO), "0s");
    }
}
