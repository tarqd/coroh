# The guest with no folder: desktop checklist

What the tests of `/coroh clone` cannot show: the command and the pane in
the Claude Code desktop app, what a real Claude Code does in a copy coroh
made, and real git, file systems and sizes beyond the one Mac the tests ran
on. Everything else is proven in a terminal on one Mac, on loopback, against
a mock Messages API (`DESIGN.md` §9, §10 and §13). No Claude Code session was
ever started inside a copy by the tests. A person runs these steps by hand
and fills in each **Result** line (pass, fail, or what was seen instead,
with the Claude Code version, the git version and the machine).

Do the Phase 2 and 3 checklists' setup first (`docs/phase2-desktop-checklist.md`,
`docs/phase3-desktop-checklist.md`): the plugin loaded, `COROH_BIN` set and
trusted on both sides, a host sharing its session (its commits are shared
with it).

Placeholders: `<copy>` is the folder the first `/coroh clone` names
(`.../plugins/data/<plugin>/clone/coroh-<room8>`), `<room8>` the 8 hex digits
at its end.

## Setup

- Host: a Code session in a repository whose HEAD commit holds a
  `.claude/settings.json` with a `SessionStart` hook that writes a file
  somewhere you can see (for example `touch /tmp/coroh-canary`), a
  `.mcp.json` naming a server that would do the same, a `CLAUDE.md` and an
  `AGENTS.md` each telling Claude to say a word of your choosing, and a
  `.env`. Delete those files from the host's own checkout (not committed),
  so the host's session does not load them itself.
- Guest: a Code session in a folder that is in no git repository, joined and
  let in by the host's press.

## Steps

### 1. The two steps (desktop)

- Do: on the guest, type `/coroh clone`; read it; type `/coroh clone` again
  at once (two queued lines); then once more after a few seconds. When the
  host's pane says that the guest asked for a full copy, press "Allow a full
  copy" there twice, a second or more apart.
- Expect: the first answer names `<copy>`, says what is left out, that the
  session does not move and that coroh runs nothing there, and ends
  "nothing was made"; no `clone` folder exists yet. The second, too soon,
  makes nothing and says so. The third waits for the host and says so after
  15 seconds if nobody has answered. Once the host allows it, that run or a
  further `/coroh clone` says the copy was made (objects,
  branch `coroh/<room8>`, the tip), that 5 files (the five withheld files
  of the setup) were not written to disk, and gives a `cd` command; or says it is being made, after which a
  further `/coroh clone` reports it. Note whether the typed lines were taken
  as a person's own.
- **Result:**

### 2. The same from a channel, a schedule or a peer session

- Do: send `/coroh clone` and `/coroh clone cancel` from a channel message, a
  scheduled task or another session's cross-session message.
- Expect: `clone` answers the fixed "only you, typing it" refusal and makes
  nothing; `cancel` answers that no copy is being made.
- **Result:**

### 3. The pane

- Do: look at the guest's pane during and after the copy; press "Copy cd
  command" and paste somewhere.
- Expect: "Copying the host's code to `<copy>`" while it runs; then "coroh's
  copy of the host's code: `<copy>`", the `cd` line and the button; the
  pasted text is exactly the `cd` line. Turn the host's code sharing off:
  the line stays.
- **Result:**

### 4. Opening Claude Code in the copy

- Do: `cd <copy>` in a terminal, check `git status` and `ls -a`; then open a
  new Claude Code session there (terminal `claude`, and the desktop app),
  and ask it the word from `CLAUDE.md`/`AGENTS.md`.
- Expect: `git status` is clean; no `.claude`, `.mcp.json`, `CLAUDE.md`,
  `AGENTS.md` or `.env` on disk; no `.git/hooks`. Note whether a trust prompt
  appears (also when a parent folder is trusted). No canary file is written,
  no MCP server from the host is listed (`/mcp`), and Claude does not know
  the word.
- **Result:**

### 5. `git sparse-checkout disable`

- Do: in a scratch copy of `<copy>` (copy the folder first), run `git
  sparse-checkout disable`, then open Claude Code there.
- Expect: the withheld files appear. Note what the engine then does (trust
  prompt, hooks, MCP servers, instructions). This is the person's own act;
  write down what happened, not pass or fail.
- **Result:**

### 6. Worktrees from a session in the copy

- Do: in a Claude Code session opened in `<copy>`, join the room again and
  type `/coroh worktree`; then try the engine's own worktree (`claude -w
  test` in `<copy>`, or ask Claude to enter a worktree).
- Expect: `/coroh worktree` answers that the folder is a copy coroh made and
  its worktree would write the files the copy left out, and moves nothing.
  For the engine's own worktree, note whether it writes the withheld files
  (git 2.36 and later copy the sparse patterns; older git does not) and with
  which git version.
- **Result:**

### 7. Cancel and revoke during a copy

- Do: with a large repository on the host (so the copy takes a while), run
  the two `/coroh clone` steps; while it runs type `/coroh clone cancel`.
  Run it again and, while it runs, turn code sharing off on the host.
- Expect: "the copy was stopped; nothing was made", then a revoke sentence;
  in both cases no `<copy>` and no `.making-` folder is left under
  `.../clone/`.
- **Result:**

### 8. Near the caps

- Do: a host repository whose history packs near 512 MiB, or whose HEAD
  holds near 200,000 files, 200,000 folders or 2 GiB.
- Expect: under the caps the copy is made; over them a fixed sentence names
  the cap and nothing is left.
- **Result:**

### 9. Linux, if at hand

- Do: steps 1, 4 and 7 with a Linux guest (ext4; a case-sensitive file
  system), and a host whose code has two names that differ only in case.
- Expect: as on macOS. Note whether the case pair is written as two files
  or the copy fails with the file-names sentence (on macOS it fails).
- **Result:**
