# coroh

Multiplayer for Claude Code

Share one live Claude Code session. Teammates can follow along, talk to
each other, and send Claude prompts. The host keeps the keyboard.

## Mark and wordmark

Write **coroh** in lowercase. Use the horizontal logo when introducing
the project and the pixel mark where space is tight. The files ending
in “dark” go on dark surfaces and “light” on light surfaces. Use ink
or white for single-color printing. Both the mark and lettering are
outlines, so SVGs work without fonts.

Leave at least a quarter of the mark’s width clear on all sides. Use the
mark at 17 px wide or larger, preferably in multiples of 17. Keep the
horizontal logo at least 112 px wide. Use the square avatar for profile
images. Keep pixels square and leave the eyes transparent.

## Website

Use Space Grotesk Bold for headlines, Inter Regular for body text and
JetBrains Mono Regular for commands. Use the bundled Latin web fonts with
their licenses. The supplied CSS sets up these families and the palette.
Keep text on a quiet background, with lavender for primary actions on
midnight and dark ink on lavender. Use color sparingly in running text.

## Terminal

- Lavender #B99AFF marks the room, invitations and admission controls.
- Orange #D7875F (xterm 173) marks Claude. Gray (ANSI 7) marks watch mode.
- Always show a text label. Ctrl-] switches modes.
- Green confirms delivery. Yellow calls for attention. Red flags errors.
- Keep the live agent pane in its original colors. Keep branding out of
  mirrored output and reserve the large mark for illustrations.

The terminal folder includes a 17 by 7 cell Unicode mark, a truecolor ANSI
sample and optional dark themes. View the sample with `cat terminal/coroh.ans`.
For plain text or limited terminals, use the lowercase name **coroh**.

To try the palette in a new window, run either of the following from the
unpacked kit. These themes affect every application in that window.
Actual ANSI colors depend on the user's terminal settings.

    kitty --config terminal/kitty.conf
    alacritty --config-file terminal/alacritty.toml

## Voice

Use short, concrete verbs. Say who can see a message and what to do next.
For example, “Maya wants to join. Enter her code to admit her.”
Never promise that a guest prompt was read when only delivery is known.
