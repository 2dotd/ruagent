use super::*;
use crate::animation::{Scheduler, TICK_RATE};
use crate::components::reasoningblock::ReasoningBlock;
use crate::service::{SessionStateReader, StaticSessionState};
use crate::types::{tool_call_message, Message, ToolStatus};
use ruagent_core::tools::{FunctionCall, Tool, ToolCall};
use ruagent_tools::builtin::shell::TOOL_NAME_SHELL;
use std::sync::MutexGuard;
use std::time::{SystemTime, UNIX_EPOCH};

/// Go test `fakeClock`: the clock advances when the scheduled command runs.
pub(super) struct FakeClock {
    now: Arc<Mutex<SystemTime>>,
}

impl FakeClock {
    fn new(now: SystemTime) -> Arc<Self> {
        Arc::new(Self {
            now: Arc::new(Mutex::new(now)),
        })
    }
}

impl Scheduler for FakeClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().unwrap()
    }

    fn tick(
        &self,
        delay: Duration,
        create_msg: Arc<dyn Fn(SystemTime) -> Msg + Send + Sync>,
    ) -> Cmd {
        let slot = Arc::clone(&self.now);
        Cmd::from_fn(move || {
            let mut now = slot.lock().unwrap();
            *now += delay;
            Some(create_msg(*now))
        })
    }
}

pub(super) fn fake_runtime() -> (Arc<FakeClock>, Arc<Runtime>) {
    let clock = FakeClock::new(UNIX_EPOCH + Duration::from_secs(1));
    let ar = Runtime::with_scheduler(Arc::clone(&clock) as Arc<dyn Scheduler>);
    (clock, ar)
}

pub(super) fn run_cmd(cmd: Cmd) -> Option<Msg> {
    tokio::runtime::Runtime::new().unwrap().block_on(cmd.run())
}

pub(super) fn advance(
    ar: &Arc<Runtime>,
    model: &mut WorkBlock,
    _clock: &Arc<FakeClock>,
    d: Duration,
) {
    let tick_rate = TICK_RATE.as_nanos();
    let steps = d.as_nanos().div_ceil(tick_rate) as usize;
    // Lease starts made by state changes are returned by TakeAnimationCmd, as the root would deliver them.
    let mut pending = model.take_animation_cmd();
    for _ in 0..steps {
        if ar.active_count() == 0 {
            return;
        }
        let cmd = if pending.is_none() {
            ar.continue_()
        } else {
            std::mem::replace(&mut pending, Cmd::none())
        };
        assert!(!cmd.is_none());
        let msg = run_cmd(cmd).expect("animation command produced a message");
        let tick = msg.downcast::<TickMsg>().expect("expected TickMsg");
        let (tick, ok) = ar.accept(*tick);
        assert!(ok);
        pending = model.update(Box::new(tick));
    }
}

#[derive(Default)]
pub(super) struct FakeView {
    pub(super) text: String,
    pub(super) views: usize,
    pub(super) width: usize,
    pub(super) hovers: Vec<isize>,
    pub(super) wheel_cols: Vec<usize>,
    pub(super) toggle_cols: Vec<usize>,
    pub(super) toggle_count: usize,
}

impl FakeView {
    pub(super) fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    fn toggle(&mut self) {
        self.toggle_count += 1;
    }
}

impl Sizeable for FakeView {
    fn set_size(&mut self, width: usize, _height: usize) -> Cmd {
        self.width = width;
        Cmd::none()
    }
}

impl LayoutModel for FakeView {
    fn init(&mut self) -> Cmd {
        Cmd::none()
    }

    fn update(&mut self, _msg: Msg) -> Cmd {
        Cmd::none()
    }

    fn view(&mut self) -> String {
        self.views += 1;
        self.text.clone()
    }

    fn wheel_at(&mut self, _line: usize, col: usize, delta: isize) -> bool {
        self.wheel_cols.push(col);
        col == 0 && delta != 0
    }

    fn is_toggle_at(&self, line: usize, col: usize) -> bool {
        line == 0 && col == 0
    }

    fn toggle_at(&mut self, line: usize, col: usize) {
        self.toggle_cols.push(col);
        if LayoutModel::is_toggle_at(self, line, col) {
            self.toggle();
        }
    }

    fn set_hovered_at(&mut self, line: isize, hovered: bool) -> bool {
        self.hovers.push(line);
        hovered
    }
}

/// Lets tests keep a handle to a child model while WorkBlock owns it as a
/// `Box<dyn LayoutModel>`; every trait method forwards to the shared model.
pub(super) struct Shared<M>(Arc<Mutex<M>>);

impl<M: LayoutModel + 'static> Sizeable for Shared<M> {
    fn set_size(&mut self, width: usize, height: usize) -> Cmd {
        self.0.lock().unwrap().set_size(width, height)
    }
}

impl<M: LayoutModel + 'static> LayoutModel for Shared<M> {
    fn init(&mut self) -> Cmd {
        self.0.lock().unwrap().init()
    }

    fn update(&mut self, msg: Msg) -> Cmd {
        self.0.lock().unwrap().update(msg)
    }

    fn view(&mut self) -> String {
        self.0.lock().unwrap().view()
    }

    fn collapsed_view(&mut self) -> String {
        self.0.lock().unwrap().collapsed_view()
    }

    fn expanded_view(&mut self) -> String {
        self.0.lock().unwrap().expanded_view()
    }

    fn stop_animation(&mut self) {
        self.0.lock().unwrap().stop_animation()
    }

    fn is_toggle_at(&self, line: usize, col: usize) -> bool {
        self.0.lock().unwrap().is_toggle_at(line, col)
    }

    fn toggle_at(&mut self, line: usize, col: usize) {
        self.0.lock().unwrap().toggle_at(line, col)
    }

    fn take_animation_cmd(&mut self) -> Cmd {
        self.0.lock().unwrap().take_animation_cmd()
    }

    fn preview_lines(&mut self) -> Option<(Vec<String>, bool)> {
        self.0.lock().unwrap().preview_lines()
    }

    fn reasoning_active(&self) -> bool {
        self.0.lock().unwrap().reasoning_active()
    }

    fn adopt_work_owner(&mut self, owner: u64) {
        self.0.lock().unwrap().adopt_work_owner(owner)
    }

    fn release_work_owner(&mut self, owner: u64) {
        self.0.lock().unwrap().release_work_owner(owner)
    }

    fn set_hovered(&mut self, hovered: bool) {
        self.0.lock().unwrap().set_hovered(hovered)
    }

    fn set_selected(&mut self, selected: bool) {
        self.0.lock().unwrap().set_selected(selected)
    }

    fn set_hovered_at(&mut self, line: isize, hovered: bool) -> bool {
        self.0.lock().unwrap().set_hovered_at(line, hovered)
    }

    fn set_hovered_position_at(&mut self, line: isize, col: isize, hovered: bool) -> bool {
        self.0
            .lock()
            .unwrap()
            .set_hovered_position_at(line, col, hovered)
    }

    fn wheel_at(&mut self, line: usize, col: usize, delta: isize) -> bool {
        self.0.lock().unwrap().wheel_at(line, col, delta)
    }

    fn mouse_at(&mut self, line: usize, col: usize, msg: Msg) -> (bool, Cmd) {
        self.0.lock().unwrap().mouse_at(line, col, msg)
    }

    fn is_body_dragging(&self) -> bool {
        self.0.lock().unwrap().is_body_dragging()
    }
}

pub(super) struct ChildHandle<M: LayoutModel + 'static> {
    inner: Arc<Mutex<M>>,
    view: ChildView,
}

impl<M: LayoutModel + 'static> ChildHandle<M> {
    pub(super) fn new(model: M) -> Self {
        let inner = Arc::new(Mutex::new(model));
        let boxed: Box<dyn LayoutModel> = Box::new(Shared(Arc::clone(&inner)));
        let view: ChildView = Arc::new(Mutex::new(boxed));
        Self { inner, view }
    }

    pub(super) fn item(&self, source_index: usize) -> Item {
        Item {
            source_index,
            view: Arc::clone(&self.view),
        }
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, M> {
        self.inner.lock().unwrap()
    }
}

pub(super) fn reasoning_child(
    ar: &Arc<Runtime>,
    id: &str,
    text: &str,
) -> ChildHandle<ReasoningBlock> {
    let mut child = ReasoningBlock::new(
        Arc::clone(ar),
        id,
        "root",
        Arc::new(StaticSessionState::default()) as Arc<dyn SessionStateReader>,
    );
    child.set_reasoning(text);
    ChildHandle::new(child)
}

pub(super) fn compact_preview_child(id: &str, text: &str) -> ChildHandle<ReasoningBlock> {
    let ar = Runtime::new();
    reasoning_child(&ar, id, text)
}

pub(super) struct CompactPreviewFixture {
    pub(super) model: WorkBlock,
    pub(super) first: ChildHandle<ReasoningBlock>,
    pub(super) second: ChildHandle<ReasoningBlock>,
}

pub(super) fn compact_preview_fixture() -> CompactPreviewFixture {
    let ar = Runtime::new();
    let first = reasoning_child(&ar, "first", "alpha\n\nbeta\n\ngamma");
    let second = reasoning_child(&ar, "second", "delta\n\nepsilon");
    let mut model = WorkBlock::new(Arc::clone(&ar));
    model.set_size(60, 20);
    let items = vec![first.item(1), second.item(2)];
    model.set_items(items);
    CompactPreviewFixture {
        model,
        first,
        second,
    }
}

pub(super) fn count_lines_with(view: &str, words: &[&str]) -> usize {
    view.split('\n')
        .filter(|line| words.iter().any(|word| line.contains(word)))
        .count()
}

pub(super) fn require_no_nested_toggle(model: &mut WorkBlock) {
    let width = model.width;
    let view = ansi::strip(&model.view());
    let lines: Vec<&str> = view.split('\n').collect();
    for line in 1..lines.len() {
        for col in 0..width {
            assert!(
                !model.is_toggle_at(line, col),
                "content line {line} col {col} must not toggle"
            );
        }
    }
}

pub(super) fn row_containing(view: &str, text: &str) -> String {
    for line in view.split('\n') {
        if line.contains(text) {
            return line.to_string();
        }
    }
    panic!("no row contains {text:?} in:\n{view}");
}

pub(super) fn expanded_shell_message(id: &str) -> Message {
    let call = ToolCall {
        id: id.into(),
        function: FunctionCall {
            name: TOOL_NAME_SHELL.into(),
            arguments: r#"{"cmd":"printf output"}"#.into(),
        },
        ..Default::default()
    };
    let mut msg = tool_call_message(
        "root",
        call,
        Tool {
            name: TOOL_NAME_SHELL.into(),
            ..Default::default()
        },
        ToolStatus::Completed,
    );
    msg.content = "alpha output\nbeta output".into();
    msg
}

pub(super) fn shell_header_rows(view: &str) -> Vec<usize> {
    ansi::strip(view)
        .split('\n')
        .enumerate()
        .filter_map(|(i, line)| line.contains("✓ shell").then_some(i))
        .collect()
}
