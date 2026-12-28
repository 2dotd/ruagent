//! Port of `pkg/tools/builtin/scheduler/store.go`: the in-memory schedule
//! table with deduped, retrying fire claims.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ruagent_config::GoDuration;
use ruagent_core::tools::ToolRuntime;
use ruagent_core::Result;

use super::schedule::{parse_when, rfc3339};

/// Go `recallRetryDelay`.
pub(crate) const RECALL_RETRY_DELAY: Duration = Duration::from_secs(60);

/// Go `Schedule`. Not a wire type: nothing in Go marshals it (the tools only
/// ever render [`format_created`]/[`format_list`] text), so it carries no
/// serde derives — `Interval` is Go `json:"-"` either way.
#[derive(Clone, Debug)]
pub struct Schedule {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub spec: String,
    pub interval: GoDuration,
    pub next_fire: DateTime<Utc>,
}

impl Schedule {
    /// Go `(*Schedule).Recurring`.
    pub fn recurring(&self) -> bool {
        self.interval.nanos() > 0
    }
}

/// Go `scheduled`: a schedule plus the runtime that created it, which its
/// reminders are recalled to. `None` mirrors Go's nil `tools.Runtime` (only
/// the store tests construct one).
#[derive(Clone)]
pub struct Scheduled {
    pub schedule: Schedule,
    pub rt: Option<Arc<dyn ToolRuntime>>,
}

#[derive(Default)]
struct StoreInner {
    seq: i64,
    by_id: HashMap<String, Scheduled>,
    in_flight: HashMap<String, DateTime<Utc>>,
    retry_due: HashMap<String, DateTime<Utc>>,
}

/// Go `store`.
#[derive(Default)]
pub struct Store {
    inner: Mutex<StoreInner>,
}

impl Store {
    /// Go `newStore`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Go `(*store).add`.
    pub fn add(
        &self,
        name: &str,
        prompt: &str,
        when: &str,
        now: DateTime<Utc>,
        rt: Option<Arc<dyn ToolRuntime>>,
    ) -> Result<Schedule> {
        let (next, interval) = parse_when(when, now)?;

        let mut g = self.inner.lock().unwrap();
        g.seq += 1;
        let schedule = Schedule {
            id: format!("sched-{}", g.seq),
            name: name.to_string(),
            prompt: prompt.to_string(),
            spec: when.trim().to_string(),
            interval,
            next_fire: next,
        };
        g.by_id.insert(
            schedule.id.clone(),
            Scheduled {
                schedule: schedule.clone(),
                rt,
            },
        );
        Ok(schedule)
    }

    /// Go `(*store).list`, sorted by next fire then id.
    pub fn list(&self) -> Vec<Schedule> {
        let g = self.inner.lock().unwrap();
        let mut out: Vec<Schedule> = g.by_id.values().map(|sc| sc.schedule.clone()).collect();
        sort_schedules(&mut out);
        out
    }

    /// Go `(*store).cancel`.
    pub fn cancel(&self, id: &str) -> bool {
        let mut g = self.inner.lock().unwrap();
        if !g.by_id.contains_key(id) {
            return false;
        }
        g.by_id.remove(id);
        g.in_flight.remove(id);
        g.retry_due.remove(id);
        true
    }

    /// Go `(*store).claimDue`: schedules due at `now` that are not already
    /// being recalled, marked in flight at their logical due time.
    pub fn claim_due(&self, now: DateTime<Utc>) -> Vec<Scheduled> {
        let mut g = self.inner.lock().unwrap();
        let mut due: Vec<Scheduled> = Vec::new();
        // Collected first: `by_id` is borrowed for the whole scan.
        let mut mark: Vec<(String, DateTime<Utc>)> = Vec::new();
        for (id, sc) in g.by_id.iter() {
            if sc.schedule.next_fire > now {
                continue;
            }
            if g.in_flight.contains_key(id) {
                continue;
            }
            due.push(sc.clone());
            let logical_due = g
                .retry_due
                .get(id)
                .copied()
                .unwrap_or(sc.schedule.next_fire);
            mark.push((id.clone(), logical_due));
        }
        for (id, logical_due) in mark {
            g.in_flight.insert(id, logical_due);
        }
        due.sort_by(|a, b| compare_schedules(&a.schedule, &b.schedule));
        due
    }

    /// Go `(*store).finishFire`.
    pub fn finish_fire(&self, id: &str, now: DateTime<Utc>, success: bool) {
        let mut g = self.inner.lock().unwrap();
        let Some(due) = g.in_flight.remove(id) else {
            return;
        };
        if !g.by_id.contains_key(id) {
            return;
        }
        if !success {
            g.retry_due.insert(id.to_string(), due);
            if let Some(sc) = g.by_id.get_mut(id) {
                sc.schedule.next_fire =
                    now + chrono::Duration::from_std(RECALL_RETRY_DELAY).unwrap();
            }
            return;
        }
        g.retry_due.remove(id);
        if !g.by_id.get(id).is_some_and(|sc| sc.schedule.recurring()) {
            g.by_id.remove(id);
            return;
        }

        let Some(interval) = g
            .by_id
            .get(id)
            .and_then(|sc| chrono::Duration::from_std(sc.schedule.interval.to_std()).ok())
        else {
            return;
        };
        let mut next = due + interval;
        while next <= now {
            next += interval;
        }
        if let Some(sc) = g.by_id.get_mut(id) {
            sc.schedule.next_fire = next;
        }
    }

    /// Go `(*store).untilNext`: how long until the next fire, or `None` when
    /// nothing is scheduled (or everything is in flight).
    pub fn until_next(&self, now: DateTime<Utc>) -> Option<Duration> {
        let g = self.inner.lock().unwrap();
        let mut soonest: Option<DateTime<Utc>> = None;
        for (id, sc) in g.by_id.iter() {
            if g.in_flight.contains_key(id) {
                continue;
            }
            if soonest.is_none_or(|cur| sc.schedule.next_fire < cur) {
                soonest = Some(sc.schedule.next_fire);
            }
        }
        let soonest = soonest?;
        Some(
            soonest
                .signed_duration_since(now)
                .to_std()
                .unwrap_or(Duration::ZERO),
        )
    }
}

/// Go `sortSchedules`.
fn sort_schedules(list: &mut [Schedule]) {
    list.sort_by(compare_schedules);
}

/// Go `compareSchedules`: next fire first, id as the tie-break.
fn compare_schedules(a: &Schedule, b: &Schedule) -> std::cmp::Ordering {
    a.next_fire.cmp(&b.next_fire).then_with(|| a.id.cmp(&b.id))
}

/// Go `formatCreated`.
pub(crate) fn format_created(sc: &Schedule) -> String {
    let mut s = format!(
        "Scheduled {}: next fire at {}",
        label(sc),
        rfc3339(sc.next_fire)
    );
    if sc.recurring() {
        s.push_str(&format!(", then every {}", sc.interval));
    }
    s.push('.');
    s
}

/// Go `formatList`.
pub(crate) fn format_list(list: &[Schedule]) -> String {
    if list.is_empty() {
        return "No active schedules.".to_string();
    }
    let mut s = format!("{} active schedule(s):\n", list.len());
    for sc in list {
        let recurring = if sc.recurring() {
            format!("every {}", sc.interval)
        } else {
            "one-shot".to_string()
        };
        s.push_str(&format!(
            "- {} [{}] next: {} ({})\n    {}\n",
            label(sc),
            sc.spec,
            rfc3339(sc.next_fire),
            recurring,
            sc.prompt
        ));
    }
    s
}

/// Go `formatFire`.
pub(crate) fn format_fire(sc: &Schedule) -> String {
    format!("⏰ Scheduled task {} is due:\n{}", label(sc), sc.prompt)
}

/// Go `label`.
fn label(sc: &Schedule) -> String {
    if !sc.name.is_empty() {
        return format!("{} ({})", quote(&sc.name), sc.id);
    }
    sc.id.clone()
}

/// Go `%q`.
fn quote(s: &str) -> String {
    format!("{s:?}")
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
