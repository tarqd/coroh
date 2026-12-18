## Shell commands

- `coroh host` starts Claude Code in a fresh room.
- `coroh host -- --resume` passes everything after `--` to Claude Code.
- `coroh join TICKET [CODE]` connects to a host.
- `coroh id ls` lists local identities. Use `coroh id default NAME` to switch.
- `coroh peer ls` lists the identities you’ve saved.
- `coroh room ls` lists saved rooms.

For all flags, run `coroh --help` or ask for a subcommand’s help.

    coroh host --help

## Host options

- `--room NAME` uses an existing saved room.
- `--allow PEER` admits a label or identity ID for this session. Repeat for multiple guests.
- `--allow-from-file FILE` reads one peer per line.
- `--join-code` uses a shared code for admission.
- `--summon auto|approve|off` sets the initial guest prompt policy.
- `--deliver auto|claude|pty|none` selects prompt delivery. The default uses Claude’s inbox for Claude Code.

## In the room

Use these in chat. Type `/help` for the commands available to you.

- `/who` shows participants.
- `/invite` opens the host’s invitation.
- `/admit CODE` lets in a waiting guest.
- `/lock` and `/unlock` control new joins.
- `/kick NAME` disconnects a guest.
- `/rotate` changes the shared join code.
- `/summon approve` enables prompt review.
- `/approve N` and `/deny N` resolve a pending prompt.

## Keyboard shortcuts

- `Ctrl-]` switches input mode.
- `Ctrl-\\` toggles the host’s invitation or admission window.
- `Ctrl-J` adds a line break in chat.
- `Esc` closes a notice.
- `Ctrl-C` twice in empty chat exits.
