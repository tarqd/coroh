## Start in your project

Run the following command in the directory Claude should work in.

    coroh host

The default mode sends guest prompts to Claude immediately. For a review session, start with `--summon approve` to review prompts or `--summon off` to keep guests in chat only. Guests can see everything Claude prints, including file contents and command output. Check your working directory and Claude permissions before sharing.

## Share an invitation

The invite window opens at startup. Press `c` to copy or `Esc` to dismiss. Reopen it with `Ctrl-\\` or `/invite`. The ticket tells coroh how to reach your room over [iroh](https://iroh.computer/).

Once your guest connects, ask them to read back the four symbols on their screen. Press `Ctrl-\\` to open the admission window while they wait, or enter `/admit CODE` in room chat. Verify each code directly with the intended guest.

## Manage access

Use `/who` to check the room. Type `/lock` to refuse new joins while keeping current guests connected. Use `/kick maya` to disconnect Maya and `/unlock` to allow new joins again.

If you need to step away, you can start a room with a shared code instead of admitting each guest individually.

    coroh host --join-code

Anyone with both the ticket and code can enter an unlocked room. Use `/rotate` to replace the code. Kicking a guest also rotates it in this mode.

## End the session

Exiting Claude Code ends the session for everyone. You can also focus an empty room chat input and press `Ctrl-C` twice. A fresh host session gets a new ticket unless you use a [saved room](/docs/identity/).
