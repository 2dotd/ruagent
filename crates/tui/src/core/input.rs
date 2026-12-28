//! Port of `docker-agent/pkg/tui/core/input/input.go` (subset needed by
//! `sidebar`'s inline title editor).

use std::sync::Arc;

use crate::tea::{
    Cmd, KeyPressMsg, Msg, KEY_BACKSPACE, KEY_DELETE, KEY_END, KEY_HOME, KEY_LEFT, KEY_RIGHT,
};

/// Single-line text input (`input.Text`).
#[derive(Clone, Default)]
pub struct Text {
    value: String,
    cursor: usize,
    pub placeholder: String,
    pub char_limit: usize,
    pub prompt: String,
    pub width: usize,
    focused: bool,
    virtual_cursor: bool,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Text")
            .field("value", &self.value)
            .field("cursor", &self.cursor)
            .field("focused", &self.focused)
            .finish()
    }
}

impl Text {
    pub fn new_text() -> Self {
        Self::default()
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn set_value(&mut self, value: impl Into<String>) {
        let mut s = value.into();
        if self.char_limit > 0 && s.chars().count() > self.char_limit {
            s = s.chars().take(self.char_limit).collect();
        }
        self.value = s;
        self.cursor = self.value.chars().count();
        self.notify_change();
    }

    pub fn cursor_end(&mut self) {
        self.cursor = self.value.chars().count();
    }

    pub fn focus(&mut self) -> Cmd {
        self.focused = true;
        self.virtual_cursor = true;
        Cmd::none()
    }

    pub fn blur(&mut self) {
        self.focused = false;
        self.virtual_cursor = false;
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn virtual_cursor(&self) -> bool {
        self.virtual_cursor
    }

    pub fn set_virtual_cursor(&mut self, enabled: bool) {
        if self.virtual_cursor != enabled {
            self.virtual_cursor = enabled;
            self.notify_change();
        }
    }

    pub fn on_cursor_change<F>(&mut self, f: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.on_change = Some(Arc::new(f));
    }

    fn notify_change(&self) {
        if let Some(cb) = &self.on_change {
            cb();
        }
    }

    pub fn update(&mut self, msg: &Msg) -> Cmd {
        if !self.focused {
            return Cmd::none();
        }
        let Some(k) = msg.downcast_ref::<KeyPressMsg>() else {
            return Cmd::none();
        };
        let code = k.0.code;
        if code == KEY_BACKSPACE {
            if self.cursor > 0 {
                let mut chars: Vec<char> = self.value.chars().collect();
                chars.remove(self.cursor - 1);
                self.value = chars.into_iter().collect();
                self.cursor -= 1;
            }
        } else if code == KEY_DELETE {
            let mut chars: Vec<char> = self.value.chars().collect();
            if self.cursor < chars.len() {
                chars.remove(self.cursor);
                self.value = chars.into_iter().collect();
            }
        } else if code == KEY_LEFT {
            self.cursor = self.cursor.saturating_sub(1);
        } else if code == KEY_RIGHT {
            let len = self.value.chars().count();
            if self.cursor < len {
                self.cursor += 1;
            }
        } else if code == KEY_HOME {
            self.cursor = 0;
        } else if code == KEY_END {
            self.cursor = self.value.chars().count();
        } else if !k.0.text.is_empty() {
            let mut chars: Vec<char> = self.value.chars().collect();
            for ch in k.0.text.chars() {
                if self.char_limit > 0 && chars.len() >= self.char_limit {
                    break;
                }
                chars.insert(self.cursor, ch);
                self.cursor += 1;
            }
            self.value = chars.into_iter().collect();
        }
        Cmd::none()
    }

    pub fn view(&self) -> String {
        if self.value.is_empty() && !self.focused {
            return format!("{}{}", self.prompt, self.placeholder);
        }
        if !self.focused || !self.virtual_cursor {
            return format!("{}{}", self.prompt, self.value);
        }
        let chars: Vec<char> = self.value.chars().collect();
        let before: String = chars[..self.cursor].iter().collect();
        let (cur, after) = if self.cursor < chars.len() {
            let mut s = String::new();
            s.push(chars[self.cursor]);
            let rest: String = chars[self.cursor + 1..].iter().collect();
            (s, rest)
        } else {
            (" ".to_string(), String::new())
        };
        format!("{}{before}\x1b[7m{cur}\x1b[0m{after}", self.prompt)
    }
}
