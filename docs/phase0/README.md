# Phase 0 probe sources

The throwaway probes behind the Phase 0 results in [DESIGN.md](../../DESIGN.md#9-phases)
and [the plan](../co-clauding-plan.md). They are kept as a record, not as
maintained code: nothing here is built or tested by the workspace or CI
(`members = ["crates/*"]` does not reach `docs/`).

- `coroh-probe/`: the probe mod (load with `claude --plugin-dir coroh-probe`).
  `/probe` opens a chat pane; `hooks/register.tsx` holds the other probes
  (a spawned ticker, a Unix-socket HTTP stream served by
  `scripts/sockserver.mjs`, environment and helper-binary checks,
  mod-made session copies through `vcs.isolate`, resume). `DESKTOP-CHECKLIST.md`
  lists the manual steps and what the terminal runs showed; the desktop
  steps were never run. The generated types (`.claude-plugin/types/`),
  `tsconfig.json` and `node_modules` are left out.
- `coroh-probe-pty/`: drives the real Claude Code in a PTY against the mock
  Messages API with the probe mod loaded, one scenario per run. It was built
  against `coroh-termtest` (now `crates/coroh-testkit`, trimmed: the
  `emu::all()` it calls is gone, use `emu::vt100`).
- `gix-spike/`: gix status, pack building and pack ingest compared with git
  (`cmp.sh` diffs `git status` with the spike's on a given repo).

Absolute paths in these files point at the scratch folders the probes ran
from; adjust them to run anything again.
