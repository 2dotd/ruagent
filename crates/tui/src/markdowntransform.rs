//! Port of `pkg/markdowntransform` (`markdowntransform.go`, `display.go`).

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;

mod command;
pub use command::{configs_from_value, start, Config};

pub const REFRESH_INTERVAL: Duration = Duration::from_millis(50);
pub const STREAM_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
pub struct Input {
    pub markdown: String,
    pub message_type: String,
    pub is_streaming: bool,
    pub available_width: usize,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message_id: String,
}

pub type Transformer = Arc<dyn Fn(&Input) -> Result<String, String> + Send + Sync>;

#[derive(Debug, Default)]
struct SurfaceInner {
    want: Input,
    have: Input,
    output: String,
    version: u64,
    ready: bool,
    running: bool,
    started: Option<Instant>,
    queued: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Surface {
    inner: Arc<Mutex<SurfaceInner>>,
}

impl Surface {
    pub fn new() -> Self {
        Self::default()
    }
}

struct DisplayState {
    queue: VecDeque<Surface>,
    changed_tx: watch::Sender<u64>,
    changed_seq: u64,
    stopped: bool,
}

pub struct Display {
    transformers: Vec<Transformer>,
    stream_interval: Duration,
    state: Arc<Mutex<DisplayState>>,
    wake: Arc<Condvar>,
}

impl Display {
    pub fn new(transformers: Vec<Transformer>) -> Arc<Self> {
        let (changed_tx, _) = watch::channel(0u64);
        Arc::new(Self {
            transformers,
            stream_interval: STREAM_INTERVAL,
            state: Arc::new(Mutex::new(DisplayState {
                queue: VecDeque::new(),
                changed_tx,
                changed_seq: 0,
                stopped: false,
            })),
            wake: Arc::new(Condvar::new()),
        })
    }

    pub fn start(self: &Arc<Self>) {
        let this = Arc::clone(self);
        std::thread::spawn(move || this.run());
    }

    pub fn stop(&self) {
        let mut st = self.state.lock().expect("display state lock");
        st.stopped = true;
        self.wake.notify_all();
    }

    pub fn markdown(&self, s: &Surface, input: Input) -> String {
        let mut st = self.state.lock().expect("display state lock");
        {
            let mut inner = s.inner.lock().expect("surface lock");
            inner.want = input.clone();
        }
        self.schedule_locked(&mut st, s);
        let inner = s.inner.lock().expect("surface lock");
        if inner.ready {
            inner.output.clone()
        } else {
            input.markdown
        }
    }

    pub fn current(&self, s: &Surface, input: &Input) -> bool {
        let _st = self.state.lock().expect("display state lock");
        let inner = s.inner.lock().expect("surface lock");
        inner.ready && &inner.have == input
    }

    pub fn result(&self, s: &Surface) -> Option<String> {
        let _st = self.state.lock().expect("display state lock");
        let inner = s.inner.lock().expect("surface lock");
        if inner.ready {
            Some(inner.output.clone())
        } else {
            None
        }
    }

    pub fn version(&self, s: &Surface) -> u64 {
        let _st = self.state.lock().expect("display state lock");
        let inner = s.inner.lock().expect("surface lock");
        inner.version
    }

    pub fn changed(&self) -> watch::Receiver<u64> {
        let st = self.state.lock().expect("display state lock");
        st.changed_tx.subscribe()
    }

    fn schedule_locked(&self, st: &mut DisplayState, s: &Surface) {
        let mut inner = s.inner.lock().expect("surface lock");
        if inner.ready && inner.have == inner.want {
            if inner.queued {
                st.queue.retain(|q| !Arc::ptr_eq(&q.inner, &s.inner));
                inner.queued = false;
            }
            return;
        }
        if inner.running {
            return;
        }
        if inner.queued {
            st.queue.retain(|q| !Arc::ptr_eq(&q.inner, &s.inner));
        }
        st.queue.push_back(s.clone());
        inner.queued = true;
        self.wake.notify_all();
    }

    fn run(&self) {
        loop {
            let next = self.next(Instant::now());
            match next {
                NextResult::Work(s, input) => {
                    let out = apply(&self.transformers, input.clone());
                    self.complete(&s, input, out);
                }
                NextResult::Wait(dur) => {
                    let st = self.state.lock().expect("display state lock");
                    if st.stopped {
                        return;
                    }
                    if st.queue.is_empty() || dur > Duration::ZERO {
                        if dur > Duration::ZERO {
                            let _ = self.wake.wait_timeout(st, dur).expect("condvar");
                        } else {
                            drop(self.wake.wait(st).expect("condvar"));
                        }
                    }
                }
            }
        }
    }

    fn next(&self, now: Instant) -> NextResult {
        let mut st = self.state.lock().expect("display state lock");
        if st.stopped {
            return NextResult::Wait(Duration::ZERO);
        }
        let mut min_wait = Duration::ZERO;
        let mut chosen_idx = None;
        for (idx, s) in st.queue.iter().enumerate().rev() {
            let inner = s.inner.lock().expect("surface lock");
            let left = if !inner.ready || !inner.want.is_streaming {
                Duration::ZERO
            } else if let Some(started) = inner.started {
                let due = started + self.stream_interval;
                due.saturating_duration_since(now)
            } else {
                Duration::ZERO
            };
            if left > Duration::ZERO {
                if min_wait == Duration::ZERO || left < min_wait {
                    min_wait = left;
                }
                continue;
            }
            chosen_idx = Some(idx);
            break;
        }
        if let Some(idx) = chosen_idx {
            let s = st.queue.remove(idx).expect("valid index");
            let mut inner = s.inner.lock().expect("surface lock");
            inner.queued = false;
            inner.running = true;
            inner.started = Some(now);
            return NextResult::Work(s.clone(), inner.want.clone());
        }
        NextResult::Wait(min_wait)
    }

    fn complete(&self, s: &Surface, input: Input, out: String) {
        let mut st = self.state.lock().expect("display state lock");
        {
            let mut inner = s.inner.lock().expect("surface lock");
            if !inner.ready || inner.output != out {
                inner.version += 1;
            }
            inner.have = input;
            inner.output = out;
            inner.ready = true;
            inner.running = false;
        }
        self.schedule_locked(&mut st, s);
        st.changed_seq += 1;
        let _ = st.changed_tx.send(st.changed_seq);
    }
}

enum NextResult {
    Work(Surface, Input),
    Wait(Duration),
}

fn apply(transformers: &[Transformer], mut input: Input) -> String {
    for t in transformers {
        if let Ok(out) = t(&input) {
            input.markdown = out;
        }
    }
    input.markdown
}
