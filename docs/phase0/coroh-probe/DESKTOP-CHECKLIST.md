# coroh-probe: what a person checks by hand

The probe mod is this folder. Everything here was already run in a terminal
session against a mock model. What remains needs the Claude desktop app, or
your own eyes. Each step says what to look for. Note what you see after each
step.

Evidence: every hook the mod hears is shown in the pane and written as JSON
lines to `<CLAUDE_PLUGIN_DATA>/probe-log.jsonl`. `/probe log` prints the path.
Grab that file at the end.

## A. Load the mod

1. Install it from this folder as a local marketplace, from a shell:
   `claude plugin marketplace add /private/tmp/claude-501/s/282668278041/scratchpad/coroh-probe`
   then `claude plugin install coroh-probe@coroh-probe-local` (user scope).
   This is also probe 5's install path.
2. Run `claude plugin list`. Look for: `coroh-probe` enabled, and a
   `Read from:` line naming this folder. Write down that folder.
3. Quit the desktop app fully and open it again. Open a **local** Code
   session on a git repo you don't mind getting a worktree, for example a
   fresh clone of coroh. (No "Add marketplace" in the app is needed after
   step 1. A user-scope install also loads in the app's local session.)
4. Type `/probe` and press Enter. Look for: a pane titled "coroh probe" that
   says `coroh probe · desktop · <placement>`. If `/probe` is not in the
   slash menu, the mod did not load: check Settings > Plugins, and the
   app's log for `coroh-probe`.

## B. Probe 1: is a pane with an Input a usable chat box on desktop?

5. Click the `chat` field at the bottom of the pane. Type `hello desktop`
   and press Enter. Look for: a line `chat: hello desktop` in the list, and
   the field clearing. Your words must **not** show up as a prompt in the
   conversation, and Claude must not answer them.
6. Type 30 or more lines this way (paste a short line, Enter, again). Look
   for: the list scrolls inside the pane while the title and the field stay
   put; the mouse wheel scrolls it; new lines can be seen.
7. Minimize the pane to its small form (a widget), if the app offers that.
   Look for: the title line now says `widget`; whether a click in the
   widget's field still types.
8. While Claude is answering a prompt (ask it something long), type in the
   chat field. Look for: typing still works mid-turn and lines still land.
9. Verdict for probe 1: is typing a chat line here as easy as in the
   prompt box? Note anything awkward (focus lost, Enter going to the
   prompt, field too narrow).

## C. Probe 2: do long-lived streams hold up later prompts on desktop?

10. Type `/probe spawn`. Look for: `tick stdout tick N` lines arriving
    once a second in the pane.
11. While the ticks run, send two short prompts to Claude, one after the
    other (for example "say hi", then "say bye"). Look for: each starts
    answering at once. Ticks keep coming during and after. Then
    `/probe spawn-stop`.
12. Type `/probe http`. Look for: `http server start exit=0`,
    `ping ready=true`, then `chunk line N` once a second. If you see
    `exit=127` or `ping ready=false`, the app could not find `node` on its
    PATH. Write that down: it is a probe 5 fact about PATH. On a terminal
    this step worked.
13. While the chunks arrive, send two prompts as in step 11. Look for: they
    are not held until the stream ends. `/probe http-stop` ends it.

## D. Probe 5: where a helper binary lives, and running it without the shell's PATH

14. Type `/probe env`. Note these lines from the output:
    - `CLAUDE_PLUGIN_DATA=`: the data folder, and whether it is under
      `~/.claude/plugins/data/`.
    - `CLAUDE_PLUGIN_ROOT=`: whether it is the folder from step 2 or a copy.
    - `PATH(env.get)=`: compare it with your terminal's `echo $PATH`. Is
      `/opt/homebrew/bin` or the mise or nvm `node` folder missing?
    - `ENTRYPOINT=`: expect `claude-desktop`.
    - `bare bin/ name:`: on the terminal this was `rejected ... ENOENT`, so
      the plugin's `bin/` is not on `$.process.run`'s PATH.
    - `copied helper:` then `after chmod`: on the terminal `$.fs.copy` lost
      the exec bit (EACCES), and a `chmod 755` fixed it.
    - `detached sleep pid=N`.
15. Ask Claude: "run `command -v coroh-probe-helper` with Bash and show me
    the output". Look for: a path inside the plugin folder. On the terminal
    the plugin's `bin/` was on the Bash tool's PATH.
16. Quit the desktop app. In a terminal run `ps -o pid,ppid,command -p N`
    with N from step 14. Look for: is `/bin/sleep 900` still alive with
    ppid 1? On the terminal it outlived Claude Code. Then `kill N`.
17. In a terminal: `ls -l <plugin folder from step 2>/bin/coroh-probe-helper`.
    Look for: the `x` bits, so a marketplace install kept them.

## E. Probe 3: the mod's own EnterWorktree, answered by its vcs.isolate

18. In the desktop session from step 3, check the permission mode (expect
    auto, the default now). Type `/probe enter coroh-probe-1`. Look for:
    - No permission dialog. (On the terminal there was none in auto or in
      manual mode.)
    - The output names a folder under `<CLAUDE_PLUGIN_DATA>/copies/coroh-probe-1`.
    - **Desktop only:** does the app follow the move? The session header
      or folder name, the file tree, the diff panel and "open in editor"
      should now point at the copy, not the original repo. Screenshot it.
19. Type `/probe where`. Look for: `cwd=` and `root=` both the copy. Ask
    Claude "what folder are you in?" and check it says the copy.
20. Make a change in the copy: ask Claude to create `NOTE.txt` there.
21. Repeat 18 and 19 in **manual** permission mode (Shift+Tab, or the mode
    picker), in a new session. Look for: whether the app asks you to
    approve the move into a folder outside the repo.
22. In a new session, try `/probe enter-path`. That is EnterWorktree by
    path, which the mod's `vcs.list` hook answers. Look for: the same
    results as step 18.

## F. Probe 4: resume inside the copy

23. Close the session from step 20 (the one with `NOTE.txt`). Look for: a
    "keep or remove worktree" question. On the terminal a dirty copy asked
    "Exiting worktree session ... 1. Keep worktree 2. Remove worktree".
    A clean copy was removed with no question (the mod's `vcs.release`
    ran). Choose **Keep**.
24. Reopen that session from the app's session list or history. Look for:
    does it open **in the copy** (with `NOTE.txt`) or in the original repo?
    Run `/probe where`. On the terminal, `claude --continue` reopened in
    the original folder, but `claude --worktree coroh-probe-1 --resume <id>`
    (the line the terminal printed on exit) reopened in the copy. Before
    that, the mod's `vcs.isolate` was asked again, and its log shows a
    `copy reuse` line.
25. In the pane, look for a `vcs.isolate` or `vcs.list` line logged at the
    reopen (before `session.start`). Its presence tells us the app resumes
    through the mod.

## G. The same in a terminal (the things the mock could not show)

26. In a terminal: `claude --plugin-dir /private/tmp/claude-501/s/282668278041/scratchpad/coroh-probe`
    in a scratch git repo, then do steps 4 to 6. On a terminal, `/probe`
    docks the pane only at 144 columns or more unasked. When you open it
    yourself it docks at any width. Look for: whether you can reach the
    chat field without the mouse. In the automated run, neither ctrl+x
    then Tab nor `/probe pane focus` gave it the keys. Only a click did.
27. Real model turn: ask Claude "enter a worktree named coroh-probe-9".
    Look for: the model's own EnterWorktree also reaches the mod's
    `vcs.isolate` (a `vcs.isolate` line in the pane).

## Clean up

28. `claude plugin uninstall coroh-probe@coroh-probe-local`,
    `claude plugin marketplace remove coroh-probe-local`. Then delete the
    copies under `<CLAUDE_PLUGIN_DATA>/copies/` and run
    `git worktree prune` in the repo you used. Then `rm -f /tmp/coroh-probe-$USER.sock`.
