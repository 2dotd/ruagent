//! Port of `pkg/tools/builtin/scheduler/schedule.go`: the `when` spec parser
//! shared by `create_schedule`.

use std::time::Duration;

use chrono::{DateTime, Utc};
use ruagent_config::GoDuration;
use ruagent_core::{Error, Result};

/// Go `minRecurringInterval`.
pub(crate) const MIN_RECURRING_INTERVAL: Duration = Duration::from_secs(60);

/// Go `presets`. Lookup is case-insensitive after trimming.
const PRESETS: [(&str, Duration); 4] = [
    ("minutely", Duration::from_secs(60)),
    ("hourly", Duration::from_secs(60 * 60)),
    ("daily", Duration::from_secs(24 * 60 * 60)),
    ("weekly", Duration::from_secs(7 * 24 * 60 * 60)),
];

/// Go `parseWhen`: returns the first fire time and the recurring interval
/// (zero for one-shot schedules).
///
/// Deviation: the parsed time is normalised to UTC. Go keeps the location the
/// RFC3339 input carried and formats it back with its own offset; every test
/// and every config in the repo uses `Z`, so the rendered text matches.
pub fn parse_when(when: &str, now: DateTime<Utc>) -> Result<(DateTime<Utc>, GoDuration)> {
    let s = when.trim();
    if s.is_empty() {
        return Err(Error::Other(anyhow::anyhow!("empty schedule spec")));
    }

    if let Some((_, d)) = PRESETS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(s))
    {
        let d = GoDuration::from_std(*d);
        return Ok((add(now, d), d));
    }

    if has_prefix_fold(s, "in:") {
        let d = parse_duration(s["in:".len()..].trim(), "delay", when)?;
        if d.to_std().is_zero() {
            return Err(Error::Other(anyhow::anyhow!(
                "delay must be positive in {}",
                quote(when)
            )));
        }
        return Ok((add(now, d), GoDuration::ZERO));
    }

    if has_prefix_fold(s, "every:") {
        let d = parse_duration(s["every:".len()..].trim(), "interval", when)?;
        if d.to_std().is_zero() {
            return Err(Error::Other(anyhow::anyhow!(
                "interval must be positive in {}",
                quote(when)
            )));
        }
        if d.to_std() < MIN_RECURRING_INTERVAL {
            return Err(Error::Other(anyhow::anyhow!(
                "recurring interval must be at least {} in {}",
                GoDuration::from_std(MIN_RECURRING_INTERVAL),
                quote(when)
            )));
        }
        return Ok((add(now, d), d));
    }

    if has_prefix_fold(s, "at:") {
        let raw = s["at:".len()..].trim();
        let ts = chrono::DateTime::parse_from_rfc3339(raw).map_err(|e| {
            Error::Other(anyhow::anyhow!(
                "invalid RFC3339 time in {}: {}",
                quote(when),
                e
            ))
        })?;
        let ts = ts.with_timezone(&Utc);
        if ts <= now {
            return Err(Error::Other(anyhow::anyhow!(
                "scheduled time {} is not in the future",
                rfc3339(ts)
            )));
        }
        return Ok((ts, GoDuration::ZERO));
    }

    Err(Error::Other(anyhow::anyhow!(
        "unrecognized schedule {}: use in:<dur>, at:<RFC3339>, every:<dur>, or minutely/hourly/daily/weekly",
        quote(when)
    )))
}

/// Go `time.ParseDuration` wrapped by the caller's `invalid <what> in %q: %w`.
fn parse_duration(value: &str, what: &str, when: &str) -> Result<GoDuration> {
    GoDuration::parse(value)
        .map_err(|e| Error::Other(anyhow::anyhow!("invalid {what} in {}: {e}", quote(when))))
}

fn add(now: DateTime<Utc>, d: GoDuration) -> DateTime<Utc> {
    now + chrono::Duration::from_std(d.to_std()).unwrap()
}

/// Go `hasPrefixFold`. Byte-slice comparison, so multi-byte runes never split.
fn has_prefix_fold(s: &str, prefix: &str) -> bool {
    let head: String = s.chars().take(prefix.chars().count()).collect();
    head.eq_ignore_ascii_case(prefix)
}

/// Go `%q`.
fn quote(s: &str) -> String {
    format!("{s:?}")
}

/// Go `time.Time.Format(time.RFC3339)` in UTC.
pub(crate) fn rfc3339(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Go `time.Parse` inverse of [`rfc3339`], used by the store's callers.
#[allow(dead_code)]
pub(crate) fn parse_rfc3339(s: &str) -> Option<DateTime<Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

#[cfg(test)]
#[path = "schedule_tests.rs"]
mod tests;
