//! `coroh daemon`: one detached process per Claude Code session, owning that
//! session's room, reached by the mod over HTTP/1.1 on a Unix socket.
//!
//! - `coroh daemon start --session <id> [--claude-pid <pid>]`: if a daemon
//!   for the session is live (its lock is held and `/v1/hello` answers with
//!   the token and the pid from its info file), print its info; else start
//!   one (`coroh daemon run`, in a new session with `setsid`, stdin and
//!   stdout null, stderr appended to `<sid>.log`), wait up to 5 s for its
//!   hello and print it. Either way: exactly one JSON line
//!   `{"socket","token","pid","version","api","proto"}` and exit 0, where
//!   `version`, `api` and `proto` are what that daemon's own `/v1/hello`
//!   answered (an older daemon still running says so). On failure, the
//!   log's tail on stderr and a non-zero exit.
//! - `coroh daemon run …` (hidden): the server.
//! - `coroh daemon stop --session <id>`: `POST /v1/stop` and wait for the
//!   daemon to exit. No daemon is not an error.
//!
//! Files: [`paths`]. Access: the 0700 directory, the 0600 socket, a peer
//! uid check on accept, and the token: 32 random bytes as hex, made by
//! `daemon run`, kept in the 0600 info file, required on **every** request
//! as `x-coroh-token` (missing or wrong: 401 `bad_token`, compared in
//! constant time). It stops a blind request from another local client; a
//! process running as the same user can read the info file.
//!
//! **Long answers** ([`spill`]). A `framed` block for Claude is bounded. When
//! one (`/v1/rows`, its `search` and `turn`, `/v1/sync/*`, `/v1/offers/take`,
//! `/v1/updates`, `framed=topics`) leaves something out or cuts it, the
//! same block uncut is written to a file and one fixed line after the closing
//! tag says how much is shown and names the file, or why there is none. The
//! files are 0600 in `<sid>.spill/` (0700) in the runtime directory: 64 MiB
//! each, 200 and 512 MiB in all, the oldest going first. The folder is
//! removed when the room ends or the daemon exits, and by the next daemon to
//! start when this one was killed.
//!
//! ## HTTP API (`api` 1)
//!
//! JSON bodies (at most 256 KiB, except `POST /v1/rows` at 1 MiB; empty
//! means `{}`). Errors are `{"error":{"code","message"}}` with 400, 401
//! `bad_token`, 403 (`host_only`: a host route on a guest daemon;
//! `guest_only`: a guest route on a host daemon), 404, 409 `wrong_state` (a
//! route of either role before the daemon has one, while a share is
//! starting, or after the room ended) or 413 `too_large`. Error messages
//! are fixed strings or the daemon's own values, never peer text. Peers are
//! 64-hex endpoint ids. One role per daemon, for its life: `host` (from
//! `share`) or `guest` (from `join`). Query values are percent-decoded.
//!
//! | Route | Request | Answer |
//! | --- | --- | --- |
//! | `GET /v1/hello` | | `{version, api, proto, pid, session, role}`; `role` is `none`, `starting` (a share is opening the room), `host` or `guest` |
//! | `GET /v1/state` | | see "State" |
//! | `POST /v1/share` | `{name?, no_relay?, anchor?, repo_root?, work_tree?, grant_key?, as?}` | `{ticket, identity_name, host: {id, identity, name}, code: {available, reason, root, grant, uncommitted_reason}}`: an approval room of kind `co_claude` with the identity `as` names, else the default one; 409 if a role is set or a share is starting; 400 `share_failed` if the room couldn't open; 400 `bad_request` for a bad `anchor`, or a `repo_root`/`work_tree` that is not a string or null, or a `grant_key` that is not 32 to 128 of `[A-Za-z0-9_-]`; 400 with an identity code (see "Identity"); no role taken on any 400 |
//! | `POST /v1/join` | `{ticket, name?, no_relay?, repo_root?, work_tree?, join_key?, as?}` | 202 `{state: "connecting", identity_name}`: become a guest of that room with the identity `as` names, else the default one (`name` defaults to its display name); 400 `bad_ticket`; 400 `bad_request` for a `repo_root`/`work_tree` that is not a string or null, or a `join_key` that is not 32 to 128 of `[A-Za-z0-9_-]`; 400 with an identity code (see "Identity"); no role taken on any 400; 409 if a role is set or a share is starting |
//! | `POST /v1/code` | `{code}` | `{ok}`: the join code a `need_code` room asked for; 409 unless the state is `need_code`; 400 `bad_code` |
//! | `POST /v1/say` | `{text}` | `{ok}`; host or guest; cleaned like any chat line; 400 `command_not_allowed` for a line starting with `/`, `too_long`, `empty`; a guest's 409 unless `joined` |
//! | `POST /v1/admit` | `{code}` | `{ok}`, or 404 `no_such_request` |
//! | `POST /v1/reject` | `{peer}` | `{ok}`, or 404 `no_such_request` |
//! | `POST /v1/kick` | `{peer}` | `{ok}`, or 404 `no_such_peer` |
//! | `POST /v1/lock` | `{locked}` | `{ok}` |
//! | `POST /v1/rows` | `{rows: [{id, idx, kind, text, truncated?, ts_ms?, to?}]}`, 1 to 64 rows | `{accepted, duplicates, refused: [{i, code}], seq, last_row}`; host, or a guest once `joined` (else 409), whose answer waits for the room's count of each frame |
//! | `POST /v1/session` | `{status?, doing?}`, at least one | `{ok, session: {status, doing}}`; host, or a guest once `joined` (else 409) |
//! | `GET /v1/watches` | `?framed=1` or `?framed=topics` | `{mine: [watch with id], others: [{peer, name, watches: [watch]}]}`, plus `framed` (the `<coroh-watches>` block, or the `<coroh-topics>` block, absent while no other member has a topic); host, or a guest once `joined` (else 409) |
//! | `POST /v1/watches` | `{add: watch}`, `{remove: <id>, by?: "person"}` or `{clear: true}` | `{ok, mine}`; as above; 400 `bad_watch` with a `reason`; 404 `no_such_watch` |
//! | `GET /v1/updates` | `?framed=1` | `{count, upto, dropped}`, plus `framed` (the `<coroh-updates>` block) while `count > 0`; as above; removes nothing |
//! | `POST /v1/updates/ack` | `{upto}` | `{ok, left}`; as above |
//! | `GET /v1/chat` | `?after=<seq>&limit=<n>` | `{entries: [{seq, ts, who, from, kind, text, verified}], first, last}`; host or guest |
//! | `GET /v1/chat/framed` | `?seq=<chat seq>` | `{framed, cut}`; host; 404 `no_such_entry`, 400 `not_forwardable`, 400 `bad_query` |
//! | `GET /v1/rows` | `?after=<seq>&limit=<n>`, or `?tail=<n>`; `&to=<seq>`, `&framed=1`, `&others=1`, `&view=pane` with either | `{rows: [row], first, last}`, plus `framed` when asked; host or guest |
//! | `GET /v1/rows/search` | `?q=<text>&limit=<n>`, `&others=1` | `{rows: [row + excerpt], total, framed}`; host or guest |
//! | `GET /v1/rows/turn` | `?seq=<n>`, `&framed=1`, `&others=1` | `{turn: {from, who, mine, ended, first, last}, reply}`, plus `framed` when asked; host or guest; 404 `no_such_row` |
//! | `GET /v1/feed` | `?after=<n>`, or `?after=<n>&wait=<s>` | a stream, or one long-poll answer |
//! | `POST /v1/stop` | `{reason?}` | `{ok}`; then the room ends (`ended` event; a guest leaves politely first, also while pending) and the daemon exits |
//! | `POST /v1/limit` | `{transfer: "default" \| "off" \| <bytes>, grant_key? \| join_key?}` | `{ok, limit: {mode, bytes?}}`; host or guest; 403 `grant_key` or `join_key` for anything but `"default"` without the share's or the join's key; 400 `bad_request` for a size outside 1 to 2^50; 409 with no room |
//! | `POST /v1/sync/grant` | `{commits?, uncommitted?, grant_key?}` | `{ok, grant: {commits, uncommitted}, uncommitted_reason}`; host; 403 `grant_key` turning a level on without the share's key; 409 `code_unavailable` with a `reason` |
//! | `POST /v1/sync/clones` | `{allow, grant_key?}` | `{ok, clones}`; host; 403 `grant_key` allowing without the share's key; 409 `code_unavailable` with a `reason` |
//! | `GET /v1/sync/files` | `?framed=1` | `{host_head, host_branch, entries: [{state, path, alone}], truncated, omitted}`, plus `framed` when asked; guest |
//! | `GET /v1/sync/diff` | `?path=<p>`, `&framed=1` | `{text, bytes, truncated, not_sent_files, not_sent_bytes, binary: [path], binary_more, left_out: [{path, reason, size?, threshold?}], left_out_more}`, plus `framed` when asked; guest |
//! | `POST /v1/sync/fetch` | `{uncommitted?}` | 202 `{job, new}` (a running job is answered, `new: false`); guest; 409/502/503 with a fixed code |
//! | `GET /v1/sync/job` | `?wait=<s>` (at most 25), `&framed=1` | `{job}` (`null` before the first), plus `framed` once it is done; guest |
//! | `POST /v1/sync/cancel` | | `{cancelled}`; guest |
//! | `POST /v1/sync/clone` | `{folder, data_dir, join_key}` | 202 `{clone, new}`; 200 `{exists: true, path, tip}` for a clone this room made there; guest; 403/400/409 with a fixed code |
//! | `GET /v1/sync/clone` | `?wait=<s>` (at most 25) | `{clone}` (`null` before the first); guest; no frame |
//! | `POST /v1/sync/clone/cancel` | | `{cancelled}`; guest |
//! | `GET /v1/forward/preview` | `?port=<n>` | `{port, listening, address, shared, guests}`; host; 400 `bad_port` below 1024, `bad_query` |
//! | `POST /v1/forward` | `{port, address, grant_key}` | `{ok, ports}`; host; 403 `grant_key` without the share's key; 400 `bad_port`, `bad_request`; 409 `port_unavailable` with a `reason` |
//! | `POST /v1/forward/stop` | `{port?}` | `{ok, ports}`; host; every port when `port` is absent or null |
//! | `POST /v1/forward/open` | `{port, join_key, local}` | `{ok, port: <guest port>}`; guest; 403 `join_key` without the join's key; 403 `rejoin` for a join the host let in without its press; 409 `wrong_state` until let in; 409 `changed` with `local` when the press would take another number than `local` named; 404 `not_offered`; 503 `bind_failed`; 400 `bad_port`, `bad_request` (also without `local`) |
//! | `POST /v1/forward/close` | `{port?}` | `{ok, opened}`; guest; every open port when `port` is absent or null |
//! | `GET /v1/offers` | `?framed=1` | `{available, reason, root, accept, guests, offers: [offer], kept_bytes, room_bytes}`, plus `framed` (a `<coroh-offer kind="list">` block) when asked; host |
//! | `POST /v1/offers/take` | `{id}` | 202 `{take, new}` (a running take of that offer is answered, `new: false`); host; 409 `not_accepting`, `not_open`, `busy`, `guest_gone`, `over_limit`, `unavailable`; 404 `no_such_offer`; 400 `bad_request` |
//! | `GET /v1/offers/take` | `?wait=<s>` (at most 25), `&framed=1` | `{take}` (`null` before the first), plus `framed` (a `<coroh-offer kind="take">` block) once it is done; host |
//! | `POST /v1/offers/take/cancel` | | `{cancelled}`; host |
//! | `POST /v1/offers/drop` | `{id}` or `{all: true}` | `{ok, dropped}`; host; a taken offer's ref is deleted first; the token only; 404 `no_such_offer` |
//! | `POST /v1/offer` | `{commit?, work_tree?, data_dir?}` | `{ok, offer: mine, new}` (the same tip already open: that offer, `new: false`); guest; fetches the host's commits first when none were yet; 409/400/500 with a fixed code (`offer_guest::OfferFail`) |
//! | `POST /v1/offer/withdraw` | `{n}` or `{all: true}` | `{ok, withdrawn}`; guest; the token only |
//!
//! Member: `{peer, identity, kind, name, role}`. Request:
//! `{peer, identity, kind, name, known}`, and on a host `ports` (what
//! admitting gives: the ports shared now). Row: `{seq, ts, from, who, mine,
//! kind, text, truncated, to?}` (`from` the author's peer id, `who` its name when
//! the row was made, `mine` whether it is this daemon's own endpoint, `to` the
//! peer id of the member a note is addressed to).
//!
//! **`POST /v1/rows`** (this session's own rows): `id` is the transcript entry's uuid (32 hex
//! digits, bare or hyphenated; answered lowercase hyphenated), `idx` the
//! content block (0 to 65535), `kind` one of `prompt`, `reply`, `note` (a
//! step worth saying) and `end` (the turn is over; the text, which may be
//! empty, is how its reply opens), `ts_ms` defaulting to the daemon's
//! clock. The room makes each row's author from the connection. `to` (64
//! hex, on a `note` only, else 400 `bad_request`) addresses the note to one
//! member; everyone still gets it, and the room leaves `to` out when that
//! is no other member now.
//! A malformed request (not 1 to 64 rows, a row that is not an object, a
//! missing or mistyped field, `id` missing or not a string, an unknown kind)
//! is 400 `bad_request` and applies nothing. A row whose `id` is a string
//! but not a uuid is refused alone (`{i, code: "bad_id"}`) and never reaches
//! the room; the other rows apply. When no row is left, the room is not
//! asked and the answer is `accepted: 0`, `duplicates: 0` with the room's
//! current `seq` and `last_row`. The
//! daemon cleans first (`clean_block`), cuts text to its bound on a
//! character boundary (128 KiB of a prompt or reply; 6 lines and 400
//! characters of a note or end, trimmed) and sets `truncated`, then hands
//! the room one batch, which reaches guests as one `Rows` frame. `refused`
//! lists request indexes (the room's batch indexes mapped back), ascending,
//! with `code` one of `bad_id`, `empty` (a note without text), `too_long`,
//! `not_clean`, `rate` (more than a burst of 5 notes, one more per 20 s);
//! `seq` is the room's row seq after the batch; `last_row` is `{id, idx}` of
//! the host's last `prompt` or `reply` (what capture resumes after), or
//! `null`.
//!
//! A guest's go to the room in frames of at most 128 KiB of text, one after
//! the other, and the room answers for each (`RowsAck`): `accepted` and
//! `duplicates` are its counts added up, `seq` is the newest row held here
//! after them (the rows come back to everyone, the guest too, and are kept
//! only then). A frame it has not answered for within 5 s counts as none
//! taken, and the rest of that request is then sent without waiting. `refused` holds the rows
//! not sent (`bad_id`, and one the room
//! would refuse for its text, which would drop the whole frame), `ts_ms` is
//! ignored (the room's clock counts) and `last_row` is the guest's own last
//! `prompt` or `reply` to have come back. The room drops a frame over its
//! rate whole (none taken) and says so in a `notice`; it refuses a note over
//! its rate alone, and takes a turn's end over its rate without its text:
//! neither is in `refused`. 409 `wrong_state` too in a `chat` room.
//!
//! **`POST /v1/session`**: what this session's Claude is doing; everyone in
//! the room receives it (a guest's daemon sends at most 4 changes a second,
//! the newest always). `status` is `idle`, `busy` or `waiting`;
//! `doing` is `{verb, path?, file?}` for the tool that runs now, or `null` for
//! none. A field left out is unchanged; `idle` clears `doing`. `verb` is one
//! of `coroh_proto::Verb`'s names (else 400 `bad_request`), so no tool's
//! name or arguments go out; `path` is cleaned to one line, cut to 200
//! characters, and dropped for a verb that names no file. `file` is the
//! file's absolute path on this machine and goes no further: when it is in a
//! checkout of the shared repository (on a guest, of the one it holds the
//! host's code in; a linked worktree counts), `path` becomes its path from
//! that checkout's top, so one file has one path for everyone.
//!
//! **Watches and updates** ([`watch`]; both roles). A watch is `{kind:
//! "path", glob, commits, edits}` (each defaulting to `true` when added; one
//! must be), `{kind: "ports"}`, `{kind: "turns"}` or `{kind: "topic",
//! text}`; this session's own also have an `id`, from 1, never used again.
//! Everyone in the room receives the whole list on each change. `bad_watch`
//! has `reason` `bad_glob`, `bad_topic`, `no_events`, `too_many` (16) or
//! `duplicate`. Text is made one clean line first, and a topic cut to 160
//! characters. `by: "person"` says the person removed it in the pane, which
//! is itself an update.
//! - What waits for this session's Claude: another member's `edit` or
//!   `write` of a path that an `edits` watch matches (the same member and
//!   path at most once in 5 minutes), a port the host starts or stops
//!   sharing (never on the host), another member's turn end, another
//!   member's commits touching a path that a `commits` watch matches (at
//!   most 5 paths named, matched by the daemon that has the commits), and
//!   without a watch: a note addressed here, a topic another member newly
//!   asks about, and an overlap. A joiner's backlog is none of it.
//! - An **overlap** ([`changes`]): a member's Claude edits or writes a path
//!   another member has changed in this session (its own Claude edited it, or
//!   git says so). That other member's daemon tells the room, at most once in
//!   10 minutes for the same path and member; both sides get an item and
//!   everyone an `overlap` event.
//! - At most 1024 wait, and 1 MiB of them; past that the oldest of whoever
//!   has the most goes and is counted in `dropped`. One about the same thing
//!   replaces the one held.
//! - `<coroh-updates>` is a fixed first line, how many more there are than
//!   it shows, how many were not kept, then one line each for the newest 12
//!   that fit in 4096 bytes, oldest first; its file has every one. `upto`
//!   then covers them all. With no file the block has the oldest instead, and
//!   `upto` only those: the rest still waits. `POST /v1/updates/ack` takes
//!   away those numbered up to `upto` and clears `dropped`.
//!   `<coroh-topics>` is a fixed first line and one line a topic, at most
//!   2048 bytes, the rest counted and in its file. All three blocks are built and escaped as `<coroh-session>`
//!   is. Nothing here starts a turn or puts text in a feed event but the
//!   lists themselves.
//!
//! **Code sharing** (host; SYNC streams, served by
//! [`sync_host`]). `repo_root` on `share` is the session's repository (the
//! mod sends the engine's own), `work_tree` the working copy the session is
//! in. The daemon opens exactly `repo_root`, canonicalized, with no upward
//! search and no `GIT_*` variables; `work_tree` is used only when it is one
//! of that repository's own linked worktrees, else ignored. Absent, null,
//! relative, or not the top of a repository: the share still succeeds, with
//! `code.available: false` and `reason` one of `no_repo`, `bare`,
//! `sha256`, `shallow`, `partial`. Fixed for the daemon's life (a change to
//! the repository's configuration is picked up by opening it again; one in
//! a file reached through `include.path` needs a new share). The stale-ref
//! sweep runs once, at share.
//! - **On by default.** A share of a repository starts with both levels on,
//!   for the guests in the same repository; the answer's `code.grant` says
//!   what was turned on, and `uncommitted_reason` (`filters`, `sparse`,
//!   `unmerged`) why uncommitted work was not. Whether each level can be
//!   served is looked at again every 5 s: one the person wants on goes off
//!   while it can't be and comes back when it can.
//! - `POST /v1/sync/grant` is the person's two switches: each given level
//!   is set, the other kept (`{}` changes nothing); while commits are off
//!   nothing is shared, whatever the other says. Any `true`
//!   needs `grant_key` equal to the share's (constant-time), else 403
//!   `grant_key`, and always for a share made without one: the token is in
//!   the info file, readable by any process of this user, and the key is
//!   in memory only (the client's and this daemon's; in no answer, state,
//!   file or log). Turning a level on is 409 `code_unavailable`
//!   (`{"error":{"code","reason","message"}}`) when `code.available` is
//!   false (its reason), when the uncommitted level is refused here now,
//!   or `open_room` unless the room is an approval room with no join code
//!   and an empty allow list (the only kind the daemon opens). Turning
//!   levels off always works.
//! - **To whom.** A guest whose `Info` named a commit with history in common
//!   with HEAD (one only in the object store does not count) is `same` for
//!   the room's life; while full clones are allowed every other guest is
//!   `copy`; else it is `other` and gets `Refused(not_same)` to everything,
//!   HEAD's id included. No frame carries HEAD: guests are told only that
//!   something changed (`Code.rev`) and ask.
//! - `POST /v1/sync/clones` is the person's one box, for the whole room:
//!   `allow: true` lets every guest take a full clone (everything the grant
//!   covers) and needs `grant_key` as above, shared commits (`commits_off`)
//!   and a room where the host admits every guest (`open_room`); turning
//!   `commits` off unticks it. `allow: false` resets each answer still being
//!   sent to a guest that is not `same` (a running clone ends as `revoked`,
//!   with nothing made); what was cloned stays with its guest, and commit
//!   ids a guest was told while the box was ticked never make it `same`.
//! - What a guest that is `same` or `copy` can ask over SYNC, once admitted
//!   and while the grant covers it (anything else: the stream is reset
//!   unread, or `Refused(not_granted)`): `Info` (commits; it names up to 73
//!   commit ids of its own, and is answered HEAD, the cleaned branch, up to
//!   8 root commits and up to 64 first-parent ancestors), `Status` and `Diff`
//!   (uncommitted: the changed paths; the diff of all of them or of one
//!   path that is byte for byte in that list, else `Refused(not_changed)`).
//!   No path a guest sends is ever joined to a folder or opened. Status,
//!   diff and info write nothing to the repository. `Fetch` (commits): a
//!   pack of HEAD's history less what the guest's `haves` reach (only ids
//!   naming a commit here count), then, when the guest asked for
//!   `uncommitted` and both levels are on, a snapshot commit of the working
//!   tree on HEAD, kept as `refs/coroh/<room>/wip` (recorded first in
//!   `<git common dir>/coroh/rooms/<room>.host`; deleted with that entry
//!   when the room ends, or by the sweep of the next share after a crash).
//!   Nothing else in the repository changes: no other ref, not HEAD, not
//!   the index. At most two packs are built at once (`Refused(busy)`
//!   beyond); a transfer is cut by revoke, a copy taken back, kick, stop or the
//!   lease, and by
//!   30 s without a byte moving to the guest. Each served fetch puts a
//!   `notice` on the feed with `activity: "code_fetch"`, `identity`,
//!   `commits` (the snapshot not counted) and `uncommitted`. A guest's
//!   `Status` or `Diff` while the host's index has unmerged entries is
//!   `Refused(unmerged)` (it clears by itself); other refusals of the
//!   repository at run time are `Refused(unavailable)`.
//!
//! **Ports** (host; protocol v10 forward streams, served by
//! `host/forward.rs`; the daemon's side is [`forward_host`]). A port on
//! this machine's loopback is shared with every guest admitted now or
//! later, until it is stopped or the room ends.
//! - `GET /v1/forward/preview`: what `/coroh forward` asks about. The
//!   daemon connects to the port on loopback, `127.0.0.1` then `::1`,
//!   sends nothing and hangs up: `listening`, `address` (`127.0.0.1`, `::1`
//!   or `null`: the one that answered), `shared`, and `guests` (how many
//!   would get the port: every identity admitted and not kicked, online or
//!   not, each once however many instances). A port
//!   below 1024 (or 0) is 400 `bad_port`; a missing or malformed one 400
//!   `bad_query`.
//! - `POST /v1/forward`: the person's yes. Widens, so it needs `grant_key`
//!   equal to the share's (as `POST /v1/sync/grant`; 403 `grant_key`
//!   otherwise). `address` is what the preview showed. The daemon connects
//!   again; 409 `port_unavailable` (`{"error":{"code","reason","message"}}`)
//!   with `reason` `not_listening`, `changed` (a different loopback answers
//!   now: the person is told to ask again), `open_room` (the
//!   room is not one where the host admits every guest) or `too_many` (8
//!   are shared). A port already shared is no change. `ports` is the list
//!   after it, ascending. Each port added puts up the `ports` exposure
//!   notice naming the whole list. Every forward stream to the port
//!   connects to the address the share found and no other: a server that
//!   comes up later on the other family is never reached, and once the
//!   shown one is gone the port shows `listening: false` until it is
//!   stopped and shared again.
//! - `POST /v1/forward/stop`: narrows, the token alone; never refused (a
//!   port not shared is no change; 0 is 400 `bad_port`). The standing
//!   `ports` exposure follows the list, and goes with the last port.
//! - Each forwarded connection that opens puts a `notice` on the feed with
//!   `activity: "port_open"`, the guest's `identity` (hex) and `port`, at
//!   most one a minute per guest and port. No forwarded byte reaches the
//!   daemon's HTTP side, a feed event or state: only port numbers, counts
//!   and fixed codes do. Forward streams and their TCP connections count
//!   as nothing for the lease.
//!
//! **Offers back** (protocol v11 PUSH streams; [`offer_host`] on the host,
//! [`offer_guest`] on the guest). A guest offers the host commits made on
//! top of the host's own; nothing moves until the host takes one.
//! - There is no switch: the host takes offers exactly while it shares its
//!   commits (`host_role::apply`, at share, on `POST /v1/sync/grant` and on
//!   each HEAD poll). Code sharing going off drops every open offer and
//!   revokes a running take; back on, new ones are taken again.
//! - A take (`POST /v1/offers/take`, one at a time) asks the offering
//!   instance to push; its PUSH stream must come within 30 s, is checked
//!   and bounded by the room loop (`host::push`), and its pack is ingested
//!   in quarantine (the size warning, below; free disk; the full walk).
//!   Each `offer` says `objects` (`null` when not known) and `over_limit`
//!   (taking it now would stop at once); a take has `received` and
//!   `objects`, its result `bytes` and `room_bytes`. Still in
//!   quarantine it must be what was offered (the head's object count, the
//!   tip carried and new, at most the offered commit count, all of them
//!   new); then one ref is set, `refs/coroh/<room>/from/<guest16>/<id>`
//!   (`guest16`: the first 16 hex of the guest's proven identity, `id` the
//!   room's number), and nothing else in the repository changes: no hook,
//!   no branch, HEAD, index, config or working file. A failure keeps
//!   nothing (a fixed code, `offer_host::TakeFailure`); the third failed
//!   take of an offer drops it. Taken refs stay until dropped, also past
//!   the room's end.
//! - The model sees guests' text only inside `<coroh-offer>` blocks built
//!   here (names in quotes, and after a take cleaned subjects and paths
//!   read from the host's own repository, with the project-settings
//!   warning); state, events and logs carry ids, counts, codes and refs.
//! - The guest needs no switch either: an offer sends no object by itself.
//!   It names a commit (40 hex, or HEAD) of the join's repository (of this
//!   join's clone when the join has none, or one that is known not to be
//!   the host's), and the host commit it builds on (the room's
//!   `refs/coroh/<room>/host` there). With
//!   none fetched yet the ordinary commits-only fetch runs first, and
//!   `no_base` is the answer only when that gave none. It is refused when
//!   it sends nothing new or a root commit, never for its size. Commits go as they are; nothing is checked for
//!   secrets (`settings` counts the project-setting paths). A host's
//!   `Take` is answered only for an offer of this table that is listed (or
//!   failed before), the room joined, fewer than 3 pushes of it so far and
//!   no push running; the pack is built again from the recorded tip and
//!   base (a different count withdraws the offer, code `local`), and the
//!   host's clean finish is the only success.
//!
//! **The guest's ports** (guest; [`forward_guest`]). A `Ports` frame opens
//! nothing: the host's ports are offered (state's `ports`, the `ports`
//! event) until the guest person opens one.
//! - `POST /v1/forward/open`: widens, so it needs `join_key` equal to the
//!   one `POST /v1/join` was given (constant-time; 403 `join_key` otherwise,
//!   and always for a join made without one: the token is in the info
//!   file, the key in the joining session's memory only, in no answer,
//!   state, file or log). The port must be offered now (404
//!   `not_offered`) and the guest let in (409 `wrong_state`), and let in by
//!   the host person's press: a join the host let in straight away (an
//!   identity it admitted before, dialing again; such a join can be made
//!   with any key) gets 403 `rejoin` and may only close ports (state's
//!   `can_open_ports`). A polite leave makes the host forget the
//!   admission, so leaving and joining again asks the host. `local` is the
//!   number the Open button named (state's `local` for the port; `null`:
//!   another number), required. The daemon takes the host's number only
//!   when `local` names it, a connect to it on `127.0.0.1` and on `::1`
//!   are both refused and both binds succeed (`SO_REUSEADDR` off);
//!   otherwise 409 `changed` with the fresh `local` and nothing opened.
//!   With `local` null, one OS-assigned number bound on both families,
//!   never the host's; never below 1024, never a wildcard address; only
//!   `127.0.0.1` on a machine without IPv6 loopback. 503 `bind_failed`
//!   when no number could be bound. An open port is no change. The answer
//!   is the port as state shows it.
//! - `POST /v1/forward/close`: narrows, the token alone; never refused. The
//!   listener goes at once and the port's connections are cut. `opened`
//!   is the ports open after it.
//! - Each local connection is one forward stream to the host. At most 32
//!   are open at once (past that the listener accepts and closes at once);
//!   the daemon paces its own opens (a burst of 64, 32 a second; a
//!   connection waits up to 2 s for a token, else it is closed); the host
//!   has 10 s to answer; `FWD_BUSY` and `FWD_RATE` are tried again after
//!   0.1, 0.25 and 0.5 s. How the last connection of a port failed is kept
//!   as a fixed code and sentence (`last_error`), never the host's text: a
//!   host's reset code maps to `refused`, `not_shared`, `busy`, `rate`,
//!   `revoked`, `bad_request`, `timeout`, `host_connect` or `other` (code
//!   0 is an ordinary close); and `connection`, `bad_answer`, `no_answer`,
//!   `paced`, `full`. A `Ports` frame without the port, the role's end and
//!   the daemon's exit close it as `close` does. Forwarded bytes go socket
//!   to stream; they reach no answer, event or state, and count as nothing
//!   for the lease.
//!
//! **The guest's code reads** (guest; [`sync_guest`]): what the host
//! shares, asked on a SYNC stream of the guest daemon's own; no repository
//! is needed on the guest's side. `GET /v1/sync/files` is the host's change
//! list, `GET /v1/sync/diff` its uncommitted diff, of every changed file or
//! of the one whose path is exactly `path` (UTF-8, 1 to 4096 bytes, no NUL,
//! else 400 `bad_query`). `framed` as on `/v1/rows` (`1`, `0` or absent,
//! else 400 `bad_query`). Both need the host's grant to include
//! `uncommitted`. Paths are one clean line (lossy UTF-8) cut to 300
//! characters; `alone: false` marks one not shown exactly as the host has
//! it, which can't be asked for alone. `reason` is `too_large`,
//! `total_too_large`, `changed_while_reading` (also a tracked file that is
//! now a pipe, socket or device) or `unreadable`. `framed` is the
//! model-facing block, `<coroh-code host="NAME" kind="changes"|"diff">`
//! (`store::code_block`: the name attribute-escaped and every coroh tag
//! look-alike between the tags escaped, as `<coroh-session>`): a fixed
//! opening line, the host's HEAD (7 hex digits) and cleaned branch while
//! `commits` is on, then `state path` lines, or the diff text
//! (`clean_block`, lines cut to 2000 characters) after the binary and
//! left-out files (40 of each named, then a count); cut at a line to
//! 60,000 characters with a last line saying how much was left out and,
//! for the whole diff, to ask for one path; its file has all of it. Every failure is a fixed code
//! and sentence, never the host's text: 409 `wrong_state` until let in
//! (and after the role ended), `not_granted`, `not_same` (this guest named
//! no commit the host has, and full clones are not allowed there), `fetch_running` (a fetch
//! holds the host's one SYNC stream for this guest), `unavailable`,
//! `unmerged` ("try again later"), `revoked`; 404 `not_changed` (one
//! path's diff only); 503 `busy` once `busy`, `SYNC_BUSY` and `SYNC_RATE`
//! were retried after 0.25, 0.5, 1 and 2 s; 502 `timeout` (30 s without a
//! byte, or 60 s for the whole answer), `connection`, `bad_answer` (a
//! header over 1 MiB, one that doesn't decode or breaks a bound, the wrong
//! kind of answer, bytes after it, cut short, a diff's text not as long as
//! its header said). A diff's text is at most 16 MiB (its time grows with
//! it); the frame's first line has its size, and what was not sent is
//! counted in files and bytes. The daemon opens one SYNC
//! stream at a time. 403 `guest_only` on a host.
//!
//! **The size warning** ([`limit`]): state and the feed's `limit` event
//! have `{mode: "default"|"raised"|"off", bytes?}`. It holds for this side
//! only, for the room, and is back at the default when that ends:
//!
//! | `what` | default |
//! |---|---|
//! | `pack_objects`, `pack_bytes` (a fetch or a clone) | 2,000,000; 512 MiB |
//! | `room_bytes` (packs this room's fetches and clones keep) | 1 GiB |
//! | `tree_bytes`, `tree_files`, `tree_folders` (what a clone writes) | 2 GiB; 200,000; 200,000 |
//! | `offer_commits`, `offer_objects`, `offer_bytes` (one taken offer) | 1000; 200,000; 256 MiB |
//! | `offers_kept_bytes` (taken offers of the room) | 1 GiB |
//!
//! and for the new files of a host's snapshot (8 MiB one, 64 MiB in all: a
//! file over it is left out and listed; one over 64 MiB always is). Raised
//! to a size, the byte thresholds are the larger of it and the default;
//! raised or off, the counts and the wall clocks (10 min) do not hold. A
//! transfer over one keeps nothing and answers `error: {code: "over_limit",
//! message, what, size, threshold, known, ...}` (`known: false`: `size` is
//! what had arrived; `kept`, `objects`, `offer`, or a clone's `bytes`,
//! `files` and `folders` where they apply), or a refused start 409 with the
//! same; the `job`, `clone` and `take` events carry it without `message`.
//! A pack of more than 8,000,000 objects is `too_many_objects` with the same
//! numbers (`what: "hard_objects"`), whatever the setting.
//! A `timeout` that ran into a wall clock has `wall_clock: true`.
//! The sender never refuses for its receiver.
//!
//! **The guest's fetch** (guest; [`fetch_guest`]): the host's commits copied
//! into the guest's repository (the one `POST /v1/join` named as
//! `repo_root`, or this join's clone, below, when that one is not the
//! host's or can't take a fetch) as `refs/coroh/<room>/host`, and with `uncommitted: true`
//! (and that level granted) the host's snapshot as
//! `refs/coroh/<room>/host-wip`; nothing is merged or checked out.
//! `POST /v1/sync/fetch` starts a job; it runs on when the client hangs
//! up, and while it runs the code reads answer `fetch_running`. Refused at
//! the start: 409 `wrong_state`, `not_granted` (needs `commits`),
//! `no_repository`, `shallow`, `partial`, `over_limit`, `clone_running` (a
//! clone is being made). Job: `{id, state: "running"|
//! "done"|"failed", phase, received, objects, bytes, room_bytes,
//! uncommitted, result?, error?}` (`objects` `null` until the host has
//! counted them, `bytes` until the pack is all here, `room_bytes` what the
//! room has kept);
//! `result` is `{host_ref, head, wip_ref, wip, uncommitted: "fetched"|
//! "none"|"not_granted"|"not_asked", summary: {commits, commits_complete,
//! subjects: [{id, subject}], paths, paths_total, paths_complete,
//! settings, settings_total} | null, bytes, objects, room_bytes, left_out:
//! [{path, reason, size?, threshold?}], left_out_more}` (subjects and paths
//! cleaned to one line; `left_out`: what the host's snapshot does not
//! carry); `error` is `{code, message}`, a fixed sentence: `not_same` (the
//! host doesn't count this guest as in its repository), `different_repo`
//! (it answered, but shares no history: full clones are allowed; both
//! checked with `Info` before any pack is asked for), `busy`,
//! `unavailable`, `over_limit` and `too_many_objects` (above), `revoked`, `timeout`, `connection`, `bad_answer`, `bad_pack`,
//! `low_disk`, `cancelled`, `ended`, `local`, and the start's codes.
//! `framed` is `<coroh-code host="NAME" kind="fetch">`: fixed sentences,
//! the ref names and ids, how many commits are new (counted from the base
//! of the last job whose frame was never handed out, if any, and then said
//! so; handing `framed` out marks a job read), a warning listing up to 50 changed project-settings
//! paths (under `.claude/`, `.mcp.json`, `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.gitmodules`,
//! `.gitattributes`, `.env…`, at any depth), up to 30 subjects and 100
//! paths, git commands to look. The `Pack` header gets 10 minutes; the
//! pack is kept only on a clean finish of the stream whose own header
//! claimed `Pack.objects`. Room end cancels a job and deletes `host-wip`
//! if this daemon set it. Two guest sessions of one room in one repository
//! share `host-wip` (one leaving removes the other's; accepted).
//!
//! **The guest's clone** (guest; [`clone_guest`], the repository rules in
//! `coroh_git::clone`): for a guest whose session has no folder to fetch
//! into, the host's HEAD with its whole history (one `Fetch` with no haves,
//! never the snapshot) in a new repository at `folder`, checked out on
//! `coroh/<room8>`, every file of it (settings Claude Code loads included).
//! The session never moves. From then on it is where fetches go and offers
//! come from while the session's own folder is not the host's repository;
//! state's `code.copy` names it.
//! - `POST /v1/sync/clone` checks, in this order, the first failure
//!   answering and nothing created before the last passes: `join_key`
//!   equal to the join's (constant-time; 403 `join_key`, always for a join
//!   made without one), state `joined` (409 `wrong_state`), let in by the
//!   host person's press (403 `rejoin`, as `/v1/forward/open`), the body
//!   (`data_dir`, 400 `bad_request`, then `folder`, 400 `bad_folder`: each
//!   an absolute path with no `.` or `..` part), the grant has `commits`
//!   (409 `not_granted`), a clone running (the same folder: 202 with `new:
//!   false`; another: 409 `clone_running`), a fetch running (409
//!   `fetch_running`), the join's own repository, if whole, known to share
//!   the host's history (409 `same_repo`: fetch instead), the place (409
//!   `clone_place`: `data_dir` is in a repository or no plain folder;
//!   `no_parent`: `folder`'s parent is not a folder; `in_repo`: it is in a
//!   repository; `other_disk`: it is not on `data_dir`'s disk), a clone this
//!   room made there (200 `{exists: true, path, tip}`), anything else but an
//!   empty folder there (409 `not_empty`; never touched), the size
//!   warning reached by what the room keeps (409 `over_limit`), then the start (202 `{clone, new:
//!   true}`). `path` is `folder` with its parent folders resolved.
//! - The job is its own, in a slot of its own: never state's `job`, the
//!   `job` event or `GET /v1/sync/job`. One clone or one fetch at a time;
//!   while a clone runs the code reads answer `fetch_running` and a fetch
//!   start `clone_running`. Job: `{id, state: "running"|"done"|"failed",
//!   phase, received, objects, bytes, room_bytes, path, tip?, files?,
//!   disk_bytes?, error?: {code, message}}` (the sizes as a fetch's); `phase` `starting`, `checking` (a guest whose own
//!   repository opened asks `Info`: sharing the host's history is
//!   `same_repo`), `preparing`, `waiting`, `receiving`, `storing`,
//!   `finished`. `error` codes: the start's, `not_allowed` (full clones are
//!   not allowed; the host's person was told that this guest asked),
//!   `clone_busy` (another coroh is making a clone for this room), `busy`,
//!   `unavailable`, `over_limit` (the pack, the room, or the files, counted
//!   before one is written), `too_many_objects`, `collision`, `revoked`, `timeout`,
//!   `connection`, `bad_answer` (also a snapshot named in the header),
//!   `bad_pack`, `low_disk`, `cancelled`, `ended`, `local`. An accepted pack
//!   counts for the room with the fetches'; the host's fetch
//!   notice counts it like a fetch.
//! - A failure, a cancel, a revoke, the room's end or the daemon's exit
//!   deletes the staging folder (`<data_dir>/clone/.making-…`) before the
//!   job finishes; the role's end waits up to 10 s for it. A finished clone
//!   is never deleted. Every value shown is the guest's own path, counts,
//!   hex and fixed codes and sentences: no host text, no frame.
//! - `POST /v1/sync/clone/cancel` narrows: the token alone. `POST
//!   /v1/sync/cancel` stops a fetch only.
//!
//! **`GET /v1/chat`**: the daemon's chat store (the newest 1000 entries):
//! entries with `seq > after` (default 0), oldest first, at most `limit`
//! (default and cap 200). `first`/`last` are the oldest and newest seq held
//! (0 when empty): `after + 1 < first` is a gap, and `last` equal to the
//! last entry received means caught up. Entry fields are the chat event's
//! without `n` and `t`. It answers after the room ended too; 409 with no
//! room. A guest's store is filled from the host's chat history and live
//! chat, each entry with the `verified` its signature check gave.
//!
//! **`GET /v1/chat/framed?seq=<n>`** (host): the only way a chat line
//! becomes text for the host's Claude. `seq` missing or not a whole number
//! is 400 `bad_query`; a seq the chat store doesn't hold is 404
//! `no_such_entry`; a system line, a line with no sender, or the host's own
//! line is 400 `not_forwardable`. `framed` is
//! `coroh_room::delivery::SocketMessage::framed` of the line
//! (`<coroh-message from="NAME" peer="PEERHEX8">`, the text, `</coroh-message>`;
//! the name cleaned, every coroh tag look-alike in the text escaped), after
//! the cut: at most `FORWARD_MAX_CHARS` (2000) characters of the text, and
//! when it was longer a last line `[cut]` and `cut: true`. It answers after
//! the room ended too; 409 with no role or while starting; 403 `host_only`
//! on a guest.
//!
//! **Identity** (`share`, `join`): `as` is the name of one of this person's
//! own saved identities (a string of 1 to 32 letters, digits, `.`, `_` or
//! `-`, not starting with `.` or `-`); absent or `null`, the default
//! identity. It is picked before any role is taken, never by asking and
//! never by making one. Refusals, each a 400 with a fixed message that
//! never repeats the name: `bad_identity` (`as` is not such a string),
//! `unknown_identity` (no identity of that name), `identity_failed` (it
//! exists but could not be loaded), `no_identity` (no `as`, and no default
//! identity to use). `identity_name` (in both answers and in a host's or
//! guest's state) is the name of the identity in use: an own-machine
//! value.
//!
//! **`POST /v1/join`** answers at once and dials in the role's own task; a
//! dial failure ends the role (`ended`, reason `failed`). The state then
//! follows the connection: `connecting`, `pending` (an approval room: tell
//! the host the code in `join`), `need_code` (a join-code room: `POST
//! /v1/code`, then `connecting` again), `joined` (a `chat` room, made by
//! `coroh host`, is joined too and simply has no rows), `ended`.
//!
//! **`GET /v1/rows`** (host or guest; the room's rows as this daemon got
//! them, its own among them): rows with `seq > after` (default 0), oldest
//! first, at most `limit` (default 200, cap 500) and 1 MiB of text (always
//! at least one). `first`/`last` are the oldest and newest seq held (0 when
//! empty). The store holds the newest 2000 rows and 8 MiB of text, in
//! memory only; a row whose seq is not above the newest held is ignored.
//! `?tail=<n>` instead: the newest `n` rows (clamped to 1 to 500), oldest
//! first, at most 1 MiB of text counted from the newest backwards (always
//! at least one); `limit` is ignored, and `tail` with `after` is 400
//! `bad_query`. With `framed=1` (`framed=0` or no `framed`: none; any
//! other value is 400 `bad_query`) the answer also carries `framed`: the
//! `<coroh-session host="NAME">` block a search answer has (the same entry
//! format and escaping, one builder), one entry per row returned, each
//! row's text cut to 2000 characters (`…` where cut), the whole block at
//! most 60,000 characters (`store::FRAMED_ROWS_MAX_CHARS`) with the oldest
//! rows left out first and counted; the newest is always in it. The 1 MiB
//! does not bound the block's rows. It says when older rows asked for are
//! no longer held, and when `limit` left some out, from where to ask again.
//! `to=<seq>` leaves out the rows after that one, `others=1` this daemon's
//! own and `view=pane` the `reply` rows; `limit` and `tail` count what is left, `first` and `last` stay the
//! store's.
//!
//! **`GET /v1/rows/search`** (host or guest): `q` is 1 to 200 characters
//! (else 400 `bad_query`), matched case-insensitively against the text of
//! prompts, replies and notes (a turn's end repeats its reply); newest
//! first, at most `limit` (default 20, cap 50); `total` counts every match;
//! `others=1` as above. A row's `text` is at most 2000 characters around its
//! first match, with `excerpt: true` when cut. `framed` is the model-facing
//! block: `<coroh-session host="NAME">`, one entry per row (`[seq] WHO kind:
//! text`, `WHO` the author's name, later lines of the text indented two
//! spaces, `…` where cut; a turn's end is `[seq] WHO end` alone) after a
//! line saying how many of the matches these are,
//! `</coroh-session>`; the host name attribute-escaped (`&`, `"`, `<`, `>`)
//! and every `<coroh…`/`</coroh…` look-alike between the tags escaped, so
//! no row text or author's name can close the block or open a look-alike.
//! An empty result is still a block.
//!
//! **`GET /v1/rows/turn`** (host or guest): the turn row `seq` belongs to:
//! its author's rows after their `end` before it, up to and including their
//! next `end`, or their newest row while it runs (`ended: false`). `reply`
//! is its last `reply` row, `{seq, text, cut}`, the text at most 16,000
//! characters, or `null`. `framed` as above, with 20,000 characters for a
//! reply. A row not held, or this daemon's own with `others=1`, is 404
//! `no_such_row`.
//!
//! ### State
//!
//! `GET /v1/state` answers at once.
//! - No role, or a share starting: `{role: "none"|"starting", state:
//!   "idle"|"starting", room: null, me: null, host: null, members: [],
//!   requests: [], cursor, chat_seq: 0, exposure: []}`.
//! - Host: `{role: "host", state: "hosting"|"ended", identity_name, room: {kind:
//!   "co_claude", locked, ticket}, me, host: {id, identity, name},
//!   members[], requests[], cursor, chat_seq, exposure[], session: {status},
//!   sessions: [{peer, status, doing}], row_seq, last_row, anchor, code: {available, reason,
//!   root, want: {commits, uncommitted}, grant: {commits, uncommitted},
//!   uncommitted_reason, head, branch, clones, guests: [{identity, relation,
//!   asked, cloned}]}, ports: [{port, address, listening, open, bytes_in,
//!   bytes_out}]}`. `code.want` is what the person left on, `grant` what is
//!   served now; `code.clones` whether full clones are allowed;
//!   `code.guests` the guests in the room (and any absent one that asked for
//!   a clone or took one), `relation` `same`, `copy` (let in by the box) or
//!   `other`, `asked` when it was refused a clone since the box was last
//!   ticked, `cloned` once it was sent one whole. `ports` lists the shared ports, ascending (`[]` once
//!   the room has ended): `address` the loopback the port keeps to (the
//!   one the share found; every forwarded connection goes there and
//!   nowhere else), `listening` whether the last connect found a server, `open` the
//!   forwarded connections now, `bytes_in` from guests and `bytes_out` to
//!   them. `sessions` has every member (`doing` `{verb, path?}` or
//!   `null`), `session` the host's status alone; they, `row_seq` and
//!   `last_row` are read from the room loop (the last values read, once the
//!   room has ended). `offers`: `{available, reason, accept, list: [offer],
//!   kept_bytes}`; an offer is `{id, identity, tip, base, commits, state:
//!   "open"|"taking"|"taken", fails, has_base, ref?, taken_ts?, settings?,
//!   error?}` (`identity` 64 hex, `tip`/`base` 40 hex, `error` the fixed
//!   code of its last failed take); no name, subject or path. A take is
//!   `{id, offer, state: "running"|"done"|"failed", phase, received,
//!   result?: {ref, tip, commits, objects, bytes, summary}, error?: {code,
//!   message}}`. `anchor` is the string `share` was given (1 to 128
//!   printable ASCII characters, no space; opaque to the daemon: the newest
//!   transcript id at share time), or `null`; fixed for the room's life,
//!   never sent to guests, and absent from a guest's state. `watches`
//!   (`{mine, others}`) is as `GET /v1/watches` gives it.
//! - Guest: `{role: "guest", state: "connecting"|"pending"|"need_code"|
//!   "joined"|"ended", identity_name, room: {kind: "co_claude"|"chat", locked} | null, me,
//!   host: {id, identity, name} | null, join: {code, host_name} | null,
//!   members[], requests: [], cursor, chat_seq, exposure: [], session, sessions,
//!   row_first, row_seq, last_row, ended: {reason, detail?, code?,
//!   host_proto?, own_proto?} | null,
//!   ports: [<guest port>], can_open_ports, code: {grant: {commits, uncommitted},
//!   host_head, has_head, host_branch, fetched: {head, wip, ts} | null, same_repo,
//!   repo, job, clone, copy: {path, tip} | null}, offer: {host_open, list:
//!   [mine]}, watches}`. `watches` is as `GET /v1/watches` gives it; `limit` (host and guest) as
//!   `POST /v1/limit` answers. `mine` is `{n, tip, base, commits, objects, settings, state:
//!   "sent"|"listed"|"pushing"|"taken"|"failed"|"dropped"|"refused"|
//!   "withdrawn", code?}` (oldest first). A guest port is `{port, local, opened, loopback, links,
//!   conns, bytes_sent, bytes_received, last_error}`, one per port the
//!   host offers now, ascending (`[]` until a `Ports` frame and once the
//!   role ended; a host's `ports` entries have `address` and `listening`
//!   instead): `port` the host's number; `local` the number it takes here,
//!   the bound one once `opened`, before that the one it would take now
//!   (probed off the request path when the list changes, after a close,
//!   and on a state read when no probe ran for 10 s, one round at a time
//!   and at least 2 s apart; `null`: another number, chosen when opened);
//!   `loopback` `both` or `127.0.0.1` once opened; `links` once opened `{named, plain}`:
//!   `http://<port>.<host8>.coroh.localhost:<local>/` (`host8` the first 8
//!   hex digits of the host's proven identity) and `http://localhost:<local>/`
//!   (`http://127.0.0.1:<local>/` when only that family is bound), display
//!   only; `conns` the local connections open; `bytes_sent` to the host and
//!   `bytes_received` from it; `last_error` `{code, message}` or `null`.
//!   `can_open_ports` whether this join may open a port or clone:
//!   made with a `join_key` and let in after the host asked it to wait
//!   (its person's press). `code.grant` is the host's last
//!   `Code` frame's (all off until one arrives and once the role ended);
//!   `host_head` (hex) and the cleaned `host_branch` are the host's last
//!   `Info` answer, `null` until one and while it refuses this guest;
//!   `has_head` whether the repository this guest holds the host's code in
//!   (its own, or this join's clone) has the commit `host_head`, looked up
//!   at each `Info` answer and when a fetch or a clone is done (`null`
//!   without a `host_head` or such a repository; never sent to the host);
//!   `repo` is `ok`, `none` (no `repo_root` on join) or why the guest's
//!   own repository can't be used (`no_repo`, `bare`, `sha256`, `shallow`,
//!   `partial`). `same_repo` is what this guest is to the host: `same`
//!   (its repository has the host's history), `copy` (the host answers, but
//!   it does not: full clones are allowed), `other` (the host refuses it), `null`
//!   until an `Info` was answered (asked at each `Code` frame with `commits`
//!   on, and at each fetch); `fetched` is what the room's
//!   refs name (`ts` null when an earlier session set them); `job` the last
//!   fetch job, as `GET /v1/sync/job` gives it; `clone` the last clone job,
//!   as `GET /v1/sync/clone` gives it; `copy` this join's clone, once one
//!   was made or found (its folder, and the host's commit it was made at).
//!   `room`, `me` and `host` are set once let in (`host.identity` is the
//!   one the host proved for this connection); `join` while `pending`;
//!   `row_first`/`row_seq` are the oldest and newest row seq in the guest's
//!   store; `members` is emptied when it ends. `ended.detail` is a fixed
//!   sentence, for `failed` only. `ended.code`, for `denied` only, is what
//!   the refusal's text is among the room's own (`coroh_room::deny`):
//!   `same_identity`, `wrong_code`, `locked`, `kicked`, `proto_mismatch`,
//!   `rate_limited`, `request_timeout`, `requests_full`, `rejected`,
//!   `no_bots`, `identity_proof`, or `other` for any other text; for
//!   `proto_mismatch`, `host_proto` is the host's version as parsed
//!   (strictly) and `own_proto` this build's. No host-written text is in
//!   `ended`.
//! - `exposure` is the standing list of exposure notices, `[{code, text,
//!   ts}]`, one entry per code with the newest `ts`: `shared` (until the room
//!   ends; its text says what the grant covers now, corrected in place when
//!   that narrows), `admitted` (each admit renews it; until the room ends),
//!   `unlocked` (until the room is locked again), `copy` (while full
//!   clones are allowed), `ports` (naming the ports shared now; until the
//!   last is stopped). `admitted` says so when code was shared at the admit,
//!   and names the ports shared then ("and your local ports 3000, 5173").
//!   `[]` with no role,
//!   once the room has ended, and always on a guest.
//! - `cursor` is the feed's newest `n`.
//!
//! ## Feed
//!
//! Events, each with a daemon-wide `n` ([`feed`] has the ring rules):
//! - `{"n","t":"chat","seq","ts","who","from","kind","text","verified"}`
//!   (`kind` `human` or `system`; `verified`: a signature that checks out),
//! - `{"n","t":"presence","members":[…]}`,
//! - `{"n","t":"requests","requests":[…]}`,
//! - `{"n","t":"room","locked"}`,
//! - `{"n","t":"notice","text","exposure"?,"code"?}`: `exposure: true` and a
//!   `code` (`shared`, `admitted`, `unlocked`, `copy`, `ports`, as in
//!   State) when guests
//!   can now read more; always announced. A host's activity notice for a
//!   guest's read of uncommitted work carries `activity: "code_read"` and
//!   the guest's `identity` (hex) instead (at most one a minute per guest);
//!   one for a guest refused a full clone
//!   `activity: "copy_asked"` and `identity` (once until the box is ticked);
//!   one for a forwarded connection `activity: "port_open"`, `identity` and
//!   `port` (at most one a minute per guest and port); one for a new offer
//!   `activity: "offer"`, `identity`, `id` and `commits` (at most one a
//!   minute per guest identity),
//! - host daemons: `{"n","t":"code",…}` (state's `code`, each time any of it
//!   changes), and
//!   `{"n","t":"ports","role":"host","ports":[…]}` each time the shared
//!   ports change (the list after the change, ascending),
//!   `{"n","t":"offers",…}` (state's `offers`, on each change; the same
//!   body twice is not pushed) and `{"n","t":"take","id","offer","state",
//!   "code"?}` (a take started, `running`, or finished, `done` or `failed`
//!   with `code`),
//! - `{"n","t":"ended","reason"}`: a host's reason is the `/v1/stop`
//!   reason, `room_closed`, `lease`, `no_role`, `claude_exited` or
//!   `signal`; a guest's is `denied`, `kicked`, `host_closed`, `left` (its
//!   own `/v1/stop`), `failed` (a dial or connection failure, or a host that
//!   broke the protocol's bounds), or the daemon's own `lease`,
//!   `claude_exited`, `signal`;
//! - `{"n","t":"row","row":{…}}`, one per row the room took, whoever's
//!   (backlog and live alike), but never a `reply` (`/v1/rows` has them);
//!   `{"n","t":"session","from","status","doing"?}`, what the Claude of the
//!   member `from` is doing now;
//!   `{"n","t":"watches","mine"}` (this session's own list after a change)
//!   and `{"n","t":"watches","from","watches"}` (another member's; `[]` when
//!   it has none left. Who leaves is told by `presence` alone);
//!   `{"n","t":"overlap","editor","other","path"}` (the Claude of `editor` is
//!   editing `path`, in which `other` has changes; two member ids);
//! - guest daemons only: `{"n","t":"join","state","code"?,"host_name"?,"me"?}` (`state` `pending`
//!   with the code and the host's name, `need_code`, or `joined` with this
//!   guest's own peer id),
//!   `{"n","t":"code","grant":{commits,uncommitted},"head","has_head",
//!   "branch"}` (the host's grant, and the rest as state's `code` has them,
//!   each time a `Code` frame arrives and when any but the grant changed),
//!   `{"n","t":"job","id","state"}` (a fetch job started, `running`, or
//!   finished: `done` with `head`, `wip`, `commits`, `settings` (both the
//!   model's count, what it was not shown yet included), `new_commits` (what
//!   this job alone copied, no snapshot counted: for the person), or
//!   `failed` with `code`), `{"n","t":"clone","id"?,"state"}` (a
//!   clone started, `running`, or finished: `done` with `path`, `tip` and
//!   `files` (null when it was there already; no `id` when a start found
//!   it), or `failed` with `code`), `{"n","t":"same_repo","relation"}` (state's `same_repo`
//!   changed; the mod registers the guest's code tools by it and the
//!   grant), and
//!   `{"n","t":"ports","role":"guest","ports":[<guest port>]}` (when what
//!   it shows changed: the offered list, an open port, or a prediction;
//!   the entries as state has them; a frame repeating the list pushes
//!   nothing), `{"n","t":"offer",…}` (state's `offer`, on each change; the
//!   same body twice is not pushed), and `{"n","t":"kicked"}` (before its `ended`; the host's
//!   reason is not kept).
//!
//! **What a guest daemon does with what the host sends** (all of it is
//! untrusted on this machine): the connection checks every row frame
//! (`check_rows` on a live batch, `Row::check` on backlog rows, seqs above
//! every seq seen, at most 500 backlog rows and 2 MiB plus one 256 KiB
//! chunk of backlog text, no backlog after its `done` chunk, no rows in a
//! `chat` room) and every activity (a known verb, a clean path of at most
//! 200 characters, no activity in a `chat` room), and a violation ends the role with `failed`; names are
//! cleaned to one line and cut to 32 characters, the pairing code to 16,
//! notices to 200, before they reach state or the feed; a deny reason is
//! classified to a code and dropped, a kick reason dropped (neither is in
//! state, the feed or the log); chat text is cleaned like any chat line; no error message from a
//! guest daemon repeats host text; rows never touch disk, and nothing in
//! them is run or followed. The only routes that reach the host are `say`,
//! `code`, the code reads (`/v1/sync/files`, `/v1/sync/diff`), the fetch,
//! the clone and leaving; and, once a port is opened, each local connection to it.
//!
//! **Stream** (`?after=<n>`, chunked NDJSON): first, at once,
//! `{"t":"open","cursor":<newest n>}`; then `{"t":"reset"}` if `after` is
//! absent or not answerable from the ring, else every event after it; then
//! live events, with `{"t":"hb"}` every 15 s; `{"t":"reopen"}` ends it after
//! 3 MiB or 8 minutes. A subscriber that falls 1024 lines behind is dropped.
//!
//! **Long-poll** (`?after=<n>&wait=<s>`, `s` capped at 25): one JSON body,
//! `{"events":[…],"cursor":<n>,"reset":false}` as soon as there is an event
//! after `after` (at most 256 events or 1 MiB; `cursor` is the last `n`
//! returned), else after `wait` seconds with no events (`cursor` = `after`).
//! `after` absent or not answerable: `{"events":[],"cursor":<newest>,"reset":true}`
//! at once.
//!
//! **Attaching.** A client's first attach after `daemon start` uses
//! `after=0`, not an absent `after`: an absent `after` is answered with a
//! reset, which would skip the `shared` notice; `after=0` replays everything
//! while the ring still holds event 1. On a reset: read `/v1/state`, then
//! `/v1/chat?after=<the last chat seq it has>` until `last` is reached, then
//! `/v1/rows?after=<the last row seq it has>` the same way (or, with
//! `view=pane`, until a page is empty), then
//! re-attach from the state's `cursor`, dropping any chat entry or row
//! whose seq it already has.
//!
//! **`coroh bridge watch`** (`bridge.rs`) is a stream client of this feed
//! for readers that can only spawn a process (the mod's third transport,
//! after the stream and long-poll): `--socket`, the token from the info
//! file (`--token-file`), `--after` (default 0). It prints each event line
//! as written, never `open`, `hb` or `reopen`, prints a reset as
//! `{"t":"reset","cursor":<the open line's cursor>}`, re-opens from the
//! last `n` printed, and exits 0 after `ended`.
//!
//! ## Lifetime
//!
//! The daemon exits on `POST /v1/stop`; when the room ends by itself, after
//! a 30 s linger; when no role is taken within 60 s of start; on the
//! **lease**: a role is set and for 2 minutes there was no open feed
//! response (stream, or a pending long-poll), no pending
//! `GET /v1/sync/job` or `GET /v1/sync/clone` wait (the only other
//! requests that count as open)
//! and no authenticated request,
//! which ends the room (guests get a clean close) and exits at once; and,
//! with `--claude-pid`, when that process has been gone 60 s (checked every
//! 5 s). SIGTERM and SIGINT end it too. Every exit pushes the `ended`
//! event first (with no role too, unless the role had already ended),
//! closes the room (endpoint close, 3 s at most; a guest says `Bye`
//! first), gives feed readers up to 2 s to take the event (serving while a
//! feed response is open, or one ended without the event under 1 s ago,
//! so a reader re-opening after `reopen` or in its first backoff still
//! gets it), removes the socket and the info file, and releases the lock. All of this applies to
//! a guest daemon as to a host: a guest's role ending by itself (refused,
//! kicked, the host closing, a failure) lingers 30 s like a room that
//! closed.
//!
//! No request waits on a room being opened: `share` marks the role
//! `starting` under a short lock and opens the room (binding the endpoint,
//! and up to 5 s waiting for a home relay) without it, so `hello` and
//! `state` answer at once meanwhile. The start runs in its own task, so a
//! client hanging up mid-share still leaves a room (read `/v1/state`).
//!
//! Test-only environment overrides, read once at start: `COROH_LEASE_MS`,
//! `COROH_START_WINDOW_MS`, `COROH_LINGER_MS`, `COROH_CLAUDE_GONE_MS`,
//! `COROH_SHARE_DELAY_MS` (a pause before a share opens its room),
//! `COROH_GUEST_QUEUE_BYTES` (each guest's outbound byte budget, default
//! `host::GUEST_QUEUE_BYTES`), `COROH_SYNC_DELAY_MS` (a pause before each
//! granted SYNC answer), `COROH_SYNC_IDLE_MS` (a guest's idle bound on its
//! own SYNC calls; the whole answer gets twice it), `COROH_FETCH_WAIT_MS`,
//! `COROH_INGEST_WALL_MS` (lower a guest's wait for the `Pack` header and
//! its ingest wall clock), the size warning's defaults, each only ever
//! lowered: `COROH_PACK_OBJECTS`, `COROH_PACK_BYTES`,
//! `COROH_ROOM_FETCH_BYTES`, `COROH_CLONE_TREE_BYTES` (a guest's),
//! `COROH_NEW_FILE_BYTES`, `COROH_OFFER_COMMITS`, `COROH_OFFER_OBJECTS`,
//! `COROH_OFFER_PACK_BYTES`, `COROH_OFFER_ROOM_BYTES` (a host's);
//! `COROH_DIFF_BYTES` (lowers the 16 MiB of diff text a host sends),
//! `COROH_FETCH_READ_DELAY_MS` (a pause after each chunk a
//! guest's fetch reads), `COROH_NO_RELAY=1` (every `share` and `join`
//! as if it asked `no_relay: true`: direct and loopback addresses only, so
//! a test can run the mod, which never asks for it, on loopback; it can
//! only make a room harder to reach), `COROH_FWD_OPEN_WAIT_MS` (lowers a
//! guest's wait for the host's answer on a forward stream; never raises
//! it), `COROH_FWD_NO_V6=1` (a guest's ports bind as on a machine without
//! IPv6 loopback; `::1` is still probed where it exists), `COROH_FWD_IDLE_MS` (lowers a host's idle bound on a
//! forwarded connection; never raises it), and the feed's (see [`feed`]).

mod changes;
mod clone_guest;
mod feed;
mod fetch_guest;
mod forward_guest;
mod forward_host;
mod guest_role;
mod host_role;
pub(crate) mod http;
mod limit;
mod offer_guest;
mod offer_host;
mod paths;
mod spill;
mod store;
mod sync_guest;
mod sync_host;
mod watch;

use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use hyper::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

use crate::keyfile;
use paths::Paths;

#[derive(clap::Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    pub cmd: DaemonCmd,
}

#[derive(Subcommand)]
pub enum DaemonCmd {
    /// Start this session's daemon (or find the running one) and print how
    /// to reach it as one JSON line.
    Start {
        /// The Claude Code session id.
        #[arg(long)]
        session: String,
        /// End when this process has been gone a minute.
        #[arg(long)]
        claude_pid: Option<i32>,
    },
    /// The daemon itself (`start` runs it).
    #[command(hide = true)]
    Run {
        #[arg(long)]
        session: String,
        #[arg(long)]
        claude_pid: Option<i32>,
    },
    /// Stop this session's daemon (ending its room).
    Stop {
        #[arg(long)]
        session: String,
    },
}

pub async fn run(a: DaemonArgs) -> Result<()> {
    match a.cmd {
        DaemonCmd::Start {
            session,
            claude_pid,
        } => start(&session, claude_pid).await,
        DaemonCmd::Run {
            session,
            claude_pid,
        } => serve(session, claude_pid).await,
        DaemonCmd::Stop { session } => stop(&session).await,
    }
}

// ---------------------------------------------------------------- client side

/// How to reach a daemon (its info file, plus what `start` prints).
#[derive(Debug)]
struct Info {
    socket: String,
    token: String,
    pid: u64,
}

fn read_info(paths: &Paths) -> Option<Info> {
    let text = std::fs::read_to_string(&paths.json).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    Some(Info {
        socket: v["socket"].as_str()?.to_string(),
        token: v["token"].as_str()?.to_string(),
        pid: v["pid"].as_u64()?,
    })
}

/// The session's daemon, if it holds the lock and answers hello with the
/// token from its info file and the pid in it: its info and its hello body.
async fn live(paths: &Paths) -> Option<(Info, Value)> {
    if !paths::lock_held(paths).ok()? {
        return None;
    }
    let info = read_info(paths)?;
    let (status, v) = http::request(
        std::path::Path::new(&info.socket),
        Method::GET,
        "/v1/hello",
        &info.token,
        None,
    )
    .await
    .ok()?;
    (status == StatusCode::OK && v["pid"].as_u64() == Some(info.pid)).then_some((info, v))
}

/// The line `start` prints: how to reach the daemon, and the version, api
/// and proto it reported itself (not this binary's: they differ after an
/// update while an older daemon still runs).
fn print_info((info, hello): &(Info, Value)) {
    println!(
        "{}",
        json!({
            "socket": info.socket,
            "token": info.token,
            "pid": info.pid,
            "version": hello["version"],
            "api": hello["api"],
            "proto": hello["proto"],
        })
    );
}

async fn start(session: &str, claude_pid: Option<i32>) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;
    let paths = Paths::for_session(session)?;
    if let Some(found) = live(&paths).await {
        print_info(&found);
        return Ok(());
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&paths.log)
        .with_context(|| format!("opening {}", paths.log.display()))?;
    let exe = std::env::current_exe().context("finding the coroh binary")?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["daemon", "run", "--session", session]);
    if let Some(pid) = claude_pid {
        cmd.args(["--claude-pid", &pid.to_string()]);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    // SAFETY: setsid is async-signal-safe and touches no memory of ours.
    unsafe {
        cmd.pre_exec(|| {
            rustix::process::setsid()
                .map(drop)
                .map_err(std::io::Error::from)
        });
    }
    let mut child = cmd.spawn().context("starting the daemon")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(found) = live(&paths).await {
            print_info(&found);
            return Ok(());
        }
        // It ended: maybe another start won the race; else it failed.
        let gone = child.try_wait()?.is_some();
        if gone || Instant::now() >= deadline {
            if gone && let Some(found) = live(&paths).await {
                print_info(&found);
                return Ok(());
            }
            let tail = log_tail(&paths, 20);
            eprintln!("{tail}");
            bail!("the daemon didn't start (log: {})", paths.log.display());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn log_tail(paths: &Paths, n: usize) -> String {
    let text = std::fs::read_to_string(&paths.log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

async fn stop(session: &str) -> Result<()> {
    let paths = Paths::for_session(session)?;
    let Some(info) = read_info(&paths).filter(|_| paths::lock_held(&paths).unwrap_or(false)) else {
        eprintln!("coroh: no daemon is running for this session");
        return Ok(());
    };
    match http::request(
        std::path::Path::new(&info.socket),
        Method::POST,
        "/v1/stop",
        &info.token,
        Some(&json!({ "reason": "stop" })),
    )
    .await
    {
        Ok((StatusCode::OK, _)) => {}
        Ok((status, v)) => bail!("the daemon refused to stop ({status}): {v}"),
        Err(e) => {
            eprintln!("coroh: no daemon is answering for this session ({e:#})");
            return Ok(());
        }
    }
    // Wait for it to finish cleaning up.
    let deadline = Instant::now() + Duration::from_secs(10);
    while paths::lock_held(&paths)? {
        if Instant::now() >= deadline {
            bail!(
                "the daemon (pid {}) is still running 10 s after stop",
                info.pid
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    eprintln!("coroh: daemon stopped");
    Ok(())
}

// ---------------------------------------------------------------- server side

/// Timings, with the test overrides applied.
struct Config {
    lease: Duration,
    start_window: Duration,
    linger: Duration,
    claude_gone: Duration,
    claude_poll: Duration,
    share_delay: Duration,
    guest_queue_bytes: usize,
    no_relay: bool,
    code: sync_host::CodeConfig,
    sync_idle: Duration,
    fetch: fetch_guest::FetchConfig,
    fwd_guest: forward_guest::PortsConfig,
    fwd_host: crate::host::FwdLimits,
    push_host: crate::host::PushLimits,
    take: offer_host::TakeConfig,
    push_guest: offer_guest::PushConfig,
}

impl Config {
    fn from_env() -> Self {
        let ms = |k: &str, default: u64| {
            Duration::from_millis(
                std::env::var(k)
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .filter(|v| *v > 0)
                    .unwrap_or(default),
            )
        };
        // Test overrides that can only lower a bound.
        let lower_n = |k: &str, default: u64| {
            std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok()).filter(|v| *v > 0).map_or(default, |v| v.min(default))
        };
        let lower_ms = |k: &str, default: Duration| Duration::from_millis(lower_n(k, default.as_millis() as u64));
        let claude_gone = ms("COROH_CLAUDE_GONE_MS", 60_000);
        Config {
            lease: ms("COROH_LEASE_MS", 120_000),
            start_window: ms("COROH_START_WINDOW_MS", 60_000),
            linger: ms("COROH_LINGER_MS", 30_000),
            claude_gone,
            claude_poll: Duration::from_secs(5).min(claude_gone / 4),
            share_delay: std::env::var("COROH_SHARE_DELAY_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .map_or(Duration::ZERO, Duration::from_millis),
            guest_queue_bytes: std::env::var("COROH_GUEST_QUEUE_BYTES")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|v| *v > 0)
                .unwrap_or(crate::host::GUEST_QUEUE_BYTES),
            no_relay: std::env::var("COROH_NO_RELAY").is_ok_and(|v| v == "1"),
            code: {
                let delay = std::env::var("COROH_SYNC_DELAY_MS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .map_or(Duration::ZERO, Duration::from_millis);
                let mut c = sync_host::CodeConfig { delay, ..Default::default() };
                c.new_files.one = lower_n("COROH_NEW_FILE_BYTES", c.new_files.one);
                c.diff_bytes = lower_n("COROH_DIFF_BYTES", c.diff_bytes as u64) as usize;
                c
            },
            sync_idle: ms("COROH_SYNC_IDLE_MS", coroh_proto::sync::IDLE.as_millis() as u64),
            fetch: {
                let mut f = fetch_guest::FetchConfig::default();
                f.header_wait = lower_ms("COROH_FETCH_WAIT_MS", f.header_wait);
                f.limits.max_bytes = f.limits.max_bytes.map(|n| lower_n("COROH_PACK_BYTES", n));
                f.limits.max_objects = f.limits.max_objects.map(|n| lower_n("COROH_PACK_OBJECTS", n.into()) as u32);
                f.limits.wall_clock = f.limits.wall_clock.map(|w| lower_ms("COROH_INGEST_WALL_MS", w));
                f.room_bytes = lower_n("COROH_ROOM_FETCH_BYTES", f.room_bytes);
                f.clone.tree_bytes = f.clone.tree_bytes.map(|n| lower_n("COROH_CLONE_TREE_BYTES", n));
                f.read_delay = std::env::var("COROH_FETCH_READ_DELAY_MS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .map_or(Duration::ZERO, Duration::from_millis);
                f
            },
            fwd_guest: {
                let mut p = forward_guest::PortsConfig::default();
                // Test overrides: the open wait can only be lowered.
                if let Some(ms) = std::env::var("COROH_FWD_OPEN_WAIT_MS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|v| *v > 0) {
                    p.open_wait = p.open_wait.min(Duration::from_millis(ms));
                }
                p.no_v6 = std::env::var("COROH_FWD_NO_V6").is_ok_and(|v| v == "1");
                p
            },
            fwd_host: {
                let mut l = crate::host::FwdLimits::DEFAULT;
                // Test override: the idle bound can only be lowered.
                if let Some(ms) = std::env::var("COROH_FWD_IDLE_MS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|v| *v > 0) {
                    l.idle = l.idle.min(Duration::from_millis(ms));
                }
                l
            },
            push_host: {
                let mut l = crate::host::PushLimits::DEFAULT;
                l.head = lower_ms("COROH_PUSH_HEAD_MS", l.head);
                l.idle = lower_ms("COROH_PUSH_IDLE_MS", l.idle);
                l
            },
            take: {
                let mut t = offer_host::TakeConfig::default();
                t.push_wait = lower_ms("COROH_PUSH_WAIT_MS", t.push_wait);
                t.room_bytes = lower_n("COROH_OFFER_ROOM_BYTES", t.room_bytes);
                t.commits = lower_n("COROH_OFFER_COMMITS", t.commits.into()) as u32;
                t.limits.max_bytes = t.limits.max_bytes.map(|n| lower_n("COROH_OFFER_PACK_BYTES", n));
                t.limits.max_objects = t.limits.max_objects.map(|n| lower_n("COROH_OFFER_OBJECTS", n.into()) as u32);
                t.store_delay = std::env::var("COROH_TAKE_STORE_DELAY_MS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .map_or(Duration::ZERO, Duration::from_millis);
                t
            },
            push_guest: {
                let mut p = offer_guest::PushConfig::default();
                p.idle = lower_ms("COROH_PUSH_IDLE_MS", p.idle);
                p.answer_wait = lower_ms("COROH_OFFER_ANSWER_MS", p.answer_wait);
                p
            },
        }
    }
}

/// Why the daemon ends.
#[derive(Debug)]
pub(crate) enum Exit {
    Stop(String),
    /// The room loop ended by itself (linger first).
    RoomEnded,
    Linger,
}

/// The daemon's role. One room per daemon.
pub(crate) enum RoleState {
    None,
    /// A share is opening the room (without holding the role lock).
    Starting,
    Host(Box<host_role::HostRole>),
    /// A guest of someone else's room (`POST /v1/join`).
    Guest(Box<guest_role::GuestRole>),
}

impl RoleState {
    fn name(&self) -> &'static str {
        match self {
            RoleState::None => "none",
            RoleState::Starting => "starting",
            RoleState::Host(_) => "host",
            RoleState::Guest(_) => "guest",
        }
    }
}

/// How long a reader whose feed response ended without `ended` has to
/// come back for it once the daemon is ending: `bridge watch` re-opens at
/// once after `reopen` and 0.5 s after a broken response, and a long-poll
/// client polls again at once.
const READER_GAP: Duration = Duration::from_secs(1);
/// The longest an ending daemon waits for its readers to take `ended`.
const DRAIN_MAX: Duration = Duration::from_secs(2);

/// When the mod was last attached (the lease).
pub(crate) struct Activity {
    last: Mutex<Instant>,
    open: AtomicUsize,
    /// `GET /v1/sync/job` and `GET /v1/sync/clone` waits being answered:
    /// attached for the lease,
    /// but not feed readers an ending daemon waits for.
    waiting: AtomicUsize,
    /// When a feed response last ended without handing over an `ended`
    /// event (a stream's `reopen`, a subscriber dropped for lag, a client
    /// hanging up, every other long-poll answer): its reader may be
    /// coming back.
    left_early: Mutex<Option<Instant>>,
}

impl Activity {
    fn new() -> Arc<Self> {
        Arc::new(Activity {
            last: Mutex::new(Instant::now()),
            open: AtomicUsize::new(0),
            waiting: AtomicUsize::new(0),
            left_early: Mutex::new(None),
        })
    }

    /// Held while a `GET /v1/sync/job` or `GET /v1/sync/clone` wait, a take
    /// wait or an offer (which may fetch first) is answered: only those
    /// requests count as open, not every request.
    pub fn waiting(self: &Arc<Self>) -> WaitGuard {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        WaitGuard(self.clone())
    }

    pub fn touch(&self) {
        *self.last.lock().unwrap() = Instant::now();
    }

    /// Held for as long as a feed response is open.
    pub fn open(self: &Arc<Self>) -> OpenGuard {
        self.open.fetch_add(1, Ordering::SeqCst);
        OpenGuard {
            activity: self.clone(),
            took_ended: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Whether an ending daemon should keep serving for its readers: a feed
    /// response is open, or one ended without `ended` under `gap` ago.
    fn readers_due(&self, gap: Duration) -> bool {
        self.open.load(Ordering::SeqCst) > 0
            || self.left_early.lock().unwrap().is_some_and(|t| t.elapsed() < gap)
    }

    /// How long nobody has been attached; `None` while a feed is open.
    fn detached_for(&self) -> Option<Duration> {
        if self.open.load(Ordering::SeqCst) > 0 || self.waiting.load(Ordering::SeqCst) > 0 {
            return None;
        }
        Some(self.last.lock().unwrap().elapsed())
    }
}

pub(crate) struct WaitGuard(Arc<Activity>);

impl Drop for WaitGuard {
    fn drop(&mut self) {
        self.0.touch();
        self.0.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) struct OpenGuard {
    activity: Arc<Activity>,
    took_ended: Arc<AtomicBool>,
}

impl OpenGuard {
    /// Set once the response has handed its reader an `ended` event.
    pub fn took_ended(&self) -> Arc<AtomicBool> {
        self.took_ended.clone()
    }
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        let a = &self.activity;
        a.touch();
        // Before `open` falls: a drain always sees one or the other.
        if !self.took_ended.load(Ordering::SeqCst) {
            *a.left_early.lock().unwrap() = Some(Instant::now());
        }
        a.open.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Shared by every request.
pub(crate) struct Daemon {
    pub session: String,
    pub token: String,
    pub pid: u32,
    pub feed: Arc<feed::Feed>,
    pub role: tokio::sync::Mutex<RoleState>,
    pub has_role: AtomicBool,
    /// The daemon is ending: a share that finishes now hands its room to
    /// the shutdown rather than serving it.
    pub closing: AtomicBool,
    pub activity: Arc<Activity>,
    pub exit: mpsc::UnboundedSender<Exit>,
    /// Test only: a pause before a share opens its room.
    pub share_delay: Duration,
    /// Each guest's outbound byte budget (`COROH_GUEST_QUEUE_BYTES` in tests).
    pub guest_queue_bytes: usize,
    /// Test only (`COROH_NO_RELAY=1`): every share and join without relays.
    pub no_relay: bool,
    /// What a host's SYNC answers are made with (test overrides:
    /// `COROH_SYNC_DELAY_MS`, a pause before each granted one, and, lower
    /// only, `COROH_NEW_FILE_BYTES` and `COROH_DIFF_BYTES`).
    pub code_cfg: sync_host::CodeConfig,
    /// A guest's bounds on its own SYNC calls (`COROH_SYNC_IDLE_MS` in
    /// tests).
    pub sync_timing: sync_guest::Timing,
    /// A guest's fetch bounds (test overrides can only lower them).
    pub fetch_cfg: fetch_guest::FetchConfig,
    /// A guest's bounds on its forwarded connections (test overrides:
    /// `COROH_FWD_OPEN_WAIT_MS`, `COROH_FWD_NO_V6`).
    pub fwd_guest: forward_guest::PortsConfig,
    /// A host's time bounds on each forward stream (test override:
    /// `COROH_FWD_IDLE_MS`).
    pub fwd_host: crate::host::FwdLimits,
    /// A host's time bounds on each PUSH stream (test overrides:
    /// `COROH_PUSH_HEAD_MS`, `COROH_PUSH_IDLE_MS`, lower only).
    pub push_host: crate::host::PushLimits,
    /// A host's bounds on taking an offer (test overrides, lower only:
    /// `COROH_PUSH_WAIT_MS`, `COROH_OFFER_ROOM_BYTES`,
    /// `COROH_OFFER_PACK_BYTES`, `COROH_OFFER_COMMITS`,
    /// `COROH_OFFER_OBJECTS`; and `COROH_TAKE_STORE_DELAY_MS`, a pause
    /// once a taken offer's ref is written).
    pub take: offer_host::TakeConfig,
    /// A guest's bounds on pushing an offer (test overrides, lower only:
    /// `COROH_PUSH_IDLE_MS`, `COROH_OFFER_ANSWER_MS`).
    pub push_guest: offer_guest::PushConfig,
    /// The lock file this daemon holds for its whole life (a snapshot
    /// ref's ledger entry names it, for the stale sweep).
    pub lock_path: std::path::PathBuf,
    /// The answers that were too long to show whole.
    pub spill: Arc<spill::Spill>,
    /// This person's size warning for the room.
    pub limit: Arc<limit::SizeWarning>,
}

async fn serve(session: String, claude_pid: Option<i32>) -> Result<()> {
    let cfg = Config::from_env();
    let paths = Paths::for_session(&session)?;
    let lock = paths::lock(&paths)?;
    // We hold the lock, so a socket file here is a dead daemon's.
    let _ = std::fs::remove_file(&paths.sock);
    spill::sweep(&paths);
    let listener = tokio::net::UnixListener::bind(&paths.sock)
        .with_context(|| format!("binding {}", paths.sock.display()))?;
    std::fs::set_permissions(&paths.sock, std::fs::Permissions::from_mode(0o600))?;
    let token = hex::encode(rand::random::<[u8; 32]>());
    let (exit_tx, mut exit_rx) = mpsc::unbounded_channel();
    let feed = Arc::new(feed::Feed::new(feed::Limits::from_env()));
    let d = Arc::new(Daemon {
        session: session.clone(),
        token: token.clone(),
        pid: std::process::id(),
        limit: limit::SizeWarning::new(feed.clone()),
        feed,
        role: tokio::sync::Mutex::new(RoleState::None),
        has_role: AtomicBool::new(false),
        closing: AtomicBool::new(false),
        activity: Activity::new(),
        exit: exit_tx.clone(),
        share_delay: cfg.share_delay,
        guest_queue_bytes: cfg.guest_queue_bytes,
        no_relay: cfg.no_relay,
        code_cfg: cfg.code,
        sync_timing: sync_guest::Timing::new(cfg.sync_idle),
        fetch_cfg: cfg.fetch.clone(),
        fwd_guest: cfg.fwd_guest,
        fwd_host: cfg.fwd_host,
        push_host: cfg.push_host,
        take: cfg.take.clone(),
        push_guest: cfg.push_guest,
        lock_path: paths.lock.clone(),
        spill: Arc::new(spill::Spill::new(&paths)),
    });
    let mut sigint = signal(SignalKind::interrupt()).context("listening for SIGINT")?;
    let mut sigterm = signal(SignalKind::terminate()).context("listening for SIGTERM")?;
    let started = Instant::now();
    keyfile::write_private(
        &paths.json,
        &json!({
            "pid": d.pid,
            "version": env!("CARGO_PKG_VERSION"),
            "socket": paths.sock,
            "token": token,
            "started": crate::lineio::now_ms(),
        })
        .to_string(),
    )?;
    let server = tokio::spawn(http::serve(listener, d.clone()));
    tracing::info!(pid = d.pid, "daemon up");

    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut claude_checked = Instant::now();
    let mut claude_gone_since: Option<Instant> = None;
    // `POST /v1/stop` (a guest's `ended` says `left` then).
    let mut stopped = false;
    let reason: String = loop {
        tokio::select! {
            e = exit_rx.recv() => match e {
                Some(Exit::Stop(r)) => {
                    stopped = true;
                    break r;
                }
                Some(Exit::RoomEnded) => {
                    let tx = exit_tx.clone();
                    let linger = cfg.linger;
                    tokio::spawn(async move {
                        tokio::time::sleep(linger).await;
                        let _ = tx.send(Exit::Linger);
                    });
                }
                Some(Exit::Linger) => break "room_closed".into(),
                None => break "stop".into(),
            },
            _ = sigint.recv() => break "signal".into(),
            _ = sigterm.recv() => break "signal".into(),
            _ = tick.tick() => {
                let has_role = d.has_role.load(Ordering::SeqCst);
                if !has_role && started.elapsed() >= cfg.start_window {
                    break "no_role".into();
                }
                if has_role && d.activity.detached_for().is_some_and(|t| t >= cfg.lease) {
                    break "lease".into();
                }
                if let Some(pid) = claude_pid
                    && claude_checked.elapsed() >= cfg.claude_poll
                {
                    claude_checked = Instant::now();
                    if process_alive(pid) {
                        claude_gone_since = None;
                    } else if claude_gone_since.get_or_insert_with(Instant::now).elapsed() >= cfg.claude_gone {
                        break "claude_exited".into();
                    }
                }
            }
        }
    };
    tracing::info!(%reason, "daemon ending");

    // End the room: the ended event first, so a reader sees why. A share
    // still opening its room finishes first (it gives up within ~5 s).
    d.closing.store(true, Ordering::SeqCst);
    let wait_until = Instant::now() + Duration::from_secs(8);
    let mut role = loop {
        let role = d.role.lock().await;
        if !matches!(*role, RoleState::Starting) || Instant::now() >= wait_until {
            break role;
        }
        drop(role);
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    match &mut *role {
        RoleState::Host(h) => {
            if !h.ctl.mirror.lock().unwrap().ended {
                d.feed.push(http::ended_event(&reason));
            }
            h.end().await;
        }
        // Leaves politely (also while pending); `ended` first unless the
        // role had already ended by itself.
        RoleState::Guest(g) => g.end(if stopped { "left" } else { &reason }).await,
        // No room, but a reader (`coroh bridge watch`, the mod) still
        // learns that the daemon is going and why (`no_role` among others).
        RoleState::None | RoleState::Starting => {
            d.feed.push(http::ended_event(&reason));
        }
    }
    drop(role);
    // Give readers a moment to take the `ended` event: a long-poll answers
    // with it, and a stream reader that has it hangs up. One whose last
    // response ended without it (a `reopen`, a drop for lag, a long-poll
    // answer) is re-opening or in its first backoff, so serve on until it
    // has been gone `READER_GAP`.
    let drain_until = Instant::now() + DRAIN_MAX;
    while d.activity.readers_due(READER_GAP) && Instant::now() < drain_until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    server.abort();
    let _ = std::fs::remove_file(&paths.sock);
    let _ = std::fs::remove_file(&paths.json);
    d.spill.clear();
    drop(lock);
    Ok(())
}

/// Whether `pid` exists (it may belong to another user).
fn process_alive(pid: i32) -> bool {
    let Some(pid) = rustix::process::Pid::from_raw(pid) else {
        return false;
    };
    match rustix::process::test_kill_process(pid) {
        Ok(()) => true,
        Err(e) => e != rustix::io::Errno::SRCH,
    }
}
