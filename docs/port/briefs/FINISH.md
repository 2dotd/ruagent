# Finish round (overrides your brief's "next" items)

The user asked to stop new migration work. Finish only what is incomplete, then hand over for push.

1. **Do not start any new Go package or module.** Ignore the remaining "next" items in your brief.
2. **Finish what you already started:** any module that is half-written, does not compile, has failing tests, or has a seam you were about to replace with code that already exists. If a module is too big to finish, stop it at a clean boundary: it must compile, its finished parts must be tested, and the rest is marked `pending` in your ledger.
3. **Make your crate green:** `powershell -NoProfile -File scripts/cargo-gate.ps1 test -p <your crate>` passes, with no `rustc` warnings. Never run bare `cargo`.
4. **Update your ledger** in `docs/port/<crate>.md` so it matches the code: ported, adapted, pending (with reason). Delete interim copies you no longer need.
5. **Report** to the coordinator in one line, then stop and wait:
   `[<agent>] status=ready-to-push crate=<crates> tests=<passed>/<total> pending=<short list>`

Rules unchanged: one agent per pane, no sub-agents, your own paths only, no state-changing git (pusher2 commits and pushes).
