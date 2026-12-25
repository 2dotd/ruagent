# Stop now (overrides FINISH.md)

The user is shutting down all port agents. The coordinator finishes the remaining work.

1. Stop at the nearest safe point (at most ~10 minutes): finish the edit you are in the middle of so no file is half-written. Do not start anything new.
2. If your crate does not compile because of your own change, make it compile (smallest change, or revert your last unfinished edit). Check with `powershell -NoProfile -File scripts/cargo-gate.ps1 check -p <crate> --tests`. Do not run the full test suite.
3. Update your ledger `docs/port/<crate>.md` with a section `## Remaining work` at the end, listing everything that is incomplete or pending:
   - item, Go source path, current state (not started / partial / done but failing), files involved, and the next concrete step
   - known failing tests or build errors with the first error line
   - seams/interim copies that must be replaced, and by what
4. Send the coordinator one line, then stop and do nothing else:
   `[<agent>] status=stopped crate=<crates> compiles=<yes|no> remaining=<count> ledger=docs/port/<crate>.md`

No state-changing git. One agent per pane, no sub-agents.
