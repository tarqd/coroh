Install coroh using the [getting started guide](/docs/). As a guest, you only need coroh and the host’s invitation.

## Connect

Run the command the host sent you, or substitute their ticket below. Add a display name if you like.

    coroh join TICKET --name maya

Read the four symbols back to the host privately. Wait for them to admit you. If the host started with `--join-code`, enter their shared code when prompted instead.

## Follow the session

Your terminal mirrors the host’s agent pane. The host sets the size of the terminal grid. Enlarge your window or reduce your font size if the view feels cramped.

Press `Ctrl-]` to cycle through room chat, Claude prompts, and watching the host’s input. In watch mode, your input box disappears and typing pauses. Only the host can type into the shared terminal.

## If you can’t connect

Check that the host is still running, the room is unlocked, and you have the current ticket. A new unsaved session changes the ticket. If either side uses `--no-relay`, try again without it on both sides to allow iroh discovery and relays.

To disconnect, switch to room chat, clear any draft, and press `Ctrl-C` twice. Other participants can keep working.
