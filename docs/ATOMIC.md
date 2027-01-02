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
  also mean moving the protocol off quinn. With our own endpoint (see below) the
  relays are ours, but then our protocol can simply run next to Atomic's.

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

### Trial with running programs

[`trials/device-list`](../trials/device-list) (2026-12-30): two hosts and a
viewer as three programs on one Linux machine, with StreamBeam's own TLS
handshake in front of the list.

| Situation | Result |
|---|---|
| Phone added on the desktop only | also gets into the laptop, without pairing there |
| Adding or removing, both hosts on | reaches the other host in 5 to 7 ms (median, 10 rounds each, slowest 12) |
| Removed phone rewrites its own copy of the list | still refused by both |
| Laptop was off during the removal | **lets the phone in right after its start**, refuses it after 4 s |

Size of the trial program for Windows (stripped; gzip as an estimate of the
download), with and without other build settings (2027-01-02):

| | Current settings | `lto` | `small` |
|---|---|---|---|
| with iroh, as in PR 17 | 19.3 MB (8.2 gzip) | 8.8 MB (4.3 gzip) | 6.3 MB (3.2 gzip) |
| with the list (`atomic_lib`) | 48.5 MB (19.9 gzip) | 22.6 MB (10.8 gzip) | 15.8 MB (7.6 gzip) |

`lto` is fat LTO with one codegen unit; `small` adds `opt-level = "s"`. The
`small` program passes the same checks as above, just as fast. It was not tried
with video, and "s" may slow down FEC and other hot loops.

In the `small` build, code of `atomic_lib` itself is about 1.9 MB, Loro 1.5,
HTTP 0.6 (iroh uses it too), redb 0.5 and regex 0.4 (Linux, before
compression). Unused parts such as search are already left out by the linker.

A first Windows build took 4.6 minutes on 4 cores, and it builds with our Rust
1.95.0. `atomic_lib` 0.42.6 does **not** compile with the newest `loro` crates
(`loro` 1.18.0 accepts `loro-internal` 1.21.4, which breaks it); the trial's
`Cargo.lock` holds them at 1.18.0.

**Not tested:** two real devices, delays on Wi-Fi or over the internet, the
Windows program actually running, and size on Android and iOS.

## Risks

- **Removal is not instant.** A host that was off still admits the device until
  it has synced, seen in the trial. After a start, a host should first try to
  reach another device on the list, and only then trust it. If no other device
  is on, it cannot know. Show per host when it last synced, and keep "remove
  here" working offline.
- **A running session** does not end by itself when its device is removed. The
  host must close it when the list changes.
- **A stolen device with write access** can change the list until it is
  removed. That is why viewers get read access by default.
- **Weight.** With our current release settings about 12 MB more download per
  platform next to PR 17, with `small` about 4.4 MB (see Tested). Turn on LTO
  first (PR 31), and use `opt-level = "s"` only where it does not slow down the
  stream. These are cross-builds with the gnu toolchain. In PR 31 the real
  Windows app shrank far less than such a build predicted, so measure again in CI.
- **Beta.** Breaking changes are expected before 1.0 and part of what we need
  is labelled internal. Pin the version and keep all calls in `crates/account`.
- **One endpoint for list and video** needs atomic-server PR 3461. Before that
  Atomic starts its own, which needs a different node key.

## What the Atomic project says

Asked and answered on 2027-01-02. Joep agreed that they build the first three.

1. **loro does not compile:** fixed in atomic-server PR 3458, released as
   0.42.8 but not yet on crates.io. Until it is, we hold `loro-internal`,
   `loro-common`, `loro-delta` and `loro-kv-store` at 1.18.0 ourselves.
2. **Leave out aws-lc:** in atomic-server PR 3461 (in review, for a version
   after 0.42.8). ring is the only crypto library, as in StreamBeam. Without
   aws-lc the extra on top of iroh went from 4.0 to 3.4 MB (gzip, `small`,
   measured by them on Linux).
3. **Our own iroh endpoint and relays:** also in PR 3461, see below.
4. **regex and HTTP**, only if size is still a problem. reqwest stays in our
   build anyway, because iroh uses it. Rules in user schemas need a regex
   engine.

`db` and `iroh` already is the smallest set of features.

### Atomic on our own endpoint

`sync::peer::start_with_endpoint(store, endpoint)` returns the protocols to
register on our own iroh `Router`. We ran the trial on it (PR 3461 at `12cb4f3`)
with the endpoint settings of PR 17: no address lookup, 4 streams, the device
key as node key, relays off. All checks passed, and a StreamBeam connection went
over the same endpoint while the list stayed in sync. Debug build, one machine;
not tried through a relay. It compiles with Rust 1.95.0 and iroh 1.7.0.

What StreamBeam has to change for it, on top of PR 17:

- **Router instead of our own accept loop.** `register` only takes a
  `RouterBuilder`. Our `handle_client` becomes a protocol handler, and "refuse
  while not accepting connections" becomes its incoming filter.
- **One endpoint that stays open.** The viewer now makes one per connection, and
  the host one each time internet access is turned on. Two endpoints with one
  key would compete for the same relay. Call `peer::stop()` before closing it.
- **Also without internet access.** The list has to sync at home too, so the
  endpoint must run with relays off when internet access is off.
- **Addresses come from us.** Without address lookup Atomic only knows what we
  give it: pass the relay and addresses from the pairing link to
  `peer::add_endpoint_addr`.
- **Two keys on a computer.** The app has one key as a host and another as a
  viewer, and Atomic allows one node per process. Sync with the host key, and
  give the viewer key its own right on the list.
- **Strangers.** Anyone who knows our node key can open the Atomic protocol.
  Atomic answers nothing but an error before a signed proof of identity. To keep
  our own rule (nothing before `Hello`) equally strict, an iroh `EndpointHooks`
  can close those connections for keys that are not on the list. Not tried yet.

## Steps

0. Land PR 26 (remember all computers) and PR 27 (who can connect) first. Both
   change the code this builds on.
1. Trial: done for programs on one machine, see Tested. Still to do: two real
   devices, and size on Android and iOS.
2. The list in the app: all your computers on every device, one scan per
   device, wake any of them, remove a device everywhere.
3. Connect an Atomic account to manage the list.
4. Access for other people, per computer.
