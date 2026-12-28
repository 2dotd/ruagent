//! Private stand-ins for Go packages that are not yet ported to the
//! workspace. Per the coordinator rule (2026-12-25) everything here is
//! `pub(crate)` and each module documents the Go package — and the future
//! workspace crate — that will replace it. Nothing here is re-exported.
//!
//! The dead-code allow covers the staged shims whose consumers (editor,
//! status, render, terminal) land in later batches of this port.
#![allow(dead_code)]

pub(crate) mod ansi;
pub(crate) mod completion;
pub(crate) mod elicitform;
pub(crate) mod history;
pub(crate) mod markdowntransform;