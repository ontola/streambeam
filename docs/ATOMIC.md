# Atomic: one login for all your devices

Plan, not yet implemented (2026-12-30). Using
[`atomic_lib`](https://crates.io/crates/atomic_lib) (MIT, 0.42.6 on
crates.io, from `ontola/atomic-server`) so that StreamBeam knows *who* you are,
not only *which device* you are, and so your devices find each other without
scanning a QR code per pair.

See also: [PROTOCOL.md](PROTOCOL.md) (Hello, pairing) · [WAN.md](WAN.md)
(iroh, PR 17) · [WOL.md](WOL.md) · [PROGRESS.md](PROGRESS.md).

## What we have today

- Every install has its own Ed25519 device key (`crates/net/src/identity.rs`).
- Trust is per pair of devices. A host keeps `paired.json` (client keys plus
  view-only); a viewer keeps the hosts it knows (`saved_host.json`, and
  `known_hosts.json` in PR 26). Each pair needs one QR scan or one approval.
- Three devices and three computers means up to nine pairings, and each list
  is kept on one device only. Removing access (PR 27) is per host.

## What Atomic gives us

- **Agent = person.** An Atomic agent is an Ed25519 key; its id
  `did:ad:agent:<pubkey>` contains the public key, so a host can check an
  agent signature offline, with no server. The same agent secret lives on all
  of a person's devices (atomic.place sign-in, or a QR/secret import).
- **Synced data.** A Drive (workspace) of signed resources that syncs between
  the person's devices over iroh (LAN and internet) or through a server, with
  CRDT merging. `atomic_lib` already does node keys, peer pairing, known
  peers and offline queues.
- **Rights and invites.** Read/write grants per resource and signed invite
  tokens, which fit "give my brother access to the game PC".
- **Same stack.** `atomic_lib` uses iroh 1.7 and rustls 0.23 with ring, the
  same versions as PR 17 and our workspace.

## Design

### 1. Login: the agent proves itself in `Hello`

Keep the device key and the pinned-key TLS exactly as they are. Add an
optional agent proof to `Hello` (append-only, protocol v8):

```
agent_proof = Ed25519-sign(agent_key,
    "streambeam-agent-v1" || client_device_pubkey || tls_exporter("streambeam-agent", 32))
```

Bound to this TLS session like the pairing proof, so it cannot be replayed.
The host verifies it against the agent id in the message (no network) and
then decides:

- agent is the host's **owner** (set when the host is signed in) → trusted,
  no QR, no prompt; the device key is added to `paired.json` with the agent
  next to it;
- agent has a **grant** on this host (see 3) → trusted with that grant's
  rights (view-only or control);
- otherwise → today's flow (QR proof or approval). Invariant kept: nothing is
  sent before `Hello` is verified.

Signing in stays optional. Without it, everything works as now.

### 2. My devices: a StreamBeam folder in the person's Drive

Each signed-in install writes one resource about itself:

| Field | Example |
|---|---|
| name, platform, role | "Mancave", windows, host |
| device public key | the key we already pin |
| addresses, iroh node id | LAN addrs, `did:ad:node:…` |
| Wake-on-LAN | MAC, broadcast address |
| last seen, app version | |

Every viewer then lists all your computers right away (this replaces the
per-device `known_hosts.json` for signed-in users), can wake any of them, and
the "Who can connect" page (PR 27) shows the same list on every host.
Settings worth syncing (quality presets, per-host display choice) can live in
the same folder later.

### 3. Sharing with other people

A host owner grants another agent access to the host's resource, with an
Atomic invite link instead of a QR on screen. The grant is the rights check in
step 1. View-only maps to a read grant, control to write.

## Where the code goes

- **Rust, not the Flutter packages.** The host is a headless Rust binary
  (also the Windows SYSTEM service), so it needs `atomic_lib` in Rust anyway.
  The app already has one flutter_rust_bridge crate (`app/rust`); adding
  `atomic_sync_flutter` would put a second Rust library and a second iroh
  endpoint in the app (larger app, and a risk of clashing Rust symbols when iOS links both statically).
  So: `atomic_lib` behind a new crate `crates/account` used by `host` and
  `app/rust`, with our own small Dart API. The `atomic_sync_ui` widgets
  (user panel, device list) may still be reusable later; check then.
- `crates/proto`: only the new `Hello` field (stays pure).
- Use as few `atomic_lib` features as possible (`db`, `iroh`); check build
  time and binary size on Android and iOS before going further.

## Risks and open points

- **Revoking one lost device.** All devices share one agent secret, so
  removing a phone from the list does not stop it signing as you. Real
  revocation needs agent key rotation (or per-device delegation) in Atomic
  itself. Until then, a host can still remove the device key from
  `paired.json` and refuse that key even with a valid agent proof.
  **[Decision needed]** whether that is good enough for v1.
- **Windows SYSTEM service.** It needs the agent secret readable by SYSTEM
  only (the same rules as SECURE_DESKTOP.md), not the user's keychain.
- **iOS keychain.** StreamBeam is signed by a different Apple team than the
  Atomic apps (INT-026), so it cannot read atomic.place's keychain entry; the
  person signs in once in StreamBeam.
- **One iroh endpoint.** PR 17 and `atomic_lib` both run iroh. Ideally one
  endpoint serves both (StreamBeam ALPN next to Atomic sync); first version
  may run two.

## Steps

1. Sign in (import an agent secret or atomic.place sign-in), store it, send
   `agent_proof`; host owner setting; same-agent devices connect without QR.
2. Device registry in the Drive; viewer lists all my computers; wake any.
3. Grants and invite links for other people; "Who can connect" shows grants.
4. Share one iroh endpoint with PR 17.
