coroh lets a group work in one Claude Code session. The host runs Claude locally. Guests see a live, read-only copy of the terminal and can chat or send prompts.

## Install coroh

On Linux or macOS, install [Rust and Cargo](https://rustup.rs/) 1.91 or newer. Both hosts and guests build the same binary from the repository.

    cargo install --locked --git https://github.com/tarqd/coroh coroh-cli

Check that Cargo’s bin directory is on your PATH.

    coroh --version

The host also needs a working [Claude Code](https://code.claude.com/docs/en/setup) installation and Node.js 22.18 or newer. The coroh plugin ships inside the binary. The project tests against Claude Code 2.1.352 and Node.js 24.

## Try a two-person session

**Host** — In a project you’re comfortable sharing, start a session with guest prompt approval enabled.

    coroh host --summon approve

Press `c` in the invite window to copy the invitation. Send it privately to your guest.

**Guest** — Run the join command from the invitation. If you received just a ticket, replace `TICKET` below with its value.

    coroh join TICKET

Tell the host the four symbols on your screen through a channel you both trust.

**Host** — Press `Ctrl-\\` and enter those symbols to admit the guest. You can also switch to room chat with `Ctrl-]` and type `/admit K7QM`, replacing the example code.

## Send the first prompt

In room chat, have the guest type `@claude Explain this project's layout`. The host can approve with `/approve 1` using the number in the request. Both participants see Claude’s response in the terminal.

Try this on one computer by opening two terminal windows. Use `--name guest` on the join command to distinguish the second window.
