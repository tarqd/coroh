# Phase 4 desktop checklist

What the Phase 4 tests cannot show: port forwarding in the Claude Code
desktop app, on Linux, over a relay, and in real browsers against real dev
servers. Everything else in Phase 4 is proven in a terminal on one Mac, on
loopback, against a mock Messages API (`DESIGN.md` §9 and §13). Nothing here
has been run on the desktop app, on Linux or musl, over a relay, or with a
browser. A person runs these steps by hand and fills in each **Result** line
(pass, fail, or what was seen instead, with the Claude Code version and the
machine).

The Phase 2 and 3 steps (`docs/phase2-desktop-checklist.md`,
`docs/phase3-desktop-checklist.md`) come first: do at least Phase 2's steps 2,
7 and 14 before these, so you know the pane, a reload and a desktop guest
behave at all.

Placeholders: `<coroh>` is the absolute path of a coroh binary
(`cargo build --release --locked -p coroh-cli` makes `target/release/coroh`),
`<ticket>` the ticket `/coroh share` prints, `<code>` the pairing code a
guest's pane shows, `<P>` the host's port (a dev server you start, for
example `python3 -m http.server 3000`, or a Vite, Next, webpack or Rails dev
server), `<L>` the local port the guest's Open button names or the pane
shows after the press, `<host8>` the 8 hex digits in the guest's named link,
`<log>` a log file path of your choosing (`COROH_LOG=<log>` in the `env`
block of user settings).

## Setup

- As in the Phase 2 checklist: load `plugin/coroh` in the desktop app, set
  `COROH_BIN=<coroh>` in the `env` block of your user settings, and type
  `/coroh trust` after the first `/coroh share` or `/coroh join` names the
  path. Do this on both machines or sessions.
- Host: a Code session with a server listening on `<P>` (1024 or above). Start
  it before `/coroh forward <P>`: a port nothing listens on is refused.
- Guest: a Code session in a room the host shares, let in by the host's
  press. Steps 7 and 8 need two machines, 10 two hosts' rooms, 12 a second
  user account, 11 a macOS guest, 6 a Linux machine.
- Both keep a terminal open for `curl`, `lsof -nP -iTCP -sTCP:LISTEN` and
  `ss -ltn` where available.

## Steps

### 1. The host's gesture and Ports section (desktop)

- Do: on the desktop host, `/coroh share`, then type `/coroh forward <P>`,
  read the answer, then type `/coroh forward <P>` again at once (two queued
  lines), then once more after a few seconds. Look at the pane's Ports
  section. Press Stop.
- Expect: the first answer is display only and names the port, the address
  that answered (`127.0.0.1` or `[::1]`), how many guests were let in, and
  that guests and software on their machines can reach it as local
  connections; the second, too soon, shares nothing and says so; the third
  shares it. The pane lists the port with its address, "listening", the open
  count and the bytes each way, a standing line above everything says guests
  can reach your local port, and Stop ends it in one press. Note whether the
  press and the typed lines were treated as a person's own (the origin the
  app gives them): a pane press that is refused as "from a person only", or a
  typed line that is, is a failure to write down.
- **Result:**

### 2. The same from a channel, a schedule and a peer session

- Do: from a channel message, a scheduled task or another session's
  cross-session message, send `/coroh forward <P>`; then `/coroh forward off`
  and the bare `/coroh forward` the same ways.
- Expect: `forward <P>` answers a fixed refusal ("only you, typing it") and
  shares nothing; `off` and the bare list run.
- **Result:**

### 3. Admitting while a port is shared (desktop)

- Do: with `<P>` shared, a guest runs `/coroh join <ticket>`. Read the join
  request line in the host's pane, then admit the guest. Then the guest
  leaves (`/coroh stop`) and joins again.
- Expect: the request line says "admitting also gives them your port <P>"; the
  notice after the admit names it; with no port shared, the older texts are
  unchanged. After the guest's polite leave and join, it shows as a new
  request again (it must be admitted again) and the line reads sensibly for a
  returning guest.
- **Result:**

### 4. The guest's pane and Open (desktop guest)

- Do: on a desktop guest, look at the Ports section. Press Open. Press Copy on
  each link, then Close.
- Expect: the port is offered with "Open on port <P>" (or "Open on another
  port" when the guest's own server holds that number), nothing listens
  before the press (`lsof` shows no new listener), and after it two links
  are shown, the named one `http://<P>.<host8>.coroh.localhost:<L>/` first,
  the plain one second, each with Copy, plus connections and bytes. After
  Close, the number refuses at once. Note whether Open is a person's press
  as far as the daemon's key is concerned (a refused press with the "leave
  and join again" line after a fresh join is a failure).
- **Result:**

### 5. A mod reload and a rejoin on each side

- Do: on the host, reload the mod (as in the Phase 2 checklist), then
  `/coroh forward 8081`. On the guest, reload the mod, then look at the
  Ports section; then close the one that is open.
- Expect: the host's pane still lists the shared ports and Stop works, but
  sharing another port is refused with the "stop and share again" sentence.
  The guest's pane still shows open ports and Close works, but an offered
  port has no Open, and the NO_JOIN_KEY line says the key is gone and to
  leave and join again; after a leave, a join and the host's admit, Open
  works.
- **Result:**

### 6. Linux and musl

- Do: build with `cargo build --release --locked -p coroh-cli`, and the musl
  release target, on Linux. Run `cargo test --workspace --locked
  --no-fail-fast` with `COROH_REQUIRE_IPV6=1` on a machine that has `::1`, and
  once on a machine or container without `::1` (the family tests then skip
  with a message). On a Linux guest, press Open for a port, close it, and
  press Open again at once.
- Expect: the whole Phase 4 set passes; binding `[::1]:<L>` next to
  `127.0.0.1:<L>` works; with the guest's own server on `0.0.0.0:<P>` or
  `[::]:<P>` the button says another port and the existing server keeps its
  traffic. After a cut, the same number comes back when both binds succeed and
  another number otherwise (without `SO_REUSEADDR`, TIME_WAIT can refuse it
  for up to a minute): an exact-number press refused as "changed" redraws the
  button and works on the next press. Write down which happened.
- **Result:**

### 7. A relayed link

- Do: host and guest on different networks, no direct path (use a network
  that blocks UDP, or `COROH_NO_RELAY` unset and the machines behind NAT).
  Open `<P>`, load a page with a few hundred small assets from a no-keep-alive
  server (`python3 -m http.server`), then download a large file through it.
  Then open 32 connections whose guest-side clients do not read (for example
  `curl --limit-rate 1k` of a large file) and, meanwhile, chat and kick a
  second guest. Last, join a room with a long row history from the relayed
  guest.
- Expect: the page loads with no reset and no "connections opened too fast"
  reason in the pane; the download finishes; with 32 stalled downloads chat
  lines, the port list and a kick still arrive within a few seconds and the
  guest is not dropped as too slow; the history join completes (the send
  window of 10 MiB per connection and the progress-based send deadline were
  only tested on loopback). Write down throughput and the delay chat saw.
- **Result:**

### 8. Stop, kick, leave and the lease, across two machines

- Do: with a long-running connection through the guest's port (a download, or
  a websocket), (a) Stop the port on the host; (b) share and open again, then
  kick the guest; (c) admit again, open, and have the guest `/coroh stop`;
  (d) open again, and quit the guest's Claude Code (or leave its mod detached)
  for more than 2 minutes.
- Expect: in each case the guest's port refuses new connections at once, the
  connection on both machines ends (watch the host's server's log or `ss`),
  and the guest's pane shows the port gone or the fixed reason. Quitting the
  guest's Claude loses the port within about 2 minutes, not later.
- **Result:**

### 9. Real browsers

- Do: from the guest, open the named link and the plain link in Chrome,
  Firefox, Edge and Safari, and `curl` both. Try the named link's `Host`
  against Vite, Next, webpack-dev-server and Rails dev servers on the host
  (each may need its allowed-hosts setting), and note hot reload (a websocket)
  across a quiet half hour, which the 30-minute idle bound cuts.
- Expect: Chrome, Firefox and Edge resolve `*.localhost` to loopback and show
  the named link; `curl` 7.78 and later resolves it to loopback too, Safari
  does not (the plain link works). Record what each one does. Servers that
  reject unknown hosts reject the named name and work on the plain one;
  the hot-reload websocket reconnects after the idle cut. Write down which
  servers accepted which name.
- **Result:**

### 10. The named link's origin and cookies

- Do: on a guest with two hosts' ports open at once (two rooms, two daemons),
  have one host's app set a cookie with `Domain=coroh.localhost`, then load
  the other host's named link and read its cookies.
- Expect: the cookie reaches the other host's port (the named name is its own
  origin, not its own cookie jar, as `DESIGN.md` §9 says). Write down what the
  browser did.
- **Result:**

### 11. macOS prompts and a wildcard-bound server

- Do: on a macOS guest, with a Node dev server on its default wildcard bind
  (`0.0.0.0` or `::`) holding the host's port number, press Open for that
  number. Separately, press Open for a free number on a clean machine and
  watch for a firewall or Local Network prompt for the unsigned binary.
- Expect: the button says another port, the Node server keeps its own
  loopback traffic, and the other number works; no prompt for a loopback-only
  listener. Write down any prompt.
- **Result:**

### 12. A machine with several users

- Do: on a guest machine with a second user account, open a port as one user
  and `curl` `http://127.0.0.1:<L>/` as the other.
- Expect: the second user reaches it (loopback TCP has no peer credentials;
  the consent and the pane say software on the guests' machines can use the
  port). Decide whether that is acceptable and write down the decision.
- **Result:**

### 13. No peer text reaches a model, by hand

- Do: with `COROH_LOG=<log>`, share a port whose server returns a body with a
  distinctive marker and logs requests; the guest requests it with another
  marker in the path. After the run, search both sessions' transcripts and
  any request logs you have for the markers.
- Expect: the markers are in the host server's own log and the guest's own
  tools' output if the guest's Claude fetched the port; neither is in a
  coroh command answer, a pane line, a feed event, an appended row or a
  coroh tool's output.
- **Result:**
