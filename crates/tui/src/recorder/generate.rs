//! Port of `docker-agent/pkg/tui/recorder/generate.go`: renders recorded
//! events into tuitest DSL calls and a ready-to-edit Go test source.

use std::collections::HashSet;
use std::time::Duration;

use unicode_width::UnicodeWidthChar;

use crate::tea::{
    KeyCode, KeyMod, KeyPressMsg, KEY_BACKSPACE, KEY_DELETE, KEY_DOWN, KEY_END, KEY_ENTER,
    KEY_ESCAPE, KEY_F1, KEY_HOME, KEY_INSERT, KEY_LEFT, KEY_PGDOWN, KEY_PGUP, KEY_RIGHT, KEY_TAB,
    KEY_UP,
};

use super::{Event, EventKind, Recorder};

/// Splits typing into separate `Type(...)` calls when the user pauses
/// (`burstGap`).
const BURST_GAP: Duration = Duration::from_secs(2);

/// Idle time after which the user was presumably waiting for something (an
/// agent answer, a dialog); combined with new frame content it triggers a
/// synthesized `WaitFor` (`waitGap`).
const WAIT_GAP: Duration = Duration::from_secs(1);

/// Caps the length of synthesized `WaitFor` anchors (`maxAnchorRunes`).
const MAX_ANCHOR_RUNES: usize = 60;

/// Parameterizes the generated test source (`GenerateOptions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GenerateOptions {
    /// The Go test function name. Derive it with [`test_name_from_path`] so
    /// it stays a valid identifier.
    pub test_name: String,
    /// The agent YAML the session ran with, referenced (and to be copied)
    /// into the test's testdata directory.
    pub agent_file: String,
    /// The model-traffic cassette recorded alongside the input.
    pub cassette_path: String,
}

/// Derives a Go test name from a cassette path (`TestNameFromPath`), e.g.
/// `"cagent-recording-17.yaml"` becomes `"TestRecordedCagentRecording17"`.
/// Paths with no usable characters fall back to a deterministic hash so
/// distinct recordings never collapse to the same test name.
pub fn test_name_from_path(path: &str) -> String {
    let base = path_base(path);
    let base = base.strip_suffix(".yaml").unwrap_or(base);
    let mut b = String::new();
    let mut upper_next = true;
    for r in base.chars() {
        if r.is_ascii_alphanumeric() {
            if upper_next && r.is_ascii_lowercase() {
                b.push(r.to_ascii_uppercase());
            } else {
                b.push(r);
            }
            upper_next = false;
        } else {
            upper_next = true;
        }
    }
    if b.is_empty() {
        // Go `fnv.New32a`: 32-bit FNV-1a.
        let mut h: u32 = 0x811c_9dc5;
        for byte in base.as_bytes() {
            h ^= u32::from(*byte);
            h = h.wrapping_mul(0x0100_0193);
        }
        b.push_str(&format!("{h:08X}"));
    }
    format!("TestRecorded{b}")
}

/// Go `filepath.Base` for Unix paths: trailing slashes are trimmed, `""`
/// yields `"."` and all-slash paths yield `"/"`.
fn path_base(path: &str) -> &str {
    if path.is_empty() {
        return ".";
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    match trimmed.rsplit_once('/') {
        Some((_, name)) => name,
        None => trimmed,
    }
}

/// Maps the agent reference the session ran with to a YAML file name for the
/// generated test's testdata directory (`agentBaseName`). Non-file references
/// (default agent, built-ins, aliases, registry refs) fall back to a name the
/// user must materialize, per the generated header instructions.
fn agent_base_name(agent_file: &str) -> String {
    let base = path_base(agent_file);
    if base == "." || base == "/" || base.is_empty() {
        return "agent.yaml".to_string();
    }
    if !base.ends_with(".yaml") && !base.ends_with(".yml") {
        return format!("{base}.yaml");
    }
    base.to_string()
}

/// Strips control characters from `s` so user-supplied paths cannot break out
/// of the generated file's header comment (`commentSafe`).
fn comment_safe(s: &str) -> String {
    s.chars()
        .map(|r| if r < ' ' || r == '\u{7f}' { ' ' } else { r })
        .collect()
}

impl Recorder {
    /// Renders the recorded session as a tuitest e2e test (`GenerateTest`).
    /// It is not safe to call concurrently with the message loop: call it
    /// only after the program has returned, never while it is still running.
    pub fn generate_test(&mut self, opts: GenerateOptions) -> String {
        let (events, quit_frame, quit_trimmed) = trim_trailing_quit(&self.events);

        // The frame to synthesize the final WaitFor from: what the user saw
        // when they quit, or the model's final render when no quit keys were
        // recorded.
        let final_frame = if quit_trimmed {
            quit_frame
        } else {
            self.frame()
        };

        let (chain, needs_tea) = build_chain(&events, &final_frame);

        let (mut width, mut height) = (self.width, self.height);
        if width == 0 || height == 0 {
            width = 120;
            height = 40;
        }

        let mut test_name = opts.test_name;
        if test_name.is_empty() {
            test_name = test_name_from_path(&opts.cassette_path);
        }

        let agent_path = format!("testdata/{}", agent_base_name(&opts.agent_file));
        let agent_source = if opts.agent_file.is_empty() {
            "<the agent configuration this session ran with>".to_string()
        } else {
            opts.agent_file.clone()
        };

        let mut b = String::new();
        b.push_str(&format!(
            r#"// Code generated by 'docker-agent run --record'. Edit before committing.
//
// To turn this into a runnable e2e test:
//  1. mv {cassette} e2e/tui/testdata/cassettes/{test_name}.yaml
//     (the cassette file name must match the test name)
//  2. cp {agent_source} e2e/tui/testdata/ (the test loads it as {agent_path}).
//     For a built-in, alias, or registry agent, materialize its YAML there
//     instead — the replay needs the exact configuration this session used.
//  3. mv this file e2e/tui/
//  4. Review the synthesized WaitFor anchors: replace any time- or
//     machine-dependent text with stable content, and trim leftover
//     quit keystrokes at the end of the chain.
package tui_test

import (
	"testing"
"#,
            cassette = comment_safe(&opts.cassette_path),
            test_name = test_name,
            agent_source = comment_safe(&agent_source),
            agent_path = agent_path,
        ));
        if needs_tea {
            b.push_str("\n\ttea \"charm.land/bubbletea/v2\"\n");
        }
        b.push_str(
            "\n\t\"github.com/docker/docker-agent/pkg/tui\"\n\t\"github.com/docker/docker-agent/pkg/tui/tuitest\"\n)\n\n",
        );

        b.push_str(&format!("func {test_name}(t *testing.T) {{\n"));
        b.push_str(&format!(
            "\td := newTUI(t, {}, {}, {}, tui.WithCassetteMode())\n\n",
            go_quote(&agent_path),
            width,
            height,
        ));
        b.push_str(&format!("\td.{}\n}}\n", chain.join(".\n\t\t")));
        // Deviation: Go passes the source through go/format; the template is
        // already gofmt-shaped and Rust has no go/format dependency.
        b
    }
}

/// Converts recorded events into tuitest DSL calls, interleaving synthesized
/// `WaitFor` calls where the user visibly waited for new content
/// (`buildChain`).
fn build_chain(events: &[Event], final_frame: &str) -> (Vec<String>, bool) {
    // The initial wait mirrors the hand-written e2e tests: interact only once
    // the first screen has rendered.
    let mut chain = vec![r#"WaitFor(tuitest.Not(tuitest.Contains("Loading")))"#.to_string()];
    let mut needs_tea = false;

    let mut prev: Option<&Event> = None;
    let mut i = 0;
    while i < events.len() {
        let e = &events[i];

        // The user pausing before this input usually means they were waiting
        // for the agent; anchor the replay on content that appeared meanwhile.
        if let Some(p) = prev {
            if e.at.saturating_duration_since(p.at) >= WAIT_GAP {
                let anchor = diff_anchor(&p.frame, &e.frame);
                if !anchor.is_empty() {
                    chain.push(format!("WaitFor(tuitest.Contains({}))", go_quote(&anchor)));
                }
            }
        }

        if e.kind == EventKind::Click {
            chain.push(click_call(e));
            prev = Some(&events[i]);
            i += 1;
        } else if is_typing(&e.key) {
            let mut text = String::new();
            let mut j = i;
            while j < events.len()
                && events[j].kind == EventKind::Key
                && is_typing(&events[j].key)
                && (j == i || events[j].at.saturating_duration_since(events[j - 1].at) < BURST_GAP)
            {
                text.push_str(&events[j].key.0.text);
                j += 1;
            }
            chain.push(format!("Type({})", go_quote(&text)));
            prev = Some(&events[j - 1]);
            i = j;
        } else {
            let (call, uses_tea) = key_call(&e.key);
            needs_tea = needs_tea || uses_tea;
            chain.push(call);
            prev = Some(&events[i]);
            i += 1;
        }
    }

    // Wait for whatever the last input produced (typically the agent's final
    // answer) so the test observes the finished state before exiting.
    if let Some(p) = prev {
        let anchor = diff_anchor(&p.frame, final_frame);
        if !anchor.is_empty() {
            chain.push(format!("WaitFor(tuitest.Contains({}))", go_quote(&anchor)));
        }
    }
    (chain, needs_tea)
}

/// Drops the trailing Ctrl+C/Ctrl+D presses that ended the session; replayed
/// tests are torn down by the harness instead (`trimTrailingQuit`). It returns
/// the frame of the first dropped event — the settled screen the user quit
/// from — for the final `WaitFor`.
fn trim_trailing_quit(events: &[Event]) -> (Vec<Event>, String, bool) {
    let mut end = events.len();
    let mut quit_frame = String::new();
    let mut trimmed = false;
    while end > 0 {
        let e = &events[end - 1];
        if e.kind != EventKind::Key || !is_quit_key(&e.key) {
            break;
        }
        quit_frame = e.frame.clone();
        trimmed = true;
        end -= 1;
    }
    (events[..end].to_vec(), quit_frame, trimmed)
}

/// Reports whether `k` is Ctrl+C or Ctrl+D (`isQuitKey`). Bubble Tea v2
/// represents both as `{Mod: ModCtrl, Code: letter}` on the legacy and Kitty
/// input paths alike; lock states (Caps/Num/Scroll) ride along in Mod under
/// Kitty and are masked out, and BaseCode covers non-latin keyboard layouts.
fn is_quit_key(k: &KeyPressMsg) -> bool {
    const LOCK_MODIFIERS: u16 = KeyMod::CAPS_LOCK.0 | KeyMod::NUM_LOCK.0 | KeyMod::SCROLL_LOCK.0;
    if (k.0.modifiers.0 & !LOCK_MODIFIERS) != KeyMod::CTRL.0 {
        return false;
    }
    let code = if k.0.base_code != 0 {
        k.0.base_code
    } else {
        k.0.code
    };
    code == 'c' as u32 || code == 'd' as u32
}

/// Reports whether `k` is a plain printable key press that belongs in a
/// `Type(...)` burst (`isTyping`).
fn is_typing(k: &KeyPressMsg) -> bool {
    if k.0.modifiers != KeyMod::NONE || k.0.text.is_empty() {
        return false;
    }
    !k.0.text.chars().any(|r| r < ' ' || r == '\u{7f}')
}

/// Maps special key codes to their `tea` constant names for `Press` calls
/// (`keyNames`).
fn key_name(code: KeyCode) -> Option<&'static str> {
    match code {
        KEY_ENTER => return Some("tea.KeyEnter"),
        KEY_ESCAPE => return Some("tea.KeyEscape"),
        KEY_TAB => return Some("tea.KeyTab"),
        KEY_BACKSPACE => return Some("tea.KeyBackspace"),
        KEY_DELETE => return Some("tea.KeyDelete"),
        KEY_INSERT => return Some("tea.KeyInsert"),
        KEY_UP => return Some("tea.KeyUp"),
        KEY_DOWN => return Some("tea.KeyDown"),
        KEY_LEFT => return Some("tea.KeyLeft"),
        KEY_RIGHT => return Some("tea.KeyRight"),
        KEY_HOME => return Some("tea.KeyHome"),
        KEY_END => return Some("tea.KeyEnd"),
        KEY_PGUP => return Some("tea.KeyPgUp"),
        KEY_PGDOWN => return Some("tea.KeyPgDown"),
        _ => {}
    }
    const F_NAMES: [&str; 12] = [
        "tea.KeyF1",
        "tea.KeyF2",
        "tea.KeyF3",
        "tea.KeyF4",
        "tea.KeyF5",
        "tea.KeyF6",
        "tea.KeyF7",
        "tea.KeyF8",
        "tea.KeyF9",
        "tea.KeyF10",
        "tea.KeyF11",
        "tea.KeyF12",
    ];
    if (KEY_F1..KEY_F1 + 12).contains(&code) {
        return Some(F_NAMES[(code - KEY_F1) as usize]);
    }
    None
}

/// Renders a non-typing key press as a `Press`/`Enter` DSL call and reports
/// whether the generated code references the tea package (`keyCall`).
fn key_call(k: &KeyPressMsg) -> (String, bool) {
    if k.0.code == KEY_ENTER && k.0.modifiers == KeyMod::NONE {
        return ("Enter()".to_string(), false);
    }

    let mut mods: Vec<&str> = Vec::new();
    for (bit, name) in [
        (KeyMod::SHIFT, "tea.ModShift"),
        (KeyMod::ALT, "tea.ModAlt"),
        (KeyMod::CTRL, "tea.ModCtrl"),
        (KeyMod::META, "tea.ModMeta"),
        (KeyMod::SUPER, "tea.ModSuper"),
        (KeyMod::HYPER, "tea.ModHyper"),
    ] {
        if (k.0.modifiers.0 & bit.0) != 0 {
            mods.push(name);
        }
    }
    let mod_args = if mods.is_empty() {
        String::new()
    } else {
        format!(", {}", mods.join(", "))
    };

    if let Some(name) = key_name(k.0.code) {
        return (format!("Press({name}{mod_args})"), true);
    }
    (
        format!("Press({}{})", go_quote_rune(k.0.code), mod_args),
        !mods.is_empty(),
    )
}

/// Renders a mouse click (`clickCall`). When the text under the cursor is
/// unique in the frame it clicks by text (resilient to layout shifts);
/// otherwise it falls back to raw coordinates.
fn click_call(e: &Event) -> String {
    let word = word_at(&e.frame, e.x, e.y);
    if !word.is_empty() && e.frame.matches(&word).count() == 1 {
        return format!("ClickText({})", go_quote(&word));
    }
    format!("Click({}, {})", e.x, e.y)
}

/// Returns the space-delimited word covering display column `x` on line `y`
/// of `frame`, or `""` if the position is blank or out of bounds (`wordAt`).
/// `x` is a display width, so wide Unicode before the click is handled.
fn word_at(frame: &str, x: i32, y: i32) -> String {
    let lines: Vec<&str> = frame.split('\n').collect();
    if y < 0 || y as usize >= lines.len() {
        return String::new();
    }
    let runes: Vec<char> = lines[y as usize].chars().collect();

    let mut idx = None;
    let mut col: i32 = 0;
    for (i, r) in runes.iter().enumerate() {
        let w = UnicodeWidthChar::width(*r).unwrap_or(0) as i32;
        if x < col + w {
            idx = Some(i);
            break;
        }
        col += w;
    }
    let Some(idx) = idx else {
        return String::new();
    };
    if runes[idx] == ' ' {
        return String::new();
    }

    let mut lo = idx;
    while lo > 0 && runes[lo - 1] != ' ' {
        lo -= 1;
    }
    let mut hi = idx;
    while hi + 1 < runes.len() && runes[hi + 1] != ' ' {
        hi += 1;
    }
    runes[lo..=hi].iter().collect()
}

/// Trimmed off frame lines before they are considered as `WaitFor` anchors,
/// so box-drawing chrome never anchors a wait.
const BORDER_CUTSET: &[char] = &[
    ' ', '\t', '│', '┃', '║', '╭', '╮', '╰', '╯', '└', '┘', '┌', '┐', '├', '┤', '┬', '┴', '─', '━',
    '┄', '┅', '┆', '┇', '┈', '┉',
];

/// Picks the most useful line that is present in `next` but not in `prev` —
/// the longest new line, which biases toward real message content over
/// status-bar churn (`diffAnchor`). The result is capped so goldens stay
/// readable.
fn diff_anchor(prev: &str, next: &str) -> String {
    let prev_lines: HashSet<String> = prev
        .split('\n')
        .map(|line| line.trim_matches(BORDER_CUTSET).to_string())
        .collect();

    let mut best = String::new();
    for line in next.split('\n') {
        let s = line.trim_matches(BORDER_CUTSET);
        let count = s.chars().count();
        if count < 4 || prev_lines.contains(s) || has_spinner(s) {
            continue;
        }
        if count > best.chars().count() {
            best = s.to_string();
        }
    }
    truncate_runes(&best, MAX_ANCHOR_RUNES)
}

/// Reports whether `s` contains braille spinner glyphs, which animate between
/// frames and would make an anchor flaky (`hasSpinner`).
fn has_spinner(s: &str) -> bool {
    s.chars().any(|r| ('\u{2800}'..='\u{28ff}').contains(&r))
}

fn truncate_runes(s: &str, n: usize) -> String {
    let runes: Vec<char> = s.chars().collect();
    if runes.len() <= n {
        return s.to_string();
    }
    let truncated: String = runes[..n].iter().collect();
    truncated.trim_end_matches(' ').to_string()
}

/// Go `%q` for strings (`strconv.Quote`).
fn go_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for r in s.chars() {
        escape_rune(r, '"', &mut out);
    }
    out.push('"');
    out
}

/// Go `%q` for a rune (`strconv.QuoteRune`).
fn go_quote_rune(code: u32) -> String {
    let r = char::from_u32(code).unwrap_or('\u{fffd}');
    let mut out = String::new();
    out.push('\'');
    escape_rune(r, '\'', &mut out);
    out.push('\'');
    out
}

fn escape_rune(r: char, quote: char, out: &mut String) {
    if r == quote || r == '\\' {
        out.push('\\');
        out.push(r);
        return;
    }
    match r {
        '\u{7}' => {
            out.push_str("\\a");
            return;
        }
        '\u{8}' => {
            out.push_str("\\b");
            return;
        }
        '\u{c}' => {
            out.push_str("\\f");
            return;
        }
        '\n' => {
            out.push_str("\\n");
            return;
        }
        '\r' => {
            out.push_str("\\r");
            return;
        }
        '\t' => {
            out.push_str("\\t");
            return;
        }
        '\u{b}' => {
            out.push_str("\\v");
            return;
        }
        _ => {}
    }
    let code = r as u32;
    if code < 0x20 || code == 0x7f {
        out.push_str(&format!("\\x{code:02x}"));
    } else if r == ' ' || (!r.is_control() && !r.is_whitespace()) {
        // Approximates Go's strconv.IsPrint: ASCII space is the only
        // printable whitespace.
        out.push(r);
    } else if code <= 0xffff {
        out.push_str(&format!("\\u{code:04x}"));
    } else {
        out.push_str(&format!("\\U{code:08x}"));
    }
}

#[cfg(test)]
#[path = "generate_test.rs"]
mod generate_test;
