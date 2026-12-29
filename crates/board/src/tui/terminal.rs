//! The board's interactive terminal driver: the parts of Bubble Tea's
//! program loop the board relies on (`tea.WithFilter`, `tea.ExecProcess`,
//! `tea.Suspend`, `tea.SetClipboard`) on top of crossterm.
//!
//! `ruagent_tui::tui::terminal::run_terminal` has no hook to hand the
//! terminal to a child process: its input thread would keep reading the
//! keystrokes meant for tmux. This driver pauses its reader for the
//! duration of every handoff.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64_lite::encode as b64;
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode as CtKeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton as CtButton,
    MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, size as terminal_size, Clear, ClearType,
    EnterAlternateScreen, LeaveAlternateScreen, SetTitle,
};
use ruagent_tui::tea::{
    self, BatchMsg, Cmd, KeyCode, KeyMod, KeyPressMsg, Mouse, MouseButton, MouseClickMsg,
    MouseMotionMsg, MouseReleaseMsg, MouseWheelMsg, Msg, PasteMsg, QuitMsg, SequenceMsg,
    SetClipboardMsg, WindowSizeMsg, KEY_BACKSPACE, KEY_DELETE, KEY_DOWN, KEY_END, KEY_ENTER,
    KEY_ESCAPE, KEY_F1, KEY_HOME, KEY_LEFT, KEY_PGDOWN, KEY_PGUP, KEY_RIGHT, KEY_SPACE, KEY_TAB,
    KEY_UP,
};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use super::{BoardModel, ExecProcessMsg, ResumeMsg, SuspendMsg};

mod base64_lite {
    //! OSC 52 payload encoding (standard alphabet, padded).
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub(super) fn encode(input: &[u8]) -> String {
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b = [
                chunk[0],
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }
}

fn enter_terminal() -> io::Result<()> {
    enable_raw_mode()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        Hide
    )
}

fn leave_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        Show,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        leave_terminal();
    }
}

fn spawn_cmd(tx: &UnboundedSender<Msg>, cmd: Cmd) {
    if cmd.is_none() {
        return;
    }
    let tx = tx.clone();
    tokio::spawn(async move {
        if let Some(m) = cmd.run().await {
            let _ = tx.send(m);
        }
    });
}

/// Runs the board until it quits.
pub(super) async fn run(mut m: BoardModel) -> anyhow::Result<()> {
    enter_terminal()?;
    let _guard = TerminalGuard;
    let (tx, mut rx) = unbounded_channel::<Msg>();

    let stop = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    let reader = {
        let (stop, paused, tx) = (Arc::clone(&stop), Arc::clone(&paused), tx.clone());
        std::thread::Builder::new()
            .name("board-terminal-events".into())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if paused.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(25));
                        continue;
                    }
                    match event::poll(Duration::from_millis(25)) {
                        Ok(true) => {
                            if let Ok(ev) = event::read() {
                                if let Some(msg) = translate_event(ev) {
                                    let _ = tx.send(msg);
                                }
                            }
                        }
                        Ok(false) => {}
                        Err(_) => break,
                    }
                }
            })?
    };

    let (w, h) = terminal_size().unwrap_or((80, 24));
    let _ = tx.send(tea::msg(WindowSizeMsg {
        width: w as usize,
        height: h as usize,
    }));
    let init = tea::batch(vec![m.wait_refresh(), m.sync_spinner()]);
    spawn_cmd(&tx, init);

    let mut last = String::new();
    let mut last_title = String::new();
    while let Some(msg) = rx.recv().await {
        if msg.is::<QuitMsg>() {
            break;
        }
        let msg = match msg.downcast::<BatchMsg>() {
            Ok(b) => {
                for c in b.0 {
                    spawn_cmd(&tx, c);
                }
                continue;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<SequenceMsg>() {
            Ok(s) => {
                let tx = tx.clone();
                tokio::spawn(async move {
                    for c in s.0 {
                        if let Some(m) = c.run().await {
                            let _ = tx.send(m);
                        }
                    }
                });
                continue;
            }
            Err(m) => m,
        };
        let msg = match msg.downcast::<ExecProcessMsg>() {
            Ok(exec) => {
                let ExecProcessMsg { mut cmd, on_exit } = *exec;
                paused.store(true, Ordering::Relaxed);
                leave_terminal();
                let err = match cmd.status().await {
                    Ok(s) if s.success() => None,
                    Ok(s) => Some(match s.code() {
                        Some(code) => format!("exit status {code}"),
                        None => s.to_string(),
                    }),
                    Err(e) => Some(e.to_string()),
                };
                enter_terminal()?;
                paused.store(false, Ordering::Relaxed);
                last.clear();
                let _ = tx.send(on_exit(err));
                continue;
            }
            Err(m) => m,
        };
        if let Some(clip) = msg.downcast_ref::<SetClipboardMsg>() {
            let mut out = io::stdout();
            let _ = write!(out, "\x1b]52;c;{}\x07", b64(clip.0.as_bytes()));
            let _ = out.flush();
            continue;
        }

        let msg = m.before_terminal_suspend(msg);
        let suspended = msg.is::<SuspendMsg>() && !cfg!(windows);
        if suspended {
            paused.store(true, Ordering::Relaxed);
            leave_terminal();
            #[cfg(unix)]
            // SAFETY: raise only sends a signal to this process.
            unsafe {
                libc::raise(libc::SIGTSTP);
            }
            enter_terminal()?;
            paused.store(false, Ordering::Relaxed);
            last.clear();
        }
        let cmd = m.update(msg);
        spawn_cmd(&tx, cmd);
        if suspended {
            let _ = tx.send(tea::msg(ResumeMsg));
        }

        let view = m.view();
        if view.window_title != last_title {
            let _ = execute!(io::stdout(), SetTitle(&view.window_title));
            last_title = view.window_title.clone();
        }
        if view.content != last {
            let mut out = io::stdout();
            let _ = execute!(out, MoveTo(0, 0), Clear(ClearType::All));
            let _ = out.write_all(view.content.replace('\n', "\r\n").as_bytes());
            let _ = out.flush();
            last = view.content;
        }
    }

    stop.store(true, Ordering::Relaxed);
    let _ = reader.join();
    Ok(())
}

fn translate_event(ev: Event) -> Option<Msg> {
    match ev {
        Event::Key(ke) => translate_key(ke),
        Event::Mouse(me) => translate_mouse(me),
        Event::Resize(w, h) => Some(tea::msg(WindowSizeMsg {
            width: w as usize,
            height: h as usize,
        })),
        Event::Paste(s) => Some(tea::msg(PasteMsg { content: s })),
        Event::FocusGained | Event::FocusLost => None,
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

fn translate_key(ke: KeyEvent) -> Option<Msg> {
    if ke.kind == KeyEventKind::Release {
        return None;
    }
    let mods = translate_modifiers(ke.modifiers);
    let (code, mods): (KeyCode, KeyMod) = match ke.code {
        CtKeyCode::Backspace => (KEY_BACKSPACE, mods),
        CtKeyCode::Enter => (KEY_ENTER, mods),
        CtKeyCode::Left => (KEY_LEFT, mods),
        CtKeyCode::Right => (KEY_RIGHT, mods),
        CtKeyCode::Up => (KEY_UP, mods),
        CtKeyCode::Down => (KEY_DOWN, mods),
        CtKeyCode::Home => (KEY_HOME, mods),
        CtKeyCode::End => (KEY_END, mods),
        CtKeyCode::PageUp => (KEY_PGUP, mods),
        CtKeyCode::PageDown => (KEY_PGDOWN, mods),
        CtKeyCode::Tab => (KEY_TAB, mods),
        CtKeyCode::BackTab => (KEY_TAB, mods | KeyMod::SHIFT),
        CtKeyCode::Delete => (KEY_DELETE, mods),
        CtKeyCode::Esc => (KEY_ESCAPE, mods),
        CtKeyCode::Char(' ') if mods == KeyMod::NONE => (KEY_SPACE, mods),
        CtKeyCode::Char(c) => {
            // Shifted printables ("G", "?") arrive with SHIFT set; they are
            // plain text keys, like Bubble Tea reports them.
            if mods == KeyMod::NONE || mods == KeyMod::SHIFT {
                return Some(tea::msg(KeyPressMsg::rune(c)));
            }
            (c.to_ascii_lowercase() as KeyCode, mods)
        }
        CtKeyCode::F(n) if (1..=12).contains(&n) => (KEY_F1 + (n as KeyCode - 1), mods),
        _ => return None,
    };
    Some(tea::msg(KeyPressMsg::new(code, mods)))
}

fn translate_button(b: CtButton) -> MouseButton {
    match b {
        CtButton::Left => MouseButton::Left,
        CtButton::Right => MouseButton::Right,
        CtButton::Middle => MouseButton::Middle,
    }
}

fn translate_mouse(me: MouseEvent) -> Option<Msg> {
    let mouse = |button| Mouse {
        x: me.column as i32,
        y: me.row as i32,
        button,
        modifiers: translate_modifiers(me.modifiers),
    };
    Some(match me.kind {
        MouseEventKind::Down(b) => tea::msg(MouseClickMsg(mouse(translate_button(b)))),
        MouseEventKind::Up(b) => tea::msg(MouseReleaseMsg(mouse(translate_button(b)))),
        MouseEventKind::Drag(b) => tea::msg(MouseMotionMsg(mouse(translate_button(b)))),
        MouseEventKind::Moved => tea::msg(MouseMotionMsg(mouse(MouseButton::None))),
        MouseEventKind::ScrollUp => tea::msg(MouseWheelMsg(mouse(MouseButton::WheelUp))),
        MouseEventKind::ScrollDown => tea::msg(MouseWheelMsg(mouse(MouseButton::WheelDown))),
        MouseEventKind::ScrollLeft => tea::msg(MouseWheelMsg(mouse(MouseButton::WheelLeft))),
        MouseEventKind::ScrollRight => tea::msg(MouseWheelMsg(mouse(MouseButton::WheelRight))),
    })
}

#[cfg(test)]
mod tests {
    use super::base64_lite::encode;

    #[test]
    fn osc52_base64_matches_std_alphabet() {
        assert_eq!(encode(b""), "");
        assert_eq!(encode(b"f"), "Zg==");
        assert_eq!(encode(b"fo"), "Zm8=");
        assert_eq!(encode(b"foo"), "Zm9v");
        assert_eq!(encode(b"/tmp/wt"), "L3RtcC93dA==");
    }
}
