# Identities, peers and rooms

Status: **implemented** (proto v6), 2026-12-18, except where marked
*later* and the gaps under "Not yet". It replaced an unreleased first pass
in which an identity *was* an iroh endpoint key.

## Why

An iroh endpoint key does two jobs today: it's the transport address and
it's who you are. Splitting them:

- lets a person use several devices, and a service run several instances,
  under one identity: allow `ci-bot` once, not each instance;
- gives every session a fresh endpoint, so nothing ties your transport keys
  together; to show up unlinked to your usual self, use a separate identity
  (`coroh id new`);
- makes hosting "you, in your room": the room is an address, you're a
  person, and you look the same to others whether you host or join;
- lets the identity key live somewhere safer later (Keychain, hardware),
  since it only signs and never touches the network.

## Terms

| Term | Means | Users see it as |
|---|---|---|
| **identity** | a long-lived key that says who: you, or a bot | `coroh id` (your own) |
| **peer** | someone else's identity you saved under a label, person or bot | `coroh peer`, `--allow` |
| **room** | a hosted address (an endpoint) plus its settings | `coroh room`, `coroh host --room` |
| **instance** | one live connection of an identity | only when it matters: "ci-bot ×3" |
| **endpoint** | the iroh transport key | internal and debug output only |

Rules: "peer" always means an identity, never a connection. Users never
need the word "endpoint".

In code: `PeerId` becomes `EndpointId` (iroh's own name), and a new
`IdentityId` covers identities. Presence, known peers, `--allow`, kicks and
the ✓ key on `IdentityId`. Connections, rate-limit buckets and transport
key on `EndpointId`.

## Keys and files

All under the config dir (`~/.config/coroh`, `$COROH_CONFIG_DIR`):

- `identities/<name>.key`: identity keys (ed25519). You name them
  (`tarq`, `work`, `ci-bot`); no name is reserved. `identities.toml` holds
  a top-level `default = "tarq"` (the one used without `--as`) and settings
  per identity (`name` = display name, falling back to the identity's own
  name; `kind` = `"person"` or `"bot"`, person unless created with
  `coroh id new <name> --bot`). The first identity you create becomes the default;
  `coroh id default <name>` switches it; `$COROH_IDENTITY` overrides it for
  one environment (a bot's). Removing the current default is refused while
  others exist: pick another default first.
- `rooms/<name>.key`: saved room keys, so a room keeps its ticket across
  sessions. `rooms.toml` holds settings per room, empty at first; later
  `--allow` lists, summon mode, join-code mode, a display name.
- `peers.toml`: a table per label, `id` = the peer's **identity** id, and
  optionally `kind`, which overrides what the peer says about itself (see
  "Person or bot"). Unknown fields survive rewrites, so groups and scopes
  fit in later.
- Endpoints for joining aren't stored: each process makes a fresh one. A
  host uses a fresh endpoint too, unless it's hosting a saved room.

## Proofs

TLS already proves an endpoint key. A signature ties an identity to it.
Every signed message starts with a fixed context string, so a signature
made for one purpose can't be reused for another.

**Guest → host (in Hello):**
`IdentityProof::Direct { identity, kind, sig }`, where `sig` covers
`"coroh-join-v1" ‖ guest endpoint id ‖ room endpoint id ‖ kind`. Binding the room
means a room can't replay the proof into another room. Binding the guest
endpoint means nobody else can use it, since TLS proves that endpoint. No
timestamp is needed. Every Hello carries a proof: there are no anonymous
guests.

**Host → guest (in Welcome, required):**
`HostProof { identity, kind, sig }`, where `sig` covers
`"coroh-host-v1" ‖ room endpoint id ‖ guest endpoint id ‖ kind`, signed for
each connection. The guest checks it against the room it actually connected
to and its own endpoint. Its endpoint is fresh every session, so the
signature is good for exactly one connection: nothing can replay it, not
even someone later given a saved room's key. A Welcome without a valid
proof ends the connection. If the host identity is one of the guest's
known peers, the guest sees "tarq ✓ is hosting"; an unknown host shows
plain, which covers forwarded or fake tickets.

**What a guest can trust.** The host's identity is proven to every guest,
so a bot can act on it ("only work when tarq hosts"). Who said what is proven
too (see "Signed messages"). Who's here (presence) comes from the host, and
is only as trustworthy as the host.

**Later: delegated instances.** Instead of every instance holding the
identity key, the identity signs a short-lived pass:
`"coroh-delegate-v1" ‖ endpoint id ‖ not_after`. Hello then carries
`IdentityProof::Delegated { identity, pass }`. A stolen pass expires on its
own. Making the proof an enum from the start means this can be added
without another protocol change.

## Room behaviour

- **Members** are endpoints, each with an identity. Presence groups
  instances of one identity ("ci-bot ×3").
- **Names:** a known peer shows as the host's label with a ✓. Anyone else
  shows the name they gave. Bots show with a plain-text `(bot)` after the
  name, in presence and join requests.
- **Approval** is per identity for the session: once you admit `alice`,
  her other instances and reconnects skip approval.
- **`--allow <peer>`** admits every instance of that identity, this
  session.
- **`/kick <name>`** bans the identity, so every instance goes. Kicking one
  instance goes by endpoint id.
- **Rate limits and the per-sender @claude budget** count per identity, so
  ten instances don't get ten times the allowance. The room-wide limits stay
  as today.
- **The host** is a member like anyone else, keyed by its identity, with
  host rights. Nothing stops you hosting as your default identity: that's
  the normal case. You host as yourself, in a room.

## CLI

```
coroh id                      # your default identity's id
coroh id new|ls|name|rm       # identities: you, bots
coroh id default <name>       # which one host/join use without --as
coroh room new|ls|rm          # saved rooms (stable tickets)
coroh peer add|ls|rm          # labels for other identities

coroh host [--room standup] [--as ci-bot] [--allow alice] ...
    --room   host a saved room (default: a fresh one each session)
    --as     who you host as (default: your default identity)
coroh join <ticket> [--as ci-bot]
    --as     who you join as (default: your default identity)
```

`--key FILE` stays as an escape hatch for an identity key you manage
yourself. `--ephemeral` goes: every session already gets a fresh endpoint.

### No identity yet

`coroh host` and `coroh join` need an identity. With none saved (and no
`--as` or `--key`), and a terminal attached, they ask first, then carry on
with the session:

```
You don't have an identity yet. Others see it when you host or join.

Identity name [tarq]:
Display name [Tarq Example]:

Created identity tarq (your default).
```

- Identity name: prefilled from the OS username (`$USER`), cleaned up to a
  valid label.
- Display name: prefilled from `git config user.name`, else the OS full
  name (macOS account name, Linux passwd entry), else the identity name.
- Enter accepts each prefill. The prefills stay local until you confirm and
  connect.

Without a terminal (scripts, bots, CI) they stop instead:

```
Error: you don't have an identity yet

hint: Create it: coroh id new <name> --name "<display name>"
```

## Person or bot

Each identity says whether it's a person or a bot (`kind` in
`identities.toml`). The first-run prompt creates a person: whoever is at the
keyboard. `coroh id new ci-bot --bot` creates a bot, and `coroh id ls`
shows the kind.

`Hello` carries the kind, and the signature covers it, so nothing in
between can strip or flip it. It's still only what the identity says about
itself: an honest bot saying "bot" helps, and a bot claiming to be a person
can't be caught. So the host's own `kind` in `peers.toml` wins when set.

The room marks bots `(bot)`. For Claude, `<coroh-message>` gains
`kind="bot"` for bot messages, and the plugin's context sentence ("people,
not Claude sessions") covers both: messages come from people or from bots
in the room, never from other Claude sessions.

Later, kind can feed rules (bots skip the typing indicator; a group like
"bots can only @claude"). That belongs with groups and scopes.

## Signed messages

Every chat line carries its sender's signature, so anyone in the room can
check who wrote it without trusting the host. A bot can then act on who
said something ("only respond to alice", whoever hosts).

- **The sender signs**
  `"coroh-msg-v1" ‖ room endpoint id ‖ sender endpoint id ‖ seq ‖ recipient ‖ text`
  with its identity key. `seq` is the sender's own counter for this
  connection (today's `client_ref`), and `recipient` is room or agent.
  Guests and the host both sign their lines.
- **Replay:** the room endpoint stops reuse in another room; the sender's
  endpoint is fresh each session, which stops reuse across sessions; `seq`
  must go up for each sender endpoint, which stops reuse within one.
- **The host passes the signature along untouched.** Each chat entry (live
  and in history) carries the sender's identity, endpoint, `seq` and
  signature, so late joiners can check history too.
- **Text must arrive exactly as signed.** Today the room cleans up text
  (control characters, line limits). Instead, the sender's client applies
  the same rules before signing, and the room refuses a line that isn't
  already clean rather than changing it.
- **Checking:** clients verify every entry. A line that fails shows marked
  as unverified, since it means the host changed or invented it. Bots
  should ignore such lines.
- **Unsigned on purpose:** system lines (joins, kicks, mode changes),
  delivery status and typing indicators. The host writes these, and they
  are as trustworthy as the host, which the host proof already pins down.
- **Later, with delegated passes:** an instance signs with its endpoint key
  and the entry carries its pass. The signature field is an enum
  (`MsgSig::Direct`, later `MsgSig::Delegated`) so this needs no protocol
  change.

## Protocol

These go into v6, which hasn't been released:

- `Hello` gains `identity: IdentityProof` (required).
- `Welcome` gains `host: HostProof` (required); `you` becomes your
  endpoint id.
- `Member` and `JoinRequest` gain `identity: IdentityId` and `kind`
  (person or bot, after the host's override); the `known` flag stays on
  `JoinRequest`.
- `GuestMsg::Chat` gains `sig: MsgSig`; the host signs its own lines the
  same way.
- `ChatEntry` gains the sender's `identity`, `endpoint`, `seq` and `sig`
  for chat lines (system lines carry none).
- `PeerId` on the wire becomes `EndpointId`; same bytes, new name.

## Migration

- The old `~/.config/coroh/key` becomes an **identity** named after
  `$USER`, marked as the default. It's ed25519 either way, so the bytes
  carry over.
- The uncommitted named-identities-as-endpoints work has no users. Anything
  made for hosting (`standup`) becomes a room.
- `peers.toml` entries saved so far hold endpoint ids. With a fresh
  endpoint per session these won't match anyone again, so the first run of
  the new version drops them and says so.

## Not yet

- A known host shows "tarq ✓ is hosting" on the guest's bar; presence
  doesn't mark known peers with ✓ yet (`Member` has no `known` flag).
- The transcript rows the plugin draws don't show `(bot)` (the bridge's
  entries carry no kind); the bar and join requests do.
- A guest flags an unverified entry with a notice; it can't mark the row
  itself, since the host's Claude draws the transcript.
- `rooms.toml` isn't written yet: a room has no settings so far.
- `/kick` takes a name or an id prefix (endpoint or identity) and always
  bans the identity; kicking a single instance isn't offered.

## Open questions

- Cap on instances per identity in one room?
- Delegated passes: how long should they last, and which command issues
  them (`coroh id pass ci-bot --for 1d`?)
- Keychain or hardware storage for identity keys.
- Do rooms get display names back now (`rooms.toml`), or later?
