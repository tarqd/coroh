# Phase 2 desktop checklist

What the Phase 2 tests cannot show: the coroh mod in the Claude Code
desktop app. Everything else in Phase 2 is proven in a terminal against a
mock Messages API (`DESIGN.md` §13). A person runs these steps by hand and
fills in each **Result** line (pass, fail, or what was seen instead, with
the Claude Code version and the machine).

Placeholders: `<coroh>` is the absolute path of a coroh binary
(`cargo build --release --locked -p coroh-cli` makes
`target/release/coroh`), `<ticket>` the ticket in the invite `/coroh share` copies,
`<code>` the 4-character code a guest's pane shows, `<runtime>` the daemon's
directory (`$COROH_RUNTIME_DIR`, else `$XDG_RUNTIME_DIR/coroh`, else
`/tmp/coroh-<uid>`), `<sid>` the 16-hex name of the session's files there,
`<log>` a log file path of your choosing.

## Setup

- Load `plugin/coroh` in the desktop app: a marketplace install from this
  repository (`/plugin install coroh --marketplace <owner>/<repo>`), or a
  local marketplace pointing at a checkout.
- Until the first release, name the binary yourself: `COROH_BIN=<coroh>` in
  the `env` block of your user settings (step 6 checks that it arrives).
  The first `/coroh share` then names the path; type `/coroh trust`.
- For steps 1 and 7, also set `COROH_LOG=<log>` there: the daemon writes
  its log to that file.
- A guest: a second machine, or a second Claude Code session (terminal or
  desktop) with its own config folder. Most steps need one; step 14 needs
  the guest on the desktop app, and step 16 a Remote Control client
  connected to the host's desktop session.

## Steps

### 1. The feed during a prompt, and its transport

- Do: on the desktop host, `/coroh share`, let a guest in (step 2), then
  send Claude a prompt that takes a while (for example "count slowly to
  50, one number per line"). While it runs, have the guest send a chat
  line.
- Expect: the guest's line appears in the host's pane while the prompt is
  still running, not after it ends. Which transport the mod settled on:
  `<log>` holds `feed request` lines; any with `wait=Some` mean long-poll;
  a `coroh bridge watch` process naming `<runtime>/<sid>.sock` (in
  `ps -ax -o command=`) means the child; neither means the stream.
- **Result:**

### 2. The pane from a typed `/coroh share`, and its inputs

- Do: type `/coroh share` in the desktop composer. Have a guest run
  `/coroh join <ticket>`. Type `<code>` into the `Join request` pane (click
  its field first if it has no keys), then Enter. Click the chat field of the
  coroh pane, type a line, Enter.
- Expect: the coroh pane opens (a docked tab) with the invite; the code field and the chat field take keys (note whether a
  click was needed first, as in the terminal); the guest is let in; the
  guest sees the chat line. Neither the code nor the chat line appears in
  the conversation.
- **Result:**

### 3. Forward to Claude against the desktop composer

- Do: with a guest in, have the guest send a chat line. In the host pane,
  click `→ Claude` beside it, once with an empty composer and once with
  some text already typed there.
- Expect: the composer holds `<coroh-message from="…" peer="…">`, the
  line, `</coroh-message>`; with text already there, the frame is
  appended after it (not replacing it); a notice says "the line is in
  your prompt box: read it, then press Enter to send it to Claude".
  Nothing is sent until you press Enter.
- **Result:**

### 4. The status row and what is shared

- Do: while sharing with one guest in, look at the area around the
  composer and at the pane. Press `Room`, then `Unlock`/`Lock`.
- Expect: a status row reading like "coroh: sharing · 2 people" is
  visible. The header names both people, each with a dot in a colour of
  their own, and a live line says what a Claude is doing while it works
  (no spinner on desktop). In the Room view, under Details, `What is
  shared` holds the standing sentences ("sharing this session: …", "a
  guest was let in: …", and "the room is unlocked: …" while it is).
- **Result:**

### 5. Processes from the desktop app

- Do: `/coroh share` from the desktop app, then quit nothing and run
  `ps -ax -o pid,ppid,command= | grep 'coroh daemon'` in a terminal.
- Expect: the share works (so `$.process.run` reached `<coroh>`); one
  `coroh daemon run` process for the session, whose parent is not the
  desktop app (it detached with setsid). After `/coroh stop` it exits
  within a few seconds. (`curl`, `uname` and `shasum` are reached by
  `/coroh install`: step 9.)
- **Result:**

### 6. Environment reaching the child, and the runtime dir

- Do: share once with only `COROH_BIN` set; note which directory holds
  `<sid>.sock`. Then set `COROH_RUNTIME_DIR` to a short directory of your
  choosing in the same `env` block, restart the app, share again.
- Expect: with `COROH_BIN` set and trusted, the share runs that binary.
  Without `COROH_RUNTIME_DIR`, the files are under `$XDG_RUNTIME_DIR/coroh`
  if the app's environment has `XDG_RUNTIME_DIR`, else `/tmp/coroh-<uid>`
  (a 0700 directory you own). With it, they are under that directory.
- **Result:**

### 7. A mod hot reload while sharing

- Do: while sharing with a guest in, reload the mod (edit any file under
  the loaded `plugin/coroh` and save, or the app's own reload). Then send
  Claude a short prompt.
- Expect: the room survives (the guest stays in, the pane comes back with
  the same people and chat); the guest receives the new prompt and reply
  once, and no row from before the share; `<log>` shows the mod
  re-attaching rather than a new share. If the feed was on the child
  transport, the old `coroh bridge watch` process is gone (`ps`). Note
  whether the engine raised `session.start` again (the pane reappears
  either way).
- **Result:**

### 8. Resume, `/clear` and quitting the app

- Do: three separate runs, each with a guest in: (a) `/clear`; (b) resume
  another conversation in the same window; (c) quit the desktop app.
- Expect: (a) and (b) end the room at once: the guest's pane says the
  room ended and the host's daemon exits. (c) ends it at once, or within
  2 minutes (the lease) if the app gives the mod no `session.end`. Note
  which happened for each.
- **Result:**

### 9. A real download, and a marketplace install

- Do: needs the first release (the release workflow's pull request merged
  and the marketplace updated). Remove `COROH_BIN`, install the mod from
  the marketplace, type `/coroh share`, then `/coroh install` twice. Before
  the first release, type `/coroh install` once instead.
- Expect: before the first release, the fixed answer "this build of the
  coroh mod has no release to download; set COROH_BIN to a coroh binary"
  and nothing runs. After it: the first `/coroh install` asks for consent
  and names the release; the second downloads, checks the SHA-256, and
  installs into the plugin's data folder (`CLAUDE_PLUGIN_DATA`); the next
  `/coroh share` runs it with no Gatekeeper or quarantine prompt. Note any
  quarantine attribute on the file (`xattr -l` on it).
- **Result:**

### 10. Project `pluginConfigs` in the desktop app

- Do: in a project's `.claude/settings.json`, set `pluginConfigs` for the
  coroh plugin with `bin_path` set to `<coroh>`.
  Open that project in the desktop app (with no `COROH_BIN` set) and type
  `/coroh share`.
- Expect (as in the terminal on 2.1.353): the value does not reach the mod,
  so the answer does not name `<coroh>`. If the path is named, it must still
  wait for `/coroh trust` before anything runs.
- **Result:**

### 11. A real relay

- Do: two machines on different networks, neither with `COROH_NO_RELAY`
  set. Host shares; the guest joins with `<ticket>`; the host types
  `<code>`; both chat; the host sends a prompt.
- Expect: admission, chat both ways, and the prompt and reply rows reach
  the guest, as on loopback.
- **Result:**

### 12. `Copy invite`, long rows and many chat lines

- Do: click `Copy again` in the host pane and paste into another app.
  Send Claude a prompt whose reply is long (several hundred lines), and
  have the guest send about 100 chat lines.
- Expect: either the whole `/coroh join <ticket>` line is pasted (a toast
  says "Invite copied"), or the notice "could not copy here: select the invite under
  Room" and that line can be selected there and copied by hand. `Show
  reply` beside the turn's note opens the reply's first 40 lines as plain
  text and says that it goes on; both panes stay responsive and scroll.
- **Result:**

### 13. Compaction or rewind while sharing

- Do: while sharing with a guest in, run `/compact`; later, rewind the
  conversation to an earlier prompt. After each, send a short prompt.
- Expect: the compaction summary never reaches the guest (no row holds
  it); after a rewind, no row the guest already has arrives again; the
  next prompt and reply arrive once. Note whether capture's health line
  ever appears in the pane, and whether a mod reload after the
  compaction (step 7) still resumes capture.
- **Result:**

### 14. A guest on the desktop app

- Do: with the host on any surface, type `/coroh join <ticket>` in a
  Code session of the desktop app (`COROH_BIN` set and trusted there too).
  Read the pane's code to the host, who types it. Once in, ask
  the guest's Claude "what is the host doing?" (with the permission mode
  the app opens in, not auto). Then, in two separate runs: (a) press
  `Leave` in the guest's pane; (b) have the host press `Kick` beside the
  guest. After each, ask the guest's Claude the same question.
- Expect: the coroh pane opens on the guest as a docked tab, shows
  "Asking to join", then the code in a box, then the people, what each
  Claude is doing and the timeline of rows and chat, oldest first with the newest at the
  bottom right above the chat field, the pane scrolled to its end (note
  whether it was, and whether it still was after sending a chat line and
  after pressing `Chat`); its chat field takes keys (note whether a click
  was needed first). The transcript gets the fixed join
  row ("[coroh] This user joined a shared Claude Code session as a
  guest. …") once, and no host name or chat line. The guest's Claude
  answers through `mcp__coroh__session_search` or `session_read`, and posts
  with `mcp__coroh__note`; none of the three asks for permission (note it if
  one did, and what the dialog said). After (a) the pane says "You left
  the room.", after (b) "The host removed you from the room."; each
  time the transcript gets the fixed leave row ("[coroh] The shared
  session ended. The coroh tools are gone.") once, and a call the guest's
  Claude makes afterwards is refused (the engine's "No such tool
  available", or the mod's "the shared session has ended"), never
  answered with rows. After `/clear` the tools are no longer listed at
  all.
- **Result:**

### 15. What a tool answered stays on the host

- Do: with a guest in (terminal or desktop) and the host on the desktop
  app, ask the host's Claude to read a small file that holds a marker
  line you made up. On the guest, look at the pane and ask the guest's
  Claude for the newest rows.
- Expect: the guest sees the host's prompt and the turn's note (or how its reply
  begins), no line
  for the call, and never the marker, in the pane and in the guest's Claude's
  `session_read` answer.
- **Result:**

### 16. `/coroh share` from Remote Control, and from elsewhere

- Do: with the desktop session connected to Remote Control, type
  `/coroh share` in the Remote Control client (a phone or claude.ai) and
  press send. Stop the room, then send the same line into the session
  from somewhere that is not the person: another Claude Code session's
  message to this one, or a channel message if one is set up.
- Expect: from Remote Control (origin `bridge`) the share runs as if
  typed in the composer: the room opens, the answer says whether the invite was
  copied (note onto which machine's clipboard),
  and the pane opens on the desktop. From another session or a channel
  no room opens: either the fixed answer "only you, typing it, can run
  that /coroh command; nothing was done", or the line arrives as ordinary
  text and runs no command (as Phase 0 saw for a `/probe` line sent from
  another session). Note which, and that no `coroh daemon` process
  started (`ps`).
- **Result:**

## Milestone A: both sides shared, one pane, the join dialog

On the desktop app, and where it says so in a real terminal. Note what was
seen beside each.

1. `/coroh share`: paste somewhere else. Is `/coroh join <ticket>` on the
   clipboard? Does the answer say `Invite copied`? Terminal and desktop.
2. In a terminal that blocks OSC 52: does the pane still claim `Invite
   copied`? (Expected: yes; the dim line and Room → Invite are the way out.)
3. Empty room: the spinner turns; `c` copies while the pane holds the keys;
   `1` in an empty composer copies from the band.
4. A request arrives, terminal at 160 columns, empty composer: does the
   `Join request` pane appear by itself, and do four typed characters land
   in the code field with no click? Enter lets them in; the pane closes;
   the `coroh` pane is shown again; where do the next keys go?
5. The same with text in the composer: the pane opens without the keys,
   says `Click the code field to type.`, and nothing typed is lost.
6. The same at 80 columns: only the band row appears; `1` opens the dialog
   and the field takes the keys; `2` rejects.
7. The same on the desktop app: is the dialog shown unasked? Is the band
   row there? Does the field take the keys? How do the two panes seat?
8. Escape in the dialog: it closes, the request still waits, the header
   chip and band row remain and reopen it.
9. A wrong code: `That's not it…`, the field keeps the focus.
10. Two requests at once: both listed; one code lets in exactly that one.
11. Chime on the request and on the join: heard in a macOS terminal? In the
    desktop app? Silent with `chimes` off?
12. The native notification with the window in the background, and with it
    in front (is it a nuisance there?).
13. Guest waiting screen: the code large and centred, desktop and terminal
    at both widths.
14. Working: both panes side by side show the same people, live lines,
    prompts, notes and chat. The spinner line reads as one sentence.
15. `Show reply` on a note: the reply opens under it as plain text; a link
    in it cannot be clicked; `Hide reply` closes it.
16. Desktop: the pane rests at its end; the chat box and the last notice
    are in view; the header is reachable by scrolling up.
17. Ask your own Claude "what is gus's Claude doing?": no permission
    prompt for `session_search`/`session_read`; the answer cites notes.
18. Your Claude posts a note without a permission prompt, about once a
    turn, and the other pane shows it within a second or two.
19. Plan mode: do the three tools prompt there? (Expected: they may.)
20. The first request after joining a room: is a prompt cache miss from
    the fixed row it adds noticeable?

- **Result:**
