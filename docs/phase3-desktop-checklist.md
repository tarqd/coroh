# Phase 3 desktop checklist

What the Phase 3 tests cannot show: code sharing and the guest's worktree in
the Claude Code desktop app, and over a real network. Everything else in
Phase 3 is proven in a terminal on one Mac, on loopback, against a mock
Messages API (`DESIGN.md` §9 and §13). Nothing here has been run on the
desktop app, on Linux or over a relay. A person runs these steps by hand and
fills in each **Result** line (pass, fail, or what was seen instead, with the
Claude Code version and the machine).

The Phase 2 steps (`docs/phase2-desktop-checklist.md`) come first: do at least
its steps 2, 7 and 14 before these, so you know the pane, a reload and a
desktop guest behave at all.

Placeholders: `<coroh>` is the absolute path of a coroh binary
(`cargo build --release --locked -p coroh-cli` makes `target/release/coroh`),
`<ticket>` the ticket `/coroh share` prints, `<code>` the pairing code a
guest's pane shows, `<host repo>` and `<guest repo>` two clones of the same
repository (the guest's a full clone, not shallow or partial), `<room>` the
first 16 hex characters of the host's endpoint id and `<room8>` the first 8
(the guest's pane and the worktree's answer show `<room8>` in the branch
`coroh/<room8>`), `<data>` the plugin's data folder (`CLAUDE_PLUGIN_DATA`:
the worktree is under `<data>/wt/coroh-<room8>`), `<log>` a log file path of
your choosing (`COROH_LOG=<log>` in the `env` block of user settings).

## Setup

- As in the Phase 2 checklist: load `plugin/coroh` in the desktop app, set
  `COROH_BIN=<coroh>` in the `env` block of your user settings, and type
  `/coroh trust` after the first `/coroh share` or `/coroh join` names the
  path. Do this on both machines or sessions.
- Host: a Code session in `<host repo>`, with at least two commits, one
  changed tracked file, one new untracked file that `.gitignore` does not
  exclude, and one ignored file (so the counts in step 2 are not zero).
- Guest: a Code session in `<guest repo>`, one commit behind the host. Steps
  4 and 6 to 9 need the guest on the desktop app; step 10 needs two machines
  on different networks.
- The host and the guest each keep a terminal open for `git` commands run by
  hand.

## Steps

### 1. The host's Code section

- Do: on the desktop host, `/coroh share`. Look at the pane's Code section.
  Then repeat in a second session whose folder is not a git repository (or is
  a subfolder of one).
- Expect: in the repository, the section shows "Folder: `<host repo>`" and the
  checkout (branch and short commit id), and two switches reading "Commits:
  not shared" with a "Share commits" button, and "Uncommitted changes: not
  shared" with "Share uncommitted changes". It also shows the note "Lock
  stops new joins. It does not stop code sharing; use the switches above." In
  the plain folder: "Code sharing is not available:" and a reason. Note
  whether the section is easy to find in the docked tab, and whether the folder
  is the one you opened (a subfolder of a repository must not show the outer
  repository's folder: write down what it shows).
- **Result:**

### 2. `/coroh code`: the two steps

- Do: with a guest let in (Phase 2 step 2), type `/coroh code` in the desktop
  composer. Read the answer, then type `/coroh code` again at once (within a
  second, for example by sending both lines quickly), then once more after
  a few seconds. Repeat, but this time make a commit between the first and
  the second step.
- Expect: the first answer is display only and names the folder, the branch
  and commit, the number of changed files and of new files, that new files
  that `.gitignore` does not exclude are sent whole (up to 8 MiB each, 64 MiB
  together), that nothing is checked for secrets, and that guests you already
  let in can come back unless you kick them or lock the room. A second
  `/coroh code` less than a second later answers that code sharing was not
  turned on because it came too soon. After a few seconds the second turns it
  on and the answer says so. When a commit was made in between, the second
  step shows the consent again, starting "Your checkout changed since you
  were asked.", and a third `/coroh code` is needed. Nothing typed after
  `/coroh code` turns anything on. Note whether the desktop composer sends two
  lines typed in quick succession as two commands.
- **Result:**

### 3. The pane's switches and the standing warnings

- Do: stop sharing code (`/coroh code off`). In the pane, press "Share
  commits" once and read the notice, then once more. Do the same for "Share
  uncommitted changes". Press "Lock" then look at the Code section. Press
  each switch's stop button once.
- Expect: the first press of each switch only says what it exposes (the same
  words as the first `/coroh code`); the second press turns that level on and
  a warning line stands at the top of the pane while it is on ("guests can
  copy the commits your checkout is on, with their history, each time they
  ask", "guests can list and read your uncommitted changes, including new
  files that .gitignore does not exclude; they are not checked for
  secrets"). Locking does not turn code sharing off (the note says so). A
  stop button takes effect on the first press and removes its warning. A
  guest's read of your uncommitted changes later shows as a line under the
  Code section (at most one notice a minute per guest). Note whether two
  quick presses count as two presses (they should not: a second press less
  than a second after the first does nothing and the first press's notice
  stays).
- **Result:**

### 4. The guest's three tools

- Do: with both levels on and the guest on the desktop app (default
  permission mode, not auto), ask the guest's Claude: "what has the host
  changed but not committed?", then "show the diff of one of those files",
  then "fetch the host's commits". In the guest's terminal, run
  `git for-each-ref refs/coroh`, `git log --all --oneline -5` and `git
  status`.
- Expect: the tools are `mcp__coroh__code_changes`, `code_diff` and
  `code_fetch`; the fixed join row for code ("[coroh] The host of the shared
  session lets guests see their code. ...") appears once. Note whether the
  first call of each asks for permission, and what the dialog says (the
  fetch is not read-only). The answers are framed (a `<coroh-code ...>`
  block); an ignored file is never listed; the fetch answers with counts,
  the host's branch and head and a list of subjects, and `git for-each-ref`
  shows `refs/coroh/<room>/host` (and `host-wip` when the snapshot came
  with it). `git status` is unchanged: nothing merged or checked out. The
  guest's checkout and branches are as they were. Ask for the fetch twice: the
  second says "No new commits: this repository already had all of them."
- **Result:**

### 5. The guest's pane: staleness, other repository, project settings

- Do: on the host, make a commit; look at the guest's pane and status row.
  Have the guest fetch. Then: (a) commit a change to `.claude/settings.json`
  (or `CLAUDE.md`) on the host and fetch again; (b) join a second guest from
  a different repository (a folder that is not a clone of `<host repo>`) and
  ask its Claude to fetch.
- Expect: before the fetch the pane shows the host's checkout against the last
  fetch ("host is at ... ; you fetched ..."). After (a) the Code section lists
  the changed settings paths under the warning "These commits change project
  settings or instructions. They take effect in your session only if you
  merge or check them out:" and the fetch's answer says the same. In (b) the
  pane says the folder "is a different repository from the host's" at join
  already, nothing is downloaded, and `code_changes` and `code_diff` still
  work.
- **Result:**

### 6. `/coroh worktree` and the desktop's cd notice

- Do: on the desktop guest, in `<guest repo>`, type `/coroh worktree`. Then
  look at the answer and the pane; run `pwd` and `git branch --show-current`
  with `!` in the composer; open the app's Changes panel; click "Copy cd
  command" and paste it into the `!` shell; ask the guest's Claude to run
  `pwd` and `git branch --show-current` through its Bash tool and to call a
  coroh tool; reload the mod once, then ask again.
- Expect: the answer reads "This session now works in `<data>`/wt/coroh-`<room8>`
  on branch coroh/`<room8>`. Your own shell (! commands) and the Changes panel
  may still be in the old folder: run cd '...'", and says it starts at your own
  HEAD and holds committed files only, with your uncommitted edits staying in
  the old folder. Claude's Bash and the coroh tools run in the copy; the
  room carries on (the tools stay, the pane stays). Note, on desktop: whether
  the `!` shell and the Changes panel stay in the old folder until you `cd`
  (Phase 0 saw the shell stay and the panel still read "main → working tree"), whether "Copy cd command" copies or says
  "could not copy here", whether the copy's branch `coroh/<room8>` is shown
  by the Changes panel after the `cd`, and whether a session that is already
  in one of Claude Code's own worktree sessions answers "this session is
  already in a worktree; coroh did not move it". Also try `/coroh worktree`
  from a session in a linked worktree of `<guest repo>`: the answer should
  say the copy starts from that worktree's HEAD.
- **Result:**

### 7. A mod reload in a live room

- Do: first, on the host with code sharing on, reload the mod (edit a file
  under the loaded `plugin/coroh` and save, or the app's own reload). Then try
  to turn each level off and on from the pane and by `/coroh code`. Second, on
  the guest, in the worktree of step 6, with a fetch behind it, reload the mod
  and ask the guest's Claude for `code_changes`, then try `/coroh worktree
  leave`.
- Expect: the host's room survives and the Code section comes back with the
  same grant, but code sharing can then only be turned **off**: a turn-on
  answers that coroh was reloaded since you shared and that the key that turns
  it on is kept only in the memory of the load that shared; `/coroh stop` and
  `/coroh share` again make a new key. The guest's tools come back (or are
  re-registered once, with no duplicates), the pane shows the worktree line
  again, and `leave` works from a reloaded mod. Note whether the engine
  raised `session.start` and whether `<log>` shows a re-attach.
- **Result:**

### 8. Leave, discard and the room ending

- Do: in the guest's worktree of step 6, make one commit and one uncommitted
  change there. Have the host `/coroh stop`. Then type `/coroh worktree
  leave`; then `/coroh worktree` again; then `/coroh worktree discard` once,
  read it, and (only when you mean it) a second time a few seconds later.
- Expect: after the room ends the session stays in the worktree and the pane
  says "The room ended; this session stays in coroh's worktree, which is
  yours." with the `leave` and `discard` line. `leave` goes back to the old
  folder and keeps the worktree. The second `/coroh worktree` enters the
  same copy ("the worktree coroh kept for this room"). The first `discard`
  removes nothing and says what would be lost (the commit and the
  uncommitted change); a second one less than a second later is refused; a
  second after that removes the folder, its record and the branch
  `coroh/<room8>`, and the session returns to the old folder. Check `git
  worktree list` and `git branch` in `<guest repo>`. Also ask the guest's
  Claude to use ExitWorktree with remove: the copy must stay.
- **Result:**

### 9. Quitting, with a clean and a dirty copy

- Do: two runs. (a) Move into a copy (step 6), change nothing, quit the
  desktop app or end the session. (b) Move into a copy, commit once in it,
  quit, choosing in the app's dialog first "Keep" and then, in another run,
  "Remove". Then start Claude Code again in `<guest repo>`.
- Expect: (a) no dialog; the folder under `<data>/wt`, its record and the
  branch are gone and the guest's checkout is as it was. (b) the engine's
  dialog asks about the unpublished work; "Keep" keeps everything. "Remove"
  also keeps the copy (coroh removes work only by `/coroh worktree discard`
  typed twice) and says so; the engine's own transcript line may still say
  "Removed worktree" (an engine display issue). The next start shows a
  line naming the kept copy, its branch and `--worktree coroh-<room8>`;
  `--resume <id> --worktree coroh-<room8>` reopens the same copy. Note
  what the desktop app shows at quit and on resume (every run so far was in a
  terminal). Also, with the copy open in one session, start a second one in
  `<guest repo>` with `--worktree coroh-<room8>`: it is refused ("another
  Claude Code session is working in coroh's worktree for this room"); a
  second session started there without `--worktree` names the copy as in
  use at its start, and nothing it does removes the first session's copy.
  Note what the app shows for the refused launch.
- **Result:**

### 10. One real two-machine fetch over a relay

- Do: two machines on different networks, neither with `COROH_NO_RELAY`
  set, each with a clone of one repository of at least a few hundred MB of
  history if you have one. The host shares and turns code on; the guest
  joins, then fetches. Note the time, and whether the guest's pane reaches
  "You fetched the host's current HEAD." Then, if you can, repeat over a
  slow link (a throttled connection below 128 kbit/s, which coroh cuts).
- Expect: admission, chat, `code_changes`, `code_diff` and `code_fetch` work
  as on loopback. Record how long the fetch took and the pack size. On a
  link slower than 16 KiB a second the fetch ends with the fixed sentence
  "the link to the host was too slow, or the fetch took too long; nothing was
  kept", with no ref moved. Nobody has
  measured any of this.
- **Result:**

## Offering work back (protocol v11)

Built after the guest with no folder, in the same terminal-and-mock-API
way (`DESIGN.md` §9 "Offering work back, results", §10 and §13; the
end-to-end run is `crates/coroh-cli/tests/e2e_offer.rs`). These steps need
the host and the guest on the desktop app, after steps 1 to 5 above (the
guest has fetched the host's commits at least once). `<guest16>` is the
first 16 hex characters of the guest's identity (the host's
`offers_list` answer and the pane's taken line show the ref whole).

### 11. The two switches, by two presses each

- Do: host, Room tab, Offers section: press "Take work from guests" once,
  read the line, press it again (more than a second later). Guest, Room
  tab, Offer section: press "Offer work to the host" once, then again. Then
  type `/coroh take` and `/coroh offer` once each, the switches already on.
- Expect: each first press posts nothing and shows the consent (the host's
  names the folder and how many guests are in, the guest's says commits go
  as they are, `.env` files and `CLAUDE.md` included); each second press
  turns it on. The host's pane shows the standing line "guests can offer
  commits; taking an offer copies them into this repository under
  refs/coroh/, nothing more" at the top and, in the desktop app, again
  right above the chat input; there the first press's question is shown
  again above the chat input too, and while someone asks to join, "Join
  requests: N waiting, at the top of the pane" (the box itself stays at the
  top). Note whether, with the pane at its end, the question is in view
  without scrolling. The two commands list the offers ("no guest
  has offered anything", "nothing is offered"). Also turn both off and on
  again with the commands typed twice: note whether the app takes a typed
  command as the person's own (if not, it answers "only you, typing it,
  can run that /coroh command; nothing was done" and nothing changes).
- **Result:**

### 12. The tools appear, and an offer reaches the pane

- Do: on the guest, commit once on top of the fetched
  `refs/coroh/<room>/host` (in coroh's worktree or a branch of your own),
  then ask the guest's Claude to offer that commit to the host. On the
  host, ask Claude what the guests offered.
- Expect: the guest's Claude has `code_offer` and `code_offer_status` (and
  one row saying it may offer commits only when you ask); the app may ask
  permission at its first use (note what it asks). The answer names the
  offer's number and commit count. The guest's Offer section shows
  `#1 <7 hex> · 1 commit on <7 hex> · offered` with a Withdraw button. The
  host's Offers section shows `#1 <guest name> · 1 commit on <7 hex> · tip <7 hex> · open` with
  Take and Drop, the header says `Offers: 1 open`, and a notice says "a
  guest offered work: see Room". The host's Claude has `offers_list`,
  `offer_take` and `offer_drop`, and its `offers_list` answer is a
  `<coroh-offer kind="list">` block. `git for-each-ref refs/coroh/` on the
  host shows no new ref yet.
- **Result:**

### 13. A take

- Do: on the host, press Take on the offer (or ask Claude to take it).
  Before and after, in `<host repo>`: `git status`, `git branch -v`,
  `git for-each-ref`, `ls .git/hooks`.
- Expect: the row shows "being copied", then `#1 <guest name> · taken:
  refs/coroh/<room>/from/<guest16>/1` with Copy ref and Drop; the guest's
  row says "taken by the host". `git rev-parse` of that ref is the guest's
  commit; status, branches, HEAD and hooks are as before; nothing is
  checked out. Copy ref puts exactly the ref on the clipboard (note
  whether the app's clipboard took it). `git log` of the ref shows the
  guest's commit. After `/coroh stop` the ref is still there and the
  pane's end lines say how many taken offers stay as refs.
- **Result:**

### 14. The pane's scroll position with the new sections

- Do: with a long chat transcript on both sides, switch to the Room tab
  and back to Chat while offers are listed, and while a take runs.
- Expect: Room opens at its start with the Offers (or Offer) section
  reachable by scrolling; Chat returns to its end with the newest rows and
  the chat input in view; a new offer's notice does not move the view the
  person is reading. Note anything that jumps.
- **Result:**
