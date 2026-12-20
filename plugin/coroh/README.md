# coroh

Share a Claude Code session with other people over [iroh](https://www.iroh.computer/),
peer to peer. The host types `/coroh share`; people they let in watch the
conversation from that point on and chat with the host in a pane. Only the
host's own input ever reaches the host's Claude: a guest cannot reach the
host's Claude, files or shell.

coroh is this mod plus a small `coroh` daemon (a Rust binary) that holds the
room. The mod talks to its own daemon over a private Unix socket. macOS and
Linux only.

## Commands

| Command | What it does |
| --- | --- |
| `/coroh share` | Opens a room for this session and prints its ticket (an approval room: the ticket only lets people ask). |
| `/coroh join <ticket>` | Asks to join someone's room. The pane shows a pairing code to read to the host. |
| `/coroh lock`, `/coroh unlock` | Host: refuse or allow new requests. |
| `/coroh kick <name>` | Host: remove the one guest with that name (the pane's Kick buttons do the same by row). |
| `/coroh stop` | Ends this session's room, or leaves one. |
| `/coroh trust` | Trusts the binary override the last `/coroh share` or `/coroh join` answer named. |
| `/coroh install` | Downloads the pinned coroh release binary (asks first, then a second `/coroh install` goes ahead). |

`share`, `join`, `trust`, `install` and `unlock` run only when you type them
(or from your Remote Control), never from another plugin, a channel or a
schedule.

## Chat and codes go through the pane

Whatever you type after `/coroh` reaches Claude in your next request. So
chat, pairing codes and join codes are typed only into the coroh pane's
input fields, which never reach a model. `/coroh say` refuses. The host lets
a guest in by typing the code the guest reads to them into the pane.

In a terminal, a pane input or button takes keys only after you click it
with the mouse; Escape gives the keys back to the prompt. A terminal that
does not report mouse clicks to Claude Code therefore cannot type into the
pane, and there is no typed route instead (by design: typed text reaches
Claude).

A guest's chat line reaches the host's Claude only when the host presses
`to Claude` beside it: that puts the line into the host's own prompt box,
and the host reads it and presses Enter themselves. Nothing is sent
automatically.

## What guests can read

- From the moment you share: your prompts, Claude's replies, and a one-line
  summary of each tool call (a command's first line, a file's path relative
  to the project). Nothing from before the share.
- Tool results (file contents, command output) only after you switch them on
  for the room in the pane (two presses), and only from then on.
- Every text is passed through Claude Code's secret redaction first. That is
  best effort: share only what you would show the people you let in.
- Guests never get your files, your shell or a way to make your Claude act.

A guest's own Claude gets three read-only tools over the rows the guest
already holds (search, recent rows, a summary on the guest's own model),
only while the guest is in a room.

## When a connection drops

There is no reconnect. A guest whose connection drops (a laptop going to
sleep, a network change) is out of the room: they type `/coroh join <ticket>`
again. A room remembers everyone it let in until the share ends, so they are
back in without a pairing code, unless the room is locked (the host unlocks
it first) or the host kicked them.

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
