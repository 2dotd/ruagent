//! Port of `eventlog_test.go` (synctest → current-thread runtime + yields).

use std::sync::{Arc, Mutex};

use super::*;

type Log = Arc<EventLog<&'static str>>;
type Got = Arc<Mutex<Vec<SeqEvent<&'static str>>>>;

async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

struct Sub {
    ctx: Context,
    got: Got,
    task: tokio::task::JoinHandle<()>,
}

impl Sub {
    fn events(&self) -> Vec<SeqEvent<&'static str>> {
        self.got.lock().unwrap().clone()
    }
    async fn stop(self) {
        self.ctx.cancel.cancel();
        self.task.await.unwrap();
    }
}

fn collect(log: &Log, since: Option<u64>) -> Sub {
    let ctx = Context::background().child();
    let got: Got = Arc::default();
    let (l, c, g) = (log.clone(), ctx.clone(), got.clone());
    let task = tokio::spawn(async move {
        l.stream(&c, since, |e| g.lock().unwrap().push(e)).await;
    });
    Sub { ctx, got, task }
}

fn is_gap(e: &SeqEvent<&str>) -> bool {
    e.event == LogItem::Gap
}

#[tokio::test]
async fn assigns_monotonic_sequence_numbers() {
    let log: Log = Arc::new(EventLog::new(16));
    let s = collect(&log, None);
    settle().await;
    for e in ["a", "b", "c"] {
        log.append(e);
    }
    settle().await;
    let seqs: Vec<u64> = s.events().iter().map(|e| e.seq).collect();
    assert_eq!(seqs, [1, 2, 3]);
    assert_eq!(log.last_seq(), 3);
    s.stop().await;
}

#[tokio::test]
async fn no_since_replays_buffer_then_tails() {
    let log: Log = Arc::new(EventLog::new(16));
    log.append("a");
    log.append("b");
    let s = collect(&log, None);
    settle().await;
    assert_eq!(s.events().len(), 2);
    log.append("c");
    settle().await;
    assert_eq!(s.events()[2].event, LogItem::Event("c"));
    s.stop().await;
}

#[tokio::test]
async fn since_replays_only_newer_events() {
    let log: Log = Arc::new(EventLog::new(16));
    for e in ["a", "b", "c"] {
        log.append(e);
    }
    let s = collect(&log, Some(2));
    settle().await;
    assert_eq!(s.events(), [SeqEvent { seq: 3, event: LogItem::Event("c") }]);
    s.stop().await;
}

#[tokio::test]
async fn gap_marker_when_resume_point_evicted() {
    let log: Log = Arc::new(EventLog::new(3));
    for e in ["a", "b", "c", "d", "e"] {
        log.append(e);
    }
    let s = collect(&log, Some(1));
    settle().await;
    let evs = s.events();
    assert!(is_gap(&evs[0]) && evs[0].seq == 0);
    assert_eq!(evs.len(), 4);
    assert_eq!(evs[3].seq, 5);
    s.stop().await;
}

#[tokio::test]
async fn no_gap_when_caught_up() {
    let log: Log = Arc::new(EventLog::new(8));
    log.append("a");
    log.append("b");
    let s = collect(&log, Some(2));
    settle().await;
    log.append("c");
    settle().await;
    let evs = s.events();
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].seq, 3);
    assert!(!evs.iter().any(is_gap));
    s.stop().await;
}

#[tokio::test]
async fn continuity_across_reattach() {
    let old: Log = Arc::new(EventLog::new(8));
    old.append("old-1");
    old.append("old-2");
    let cursor = old.last_seq();
    let new: Log = Arc::new(EventLog::new_at(8, cursor));
    let s = collect(&new, Some(cursor));
    settle().await;
    new.append("startup");
    settle().await;
    let evs = s.events();
    assert_eq!(evs.len(), 1, "resuming across a reattach must not need a reset");
    assert_eq!(evs[0].seq, 3);
    assert!(!is_gap(&evs[0]));
    s.stop().await;
}

#[tokio::test]
async fn cursor_above_last_seq_signals_reset() {
    let log: Log = Arc::new(EventLog::new(8));
    log.append("a");
    let s = collect(&log, Some(2));
    settle().await;
    assert_eq!(s.events().len(), 1);
    assert!(is_gap(&s.events()[0]));
    log.append("b");
    settle().await;
    assert_eq!(s.events()[1].seq, 2);
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn registration_is_gapless() {
    for _ in 0..50 {
        let log: Log = Arc::new(EventLog::new(64));
        log.append("seed");
        let l = log.clone();
        let racer = tokio::spawn(async move { l.append("racy") });
        let s = collect(&log, None);
        racer.await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let mut counts = [0; 3];
        for e in s.events() {
            counts[e.seq as usize] += 1;
        }
        s.stop().await;
        assert_eq!(counts[1..], [1, 1], "each event delivered exactly once");
    }
}

#[tokio::test]
async fn close_emits_terminal_event_then_ends_stream() {
    let log: Log = Arc::new(EventLog::new(8));
    let s = collect(&log, None);
    settle().await;
    assert_eq!(log.listener_count(), 1);
    log.close("agent exited");
    settle().await;
    assert!(s.task.is_finished(), "stream ends after close");
    let evs = s.events();
    let last = evs.last().unwrap();
    assert_eq!(last.event, LogItem::SessionExited { reason: "agent exited".into() });
    assert_eq!(last.seq, 1, "terminal event carries a sequence number");
    log.append("ignored");
    assert_eq!(log.last_seq(), 1);
}

#[tokio::test]
async fn late_subscriber_sees_terminal_event() {
    let log: Log = Arc::new(EventLog::new(8));
    log.append("a");
    log.close("done");
    let s = collect(&log, None);
    settle().await;
    let evs = s.events();
    assert_eq!(evs.len(), 2);
    assert!(matches!(evs[1].event, LogItem::SessionExited { .. }));
    s.stop().await;
}

#[tokio::test]
async fn slow_subscriber_is_dropped() {
    let log: Arc<EventLog<i32>> = Arc::new(EventLog::new(4));
    let ctx = Context::background().child();
    let (l, c) = (log.clone(), ctx.clone());
    let task = tokio::spawn(async move { l.stream(&c, None, |_| {}).await });
    settle().await;
    assert_eq!(log.listener_count(), 1);
    // The subscriber task cannot run while this task appends: it stalls.
    for i in 0..20 {
        log.append(i);
    }
    assert_eq!(log.listener_count(), 0, "slow listener dropped");
    settle().await;
    assert!(task.is_finished(), "dropped subscriber exits");
    ctx.cancel.cancel();
}

#[test]
fn control_events_serialize_like_go() {
    let gap: LogItem<serde_json::Value> = LogItem::Gap;
    assert_eq!(serde_json::to_string(&gap).unwrap(), r#"{"type":"gap"}"#);
    let ex: LogItem<serde_json::Value> = LogItem::SessionExited { reason: "bye".into() };
    assert_eq!(serde_json::to_string(&ex).unwrap(), r#"{"type":"session_exited","reason":"bye"}"#);
    let ex: LogItem<serde_json::Value> = LogItem::SessionExited { reason: String::new() };
    assert_eq!(serde_json::to_string(&ex).unwrap(), r#"{"type":"session_exited"}"#);
}
