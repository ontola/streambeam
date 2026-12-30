# Atomic: one list of devices instead of one QR code per pair

Plan, not yet implemented. First version 2026-12-30, rewritten the same day
after reading the code of `ontola/atomic-server` (commit `eecf051`) and testing
the central idea against it. Uses
[`atomic_lib`](https://crates.io/crates/atomic_lib) (MIT, beta, 0.42.6).

See also: [PROTOCOL.md](PROTOCOL.md) (Hello, pairing) · [WAN.md](WAN.md)
(iroh, PR 17) · [WOL.md](WOL.md) · [PROGRESS.md](PROGRESS.md).

## In short

- Each device keeps **its own key**. A shared Atomic workspace (a Drive) named
  "StreamBeam" lists which device keys may connect.
- Your Atomic account **manages** that list. Its secret is never stored by
  StreamBeam.
- A lost device is removed from the list once, and every host that has synced
  the change refuses it.

## What we have today

- Every install has its own Ed25519 device key (`crates/net/src/identity.rs`),
  proven in the TLS handshake.
- Trust is per pair. A host keeps `paired.json`; a viewer keeps the hosts it
  knows (`saved_host.json`, a list in PR 26). Three viewers and three hosts
  need nine pairings, and removing a lost phone (PR 27) must be done on every
  host.

## Why not "sign in with the same account everywhere"

That was the first version of this plan. It is unsafe for remote control:

- An Atomic agent **is** its key, and all devices of a person hold the same
  secret (`planning/post-quantum-identity.md` in atomic-server). If holding
  that secret is enough to connect, a lost phone can make a fresh device key
  and connect again. Blocking its old device key does not help.
- Atomic will not solve this soon. Agent v2 (keys that can be replaced) is
  accepted but not built, and its first version has no keys per device.
- The secret opens the person's whole Atomic account. A game PC, or the
  Windows SYSTEM service, should not hold it.

## Design

### Device key = Atomic agent

An agent id is `atomic:agent:<Ed25519 public key>`. The key StreamBeam already
has therefore is a valid agent, and the TLS handshake already proves that a
viewer holds it. So:

- no new field in `Hello` and no new protocol version for this step;
- devices in `paired.json` can be moved to the list without pairing again.

Always go through `atomic_lib` to compare and verify ids. Agent v2 ids are
hashes, so our own parsing of the key would break.

### The list

One Drive per person, not public, with one resource per device: name,
platform, device key, addresses, iroh node id, Wake-on-LAN data, last seen.

| Who | Right on the Drive |
|---|---|
| your Atomic account (optional) | write: manage devices from atomic.place, and recover when all devices are lost |
| your computers, and devices you allow to manage | write |
| other viewers | read |

The host's check in `Hello`: is the key that TLS proved on the Drive's list?
Yes: connect. No: today's flow (QR proof or approval). `paired.json` stays as
the local record, for view-only, and for hosts that do not use a list. A key
removed on the host itself is refused, whatever the list says.

A StreamBeam list must use its **own** Drive. Reading a Drive is what admits a
device, so sharing it for another purpose would hand out access.

### Adding a device

Scan the StreamBeam QR code of any one of your computers, as now. After
approval that host adds the device to the list, and the other hosts get it by
sync. One scan per new device instead of one per pair. A device that adds a
computer needs write access itself.

We keep our own QR code: it works once. An Atomic invite redeemed between two
devices has no usage limit, only an expiry time.

### Other people

Per computer, not through the list, or they could reach all your computers.
Later step: a grant on that computer's own resource, view-only or control.

## Where the code goes

- `atomic_lib` in Rust, in a new crate `crates/account` used by `host` and
  `app/rust`. Not the `atomic_sync_flutter` package: the host is Rust without
  Flutter, and a second bridge would put a second Rust library in the app.
- Features `db` and `iroh` only.
- Keep the video on our own connection. Atomic has *app streams*
  (`lib/src/sync/app_stream.rs`: messages and datagrams to a device of a
  Drive), which is close to what PR 17 does. But it uses n0's public relays
  with no setting for our own, and we measured about 375 kbps there. It would
  also mean moving the protocol off quinn. Worth another look once atomic_lib
  accepts an endpoint or relay list from the app.

## Tested

A throwaway test inside `atomic_lib` at `eecf051` (one host, a Drive, a key
each for a phone and a laptop):

| Situation | Result |
|---|---|
| Phone not on the list | refused |
| Phone added with read access | admitted |
| Phone with read access tries to change the list | refused |
| Phone removed | refused; the laptop still gets in |
| Removed phone tries to add itself again | refused |
| Any holder of the account secret (the first version of this plan) | admitted |

This used `atomic_lib`'s access check in one process. **Not tested yet:** sync
of a removal between two real devices, StreamBeam's own handshake on top of
it, and app size.

## Risks

- **Removal is not instant.** A host that has not synced yet still admits the
  device. Show per host when it last synced, and keep "remove here" working
  offline.
- **A stolen device with write access** can change the list until it is
  removed. That is why viewers get read access by default.
- **Weight.** Next to PR 17, `atomic_lib` adds 88 more crates (by name) to the
  host. Measure app size and build time in step 1 before going on.
- **Beta.** Breaking changes are expected before 1.0 and part of what we need
  is labelled internal. Pin the version and keep all calls in `crates/account`.
- **Two iroh endpoints** at first: Atomic starts its own. They need different
  node keys.
- **Rust version.** atomic-server builds with 1.98.1, this repo pins 1.95.0.

## Steps

0. Land PR 26 (remember all computers) and PR 27 (who can connect) first. Both
   change the code this builds on.
1. Trial: `crates/account` with two devices and one list, measured on Windows
   and Android (size, build time, time for a removal to arrive).
2. The list in the app: all your computers on every device, one scan per
   device, wake any of them, remove a device everywhere.
3. Connect an Atomic account to manage the list.
4. Access for other people, per computer.
