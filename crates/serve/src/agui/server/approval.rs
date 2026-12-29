//! Server-coupled half of Go `pkg/agui/approval.go`: parked runs and the
//! registry that owns them while an AG-UI client resolves an interrupt.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::join_all;

use crate::agui::approval::{bad_resume, PendingApproval, ResumeError};
use crate::agui::elicitation::{Elicitations, PendingElicitation};
use crate::agui::events::Interrupt;
use crate::agui::input::ResumeEntry;
use crate::agui::translator::PausedCalls;

/// The operations the approval registry needs from the server-owned live run.
///
/// Go keeps these operations directly on `liveRun`/`parkedRun`. The trait
/// keeps the registry in its own leaf module while the core server owns the
/// concrete run and its event receiver.
#[async_trait]
pub trait ParkedRunControl: Send + Sync + 'static {
    /// Go `parkedRun.cancelAndDrain`: cancel, drain every remaining runtime
    /// event into `pending_calls`, end queued elicitations, then release the
    /// thread and shutdown slot.
    async fn cancel_and_drain(
        &self,
        pending_calls: Arc<Mutex<PausedCalls>>,
        elicitations: Arc<Elicitations>,
    );
}

/// Go `parkedRun`: a run paused on a tool approval, elicitations, or both.
pub struct ParkedRun<R> {
    pub live_run: Arc<R>,
    pub thread_id: String,
    pub approval: Option<PendingApproval>,
    pub elicitations: Vec<Arc<PendingElicitation>>,
    /// The queue belongs to the live run. Keeping it here lets resume checks
    /// observe retirements that arrive while the run is parked.
    pub elicitation_queue: Arc<Elicitations>,
    /// Calls with no result yet. Draining an expired run may fill their
    /// result, so expired entries retain this same allocation.
    pub pending_calls: Arc<Mutex<PausedCalls>>,
    pub expires_at: DateTime<Utc>,
}

impl<R> ParkedRun<R> {
    /// Go `parkedRun.interruptIDs`.
    pub fn interrupt_ids(&self) -> Vec<String> {
        let mut ids =
            Vec::with_capacity(self.elicitations.len() + usize::from(self.approval.is_some()));
        if let Some(approval) = &self.approval {
            ids.push(approval.interrupt_id.clone());
        }
        ids.extend(self.elicitations.iter().map(|e| e.interrupt_id.clone()));
        ids
    }

    /// Go `parkedRun.interrupts`.
    pub fn interrupts(&self) -> Vec<Interrupt> {
        let mut out =
            Vec::with_capacity(self.elicitations.len() + usize::from(self.approval.is_some()));
        if let Some(approval) = &self.approval {
            out.push(approval.interrupt(&self.expires_at));
        }
        out.extend(
            self.elicitations
                .iter()
                .map(|e| e.interrupt(&self.expires_at)),
        );
        out
    }

    /// Go `parkedRun.elicitation`.
    pub fn elicitation(&self, interrupt_id: &str) -> Option<&Arc<PendingElicitation>> {
        self.elicitations
            .iter()
            .find(|e| e.interrupt_id == interrupt_id)
    }
}

impl<R: ParkedRunControl> ParkedRun<R> {
    /// Go `parkedRun.cancelAndDrain`.
    pub async fn cancel_and_drain(&self) {
        self.live_run
            .cancel_and_drain(
                Arc::clone(&self.pending_calls),
                Arc::clone(&self.elicitation_queue),
            )
            .await;
    }
}

/// Go `expiredInterrupt`: interrupt IDs retained after TTL eviction so a late
/// resume gets an expiry error and a cancellation can abandon the calls.
#[allow(dead_code)]
#[derive(Clone)]
struct ExpiredInterrupt {
    ids: Vec<String>,
    until: DateTime<Utc>,
    pending: Arc<Mutex<PausedCalls>>,
}

struct Registry<R> {
    runs: HashMap<String, Arc<ParkedRun<R>>>,
    expired: HashMap<String, ExpiredInterrupt>,
    closed: bool,
}

impl<R> Default for Registry<R> {
    fn default() -> Self {
        Self {
            runs: HashMap::new(),
            expired: HashMap::new(),
            closed: false,
        }
    }
}

/// Go `approvals`: parked runs keyed by thread ID. A thread has at most one
/// parked run and every interrupt of that run must be addressed together.
#[allow(dead_code)]
pub struct Approvals<R> {
    /// Raises tool approval interrupts when true.
    pub enabled: bool,
    /// Raises elicitation interrupts when true.
    pub elicitation: bool,
    pub ttl: Duration,
    pub hold: Duration,
    inner: Mutex<Registry<R>>,
}

#[allow(dead_code)]
impl<R> Approvals<R> {
    /// Go `newApprovals`.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            elicitation: false,
            ttl: crate::agui::approval::DEFAULT_APPROVAL_TTL,
            hold: crate::agui::approval::DEFAULT_INTERRUPT_HOLD,
            inner: Mutex::new(Registry::default()),
        }
    }

    /// Go `approvals.interrupting`.
    pub fn interrupting(&self) -> bool {
        self.enabled || self.elicitation
    }

    /// Go `approvals.newParkedRun`.
    pub fn new_parked_run(
        &self,
        live_run: Arc<R>,
        thread_id: impl Into<String>,
        approval: Option<PendingApproval>,
        asked: Vec<Arc<PendingElicitation>>,
        elicitation_queue: Arc<Elicitations>,
        pending: PausedCalls,
    ) -> Arc<ParkedRun<R>> {
        Arc::new(ParkedRun {
            live_run,
            thread_id: thread_id.into(),
            approval,
            elicitations: asked,
            elicitation_queue,
            pending_calls: Arc::new(Mutex::new(pending)),
            expires_at: add_duration(Utc::now(), self.ttl),
        })
    }

    /// Go `approvals.park`: stores a run unless shutdown has begun.
    pub fn park(&self, run: Arc<ParkedRun<R>>) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            return false;
        }
        inner.expired.remove(&run.thread_id);
        inner.runs.insert(run.thread_id.clone(), run);
        true
    }

    /// Go `approvals.pending`.
    pub fn pending(&self, thread_id: &str) -> Option<Arc<ParkedRun<R>>> {
        self.inner.lock().unwrap().runs.get(thread_id).cloned()
    }

    /// Go `approvals.expiredID`.
    pub fn expired_id(&self, thread_id: &str, interrupt_id: &str) -> bool {
        self.inner
            .lock()
            .unwrap()
            .expired
            .get(thread_id)
            .is_some_and(|e| e.ids.iter().any(|id| id == interrupt_id))
    }

    /// Go `approvals.abandonedOf`: returns calls left unanswered by an
    /// expired interrupt and interrupt IDs this process does not know.
    pub fn abandoned_of(
        &self,
        thread_id: &str,
        entries: &[ResumeEntry],
    ) -> (PausedCalls, Vec<String>) {
        let inner = self.inner.lock().unwrap();
        let expired = inner.expired.get(thread_id);
        let mut pending = PausedCalls::default();
        let mut unknown = Vec::new();
        for entry in entries {
            if let Some(e) = expired.filter(|e| e.ids.iter().any(|id| id == &entry.interrupt_id)) {
                pending = e.pending.lock().unwrap().clone();
            } else {
                unknown.push(entry.interrupt_id.clone());
            }
        }
        (pending, unknown)
    }

    /// Go `approvals.dropAbandoned`.
    pub fn drop_abandoned(&self, thread_id: &str, entries: &[ResumeEntry]) {
        let mut inner = self.inner.lock().unwrap();
        let should_drop = inner.expired.get(thread_id).is_some_and(|e| {
            entries
                .iter()
                .any(|entry| e.ids.iter().any(|id| id == &entry.interrupt_id))
        });
        if should_drop {
            inner.expired.remove(thread_id);
        }
    }

    /// Go `approvals.take`: removes `run` if it is still current and not
    /// expired. Returns `(taken, expired)`.
    pub fn take(&self, run: &Arc<ParkedRun<R>>, now: DateTime<Utc>) -> (bool, bool) {
        let mut inner = self.inner.lock().unwrap();
        if !is_current(&inner, run) {
            return (false, false);
        }
        if now > run.expires_at {
            expire_locked(&mut inner, run, now, self.ttl);
            return (false, true);
        }
        inner.runs.remove(&run.thread_id);
        (true, false)
    }

    /// Go `approvals.expireDue`.
    pub fn expire_due(&self, run: &Arc<ParkedRun<R>>, now: DateTime<Utc>) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if !is_current(&inner, run) || now <= run.expires_at {
            return false;
        }
        expire_locked(&mut inner, run, now, self.ttl);
        true
    }

    /// Test/server shutdown seam matching Go's unexported `closed` field.
    pub fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().closed
    }
}

#[allow(dead_code)]
impl<R: ParkedRunControl> Approvals<R> {
    /// Go `approvals.evictExpired`: expires all due runs, then drains them
    /// concurrently so one slow run cannot hold another thread.
    pub async fn evict_expired(&self, now: DateTime<Utc>) {
        let evicted = {
            let mut inner = self.inner.lock().unwrap();
            inner.expired.retain(|_, e| now <= e.until);
            let due: Vec<_> = inner
                .runs
                .values()
                .filter(|run| now > run.expires_at)
                .cloned()
                .collect();
            for run in &due {
                expire_locked(&mut inner, run, now, self.ttl);
            }
            due
        };
        join_all(evicted.iter().map(|run| run.cancel_and_drain())).await;
    }

    /// Go `approvals.shutdown`: refuses future parking, removes every parked
    /// run, and drains the removed runs concurrently.
    pub async fn shutdown(&self) {
        let runs = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            std::mem::take(&mut inner.runs)
                .into_values()
                .collect::<Vec<_>>()
        };
        join_all(runs.iter().map(|run| run.cancel_and_drain())).await;
    }

    /// Go `approvals.janitor`: evicts once per interval until cancellation.
    pub async fn janitor(&self, cancel: tokio_util::sync::CancellationToken) {
        let mut ticker = tokio::time::interval(crate::agui::approval::APPROVAL_JANITOR_INTERVAL);
        // `time.Ticker` waits one interval before its first tick.
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = ticker.tick() => self.evict_expired(Utc::now()).await,
            }
        }
    }
}

/// Go `checkResume`: validates every resume entry without changing the run.
pub fn check_resume<R>(run: &ParkedRun<R>, entries: &[ResumeEntry]) -> Result<(), ResumeError> {
    let mut unknown = Vec::new();
    let mut answered = HashSet::with_capacity(entries.len());
    for entry in entries {
        let result = if run
            .approval
            .as_ref()
            .is_some_and(|approval| approval.interrupt_id == entry.interrupt_id)
        {
            run.approval.as_ref().expect("checked above").check(entry)
        } else if let Some(elicitation) = run.elicitation(&entry.interrupt_id) {
            if entry.cancelled {
                Ok(())
            } else if run.elicitation_queue.is_retired(elicitation) {
                Err(crate::agui::approval::not_answerable(&entry.interrupt_id))
            } else {
                elicitation.check(entry.elicitation.as_ref())
            }
        } else {
            unknown.push(entry.interrupt_id.clone());
            continue;
        };
        result?;
        answered.insert(entry.interrupt_id.clone());
    }
    if let Some(id) = unknown.first() {
        return Err(bad_resume(format!(
            "resume: unknown interruptId {id:?} for this threadId"
        )));
    }
    for id in run.interrupt_ids() {
        if !answered.contains(&id) {
            return Err(bad_resume(format!(
                "resume: interrupt {id} is not addressed"
            )));
        }
    }
    Ok(())
}

fn is_current<R>(inner: &Registry<R>, run: &Arc<ParkedRun<R>>) -> bool {
    inner
        .runs
        .get(&run.thread_id)
        .is_some_and(|current| Arc::ptr_eq(current, run))
}

fn expire_locked<R>(
    inner: &mut Registry<R>,
    run: &Arc<ParkedRun<R>>,
    now: DateTime<Utc>,
    ttl: Duration,
) {
    inner.runs.remove(&run.thread_id);
    inner.expired.insert(
        run.thread_id.clone(),
        ExpiredInterrupt {
            ids: run.interrupt_ids(),
            until: add_duration(now, ttl),
            pending: Arc::clone(&run.pending_calls),
        },
    );
}

fn add_duration(time: DateTime<Utc>, duration: Duration) -> DateTime<Utc> {
    time + chrono::Duration::from_std(duration).expect("approval durations fit chrono")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::agui::elicitation::{ElicitationAnswer, ElicitationRequest, ELICITATION_MODE_FORM};

    struct TestRun {
        canceled: Arc<AtomicUsize>,
        drain_gate: Option<Arc<tokio::sync::Semaphore>>,
    }

    #[async_trait]
    impl ParkedRunControl for TestRun {
        async fn cancel_and_drain(
            &self,
            _pending_calls: Arc<Mutex<PausedCalls>>,
            elicitations: Arc<Elicitations>,
        ) {
            self.canceled.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = &self.drain_gate {
                gate.acquire()
                    .await
                    .expect("test gate remains open")
                    .forget();
            }
            elicitations.close();
        }
    }

    fn approval(id: &str) -> PendingApproval {
        PendingApproval {
            interrupt_id: id.into(),
            call: ruagent_core::tools::ToolCall::default(),
            tool_call_id: "call-1".into(),
            grant: String::new(),
        }
    }

    fn entry(id: &str) -> ResumeEntry {
        ResumeEntry {
            interrupt_id: id.into(),
            cancelled: true,
            decision: String::new(),
            reason: String::new(),
            grant: None,
            elicitation: None,
        }
    }

    fn parked(
        approvals: &Approvals<TestRun>,
        thread: &str,
        interrupt: &str,
        canceled: Arc<AtomicUsize>,
        gate: Option<Arc<tokio::sync::Semaphore>>,
    ) -> Arc<ParkedRun<TestRun>> {
        approvals.new_parked_run(
            Arc::new(TestRun {
                canceled,
                drain_gate: gate,
            }),
            thread,
            Some(approval(interrupt)),
            Vec::new(),
            Arc::new(Elicitations::new()),
            PausedCalls::default(),
        )
    }

    #[tokio::test]
    async fn approval_eviction_drains_runs_independently() {
        let approvals = Arc::new(Approvals::new(true));
        let canceled = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        for thread in ["thread-1", "thread-2"] {
            let run = parked(
                &approvals,
                thread,
                &format!("interrupt-{thread}"),
                Arc::clone(&canceled),
                Some(Arc::clone(&gate)),
            );
            assert!(approvals.park(run.clone()));
            // Make the run due without reaching into the registry.
            assert!(approvals.expire_due(&run, run.expires_at + chrono::Duration::seconds(1)));
            // Repark to exercise `evict_expired`; parking clears the old
            // expiry record, matching Go.
            assert!(approvals.park(run));
        }
        let a = Arc::clone(&approvals);
        let evict = tokio::spawn(async move {
            a.evict_expired(Utc::now() + chrono::Duration::hours(2))
                .await;
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while canceled.load(Ordering::SeqCst) != 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a slow drain did not keep the other run from cancellation");
        gate.add_permits(2);
        tokio::time::timeout(Duration::from_secs(5), evict)
            .await
            .expect("eviction returns")
            .unwrap();
    }

    #[tokio::test]
    async fn approval_shutdown_refuses_future_parking_and_drains() {
        let mut approvals = Approvals::new(true);
        approvals.ttl = Duration::from_secs(1);
        let canceled = Arc::new(AtomicUsize::new(0));
        assert!(approvals.park(parked(
            &approvals,
            "thread-1",
            "interrupt-1",
            Arc::clone(&canceled),
            None,
        )));
        approvals.shutdown().await;
        assert!(approvals.is_closed());
        assert_eq!(canceled.load(Ordering::SeqCst), 1);
        assert!(!approvals.park(parked(
            &approvals,
            "thread-2",
            "interrupt-2",
            canceled,
            None,
        )));
    }

    #[test]
    fn approval_registry_keys_runs_by_thread_and_take_checks_identity() {
        let approvals = Approvals::new(true);
        let canceled = Arc::new(AtomicUsize::new(0));
        let first = parked(
            &approvals,
            "thread-a",
            "interrupt-a",
            Arc::clone(&canceled),
            None,
        );
        let second = parked(&approvals, "thread-b", "interrupt-b", canceled, None);
        assert!(approvals.park(Arc::clone(&first)));
        assert!(approvals.park(Arc::clone(&second)));
        assert_eq!(
            approvals.pending("thread-a").unwrap().interrupt_ids(),
            ["interrupt-a"]
        );
        assert_eq!(
            approvals.pending("thread-b").unwrap().interrupt_ids(),
            ["interrupt-b"]
        );
        let replacement = approvals.new_parked_run(
            Arc::clone(&first.live_run),
            "thread-a",
            Some(approval("interrupt-replacement")),
            Vec::new(),
            Arc::new(Elicitations::new()),
            PausedCalls::default(),
        );
        assert_eq!(approvals.take(&replacement, Utc::now()), (false, false));
        assert_eq!(approvals.take(&first, Utc::now()), (true, false));
        assert!(approvals.pending("thread-a").is_none());
        assert!(approvals.pending("thread-b").is_some());
    }

    #[test]
    fn approval_expiry_retains_interrupt_until_abandoned() {
        let approvals = Approvals::new(true);
        let run = parked(
            &approvals,
            "thread-1",
            "interrupt-1",
            Arc::new(AtomicUsize::new(0)),
            None,
        );
        assert!(approvals.park(Arc::clone(&run)));
        let after = run.expires_at + chrono::Duration::seconds(1);
        assert_eq!(approvals.take(&run, after), (false, true));
        assert!(approvals.expired_id("thread-1", "interrupt-1"));
        let (pending, unknown) = approvals.abandoned_of(
            "thread-1",
            &[entry("interrupt-1"), entry("interrupt-unknown")],
        );
        assert!(pending.pending.is_empty());
        assert_eq!(unknown, ["interrupt-unknown"]);
        approvals.drop_abandoned("thread-1", &[entry("interrupt-1")]);
        assert!(!approvals.expired_id("thread-1", "interrupt-1"));
    }

    #[test]
    fn check_resume_requires_every_interrupt_and_rejects_unknown_ids() {
        let approvals = Approvals::new(true);
        let queue = Arc::new(Elicitations::new());
        let elicitation = Arc::new(PendingElicitation {
            interrupt_id: "input-1".into(),
            request: ElicitationRequest {
                elicitation_id: "elicitation-1".into(),
                ..Default::default()
            },
            mode: ELICITATION_MODE_FORM.into(),
            form: None,
        });
        let run = approvals.new_parked_run(
            Arc::new(TestRun {
                canceled: Arc::new(AtomicUsize::new(0)),
                drain_gate: None,
            }),
            "thread-1",
            Some(approval("approval-1")),
            vec![Arc::clone(&elicitation)],
            Arc::clone(&queue),
            PausedCalls::default(),
        );
        let missing = check_resume(&run, &[entry("approval-1")]).unwrap_err();
        assert!(missing.message.contains("input-1 is not addressed"));
        let unknown = check_resume(&run, &[entry("approval-1"), entry("nope")]).unwrap_err();
        assert!(unknown.message.contains("unknown interruptId"));
        let mut answer = entry("input-1");
        answer.cancelled = false;
        answer.elicitation = Some(ElicitationAnswer {
            action: "decline".into(),
            content: None,
        });
        assert!(check_resume(&run, &[entry("approval-1"), answer.clone()]).is_ok());
        assert!(queue.add(Arc::clone(&elicitation)));
        queue.retire("elicitation-1");
        let err = check_resume(&run, &[entry("approval-1"), answer]).unwrap_err();
        assert!(err.message.contains("can no longer be answered"));
        // Cancellation remains valid after retirement.
        assert!(check_resume(&run, &[entry("approval-1"), entry("input-1")]).is_ok());
    }
}
