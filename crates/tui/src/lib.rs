//! Port of `pkg/tui` renderers (see docs/port/tui.md).
//!
//! `ansi` and `lipgloss` are the subsets of `charmbracelet/x/ansi`,
//! `mattn/go-runewidth` and `charm.land/lipgloss/v2` that the ported
//! packages need; they are not general-purpose replacements.

pub mod animation;
pub mod ansi;
pub mod bubbles;
pub mod chroma;
pub mod components;
pub mod core;
pub mod glamour;
pub mod human_size;
pub mod image;
pub mod internal;
pub mod lipgloss;
pub mod messages;
pub mod service;
pub mod streamcontent;
pub mod styles;
pub mod tea;
pub mod types;
// `tuitest` (pkg/tui/tuitest) is not wired: it needs the unported `clipboard` module.
pub mod userconfig;

#[cfg(test)]
mod testutil;
