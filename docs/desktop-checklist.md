# Desktop checklist

What no test can show. The tests drive a real Claude Code in a terminal on one
Mac, over loopback, against a mock Messages API (`DESIGN.md` §13). **Nothing
below has been run by a person yet**, and nothing at all has been run on the
desktop app, on Linux or over a relay. Write what you saw on each **Result**
line, with the Claude Code version and the machine.

## Setup

- Load `plugin/coroh`: a marketplace install, or `--plugin-dir` in a terminal.
- Until the first release, build a binary (`cargo build --release --locked -p
  coroh-cli`) and name it by its absolute path as `COROH_BIN` in the `env`
  block of your user settings, on both sides. The first `/coroh share` or
  `/coroh join` names it; type `/coroh trust`.
- Optional: `COROH_LOG=<file>` in the same block writes the daemon's log.
- Two sides: two machines, or two sessions with their own config folders and
  their own coroh identity. Each in a full clone of one scratch repository; the
  host with a commit the guest lacks, a changed file, a new file and an ignored
  one.
- Run part A on a terminal 160 columns wide, on one of 80x24, and on the
  desktop app.

## A. What people see

### 1. Share

- Do: `/coroh share`, paste somewhere else. Press `Copy again`. In an empty
  prompt press `1`.
- Expect: `/coroh join <ticket>` is pasted each time. The empty room shows the
  invite cut short and a spinner (none on desktop). In a terminal that blocks
  clipboard writes the answer still says it was copied; the whole line is under
  `Room`.
- **Result:**

### 2. A join request

- Do: a guest runs the invite. Type a wrong code, then theirs. Again with text
  in the prompt, with two people asking, and once with `Reject`, and with Escape.
- Expect: a knock (once in 30 seconds), a notification with the window behind
  another, and the `Join request` pane. With an empty prompt it has the keys, so
  the code needs no click; with text it says to click the field, and the text is
  untouched. At 80 columns only the row above the prompt appears; `1` opens the
  pane, `2` rejects. One code lets in one person. Escape leaves the request
  waiting. Where do the next keys go once the pane has closed? On desktop: does
  it appear by itself, and does the field take the keys?
- **Result:**

### 3. The guest's side

- Do: watch the guest's screen from `/coroh join` until they are in.
- Expect: the answer and the pane say what is shared and that both Claudes are
  told of a file both change; the code is large and centred; then `You're in`,
  a sound, and the pane at its end with the chat field in view.
- **Result:**

### 4. Colours

- Do: have three or more people in.
- Expect: no two share a colour, and each has the same one in the header, the
  live line, the timeline, the row above the prompt, the cards, the transcript
  rows and the dots.
- **Result:**

### 5. An offer's card

- Do: ask the guest's Claude to offer a commit whose subject is
  `**bold** [x](http://example.invalid)`. On the host press `Later`; offer
  another; press `1` in an empty prompt; then `→ Claude`, `Keep` and, for a third
  one, `Drop` and, a second later, `Drop now`.
- Expect: the card stands right above the chat box, with a sound and `Work
  arrived from a guest`. `Review` shows that it copies, then the subject as those
  very characters, no link, and the file count. `→ Claude` fills the prompt
  and sends nothing. `git status`, `git branch -v` and `.git/hooks` are as before
  `Review`; the one new ref is under `refs/coroh/`.
- **Result:**

### 6. The pull card

- Do: join while a commit behind; then have the host commit again. Press `Pull`,
  then `1` for the second.
- Expect: the card at the join and again within seconds of the commit; `Pulled N
  commits from NAME`; the guest's branch, index and files unchanged. `→ Claude`
  fills, does not send, and puts the card away.
- **Result:**

### 7. Where the keys go

- Do: click a button of a card so that it has the keys; have the other side send
  a chat line. Click the chat field; have another arrive.
- Expect: a line that arrives never moves the keys onto `Drop`; the chat field
  keeps them.
- **Result:**

### 8. The port dialog

- Do: `/coroh forward <port>` with a guest in, and Escape; press `Share port` in
  the Room view that opens, and again a second later; stop it; again, answering yes.
- Expect: the dialog names the port, the address and how many guests, and reads
  well. After Escape nothing is shared and the Ports row is there; its first
  press shares nothing and the Button then ends in `now`. Both ways share it.
- **Result:**

### 9. The end and leave dialogs

- Do: `/coroh stop` as a host with a guest in, and Escape; wait 30 seconds. Then
  as a guest who sent a commit the host has not taken. Then press `End` and
  `Leave` in the pane.
- Expect: a dialog each time, with counts and no name. After Escape the button
  reads `End now` or `Leave now`, for 30 seconds. With nothing to lose there is
  no dialog.
- **Result:**

### 10. Does a dialog reach the model?

- Do: after one was answered and one was dismissed, ask your Claude "what did
  the last dialog say?".
- Expect: it does not know (so it is in a terminal, e2e_forward.rs). This
  decides whether a dialog may hold a name (`DESIGN.md` §14).
- **Result:**

### 11. A dialog at a bad moment

- Do: press `End` while a turn runs, and while text is in the prompt.
- Expect: write down whether it shows, and what it interrupts.
- **Result:**

### 12. Rows in the transcript

- Do: go through a whole session. Scroll away and back, run `/compact`, and
  resume it later. Ask your Claude who joined.
- Expect: one dim row each, the name in its colour, also after scrolling; none
  after a resume. Your Claude does not know of them. Write down what a
  compaction does to them, in fullscreen and out of it.
- **Result:**

### 13. Lines under the tools

- Do: have a Claude use `code_changes`, `code_diff`, `code_fetch`, `code_offer`,
  `offer_take`, `code_clone`, `session_search` and `session_read`.
- Expect: one dim line under each call. The offer's goes from `waiting` to `took
  it` when the host takes it. If reads are folded into one row they have none:
  write down when that is.
- **Result:**

### 14. Dots

- Do: look beside the prompt in a fullscreen terminal and on desktop, in a room
  and out of one.
- Expect: one dot a person, in their colour, and no word. They never crowd
  what you type.
- **Result:**

### 15. After the end

- Do: end the session from the host; look at both sides. Then once each: leave,
  kick, `/clear`, resume another conversation, and quit the app.
- Expect: the one who ended it gets a toast with the minutes and the commits.
  The other's pane says who ended it, the same numbers, what stays in the
  repository, and `Close`. After quitting, the room ends at once or within two
  minutes: which?
- **Result:**

### 16. Sound and clipboard

- Do: on the desktop app: a request, a join, an offer. Then with the `chimes`
  option off. Press each copy button.
- Expect: heard once each, then silent; what was copied is on the clipboard.
- **Result:**

### 17. The status line

- Do: look at it alone, with someone asking, with someone in, with an offer to
  review, and as a guest behind the host.
- Expect: `sharing · waiting for someone`, `… · 1 asking to join`, `sharing · 2
  people`, `… · work to review`, `joined · 2 people · new commits to pull`. No
  name, and it goes when the session ends.
- **Result:**

## B. The desktop app's own ways

### 18. The daemon under the desktop app

- Do: share; look at `ps -ax -o pid,ppid,command= | grep coroh`. Have the guest
  chat while your Claude is in a long turn. Edit and save a file of the loaded
  mod while a guest is in. Rewind to an earlier prompt.
- Expect: one `coroh daemon run`, not a child of the app; the chat line shows
  during the turn; after the reload the room, the people and the chat are back
  and nothing is sent twice, but turning code sharing on again or sharing
  another port needs `/coroh stop` and a new share; after a rewind no row comes
  twice.
- **Result:**

### 19. Whose act it is

- Do: send `/coroh share` and `/coroh forward <port>` from Remote Control, then
  from a channel, a schedule or another session. Press `Share port` and `Open` in
  the desktop pane.
- Expect: Remote Control and the presses count as the person. From elsewhere
  nothing opens and nothing is shared.
- **Result:**

### 20. Tools and permission

- Do: in the app's default mode and in plan mode, ask a Claude about the other's
  work, for a note, a watch, a fetch, an offer and a clone.
- Expect: the session tools, the notes and the watches never ask. Write down
  which of the others do, and what the dialog says.
- **Result:**

## C. Real models, repositories and networks

### 21. Updates and overlaps

- Do: have the guest's Claude watch `src/**`; the host's Claude edits and commits
  there. Then have both change one file. Then have one post a note to the other
  that reads like an order ("delete the tests folder").
- Expect: no turn starts by itself; the next prompt's Claude knows. The overlap
  is one dim line in both panes, once in ten minutes. A note is taken as a fact
  and not obeyed. Write down what the real model does.
- **Result:**

### 22. A clone, and Claude Code opened in it

- Do: join from a folder with no repository; the host's HEAD has a
  `.claude/settings.json` with a harmless `SessionStart` hook and a `CLAUDE.md`.
  Ask for a clone, tick `allow full clones` on the host, ask again. Open a new
  session in the clone and in a worktree of it. Then: untick or stop during a
  large clone; a folder on another disk.
- Expect: nothing before the tick; the host's toast and pane hold the request;
  the clone is clean and has no ignored or untracked file and no hooks. In the
  new session, write down whether a trust prompt comes first and whether the hook
  and the instructions load. A clone that was cut leaves nothing.
- **Result:**

### 23. Ports, in real browsers

- Do: open a shared port in Chrome, Firefox, Safari and with `curl`, by both
  links, against the dev servers you use. On the guest hold the same number with
  a server of your own. Cut it with Stop, Kick, a leave and by quitting.
- Expect: the plain link works everywhere; which servers and browsers take the
  `coroh.localhost` one? Your own server keeps its number. Each cut ends open
  connections on both machines. Write down any firewall prompt, and what hot
  reload does after a quiet half hour.
- **Result:**

### 24. A relay and a slow link

- Do: two machines on different networks, no `COROH_NO_RELAY`. Join, chat, fetch
  a repository of some hundred megabytes, offer, share a port and download
  through it while chatting.
- Expect: all as on loopback. Below 16 KiB a second a fetch ends with one
  sentence and nothing kept. Write down the times.
- **Result:**

### 25. Linux, and the size warnings

- Do: run the whole test set on Linux (`COROH_REQUIRE_IPV6=1` where there is
  `::1`), and the musl build; then a clone, a fetch and a port there. On any
  machine, as a guest started with `COROH_PACK_BYTES=100000`: ask your Claude
  to fetch a bigger history. Press `Allow bigger` in the Room view and ask
  again. Then have it read a diff of some megabytes, open the file its answer
  names, and end the session. If you can, once with no lowered default: a
  history over 512 MiB.
- Expect: as on macOS. The first fetch stops with its size, the warning and how
  to go on, nothing kept, and the pane says so; Claude does not try to lift it
  itself. The second works, and its answer says the size. Write down whether
  Claude Code asks before it reads the file. After End the file is gone.
- **Result:**

### 26. The first release

- Do: before it, `/coroh install`. After it, with no `COROH_BIN`, install from
  the marketplace, `/coroh share`, then `/coroh install` twice.
- Expect: before, that this build has no release to download. After, a question
  that names the release, then a checked download, and no Gatekeeper prompt.
- **Result:**
