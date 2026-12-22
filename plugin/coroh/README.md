# coroh

Share a Claude Code session with other people over [iroh](https://www.iroh.computer/),
peer to peer. The host types `/coroh share`; people they let in watch the
conversation from that point on and chat with the host in a pane, and their
own prompts and replies are shared with the room in turn. Nobody can prompt
someone else's Claude or reach their shell: a Claude reads the others only
when it calls a tool for it, and gets their words marked as data. People you let in who are in the same repository can
also read your code (its commits and your uncommitted changes, only through
your daemon, which decides what is served) and offer you commits of their own.

**Trust.** Letting someone in is the decision that matters. Whom you admit
can read this conversation from the share on and, in the same repository,
your code and your uncommitted changes, and can offer you commits; none of
that asks again. Admit only people you would hand the repository to. If you
join, everyone in the room can read your conversation from then on.

coroh is this mod plus a small `coroh` daemon (a Rust binary) that holds the
room. The mod talks to its own daemon over a private Unix socket. macOS and
Linux only.

## Commands

| Command | What it does |
| --- | --- |
| `/coroh share [--as <identity>]` | Opens a room for this session and puts the invite, a whole `/coroh join <ticket>` line, on your clipboard (an approval room: the ticket only lets people ask). |
| `/coroh join <ticket> [--as <identity>]` | Asks to join someone's room. The pane shows a 4-character code to read to the host. |
| `/coroh lock`, `/coroh unlock` | Host: refuse or allow new requests. |
| `/coroh kick <name>` | Host: remove the one guest with that name (the pane's Kick buttons do the same by row). |
| `/coroh code off`, `/coroh code on` | Host: stop sharing code, or share it again. It is on from the start. |
| `/coroh code uncommitted off`, `/coroh code uncommitted on` | Host: the same for your uncommitted changes alone. |
| `/coroh code allow <name>` | Host: let a guest who is not in this repository copy all of it. The first run says what that gives; a second one allows it. Only you, typing it, can run it. |
| `/coroh code deny <name>` | Host: refuse that, or take it back. |
| `/coroh forward <port>` | Host: share one of your local TCP ports (a dev server) with the people you let in. The first run shows what would be shared; a second `/coroh forward <port>` shares it. |
| `/coroh forward off [<port>]` | Host: stop sharing one port, or all of them. |
| `/coroh forward` | Host: list the shared ports. |
| `/coroh worktree` | Guest: move this session into a worktree of your own repository, on a new branch `coroh/<room8>` at your HEAD (`<room8>`: the first 8 characters of the room's id). Only you, typing it, can run it. |
| `/coroh worktree leave` | Go back from coroh's worktree to where the session was; the worktree stays, with everything in it. |
| `/coroh worktree discard` | Remove coroh's worktree and its branch. The first run shows what would be lost; a second `/coroh worktree discard` removes it. Only you, typing it, can run it. |
| `/coroh clone` | Guest whose session has no folder of the host's history: copy the host's committed code into a new folder of coroh's own. The first run shows what will happen; a second `/coroh clone` makes it, once the host has allowed you a full copy. This session does not move. Only you, typing it, can run it. |
| `/coroh clone cancel` | Stop a copy that is being made; nothing is kept. |
| `/coroh take` | Host: list the commits guests offered. |
| `/coroh take <n>` | Host: copy offer `n` into your repository as a ref under `refs/coroh/` (nothing is merged or checked out). Only you, typing it, can run it. |
| `/coroh take drop <n>`, `/coroh take drop all` | Host: drop an offer; a taken one's ref is deleted. Only you, typing it, can run it. |
| `/coroh offer` | Guest: list the commits you offered the host. |
| `/coroh offer send [<commit>]` | Guest: offer a commit (the full 40-character id, or the one this session is on). Only you, typing it, can run it. |
| `/coroh offer withdraw <n>`, `/coroh offer withdraw all` | Guest: take an offer back before the host takes it. |
| `/coroh stop` | Ends this session's room, or leaves one. |
| `/coroh trust` | Trusts the binary override the last `/coroh share` or `/coroh join` answer named. |
| `/coroh install` | Downloads the pinned coroh release binary (asks first, then a second `/coroh install` goes ahead). |

`share`, `join`, `trust`, `install`, `unlock`, `code`, `forward <port>`,
`worktree`, `worktree discard`, `clone`, `take <n>`, `take drop` and
`offer send` run only when you type them (or from
your Remote Control), never from another plugin, a channel or a schedule.
`lock`, `kick`, `stop`, `code off`, `code uncommitted off`, `code deny`, `forward off`, the bare `forward`, `take` and `offer` lists,
`worktree leave`, `clone cancel` and `offer withdraw` only narrow, end, read or go back, so they run from anywhere.

## Which identity

A room is shared, or joined, as one of your own coroh identities: your
default identity, unless `--as <name>` (or `--as=<name>`) names another of
yours. Identities are made in a terminal, `coroh id new <name>`; `coroh id
ls` lists yours and `coroh id default <name>` picks the default. The mod
never makes one: a name you have no identity for (names are exact, case
included), or no default at all, is refused and nothing is shared or joined. The
`sharing as` (or `joined as`) line in the Room view's Details names the
identity in use; a guest sees `joining as` under the code to read out while
waiting.

The host's room refuses the identity that hosts it. To share and join on one
machine (say, a terminal session hosting and a desktop session joining),
make a second identity and join as it:

```
coroh id new second
/coroh join <ticket> --as second
```

`--as` is typed after `/coroh`, so it reaches your Claude like the ticket
does: it names one of your own identities and is not a secret.

### When the host does not let you in

The guest pane says why, from a fixed list (the host's own words are never
shown):

- the same identity: this room is hosted by the identity you joined with;
  join as another with `--as`;
- the join code was not accepted;
- the room is locked;
- you were removed from this room earlier;
- the host runs another version of the coroh protocol (with both version
  numbers when they could be read);
- too many join attempts right now;
- the host did not let you in in time;
- the host has too many join requests waiting;
- the host turned down your request;
- this identity is a bot, and bots cannot join a shared Claude session;
- the host could not verify your coroh identity;
- anything else: the host did not let you in.

## Letting someone in

`/coroh share` copies the invite: paste it to whoever you're pairing with.
A terminal that blocks clipboard writes from programs does not say so; the
whole line is also in the pane, under `Room`.

They run it and get a code on their screen, large, to read to you:

```
                 ╭──────────────────╮
                 │    J  D  S  9    │
                 ╰──────────────────╯
                   Read this to hana

              ⠋ Waiting for hana to let you in
```

On your side a knock sounds, a notification goes out and the `Join request`
pane opens (each at most once in 30 seconds, so someone asking over and over
can't keep taking your keys):

```
● gus wants to join
Ask gus for the 4-character code on their screen.

code: 4 characters ⏎ Let in

They'll see this conversation since you started sharing and can read
this repository, uncommitted changes included.
[ Reject ]  esc closes; the request keeps waiting
```

Type the code and press Enter. If the pane could not take the keys (you were
typing), it says to click the field first. Only that field lets anyone in.
There are two other ways to the pane: `N asking to join` in the coroh pane,
and the row above the prompt, where a digit in an empty prompt does it:

```
coroh · gus is asking to join · 1: Enter code · 2: Reject
```

In a terminal narrower than 144 columns that row (and a toast) is what you
see first; `1` opens the pane at any width.

The sounds (a knock for a request, another when someone is in) are off with
the plugin's `chimes` option. A terminal plays them on macOS only.

## The pane

Everyone in the room sees the same pane, host and guests alike:

```
● hana (you)   ● gus                                [ Room ] [ End ]
gus's Claude ⠋ is editing src/retry.rs
────────────────────────────────────────────────────────────────────
Your Claude can read what your guests and their Claudes are doing.
Just ask.
· gus joined
› hana
  make the retry backoff configurable
● hana's Claude                                       [ Show reply ]
  Added backoff_ms to RetryPolicy. Tests pass.
gus   can you try it with a 0 ms backoff?               [ → Claude ]
hana  sure, one sec
────────────────────────────────────────────────────────────────────
chat: to people, not to Claude
```

- **The header**: who is here, each with a dot in their own colour, and the
  buttons: `Room`, and `End` for the host or `Leave` for a guest.
- **Live lines**: what each Claude is doing now, others first and yours
  last. An idle Claude has no line.
- **What needs you**: a fault (sharing stopped, rows not shared) and, for the
  host, a guest who asked for a full copy. While someone asks to join, the
  header has an `N asking to join` button.
- **The timeline**, oldest first: prompts (`›`, cut to 12 lines), notes
  (`●`) and chat. A turn whose Claude posted no note shows how its reply
  begins instead. `Show reply` opens the final reply of that note's turn under
  it, one at a time; it is read from your own daemon when you press. What
  anyone else wrote is drawn as plain text: nothing in it is a link, an
  image or a control.
- **Your last press's answer**, and the chat field.

While you are alone in the room you host, the timeline ends with the invite
(cut short), `Copy again` and what letting someone in gives.

`Room` shows everything else in place of the timeline: people (with `Kick`)
and the lock, Code, Offers (the host's) or Offer (a guest's), Ports, the
worktree or copy, the whole invite, and Details: the identity in use, the
binary if you named one yourself, and what is shared. The same button, now
called `Chat`, goes back. A guest's header says `! see Room` while that
view holds a warning.

In a terminal everything but the timeline stays put. In the desktop app the
whole pane scrolls, so a fault is drawn at both ends. The pane moves to its end when it opens, when a guest's first
rows arrive, when you send a chat line and when you press `Chat`; in a
terminal it then follows new rows until you scroll.

A short terminal pane (an 80x24 terminal puts it under the chat, six rows
tall) gives each thing one row, and one live line at most:

```
● hana (you)   ● gus                                [ Room ] [ End ]
› hana  make the retry backoff configurable
● hana's Claude  Added backoff_ms to RetryPolicy. Tests…    [ more ]
chat: to people, not to Claude
```

Not verified: none of this was looked at in the desktop app, whose order
was checked only through the test kit's drawn tree; the terminal was, on a
real one. The sounds and the notification were not heard or seen.

## Chat and codes go through the panes

Whatever you type after `/coroh` reaches Claude in your next request. So
chat and codes are typed only into a pane's input field, which never reaches
a model: chat, and a join code the host gave you, into the coroh pane; the
code a guest reads to you into the `Join request` pane. `/coroh say` refuses.

Letting someone in needs no mouse: the `Join request` pane takes the keys as
it opens, and `1` in an empty prompt opens it with the keys at any time while
someone waits. In a terminal, the coroh pane's chat field and buttons take
keys only after you click them; Escape gives the keys back to the prompt. A
terminal that does not report mouse clicks to Claude Code therefore cannot
chat, and there is no typed route instead (by design: typed text reaches
Claude).

A guest's chat line reaches the host's Claude only when the host presses
`→ Claude` beside it: that puts the line into the host's own prompt box,
and the host reads it and presses Enter themselves. Nothing is sent
automatically.

## What leaves your machine

The same for a host, from the moment they share, and for a guest, from the
moment they are let in. The host and every guest get it.

- Your prompts, Claude's replies, and what your
  Claude is doing now (a word such as editing or running, and for a file its
  path relative to the project). Nothing from before.
- Notes: one or two sentences your Claude posts for the others when it
  starts or finishes something.
- Never a command it runs, or what a tool answered (file contents, command
  output).
- Every text is passed through Claude Code's secret redaction first. That is
  best effort: share only what you would show the people in the room.
- Guests never get your shell or a way to make your Claude act. Guests in
  the same repository also get your code (next section).

If sharing stops working while the room is open, the pane and the status row
say so, on either side.

## What your Claude can read of the others

While you are in a room, as host or guest, your Claude has three tools.
They run without asking you, unless your own settings deny them:

- `note` posts a short note for the others.
- `session_search` finds the others' prompts, replies and notes that hold
  some words.
- `session_read` reads their newest ones, or the whole turn around a note.

It is told once per room what they are for, in a fixed message. It is never
sent anything of the others' unless it calls one of the two reads, and then
gets it inside a `<coroh-session>` block that says whose it is, to be
treated as data. The room's chat is in none of them. That marking is a
strong hint, not a wall: someone in the room can write a note meant to
mislead your Claude.

## Sharing code

On from the start, with nothing to turn on: when you share a session that is
at the top of a git repository, the people you let in who are **in the same
repository** can read your code. The answer to `/coroh share` says what is
shared. The coroh pane's Code section (Room view) shows the folder (the
repository this session started in, fixed when you shared), the branch and
commit your checkout is on, and two switches, each one press either way:

- **Commits**: guests can copy the commits your checkout is on, with their
  full history, each time they ask (a branch switch changes what they get).
- **Uncommitted changes**: guests can list the files you have changed
  (at most 2000 are listed) and read those changes, including **new files
  that are not tracked yet: they are sent unless an ignore rule
  (`.gitignore` and the like) excludes them.** A new file over 8 MiB
  is left out of the snapshot (64 MiB of new files in all), a diff compares
  files up to 8 MiB a side and reads at most 64 MiB in all, and one answer
  carries at most 256 KiB of diff text. Ignored files never appear. Some repositories
  refuse this level (line-ending or filter settings such as
  `core.autocrlf` or a `filter=lfs` attribute, a sparse index, unmerged
  files); the pane says why, the commits are still shared, and the changes
  are shared as soon as the reason is gone.

**Whom you let in is the decision that matters.** "In the same repository"
means that the guest's coroh named one commit id that shares history with what
you have checked out. (Another project's commits that you once fetched into
your repository do not count, and neither does an orphan branch such as
`gh-pages`.) It is a check against mistakes, not proof: anyone you let in who knows one such
id (a public project's first commit will do) can make it pass. Forks pass
too. Do not let in someone you would not hand the repository.

A guest who is not in the repository, or has no folder at all, gets no code.
If they ask for a copy (`/coroh clone`), your pane says who asked, with
`Allow a full copy` (two presses: the first says what it gives) and `Refuse`;
a toast says so too, without the name.
Allowing it gives that one guest every commit your checkout builds on, with
its history, and your uncommitted changes, until you press Stop, kick them or
the room ends. A copy still being made then is stopped, and nothing of it is
kept; one they already finished stays with them.

What a guest gets is read-only: the list, the diffs, and (if it asks for the
snapshot along with a fetch, with both levels on) a copy of your uncommitted
work as a commit in its own repository. A guest never gets your ignored files,
your `.git` folder, a path outside the project, or a way to run anything
here. Submodules are not followed: only the commit each one points to is
shared, not its contents.

Turning a switch back on, and allowing a full copy, need a key that only the session that shared
holds, in memory. Any program running as you can read the daemon's token
(it sits in a 0600 file in coroh's runtime folder), and so can your own
Claude through its shell: with the token alone it can turn code sharing
off, or let guests in, but not turn it back on or allow a copy. A reload of
the mod loses the key, so in that room code sharing can then only be turned
off; `/coroh stop` and `/coroh share` again to start over.

Nothing shared as code is checked for secrets or redacted, and there is no
list of file names that are held back: a `.env` file you have not
committed and not ignored is an untracked file and is sent. If you have one,
ignore it, or type `/coroh code uncommitted off`.

When a guest copies your uncommitted work, coroh saves a snapshot commit
under `refs/coroh/<room>/wip` in your repository, and removes it when the
room ends (or, if coroh was killed, at your next `/coroh share` in that
repository). Nothing else in your repository changes: not your branches,
HEAD or index. While it exists, `git log --all` and `git for-each-ref` show
it, and **`git push --mirror` would send it** (as it would any ref under
`refs/coroh/`); a plain `git push` of your branches does not.

Code sharing follows admission, not the lock: anyone in the repository you
let in, now or later, can use what is on, and guests you already let in can come back
without asking again unless you kick them or lock the room. Locking stops
new joins; it does not stop code sharing for guests already in, so use
the switches or `/coroh code off`. The warning line at the top of the pane
says what is shared now, and the Code section lists what guests recently
copied or read. It all ends with the room.

As a guest in the same repository, your Claude gets up to three more tools
while the host shares code, with nothing for you to do: `code_changes` and `code_diff` read the host's uncommitted changes
(while that level is on), and `code_fetch` copies the host's commits into
your own repository as `refs/coroh/<room>/host` (while commits are on and
this session is in a git repository: a full clone of the same project, not
shallow or partial; those get the two reads, and can make a copy with
`/coroh clone`). That ref is private to coroh but stays after the room
ends; like the host's, `git push --mirror` would send it, and `git
update-ref -d` removes it. Nothing is merged or checked out. The pane's Code
section (Room view) shows the host's checkout, whether your last fetch is behind it,
and which project settings the fetched commits change.

`/coroh worktree` moves a guest's session, while in a room, into a new
worktree of the guest's own repository (under the plugin's data folder, on
a branch `coroh/<room8>`, starting at the guest's own HEAD), so the guest's Claude can work beside the host's
without touching the guest's checkout. Nothing of the host's is checked
out there; fetched commits are visible from it because the repository is
shared. The worktree holds committed files only: uncommitted edits stay in
the original folder. A session in a linked worktree moves too, starting
from that worktree's HEAD. A session that is already in a worktree session
of Claude Code's own is not moved. After the move, your own shell (`!`
commands) and the desktop app's Changes panel may still be in the old
folder: the answer and the pane's Room view give the `cd` command. Here `<room8>` is the
first 8 characters of `<room>`, the room's 16-character id in
`refs/coroh/<room>/…`: for `refs/coroh/0123456789abcdef/host` the worktree
is `coroh-01234567` on branch `coroh/01234567`.

The worktree is yours. When the room ends the session stays in it, and the
pane says how to go back (`/coroh worktree leave`, which keeps it). When you
quit inside it, a worktree with nothing of its own (no changes, no commits)
is removed with its branch; one with work is kept, after Claude Code asks,
and the next start names where it is. Commits count wherever the worktree
keeps them: on its checkout, on `coroh/<room8>` after you switched or
detached away from it, or on refs private to that worktree
(`refs/worktree/`, `refs/bisect/`). **Ignored files are not counted**, as
with `git worktree remove`: a worktree whose only new files are ignored
(build output, but also an ignored `.env.local` or notes folder) counts as
having nothing of its own, and quitting removes them with it. Start Claude
Code in your repository with `--worktree coroh-<room8>` (or `--resume <id>
--worktree coroh-<room8>`) to open it again. coroh removes work only when
you type `/coroh worktree discard` twice inside the worktree, and the first
one counts what would be lost: Claude's own ExitWorktree, and the quit
dialog's Remove, keep a worktree that holds work. coroh only ever removes
worktrees it made, under its data folder.

One Claude Code session at a time works in a worktree. While a session is
in it, another session's `/coroh worktree` or `--worktree coroh-<room8>` is
refused, its start names the worktree as in use instead of offering to
open it, and nothing that session does (its quit, or a discard) removes
it. Leaving lets go of it, and so does the session ending, however it
ends. If making the worktree is cut off part way (Claude Code killed, or
the run stopped at its time limit on a very large repository), the next
`/coroh worktree` for that room clears what was made and starts over, and
the next start removes it and says so.

### A guest with no folder: `/coroh clone`

A guest whose session is in no repository, or in one that does not share
the host's history, cannot fetch the host's commits into it. `/coroh clone`
makes a copy instead, once the host shares its commits and you have been let
in:

1. The first `/coroh clone` makes nothing. It names the folder the copy
   will go to and says what it will and will not hold.
2. A second `/coroh clone`, at least a second later and within five
   minutes, in the same room, makes it. The command waits up to 15 seconds;
   a longer copy goes on by itself, the pane shows when it is done, and a
   further `/coroh clone` waits for it again. `/coroh clone cancel` stops it
   and keeps nothing.

The copy is a new git repository with the full history of the commit the
host's checkout is on (never uncommitted work), on a branch
`coroh/<room8>`. It goes to `clone/coroh-<room8>` under the plugin's data
folder (Claude Code's `plugins/data/<plugin>` folder), and nowhere else:
coroh takes no folder name from you or from the host. If something already
there is not a copy coroh made for this room, coroh does not touch it and
says so. If the data folder is inside a git repository, coroh refuses
("clone_place"). That includes a home folder or Claude configuration folder
kept in git, as a dotfiles setup with a `.git` in your home does: coroh
refuses whenever any folder above the copy holds a `.git`, and has no way
around it. A dotfiles repository kept bare outside your home (used with
`git --git-dir=<it> --work-tree=$HOME`) leaves no `.git` there.

**What is left out, and why.** The files Claude Code loads by itself when it
opens a folder are in the copy's git history and index but are not written
to disk: `.claude` folders (settings, hooks, commands, agents, skills),
`.mcp.json`, `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md` and every name
starting `.env` (`.env`, `.env.local`, `.envrc`), at any depth. With them on disk, a Claude Code opened in the copy would run the
host's hooks and MCP servers and follow the host's instructions. `git status`
in the copy is clean. Symbolic links are written as plain files holding
their target, submodules are empty folders, and LFS files stay pointer
files. Every file holds exactly the bytes committed: the host's
`.gitattributes` converts nothing (no `ident`, line-ending or
`working-tree-encoding` conversion), so what is written is what was
counted. A host whose code has names that imitate those files, or names your
file system cannot tell apart, gets no copy at all.

**coroh runs nothing there, and your session does not move.** Everything
else in the folder is written by the host: build files, a `Makefile`,
`package.json` scripts, `mise.toml`, `.tool-versions`, `.vscode` and the like
are ordinary files.
Opening the folder in Claude Code, an editor or a shell, or running anything
in it, is like doing that in any repository someone else wrote.

**How to work in the copy.** When it is made, the answer and the pane's Room view show a
`cd` command (the pane has a "Copy cd command" button). Start a new Claude
Code session in that folder. To follow the host there, join the room again
from that session: its repository now shares the host's history, so the
guest's `code_fetch` brings new commits in the ordinary way. `/coroh
worktree` refuses to run from a copy, because its worktree would write the
files the copy left out. `git -C <copy> sparse-checkout disable` writes
them, and so does a worktree or a clone made from the copy with other tools;
Claude Code then reads them when it opens there. Do that only if you trust
the host with your machine.

**coroh never deletes a copy.** It never changes, updates or lists one
either; a further `/coroh clone` in the same room says the copy is already
there. Delete it yourself when you are done (it is under
`plugins/data/<plugin>/clone/` in Claude Code's configuration folder). A copy
left half made by a stopped Claude Code or daemon (a `.making-` folder next
to the copies) is removed at the next copy or start.

### Limits

- **Pack size.** coroh makes packs without searching for new deltas, so a pack
  can be several times the size git would make for a long history. A pack
  over 512 MiB is refused ("too big"), and the packs one room's fetches keep
  add up to at most 1 GiB per room on the guest's disk; past that a fetch
  answers that the room's limit is reached. A very large history may not fit.
  An accepted pack stays on disk until the guest runs `git gc`, even once a
  later fetch leaves it unused.
- **Slow links.** A guest that takes a pack slower than 16 KiB a second (after
  30 seconds of waiting on it) is cut off, and so is one that goes silent for
  30 seconds. A fetch is a job of its own on the guest that goes on after the
  tool call stops waiting (the tool waits up to 5 minutes, then says it is
  still running). Nobody has measured this over a relay or a slow link.
- **The same repository.** A guest's fetch is refused, with nothing
  downloaded, if its repository does not contain the host's HEAD, one of its
  root commits or a sparse sample of its ancestors. The check is by shared
  history, never by remote URL, and it is not a gate: a guest that knows one
  commit id of your history passes it, and you have already agreed to share
  your history with everyone you let in.
- **Not supported.** Shallow and partial clones and SHA-256 repositories
  (neither side), a session in a folder that is not the top of a repository
  (the host's, at share), submodule contents, LFS objects (a pointer file is
  committed text; the objects are not sent). A guest whose session has no folder in the host's history
  joins, chats and reads the host's changes, but cannot fetch commits and
  `/coroh worktree` has nothing to copy: `/coroh clone` makes a copy instead
  (above). A copy holds one history (the host's HEAD; no other branch, no
  depth, no folder of your choice), at most 200,000 files, 200,000 folders
  and 2 GiB written out, and shares the room's 1 GiB with fetches.
- **Your repository's own settings.** coroh reads your repository's
  configuration when you share and again when `.git/config` (or your user or
  system git config) changes. A change in a file that config pulls in with
  `include.path` is not noticed: share again.
- **Two sessions on one machine.** Two guest sessions of the same room, in one
  repository, share one snapshot ref (`refs/coroh/<room>/host-wip`): when one
  leaves, the other's is removed until its next fetch.
- **What has not been tried.** Linux and a relay: every test ran on one Mac
  over loopback. The desktop app is
  untested: see `docs/phase3-desktop-checklist.md` and, for `/coroh clone`,
  `docs/phase5-desktop-checklist.md`. No Claude Code session was started in
  a copy by the tests.

### Commits a guest copies are not marked

What a guest's tools return is marked as someone else's. Commits a guest copies are not:
once they are in the guest's repository, the guest's Claude reads them with
its own git, unframed, like a colleague's branch. If the guest merges or
checks them out, the host's `.claude/` settings and hooks, `.mcp.json`,
`CLAUDE.md`, `CLAUDE.local.md` and `AGENTS.md` become live in the guest's
session. A `/coroh clone` copy keeps those files off disk (above).

## Offering work back

A guest's commits can reach the host's repository, only as a ref under
`refs/coroh/` and only when the host (or the host's Claude, asked to) takes
them. There is nothing to turn on: offers are open while the host shares
its code. `/coroh code off` closes them and drops the open ones; `/coroh
code on` opens them again.

- **Host.** Your Claude has `offers_list`, `offer_take` and `offer_drop`
  while you share code, with one note telling it to use them only when you
  ask. Or use `/coroh take` and the Offers section of the Room view.
- **Guest.** Your Claude has `code_offer` and `code_offer_status` when your
  session is in the host's repository, or once `/coroh clone` made coroh's
  copy in this room. Ask it to offer a commit, or use `/coroh offer send`.

**An offer** names one commit (`/coroh offer send [<commit>]`, or your
Claude's `code_offer`): that commit and the ones under it that the host
does not have, counted from the host's commit your last fetch (or copy)
brought. With nothing fetched yet, coroh fetches the host's commits first. With no commit named, it is the commit the checkout your session
works in is on: the repository's main checkout or one of its own linked
worktrees (a session folder in neither must name the commit). **Only
committed work is offered: commit first.** A stash, or a commit no branch
holds, is refused. An offer is
refused if the host's commits could not be fetched, or if it sends nothing new, more than 1000 commits, a commit with no
parent (history that does not build on the host's), a pack over 200,000
objects, or a commit the host already took. An offer the host never
answers is withdrawn after a minute. An offer sends ids and a count, nothing else; your commits move
only if the host takes it. **Commits go as they are:** `.env` files,
`CLAUDE.md`, `.claude/` and anything else committed go with them, and
nothing is checked for secrets; the answer and the Offer section count the
project-setting paths. Each offer is listed with a Withdraw button until
the host takes it. A
guest has at most four open offers.

**Taking one** (`/coroh take <n>`, the Take button, or your Claude's
`offer_take`) copies that offer's commits into your repository as
`refs/coroh/<room16>/from/<guest16>/<n>` (`<room16>`: the room's id,
`<guest16>`: the first 16 hex digits of the guest's identity, `<n>` the
room's offer number). The pack is held aside and checked first: what the
guest offered (counted again here: exactly the commits the guest named,
building on your history), at most 256 MiB and 200,000 objects, at most
1 GiB a room, the full walk of every tree. Then the pack is kept and one
ref is written; if the offer was withdrawn or dropped, or code sharing went off, while
it was copied, that ref is deleted again. **Nothing else in
your repository changes:** no branch, HEAD, index, file, config or hook,
and no hook runs. A failed or refused take keeps nothing. Your Claude reads
what a take holds (the guest's commit subjects, changed paths and a warning
for changed project settings) only inside a `<coroh-offer>` block, as data;
your own command answers name no guest and hold no subject.

**Looking and merging is ordinary git, and yours.** coroh merges nothing
and checks out nothing:

```
git log <your commit>..refs/coroh/<room16>/from/<guest16>/<n>
git diff <your commit>...refs/coroh/<room16>/from/<guest16>/<n>
git merge refs/coroh/<room16>/from/<guest16>/<n>    # when you choose to
```

A guest's commits are someone else's work: merged or checked out, their
`.claude/` settings and hooks, `.mcp.json`, `CLAUDE.md` and `.env` files
become live in your session, and their code runs when you build it. Look at
the warning first.

**Taken refs stay** after the room ends, until you drop them (`/coroh take
drop <n>|all`, the Drop button, or `offer_drop`, while the room is open).
After the room, list and delete them with git:

```
git for-each-ref refs/coroh/
git update-ref -d refs/coroh/<room16>/from/<guest16>/<n>
```

The objects stay until `git gc`. Like every ref under `refs/coroh/`, `git
push --mirror` would send them.

**What stays a risk:**

- Once you merge or check out a taken ref, its content is ordinary
  repository content to your Claude, unframed, like a colleague's branch.
- Commit subjects are the guest's own words; your Claude reads them inside
  the frame, as data, but they are still text someone else wrote.
- Any program running as you can read the daemon's token. With it, it can
  take offers on the host, or make them on a guest's machine, while offers
  are open.
- A guest's Claude can offer a commit without being asked, though its note
  says not to; nothing moves until the host takes it.
- `/coroh code off` drops open offers but keeps taken refs.

Not tried: the desktop app (see `docs/phase3-desktop-checklist.md`), Linux,
a relay, and packs at the real size limits.

## Sharing a port

Off until you share one, for one room. A dev server on your machine can be
opened by the people you let in, over the same iroh connection. It works
only in a room where you admit every guest (no join code, no allow-list,
approval on); in any other room `/coroh forward` is refused.

`/coroh forward 3000` first answers what would be shared: whether something
is listening on that port on your loopback now, the address that answered
(`127.0.0.1` or `[::1]`), and how many people you have let in so far. Nothing
is shared until you type `/coroh forward 3000` again in the same room, at
least a second and at most five minutes later, and neither the port nor the
number of people let in has changed (if either has, you are asked again). A port nothing listens on, a
port below 1024 and a ninth port are refused. The coroh pane's Ports section
(Room view) lists each shared port with the address in use, whether something is
listening, the open connections, the bytes each way and a Stop button;
`/coroh forward off <port>` does the same from anywhere.

What you agree to: **everyone you admit to this room, now or later, can open
connections to that port on your machine, and the server there sees them as
connections from your own machine**, until you stop the port or the room ends.
Software on their machines can use it too. A server that trusts local
connections (admin pages, debug consoles, dev tools without a login) gives
them whatever it gives you. Their requests reach your server and its logs,
which your Claude may read. Each time you let someone in while ports are
shared, the `Join request` pane says "admitting also gives them your ports ..." and
the notice after it names them. A polite leave ends a guest's admission in
these rooms, so a guest who left shows up again as a new request (except
just after their coroh crashed; see "When a connection drops").

Sharing a port needs a key only the session that shared holds, in memory, as
code sharing does: the daemon's token alone (which your own Claude can read)
can stop ports but not share one. A reload of the mod loses the key, so then
ports can be stopped but not added until `/coroh stop` and `/coroh share`
again. A kicked guest's connections are cut at once; stop, leave, the room's
end and the room's lease (a room no mod is attached to for 2 minutes ends)
cut every forwarded connection on both machines. Open connections do not keep
a room alive.

As a guest, the pane's Ports section (Room view) lists the ports the host offers. Nothing
listens on your machine until you press Open, which names the local port it
will take: the host's number when that is free on both `127.0.0.1` and `::1`,
otherwise another one (the button says "another port"). Your own Claude gets no
tool and no message for any of this. An open port shows two links with Copy
buttons: `http://<port>.<host8>.coroh.localhost:<local>/` first, which gives
the host's app its own browser origin where the browser maps `*.localhost` to
your machine (Chrome, Firefox, Edge; **not** a cookie jar of its own: a page
there can set a cookie for `coroh.localhost` that the other hosts' ports on
your machine also receive), and `http://localhost:<local>/` second, for
Safari and tools. Servers that check the Host header may reject the first
name; use the second. Opening a port also needs a key that only the session
that joined holds, in memory, and a join the host person admitted: after a
reload of the mod, or a join the host let in again without asking (a dropped
connection, a rejoin), the pane says to leave and join again, and the host
must admit you. If coroh on your machine crashed or was killed, the host
counts that dead connection as still in the room for about 30 seconds, and
leaving during that time does not end your admission: you are let straight
back in and still can't open a port. Wait a minute, then leave and join
again; the pane says so. Closing a port needs nothing more.

While a port is open, anything on your machine can connect to it (loopback
TCP has no peer credentials), your own Claude can reach it with a shell or a
fetch like any local server, and what it returns is ordinary tool output from
someone else's server. A guest's Claude cannot open a port by itself with
the daemon's token alone; what it takes to open one is in `DESIGN.md` §10.

### Limits of port sharing

- At most 8 ports per room; 32 forwarded connections per guest at once and
  128 per room; a guest's machine opens connections at a paced rate (a burst
  of 64, then 32 a second; a connection waits up to 2 seconds for its turn),
  and the host answers "too fast" only well past that.
- A forwarded connection with no byte either way for 30 minutes is cut. A
  quiet websocket (a dev server's hot reload) is cut and reconnects. Once a
  local client has finished sending, a host that stays silent for 60 seconds
  is cut.
- No byte limit: the pane counts bytes, and Stop ends it.
- TCP only, to one loopback port, as raw bytes. No UDP, no proxying, no Host
  header rewriting, no TLS, no way for a guest to ask for a port or for the
  host to reach a guest's port.
- A port is shared with the room, not per guest. Nothing is kept: shared ports
  end with the room, and a restarted daemon shares none.
- The host connects to `127.0.0.1` first, then `::1`, and a share keeps to
  the one that answered the first step.
- **What has not been tried.** Linux and musl, a relayed or slow link,
  real browsers and dev servers, and the desktop app: every test ran on one
  Mac over loopback. See `docs/phase4-desktop-checklist.md`.

## When a connection drops

There is no reconnect. A guest whose connection drops (a laptop going to
sleep, a network change) is out of the room: they type `/coroh join <ticket>`
again. A room remembers everyone it let in until the share ends, so they are
back in without a pairing code, unless the room is locked (the host unlocks
it first) or the host kicked them. A guest who leaves on purpose (`/coroh
stop`) is the exception in a shared Claude session: the host's admission
ends, and joining again needs the host to admit them again. One window
keeps the admission anyway: if the guest's coroh crashed or was killed, the
host counts the dead connection as still joined until it times out (about
30 seconds), and a polite leave while another connection of the same
identity is still counted keeps the admission, so the next join is let
straight in. A rejoin the host let in at once cannot open a port (see
"Sharing a port").

## The coroh binary

The mod runs, in this order: the `COROH_BIN` environment variable, the
`bin_path` option, or the file `/coroh install` downloaded into the plugin's
data folder. An override must be an absolute path and runs only after
`/coroh trust`, because a project's settings can set it. `/coroh install`
downloads a release pinned by SHA-256 over https, checks the digest before
the file is made executable, and checks it again before each daemon start.
A build with no published release refuses to install and asks for
`COROH_BIN` instead.

To build the binary yourself: `cargo build --release -p coroh-cli` in this
repository, then point `COROH_BIN` at `target/release/coroh`.

## Install

This repository is a marketplace (`.claude-plugin/marketplace.json` at its
root). At the prompt of a terminal session:

```
/plugin install coroh --marketplace <owner>/<repo>
```

For development, run Claude Code with `--plugin-dir plugin/coroh`.

## License

MIT OR Apache-2.0, as the rest of the repository.
