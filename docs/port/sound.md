# ruagent-support::sound port

Owner: `qw-g3`. Crate: `crates/support`.

## Go → Rust mapping

| Go (docker-agent) | Rust | Status |
|---|---|---|
| `pkg/sound/sound.go` (`Event`, `Success`, `Failure`) | `src/sound.rs` (`Event`) | done |
| `pkg/sound/sound.go` (`Play`) | `src/sound.rs` (`play`) | done |
| `pkg/sound/sound.go` (`playSound` GOOS switch) | `src/sound.rs` (`play_sound` cfg arms) | done |
| `pkg/sound/sound.go` (`runDetached`) | `src/sound.rs` (`run_detached`) | done |
| `pkg/sound/sound.go` (`playDarwin`, afplay Glass/Basso) | `src/sound.rs` (`play_darwin`, `cfg(target_os = "macos")`) | done |
| `pkg/sound/sound.go` (`playLinux`, paplay→printf bell) | `src/sound.rs` (`play_linux`, `cfg(target_os = "linux")`) | done |
| `pkg/sound/sound.go` (`exec.LookPath("paplay")`) | `src/sound.rs` (`look_path`, `cfg(target_os = "linux")`) | done |
| `pkg/sound/sound.go` (`playWindows`, PowerShell SystemSounds) | `src/sound.rs` (`play_windows`, `cfg(target_os = "windows")`) | done |

## Dependencies added

- **None** — std (`process`, `thread`, `fs`) + existing `tracing` only.

## Patterns

- Go `go func()` + `context.WithoutCancel(ctx)` → `std::thread::spawn(move || ...)`; the process runs to completion regardless of caller state (Go's WithoutCancel detaches cancellation; Rust threads are detached by nature).
- `runtime.GOOS` switch with `default: return nil` → `cfg(target_os = …)` arms + a `cfg(not(any(macos, linux, windows)))` no-op arm returning `Ok(())`.
- `exec.CommandContext(ctx, name, args...).Run()` with nil Stdin/Stdout/Stderr → `Command::new(name).args(args)` + `Stdio::null()` ×3 + `.status()` (waits like Go's `Run`); Go's `*ExitError` on nonzero exit → `io::Error::other(format!("{name} exited with {status}"))`.
- `exec.LookPath("paplay")` → manual PATH scan returning the first non-directory entry with any executable bit (`mode & 0o111`), mirroring Go's `findExecutable`.
- Go raw string `` `\a` `` → Rust raw string `r"\a"` (literal backslash-a; printf interprets the bell escape).

## Deviations

- **No `ctx` parameter on `play`**: Go's `Play(ctx, event)` immediately strips cancellation via `context.WithoutCancel(ctx)`; the ctx only carries slog context values, which this code never reads. `play(event)` is the faithful remainder.
- **Event logging**: Go logs `"event", event` as an int (0/1); Rust logs the variant name (`event = ?event` → "Success"/"Failure") — same information, more readable.
- **`printf` bell is silent in Go too**: Go's nil `Stdout` connects to `/dev/null` (verified against GOROOT `src/os/exec/exec.go`: "If either is nil, Run connects the corresponding file descriptor to the null device"), so the terminal-bell fallback writes the bell char to /dev/null. `Stdio::null()` reproduces this faithfully — the port does NOT "fix" it.
- **linux/windows paths not compile-verifiable on this host** (macOS): `play_linux`/`look_path`/`play_windows` follow the Go source line-for-line but only the darwin arm builds/tests here; the linux `look_path` test runs on linux CI only.
- **`look_path` is a minimal mirror** of `exec.LookPath` for slash-free names: Go additionally handles PATHEXT extensions (Windows) and slash-containing names (treated as direct paths); neither case arises for the constant `"paplay"`.

## Test coverage — Go `func Test` count ↔ Rust tests (gate step)

Go `pkg/sound` ships **no `*_test.go` files**: **0** `func Test` → the gate (Rust tests ≥ Go tests) is trivially satisfied.

**Additions** (beyond Go — pin `run_detached`/`look_path` semantics without emitting audio; `play()` itself is untested in both languages because it would emit real sounds on the test host):

| Go | Rust (addition) |
|---|---|
| (no Go test file) | `test_run_detached_success` (`cfg(unix)`, spawns `true`) |
| (no Go test file) | `test_run_detached_nonzero_exit` (`cfg(unix)`, spawns `false` → `*ExitError` analogue) |
| (no Go test file) | `test_run_detached_missing_command` (`cfg(unix)`, spawn failure) |
| (no Go test file) | `test_look_path_finds_and_missing` (`cfg(target_os = "linux")`, linux CI only) |

On this host (macOS): 3 Rust tests run; the linux-only test compiles out.