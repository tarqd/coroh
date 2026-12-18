An identity represents a person or bot. A room provides an address guests can reuse. You can keep the same identity across many rooms.

## Set your name

coroh creates a default identity on first use. Print its public ID to share with a host.

    coroh id

Change the display name without changing the key.

    coroh id name Maya

Create a separate identity for work and use it for one session.

    coroh id new work
    coroh host --as work

Keys and settings live under `~/.config/coroh` by default. Set `COROH_CONFIG_DIR` to use another directory. Keep private key files secret.

## Recognize a returning guest

Verify the guest’s public ID over a trusted channel, then save it under a label. Replace `ID` with their actual ID.

    coroh peer add maya ID

Saving a peer only labels their identity. Use `--allow` to let them skip manual admission for this session.

    coroh host --allow maya

## Reuse a ticket

Create a named room once.

    coroh room new standup

Each time you host it, use the same room name.

    coroh host --room standup

Guests can reuse the ticket. The room is only reachable while hosted. Repeat any session-specific options such as `--allow` each time you start it.
