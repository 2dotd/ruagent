//! Interactive terminal driver for the full TUI (`tea::Program` + `crossterm`).

use std::io::{self, Write};
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event as CtEvent, KeyCode as CtKeyCode, KeyEvent, KeyEventKind, KeyModifiers,
    MouseButton as CtMouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, size as terminal_size, Clear, ClearType,
    EnterAlternateScreen, LeaveAlternateScreen,
};

use crate::messages::WheelCoalescedMsg;
use crate::tea::{
    self, BlurMsg, FocusMsg, KeyCode, KeyMod, KeyPressMsg, Model, Mouse, MouseButton,
    MouseClickMsg, MouseMotionMsg, MouseReleaseMsg, PasteMsg, Program, ProgramOptions, QuitMsg,
    WindowSizeMsg, KEY_BACKSPACE, KEY_DELETE, KEY_DOWN, KEY_END, KEY_ENTER, KEY_ESCAPE, KEY_F1,
    KEY_HOME, KEY_LEFT, KEY_PGDOWN, KEY_PGUP, KEY_RIGHT, KEY_SPACE, KEY_TAB, KEY_UP,
};

struct TerminalGuard;

/// Set while a child process owns the terminal (Go `ReleaseTerminal`).
static HANDOFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Forces a full repaint after the terminal was handed back.
static REPAINT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Go `Program.ReleaseTerminal`: restores cooked mode for a child process
/// and stops reading input until [`restore_terminal`].
pub(crate) fn release_terminal() {
    HANDOFF.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = disable_raw_mode();
    let mut out = io::stdout();
    let _ = execute!(
        out,
        Show,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
}

/// Go `Program.RestoreTerminal`.
pub(crate) fn restore_terminal() {
    let _ = enable_raw_mode();
    let mut out = io::stdout();
    let _ = execute!(
        out,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        Hide
    );
    REPAINT.store(true, std::sync::atomic::Ordering::SeqCst);
    HANDOFF.store(false, std::sync::atomic::Ordering::SeqCst);
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut out = io::stdout();
        execute!(
            out,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste,
            Hide
        )?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = execute!(
            out,
            Show,
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
    }
}

/// Runs `model` interactively on the current terminal until it quits.
pub async fn run_terminal<M: Model + 'static>(model: M) -> anyhow::Result<M> {
    let _guard = TerminalGuard::enter()?;
    let (w, h) = terminal_size().unwrap_or((80, 24));

    let last_frame = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let lf = std::sync::Arc::clone(&last_frame);
    let opts = ProgramOptions {
        on_frame: Some(Box::new(move |view: &tea::View| {
            let mut prev = lf.lock().unwrap();
            if HANDOFF.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if REPAINT.swap(false, std::sync::atomic::Ordering::SeqCst) {
                prev.clear();
            }
            if !view.window_title.is_empty() {
                let mut out = io::stdout();
                let _ = execute!(out, crossterm::terminal::SetTitle(&view.window_title));
            }
            if *prev == view.content {
                return;
            }
            *prev = view.content.clone();
            let mut out = io::stdout();
            let _ = execute!(out, crossterm::cursor::MoveTo(0, 0), Clear(ClearType::All));
            let normalized = view.content.replace('\n', "\r\n");
            let _ = out.write_all(normalized.as_bytes());
            let _ = out.flush();
        })),
        on_raw: Some(Box::new(|raw: &tea::RawMsg| {
            let mut out = io::stdout();
            let _ = out.write_all(raw.content.as_bytes());
            let _ = out.flush();
        })),
    };

    let program = Program::new(model, opts);
    let handle = program.handle();
    handle.send(tea::msg(WindowSizeMsg {
        width: w as usize,
        height: h as usize,
    }));

    let stop_reader = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = std::sync::Arc::clone(&stop_reader);
    let input_handle = handle.clone();
    let reader = std::thread::Builder::new()
        .name("tui-crossterm-events".into())
        .spawn(move || {
            while !stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
                if HANDOFF.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(25));
                    continue;
                }
                match event::poll(Duration::from_millis(25)) {
                    Ok(true) => {
                        if let Ok(ev) = event::read() {
                            if let Some(msg) = translate_event(ev) {
                                input_handle.send(msg);
                            }
                        }
                    }
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        })?;

    let final_model = program.run().await;
    stop_reader.store(true, std::sync::atomic::Ordering::Relaxed);
    handle.send(tea::msg(QuitMsg));
    let _ = reader.join();
    Ok(final_model)
}

fn translate_event(ev: CtEvent) -> Option<tea::Msg> {
    match ev {
        CtEvent::Key(ke) => translate_key(ke),
        CtEvent::Mouse(me) => translate_mouse(me),
        CtEvent::Resize(w, h) => Some(tea::msg(WindowSizeMsg {
            width: w as usize,
            height: h as usize,
        })),
        CtEvent::FocusGained => Some(tea::msg(FocusMsg)),
        CtEvent::FocusLost => Some(tea::msg(BlurMsg)),
        CtEvent::Paste(s) => Some(tea::msg(PasteMsg { content: s })),
    }
}

fn translate_modifiers(m: KeyModifiers) -> KeyMod {
    let mut out = KeyMod::NONE;
    if m.contains(KeyModifiers::SHIFT) {
        out |= KeyMod::SHIFT;
    }
    if m.contains(KeyModifiers::CONTROL) {
        out |= KeyMod::CTRL;
    }
    if m.contains(KeyModifiers::ALT) {
        out |= KeyMod::ALT;
    }
    if m.contains(KeyModifiers::SUPER) {
        out |= KeyMod::SUPER;
    }
    out
}

fn translate_key(ke: KeyEvent) -> Option<tea::Msg> {
    if ke.kind == KeyEventKind::Release {
        return None;
    }
    let mods = translate_modifiers(ke.modifiers);
    let code: KeyCode = match ke.code {
        CtKeyCode::Backspace => KEY_BACKSPACE,
        CtKeyCode::Enter => KEY_ENTER,
        CtKeyCode::Left => KEY_LEFT,
        CtKeyCode::Right => KEY_RIGHT,
        CtKeyCode::Up => KEY_UP,
        CtKeyCode::Down => KEY_DOWN,
        CtKeyCode::Home => KEY_HOME,
        CtKeyCode::End => KEY_END,
        CtKeyCode::PageUp => KEY_PGUP,
        CtKeyCode::PageDown => KEY_PGDOWN,
        CtKeyCode::Tab => KEY_TAB,
        CtKeyCode::Delete => KEY_DELETE,
        CtKeyCode::Esc => KEY_ESCAPE,
        CtKeyCode::Char(' ') => KEY_SPACE,
        CtKeyCode::Char(c) => c as KeyCode,
        CtKeyCode::F(n) if (1..=12).contains(&n) => KEY_F1 + (n as KeyCode - 1),
        _ => return None,
    };
    let kp = if let CtKeyCode::Char(c) = ke.code {
        if mods == KeyMod::NONE {
            KeyPressMsg::rune(c)
        } else {
            KeyPressMsg::new(code, mods)
        }
    } else {
        KeyPressMsg::new(code, mods)
    };
    Some(tea::msg(kp))
}

fn translate_mouse_button(b: CtMouseButton) -> MouseButton {
    match b {
        CtMouseButton::Left => MouseButton::Left,
        CtMouseButton::Right => MouseButton::Right,
        CtMouseButton::Middle => MouseButton::Middle,
    }
}

fn translate_mouse(me: MouseEvent) -> Option<tea::Msg> {
    let x = me.column as i32;
    let y = me.row as i32;
    let modifiers = translate_modifiers(me.modifiers);
    match me.kind {
        MouseEventKind::Down(b) => Some(tea::msg(MouseClickMsg(Mouse {
            x,
            y,
            button: translate_mouse_button(b),
            modifiers,
        }))),
        MouseEventKind::Up(b) => Some(tea::msg(MouseReleaseMsg(Mouse {
            x,
            y,
            button: translate_mouse_button(b),
            modifiers,
        }))),
        MouseEventKind::Drag(b) => Some(tea::msg(MouseMotionMsg(Mouse {
            x,
            y,
            button: translate_mouse_button(b),
            modifiers,
        }))),
        MouseEventKind::Moved => Some(tea::msg(MouseMotionMsg(Mouse {
            x,
            y,
            button: MouseButton::None,
            modifiers,
        }))),
        MouseEventKind::ScrollUp => Some(tea::msg(WheelCoalescedMsg { x, y, delta: -3 })),
        MouseEventKind::ScrollDown => Some(tea::msg(WheelCoalescedMsg { x, y, delta: 3 })),
        _ => None,
    }
}
