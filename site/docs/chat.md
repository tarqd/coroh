## Choose where Enter sends

Check the label on the bottom bar. The lavender `coroh` label means your message goes to people in the room. The orange `claude` label means you’re addressing Claude. Switch with `Ctrl-]`.

Room chat appears in the shared view. Claude doesn’t receive ordinary chat messages as prompts. For a one-off request from room chat, start your line with `@claude`.

    @claude What happens when the search returns no matches?

Press `Ctrl-J` to insert a line break. Press Enter to send. A check mark indicates delivery to the agent interface. Claude may still be working on an earlier request.

## Review guest prompts

The host controls guest delivery. Switch to room chat and use one of these commands.

- `/summon auto` forwards guest prompts immediately. This is the default.
- `/summon approve` queues each guest prompt for the host to review.
- `/summon off` disables guest prompts. Room chat still works.

In approval mode, match the request number to the message. For request 3, type `/approve 3` or `/deny 3`. The host can still prompt Claude directly.

Read-only terminal access still lets a guest influence files and commands through approved or automatically delivered prompts. Choose permissions accordingly.
