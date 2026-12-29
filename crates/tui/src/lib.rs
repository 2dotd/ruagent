//! Port of `pkg/tui` renderers (see docs/port/tui.md).
//!
//! `ansi` and `lipgloss` are the subsets of `charmbracelet/x/ansi`,
//! `mattn/go-runewidth` and `charm.land/lipgloss/v2` that the ported
//! packages need; they are not general-purpose replacements.

pub mod animation;
pub mod ansi;
pub mod banner;
pub mod bubbles;
pub mod chroma;
pub mod clipboard;
pub mod commands;
pub mod components;
pub mod core;
pub mod dialog;
pub mod elicitform;
pub mod glamour;
pub mod history;
pub mod human_size;
pub mod image;
pub mod input;
pub mod internal;
pub mod lipgloss;
pub mod markdowntransform;
pub mod messages;
pub mod page;
pub mod recorder;
pub mod service;
pub mod streamcontent;
pub mod styles;
pub mod tea;
pub mod tui;
// Test-only harness (Go pkg/tui/tuitest); needs the `tempfile` dev-dep.
#[cfg(test)]
pub mod tuitest;
pub mod types;
pub mod userconfig;

#[cfg(test)]
mod testutil;
