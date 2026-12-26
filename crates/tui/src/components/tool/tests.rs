//! Ports of the Go test files of `pkg/tui/components/tool`:
//! `factory_test.go`, `defaulttool/render_test.go` and the increment-2
//! builtin component tests (`codemode`, `editfile`, `handoff`,
//! `listdirectory`, `plantool`, `searchfilescontent`, `shell`,
//! `transfertask`, `writefile`). The `defaults` package tests land with
//! the builtin bundle; `todotool`'s sidebar tests defer to the chat wave.

mod codemode;
mod defaulttool;
mod editfile;
mod factory;
mod handoff;
mod listdirectory;
mod plantool;
mod searchfilescontent;
mod shell;
mod transfertask;
mod writefile;
