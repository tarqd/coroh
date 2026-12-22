# coroh

Share a Claude Code session with other people over [iroh](https://www.iroh.computer/),
peer to peer. The host types `/coroh share`; people they let in watch the
conversation from that point on and chat with the host in a pane, and their
own prompts and replies are shared with the room in turn. Nobody can prompt
someone else's Claude or reach their shell: a Claude gets the others' words,
marked as data, when it calls a tool for them, or as a short block of updates
beside your own next prompt; nothing they do starts a turn. People you let in
who are in the same repository can also read your code (its commits and your uncommitted changes, only through
your daemon, which decides what is served) and offer you commits of their own.

## Try it

From the root of the repository:

1. Build the daemon: `cargo build --release -p coroh-cli`
2. Point the mod at it: `export COROH_BIN=$PWD/target/release/coroh` (or set the plugin's `bin_path` option).
3. Make your identity, if you have none: `target/release/coroh id new <name>`
4. Start Claude Code with the mod: `claude --plugin-dir plugin/coroh`
5. In the session: `/coroh share`. The first time, it names the binary and runs nothing.
6. Trust it: `/coroh trust`
7. `/coroh share` again, and send the invite it copied (a `/coroh join <ticket>` line) to the other person.
8. The other session runs that line; its pane shows a 4-character code. Read it to the host, who types it under `Enter code`.

To try both sides on one machine, make a second identity
(`target/release/coroh id new second`), start the second session with steps 2
and 4 and join with `/coroh join <ticket> --as second` (if that answers that the
binary is not trusted, `/coroh trust` and join again).

**Trust.** Letting someone in is the decision that matters. Whom you admit
can read this conversation from the share on and, in the same repository,
your code and your uncommitted changes, and can offer you commits; none of
that asks again. They can also put short notes in front of your Claude, unasked
(see [What your Claude can read of the others](#what-your-claude-can-read-of-the-others)).
Admit only people you would hand the repository to. If you join, everyone in
the room can read your conversation from then on, and can put notes in front of
your Claude the same way.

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
| `/coroh forward <port>` | Host: share one of your local TCP ports (a dev server) with the people you let in. Asks first. |
| `/coroh forward off [<port>]` | Host: stop sharing one port, or all of them. |
| `/coroh forward` | Host: list the shared ports. |
| `/coroh limit <size>`, `/coroh limit off` | Let bigger transfers in for this room (`4g`, `800m`), or any size. See [Sizes and warnings](#sizes-and-warnings). |
| `/coroh limit`, `/coroh limit default` | Say where your size warnings stand, or put them back. |
| `/coroh stop` | Ends this session's room, or leaves one. Asks first when that disconnects guests, or when the host has not taken work you sent. |
| `/coroh trust` | Trusts the binary override the last `/coroh share` or `/coroh join` answer named. |
| `/coroh install` | Downloads the pinned coroh release binary (asks first, then a second `/coroh install` goes ahead). |

`share`, `join`, `trust`, `install`, `unlock`, `forward <port>`, `limit <size>`
and `limit off` run only when you type them (or from your Remote Control),
never from another plugin, a channel or a schedule. `lock`, `kick`, `stop`,
`forward off`, `limit default` and the bare `forward` and `limit` only narrow,
end or read, so they run from anywhere.

Everything about code is a button in the pane's Room view or something you
ask your Claude for: there is no command for sharing code, cloning, or
offering and taking commits.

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

- it is your own session, joined as the same identity (join as another with
  `--as`);
- the code was wrong;
- the session is locked;
- you were removed earlier;
- the two of you run different coroh versions;
- too many join attempts, or too many people asking at once;
- the host did not answer in time, or turned the request down;
- bots can't join;
- the host couldn't verify your identity;
- anything else: `Couldn't join.`

## Letting someone in

`/coroh share` copies the invite: paste it to whoever you're pairing with.
A terminal that blocks clipboard writes from programs does not say so; the
whole line is also in the pane, under `Room`.

They run it and are told what joining means: everyone in the session sees
their prompts and their Claude's notes and replies, their Claude can read the
session and your code, and each Claude is told when both change the same file.
Then they get a code on their screen, large, to read to you:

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
  buttons: `Room`, and `End` for the host or `Leave` for a guest. `End` asks
  first while guests are in, `Leave` while the host has not taken work you
  sent; dismiss the dialog and the button reads `End now` or `Leave now` for
  30 seconds, and then does it without asking.
- **After the end**: who or what ended it, how many minutes it lasted, the
  commits sent and taken, and `Close`. Ending it yourself closes the pane and
  says the same numbers in a toast.
- **Live lines**: what each Claude is doing now, others first and yours
  last. An idle Claude has no line.
- **What needs you**: a fault (sharing stopped, rows not shared). While
  someone asks to join, the header has an `N asking to join` button; when a
  guest's Claude asked to clone the repository, or your question about sharing a
  port is not answered yet, it says `! see Room`.
- **The timeline**, oldest first: prompts (`›`, cut to 12 lines), notes
  (`●`) and chat. A note addressed to one Claude ends with `→` and whose it is.
  A turn whose Claude posted no note shows how its reply
  begins instead. A dim `·` line says who came and went, what commits
  were sent, copied, taken or pulled, and when two Claudes are changing one
  file. `Show reply` opens the final reply of that note's turn under
  it, one at a time; it is read from your own daemon when you press. What
  anyone else wrote is drawn as plain text: nothing in it is a link, an
  image or a control.
- **Commits on their way**, in a card right over the chat field:

  ```
  ╭──────────────────────────────────────────────────────────────────╮
  │ ● gus sent 2 commits                                             │
  │ Review copies them into a coroh ref. Nothing is merged.          │
  │                                             [ Review ] [ Later ] │
  ╰──────────────────────────────────────────────────────────────────╯
  ```

  `Review` copies them and the card then shows the first commit subjects and
  how many files they touch, with `→ Claude` (puts a request to look at them
  in your prompt box, not sent), `Keep` (either puts the card away, the copy
  stays) and `Drop`, which takes a second press, `Drop now`.
  A guest gets a card when the host has commits the guest's
  repository lacks: `Pull` copies them into a coroh ref, and `→ Claude` then
  asks to merge them. Your branch and files change only when you ask your
  Claude. The same row stands above the prompt, where `1` and `2` press its
  buttons; a join request comes before it.
- **Your last press's answer**, and the chat field.

While you are alone in the room you host, the timeline ends with the invite
(cut short), `Copy again` and what letting someone in gives.

`Room` shows everything else in place of the timeline: people (with `Kick`)
and the lock, Repositories, Watching (what each Claude asked to hear about,
with `Remove` on your own Claude's), `Work from guests` (the host's) or `Work you sent` (a guest's), Ports,
the whole invite, and Details: the identity in use, the
binary if you named one yourself, and what is shared. The same button, now
called `Chat`, goes back. The header says `! see Room` while that view holds a
warning (a guest's) or something that waits for you (a host's).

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

### Outside the pane

The transcript has a dim row for what happens in the room:

```
· Sharing started · invite copied
· gus joined
· gus sent 2 commits
· You copied gus's 2 commits · 3 files
· Session with gus ended · 42 min · 2 commits taken
```

A guest's has `You joined hana's session`, `You sent hana 2 commits`, `hana
took your 2 commits` and `You pulled 3 commits from hana`. Under the call of a
coroh tool a line says what it was about, such as `hana's main @ 761e6b4 · 4
new commits` or `sent to hana · 2 commits · waiting`, which changes when hana
takes them. In a fullscreen terminal and in the desktop app a dot for each
person stands beside the prompt.

All of that is for you: your Claude does not see it, and it is not in the
transcript file, so a resumed session does not have it. One person can cause a
row of one kind once a minute, and a room 30 in all; the pane has the rest.

The status line says how many people are in, who is asking to join (a number),
`work to review` or `new commits to pull`, and `your side is not shared` when
that stopped working. It holds no names.

### Dialogs

Three things ask first, in a dialog where only its first answer is a yes:
sharing a port, ending a session with guests in it, and leaving one while the
host has not taken work you sent. Dismissing it is a no, and the pane then
opens with a button for the same thing.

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
  path in the repository). Nothing from before.
- What your Claude asked coroh to watch for. When someone else's Claude edits
  a file you have changed too, that you have changes in it (not what they
  are); and to a Claude that watches for commits, which of the paths it asked
  about your new commits touch.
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

While you are in a room, as host or guest, your Claude has six tools.
They run without asking you, unless your own settings deny them:

- `note` posts a short note for the others, addressed to one Claude if it
  asked to hear about that.
- `session_search` finds the others' prompts, replies and notes that hold
  some words.
- `session_read` reads their newest ones, or the whole turn around a note.
- `watch` and `unwatch` say what it wants to hear about (next section).
- `updates` reads what that brought so far.

It is told once per room what they are for, in a fixed message. What the
others wrote or did reaches it in two ways:

- **When it calls one of the reads**, inside a `<coroh-session>` block that
  says whose it is.
- **Beside your next prompt**, when something it watches happened or someone's
  Claude addressed a note to it: a short `<coroh-updates>` block (12 items at
  most, and the name of a file with all of them when there are more) goes in
  with what you typed. Nothing ever starts a turn: until you
  type, it waits. You do not see the block, but the notes and watches it comes
  from are in the pane. To stop what a watch brings, press `Remove` beside it;
  a note addressed to your Claude needs no watch, and neither does the news
  that two Claudes are changing one file.

Both are marked as data. The room's chat is in neither. That marking is a
strong hint, not a wall: someone in the room can write a note or a topic meant to
mislead your Claude. If you are the host, `Kick` also takes back whatever that
person still had waiting for your Claude.

## Telling Claudes about each other's work

Ask your Claude to keep an eye on something, or let it decide:

- **Paths** (`src/api/**`, `**/Cargo.toml`): when someone else's Claude edits a
  matching file, when someone's new commits touch one, or both (the default).
  `*` stays within a folder and `**` crosses them; `{ts,tsx}` is not supported.
- **Ports** the host shares or stops sharing, and **turns** the others'
  Claudes finish.
- **A topic** in a few words ("changes to the retry policy"). The other
  Claudes see it and address a note to yours when one fits.

Everyone in the room sees what each Claude watches, under Watching in the Room
view. A Claude can hold 16 watches. What they bring waits for your next
prompt, as above: 1,024 items wait at most, and when there are more, whoever
caused the most loses the oldest of theirs, and your Claude is told how many.
One person's topics are one item, at most every five minutes.

**Two Claudes in one file.** Nobody has to ask for this one. When a Claude
starts editing a file that someone else in the room has changed too (their
Claude edited it, or it is uncommitted or newly committed in their checkout),
both Claudes are told beside their next prompt, and everyone's pane shows one
quiet line:

```
· hana's Claude and gus's Claude are both changing src/retry.rs
```

The same two in the same file are not mentioned again for ten minutes. It is a
hint, not a lock: nothing is stopped or merged. What git knows of your changes
answers only what the code switches share: with uncommitted changes switched
off, only your commits and what your own Claude edited (which everyone saw) can
raise it, and someone outside the repository is told only of the latter.

What it cannot see:

- An edit made by a shell command, a script, a formatter or a person's editor
  raises no live line, so nobody is warned when it happens. Such a change
  still counts as changed on its own side when it is in the daemon's checkout.
- A subagent's edits (the live line is the main loop's only).
- On the side that has the change: work in a worktree other than the daemon's
  checkout counts only if its own Claude edited it in this room.
- Paths are compared as text, each from the top of its own repository: two
  unrelated repositories with a file at the same path warn falsely, and a
  renamed file does not match.
- A denied or failed edit still shows as an edit (the line is posted before
  the tool runs).
- Commits made before entering the room that the other side never got.
- A guest's changes, and its commits, while its folder is not known to be the
  host's repository and it has no clone: another repository, or a host that
  shares no commits.
- A change found more than 30 seconds after the editor went on to something
  else (a very large repository), or past six such warnings at once and one
  more every ten seconds. That file then stays quiet for the ten minutes too.
- Commit watches miss a rewritten or switched branch, a new branch's first
  commits, and on the host commits on a branch that is not checked out.
- A model in a long turn sees its updates only when it calls `updates` or at
  its user's next prompt; people see the pane's line at once.

Commits a guest fetched from the host, and offers the host took, are not
counted as the work of whoever merges them. Someone else's work that arrives
another way is: commits pulled from a shared remote, a rebased or squashed
copy, or their changes applied without a commit.

## Sharing code

On from the start, with nothing to turn on: when you share a session that is
at the top of a git repository, the people you let in who are **in the same
repository** can read your code. The answer to `/coroh share` says what is
shared. The coroh pane's Repositories section (Room view) names the folder (the
repository this session started in, fixed when you shared), the branch and
commit your checkout is on, and has two switches and a box, each one press
either way:

- **Commits**: guests can copy the commits your checkout is on, with their
  full history, each time they ask (a branch switch changes what they get).
- **Uncommitted changes**: guests can list the files you have changed
  (at most 2000 are listed) and read those changes, including **new files
  that are not tracked yet: they are sent unless an ignore rule
  (`.gitignore` and the like) excludes them.** A new file over 8 MiB
  is left out of the snapshot (64 MiB of new files in all; `/coroh limit`
  raises both), a diff compares
  files up to 8 MiB a side and reads at most 64 MiB in all, and one answer
  carries at most 16 MiB of diff text. Ignored files never appear. Some repositories
  refuse this level (line-ending or filter settings such as
  `core.autocrlf` or a `filter=lfs` attribute, a sparse index, unmerged
  files); the pane says why, the commits are still shared, and the changes
  are shared as soon as the reason is gone.
- **`allow full clones`**, off at the start: whether people who are not in
  this repository can have it too (below).

**Whom you let in is the decision that matters.** "In the same repository"
means that the guest's coroh named one commit id that shares history with what
you have checked out. (Another project's commits that you once fetched into
your repository do not count, and neither does an orphan branch such as
`gh-pages`.) It is a check against mistakes, not proof: anyone you let in who knows one such
id (a public project's first commit will do) can make it pass. Forks pass
too. Do not let in someone you would not hand the repository.

A guest who is not in the repository, or has no folder at all, gets no code
until you tick **`[ ] allow full clones`** in the pane. When such a guest's
Claude asks to clone, a toast says so and the pane shows who asked under the
box. One press ticks it, for everyone in the room, now or later: they can
copy every commit your checkout builds on, with its history, and read your
uncommitted changes while those are shared. Untick it, or stop sharing
commits, and a clone still being made is stopped, with nothing of it kept,
and later fetches are refused; a clone already finished stays with them. No
command and no Claude can tick the box.

What a guest gets is read-only: the list, the diffs, and (if it asks for the
snapshot along with a fetch, with both levels on) a copy of your uncommitted
work as a commit in its own repository. A guest never gets your ignored files,
your `.git` folder, a path outside the project, or a way to run anything
here. Submodules are not followed: only the commit each one points to is
shared, not its contents.

Turning a switch back on, and ticking `allow full clones`, need a key that only the session that shared
holds, in memory. Any program running as you can read the daemon's token
(it sits in a 0600 file in coroh's runtime folder), and so can your own
Claude through its shell: with the token alone it can turn code sharing
off, or let guests in, but not turn it back on or allow clones. A reload of
the mod loses the key, so in that room code sharing can then only be turned
off; `/coroh stop` and `/coroh share` again to start over.

Nothing shared as code is checked for secrets or redacted, and there is no
list of file names that are held back: a `.env` file you have not
committed and not ignored is an untracked file and is sent. If you have one,
ignore it, or press `Stop` next to the uncommitted changes in the Room view.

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
the switches in the Room view. The warning line at the top of the pane
says what is shared now, and the Repositories section lists what guests recently
copied or read. It all ends with the room.

As a guest in the same repository, your Claude gets up to three more tools
while the host shares code, with nothing for you to do: `code_changes` and `code_diff` read the host's uncommitted changes
(while that level is on), and `code_fetch` copies the host's commits into
your own repository as `refs/coroh/<room>/host` (while commits are on and
this session is in a git repository: a full clone of the same project, not
shallow or partial; those get the two reads, and can clone into another
folder, below). That ref is private to coroh but stays after the room
ends; like the host's, `git push --mirror` would send it, and `git
update-ref -d` removes it. Nothing is merged or checked out. The pane's Repositories
section (Room view) shows the host's checkout, a `Pull` when your repository lacks its
newest commit (the same button a card over the chat field has), and which project settings the fetched commits change.

coroh makes no worktrees. To work on the host's commits beside your own
checkout, ask your Claude to make one with git, from
`refs/coroh/<room>/host` or from a branch of yours. A worktree an earlier
version of coroh made (under the plugin's data folder, in `wt/`, on a branch
`coroh/<room8>`) is an ordinary one: `git worktree remove <folder>` and `git
branch -D coroh/<room8>` remove it, and coroh touches neither.

### A guest with no folder

A guest whose session is in no repository, or in one that does not share
the host's history, cannot fetch the host's commits into it. Its Claude can
clone the host's repository instead. There is nothing for the guest to type:

1. Ask your Claude to work on the host's code. It has one more tool,
   `code_clone`, and picks the folder; tell it where if you care. Claude
   Code asks you about the call, with the folder in it, as for any tool.
2. If the host has not ticked `allow full clones`, the tool says so and
   nothing is made; the host's pane shows that you asked. Once it is
   ticked, have your Claude call it again.
3. From then on that clone is where your Claude's `code_fetch` brings the
   host's later commits and where `code_offer` offers from. Your Claude makes
   worktrees of it with ordinary git. The session itself does not move.

The clone is a new git repository with the full history of the commit the
host's checkout is on (never uncommitted work), on a branch
`coroh/<room8>` (`<room8>`: the first 8 characters of the room's id). The folder must be an absolute path that does not exist yet
or is empty, its parent must exist, it must be outside every git repository,
and it must be on the same disk as the plugin's data folder, where the
clone is put together before it is moved into place. coroh replaces nothing
else. If that data folder is itself inside a git repository, coroh refuses:
that includes a home folder or Claude configuration folder kept in git, as a
dotfiles setup with a `.git` in your home does, and there is no way around
it. A dotfiles repository kept bare outside your home (used with
`git --git-dir=<it> --work-tree=$HOME`) leaves no `.git` there.

**Everything the host committed is in it**, as after any `git clone`:
`.claude/` settings, hooks and skills, `.mcp.json`, `CLAUDE.md` and a
committed `.env` too. What the host's repository ignores or does not track
never travels. So when your Claude works in that folder, Claude Code may load the
host's settings, and a hook or MCP server the host committed then runs on
your machine, as you. coroh does not ask you about that. Clone only from
someone whose repository you would clone anyway.

**coroh itself runs nothing there.** The clone's `.git` is coroh's own: no
hooks, no remote, no filter. Symbolic links are written as plain files
holding their target, submodules are empty folders, and LFS files stay
pointer files. Every file holds exactly the bytes committed: the host's
`.gitattributes` converts nothing (no `ident`, line-ending or
`working-tree-encoding` conversion). If the host's code has file names your
file system cannot tell apart, there is no clone.

**coroh never deletes a clone**, and changes nothing in it but its own refs
under `refs/coroh/`. Delete it yourself when you are done. One left half made
by a stopped Claude Code or daemon (a `.making-` folder under
`plugins/data/<plugin>/clone/` in Claude Code's configuration folder) is
removed when a later clone starts.

### Sizes and warnings

Your Claude is told how big everything it brings in was, and what is unusually
big stops first and asks you: nothing of it is kept, and Claude's answer (and
the pane) says how big it was, where your warning stands and what you can do.
Type `/coroh limit 4g` (any size) or `/coroh limit off`, or press `Allow
bigger` in the Room view, then ask Claude again. It holds for this room only.
Your Claude cannot do it for you. `/coroh limit default` or `Back to defaults`
puts the warnings back:

| What | Warns at |
| --- | --- |
| The host's code: one fetch or clone, and all of them in a room | 512 MiB (or 2,000,000 objects), 1 GiB |
| A clone's files on disk | 2 GiB, 200,000 files, 200,000 folders |
| An offer you take, and all of them in a room | 256 MiB (or 1000 commits, 200,000 objects), 1 GiB |
| New files in your own uncommitted work, sent to guests | 8 MiB a file, 64 MiB in all; one over that is left out and listed |
| Any transfer's time | 10 minutes |

Only the side that receives decides (protocol v15), so both people need a coroh
of the same version. With a raised size the counts and the ten minutes go too,
whatever the size. It only ever raises: after `/coroh limit 100m` a fetch still
warns at 512 MiB, and the answer names the defaults that stay.
Whatever you set, a transfer stops when the disk runs short, one pack has at
most 8,000,000 objects, and a file over 64 MiB is never in the copy of
uncommitted work (commit it to share it). A reload of the mod loses the key
this takes, so then the warnings can only go back to their defaults until you
share or join again.

An answer too long to show your Claude (a large diff, many changed files, a
long read of the session) is cut, and the whole of it is a private file in
coroh's runtime folder, which the answer names and Claude can read. It is
removed when the room ends.

### Limits

- **Pack size.** coroh makes packs without searching for new deltas, so a pack
  can be several times the size git would make for a long history. One that
  stops at your size warning part way is sent again from the start.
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
  joins, chats and reads the host's changes, but cannot fetch commits: its
  Claude can clone instead (above). A clone holds one history (the host's HEAD; no other branch, no
  depth).
- **Your repository's own settings.** coroh reads your repository's
  configuration when you share and again when `.git/config` (or your user or
  system git config) changes. A change in a file that config pulls in with
  `include.path` is not noticed: share again.
- **Two sessions on one machine.** Two guest sessions of the same room, in one
  repository, share one snapshot ref (`refs/coroh/<room>/host-wip`): when one
  leaves, the other's is removed until its next fetch.
- **What has not been tried.** Linux and a relay: every test ran on one Mac
  over loopback. The desktop app is
  untested: see `docs/desktop-checklist.md`. No Claude Code session was started in
  a clone by the tests.

### Commits a guest copies are not marked

What a guest's tools return is marked as someone else's. Commits a guest copies are not:
once they are in the guest's repository, the guest's Claude reads them with
its own git, unframed, like a colleague's branch. If the guest merges or
checks them out, the host's `.claude/` settings and hooks, `.mcp.json`,
`CLAUDE.md`, `CLAUDE.local.md` and `AGENTS.md` become live in the guest's
session. In a clone (above) they are on disk from the start.

## Offering work back

A guest's commits can reach the host's repository, only as a ref under
`refs/coroh/` and only when the host (or the host's Claude, asked to) takes
them. There is nothing to turn on: offers are open while the host shares
its code. Stopping commits in the Room view closes them and drops the open
ones; turning commits on again opens them.

- **Host.** Your Claude has `offers_list`, `offer_take` and `offer_drop`
  while you share code, with one note telling it to use them only when you
  ask. Or press `Review` on the card (or under
  `Work from guests` in the Room view).
- **Guest.** Your Claude has `code_offer` and `code_offer_status` when your
  session is in the host's repository, or once it has cloned it in this
  room. Ask it to offer a commit.

**An offer** names one commit (your Claude's `code_offer`): that commit and the ones under it that the host
does not have, counted from the host's commit your last fetch (or clone)
brought. With nothing fetched yet, coroh fetches the host's commits first. With no commit named, it is the commit the checkout your session
works in is on: the repository's main checkout or one of its own linked
worktrees (a session folder in neither must name the commit). **Only
committed work is offered: commit first.** A stash, or a commit no branch
holds, is refused. An offer is
refused if the host's commits could not be fetched, or if it sends nothing new, a commit with no
parent (history that does not build on the host's), or a commit the host already took. An offer the host never
answers is withdrawn after a minute. An offer sends ids and a count, nothing else; your commits move
only if the host takes it. **Commits go as they are:** `.env` files,
`CLAUDE.md`, `.claude/` and anything else committed go with them, and
nothing is checked for secrets; the answer and `Work you sent` in the Room view count the
project-setting paths. Each offer is listed with a Withdraw button until
the host takes it, and `Withdraw all` when there are several. A
guest has at most four open offers.

**Taking one** (the `Review` button, or your Claude's `offer_take`) copies that offer's commits into your repository as
`refs/coroh/<room16>/from/<guest16>/<n>` (`<room16>`: the room's id,
`<guest16>`: the first 16 hex digits of the guest's identity, `<n>` the
room's offer number). The pack is held aside and checked first: what the
guest offered (counted again here: exactly the commits the guest named,
building on your history), its size (see [Sizes and
warnings](#sizes-and-warnings)), the full walk of every tree. Then the pack is kept and one
ref is written; if the offer was withdrawn or dropped, or code sharing went off, while
it was copied, that ref is deleted again. **Nothing else in
your repository changes:** no branch, HEAD, index, file, config or hook,
and no hook runs. A failed or refused take keeps nothing. Your Claude reads
what a take holds (the guest's commit subjects, changed paths and a warning
for changed project settings) only inside a `<coroh-offer>` block, as data.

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

**Taken refs stay** after the room ends, until you drop them (the Drop
button, or `offer_drop`, while the room is open).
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
- Turning code sharing off drops open offers but keeps taken refs.

Not tried: the desktop app (see `docs/desktop-checklist.md`), Linux,
a relay, and packs near the default size warnings.

## Sharing a port

Off until you share one, for one room. A dev server on your machine can be
opened by the people you let in, over the same iroh connection. It works
only in a room where you admit every guest (no join code, no allow-list,
approval on); in any other room `/coroh forward` is refused.

`/coroh forward 3000` checks that something is listening on that port on your
loopback and asks in a dialog, which names the address that answered
(`127.0.0.1` or `::1`) and how many people you have let in so far. `Share port
3000` shares it, unless what answers there or the number of people let in
changed meanwhile (then nothing is shared, and it says so). If you dismiss the
dialog, or answer it faster than anyone could read it, nothing is shared, and
the pane opens at its Ports section, which keeps the question for five
minutes with `Share port 3000` (press it, then `Share port 3000 now` a second
later) and `Forget`. A port nothing listens on, a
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
  the one the dialog named.
- **What has not been tried.** Linux and musl, a relayed or slow link,
  real browsers and dev servers, and the desktop app: every test ran on one
  Mac over loopback. See `docs/desktop-checklist.md`.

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

## Testing

From the root of the repository, all four must pass:

```
claude plugin validate plugin/coroh
claude plugin test plugin/coroh
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
```

The `e2e_*` tests of `coroh-cli` (and a few more, such as `chat_leak`) run a
real `claude`: the one `COROH_E2E_CLAUDE` names, else the `claude` on `PATH`.
**With none they print "skipping" and pass**, so a green run without one has
not tested the mod end to end; set `COROH_E2E_REQUIRE_CLAUDE=1` to make them
fail instead. They talk to a mock of the Messages API on this machine, never
to the real one. What no test can show is in `docs/desktop-checklist.md`, for a
person to run by hand.

## Install

This repository is a marketplace (`.claude-plugin/marketplace.json` at its
root). At the prompt of a terminal session:

```
/plugin install coroh --marketplace tarqd/coroh
```

For development, run Claude Code with `--plugin-dir plugin/coroh`.

## License

MIT OR Apache-2.0, as the rest of the repository.
