# Phase 3 desktop checklist

What the Phase 3 tests cannot show: code sharing in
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
`<ticket>` the ticket in the invite `/coroh share` copies, `<code>` the pairing code a
guest's pane shows, `<host repo>` and `<guest repo>` two clones of the same
repository (the guest's a full clone, not shallow or partial), `<room>` the
first 16 hex characters of the host's endpoint id, `<log>` a log file path of
your choosing (`COROH_LOG=<log>` in the `env` block of user settings).

## Setup

- As in the Phase 2 checklist: load `plugin/coroh` in the desktop app, set
  `COROH_BIN=<coroh>` in the `env` block of your user settings, and type
  `/coroh trust` after the first `/coroh share` or `/coroh join` names the
  path. Do this on both machines or sessions.
- Host: a Code session in `<host repo>`, with at least two commits, one
  changed tracked file, one new untracked file that `.gitignore` does not
  exclude, and one ignored file.
- Guest: a Code session in `<guest repo>`, one commit behind the host. Step 4
  needs the guest on the desktop app; step 10 needs two machines on different
  networks.
- The host and the guest each keep a terminal open for `git` commands run by
  hand.

## Steps

### 1. The host's Repositories section

- Do: on the desktop host, `/coroh share`. Look at the pane's Repositories section.
  Then repeat in a second session whose folder is not a git repository (or is
  a subfolder of one).
- Expect: in the repository, the section names the folder of `<host repo>` (its last part) and the
  checkout (branch and short commit id), and has switches for commits and
  uncommitted changes, both on, and the box "[ ] allow full clones", off;
  nothing has to be pressed. The answer to `/coroh share` says the same in words, and the warning
  line at the top of the pane is readable to its end. In
  the plain folder: "Code sharing is not available:" and a reason. Note
  whether the section is easy to find in the docked tab, and whether the folder
  is the one you opened (a subfolder of a repository must not show the outer
  repository's folder: write down what it shows).
- **Result:**

### 2. Joining in the same repository, with no other gesture

- Do: on the guest, `/coroh join <ticket>` in `<guest repo>`; the host types
  the code. Touch nothing else on either side. Look at the `Join request`
  pane before admitting, then at the guest's Room view.
- Expect: it says "They'll see this conversation since you started sharing and
  can read this repository, uncommitted changes included."
  Within a few seconds of joining, the guest's Repositories section says "Same
  repository as the host" and "Uncommitted changes: shared by the host", and
  its Claude has the three tools of step 4. Nothing about code was asked of
  either person.
- **Result:**

### 3. The two switches, and the box for guests outside the repository

- Do: press the switch for uncommitted changes off, then on; the same for
  commits. Lock the room while code is shared.
  Then join a second guest from a folder in no repository and ask its Claude
  to clone the host's repository into a new folder you name. On the host
  look at the pane, then tick "allow full clones" and have the guest's Claude
  try again. Untick the box at the end.
- Expect: each switch takes one press either way, and the warning line at the
  top of the pane always says what is shared now. Lock says that guests
  already in keep reading. The guest's first try says that the host has not
  allowed full clones and nothing was made; the host gets a toast without a
  name, a closed pane opens again without taking the focus, the header says
  "! see Room", and the Repositories section says who asked. One press
  ticks the box. The second try makes the clone (the engine asks the guest's
  person about the call, with the folder in it). After the untick the clone
  is still there and a fetch into it is refused or no longer offered.
- **Result:**

### 4. The guest's three tools

- Do: with everything shared and the guest on the desktop app (default
  permission mode, not auto), ask the guest's Claude: "what has the host
  changed but not committed?", then "show the diff of one of those files",
  then "fetch the host's commits". In the guest's terminal, run
  `git for-each-ref refs/coroh`, `git log --all --oneline -5` and `git
  status`.
- Expect: the tools are `mcp__coroh__code_changes`, `code_diff` and
  `code_fetch`; the fixed join row for code ("[coroh] The host shares this
  repository's commits and uncommitted changes; ...") appears once. Note whether the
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
  ask its Claude what the host changed.
- Expect: before the fetch the pane shows the host's checkout against the last
  fetch ("host is at ... ; you fetched ..."). After (a) the Repositories section lists
  the changed settings paths under the warning "These commits change project
  settings or instructions. They take effect in your session only if you
  merge or check them out:" and the fetch's answer says the same. In (b) the
  pane says that the host's repository is not in this session's folder and
  that your Claude can clone it once the host allows full clones, and of the
  `code_*` tools that guest's Claude has only `code_clone`. The host's Code
  section lists that guest as "not in this repository".
- **Result:**

### 6. (Removed: coroh makes no worktrees any more)

### 7. A mod reload in a live room

- Do: first, on the host with code sharing on, reload the mod (edit a file
  under the loaded `plugin/coroh` and save, or the app's own reload). Then try
  to turn each switch off and on from the pane. Second, on the guest, with a
  fetch behind it, reload the mod and ask the guest's Claude for
  `code_changes`.
- Expect: the host's room survives and the Repositories section comes back with the
  same grant, but code sharing can then only be turned **off**: a turn-on
  answers that coroh was reloaded since you shared and that the key that turns
  it on is kept only in the memory of the load that shared; `/coroh stop` and
  `/coroh share` again make a new key. The guest's tools come back (or are
  re-registered once, with no duplicates). Note whether the engine
  raised `session.start` and whether `<log>` shows a re-attach.
- **Result:**

### 8 and 9. (Removed with step 6)

### 10. One real two-machine fetch over a relay

- Do: two machines on different networks, neither with `COROH_NO_RELAY`
  set, each with a clone of one repository of at least a few hundred MB of
  history if you have one. The host shares; the guest joins, then fetches. Note the time, and whether the guest's pane reaches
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
the host and the guest on the desktop app, after steps 1 to 5 above (both
in the same repository, the host sharing its code). `<guest16>` is the
first 16 hex characters of the guest's identity (the host's
`offers_list` answer and the pane's taken line show the ref whole).

### 11. Offers are open with nothing to turn on

- Do: right after sharing and joining, look at the Offers section (host,
  Room view) and the Offer section (guest, Room view). Then press `Stop` next to
  commits in the host's Repositories section, look again, and press `Turn on`.
- Expect: neither Offers section has a switch or a button. The host's says no
  guest has offered anything; the guest's says "The host is taking offers."
  The host's standing line
  at the top (and, in the desktop app, again right above the chat input)
  says guests can offer commits. After `Stop` the host's section
  says "Offers are closed while code sharing is off." and the guest's "The
  host is not taking offers."; `Turn on` brings the first state
  back.
- **Result:**

### 12. The tools appear, and an offer reaches the pane

- Do: on the guest, commit once on top of the fetched
  `refs/coroh/<room>/host` (on a branch of your own),
  then ask the guest's Claude to offer that commit to the host. On the
  host, ask Claude what the guests offered.
- Expect: the guest's Claude has `code_offer` and `code_offer_status` (and
  one row saying to use them only when you ask); the app may ask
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

- Do: with a long chat transcript on both sides, switch to the Room view
  and back to Chat while offers are listed, and while a take runs.
- Expect: Room opens at its start with the Offers (or Offer) section
  reachable by scrolling; Chat returns to its end with the newest rows and
  the chat input in view; a new offer's notice does not move the view the
  person is reading. Note anything that jumps.
- **Result:**
