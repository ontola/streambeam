# Trial: one device list through atomic_lib

Tries the idea in [docs/ATOMIC.md](../../docs/ATOMIC.md) with real programs. Not
part of the workspace, the app or CI. Delete this folder to drop it.

Each program is one device: a StreamBeam identity, a StreamBeam QUIC listener
that admits only keys on the list, and an Atomic node that syncs the list. The
Atomic agent is made from the StreamBeam key, so there is no second secret.

```sh
cargo build --release   # about 5 minutes the first time
python3 run.py          # two computers and a phone, about 40 seconds
```

`Cargo.lock` holds the `loro` crates at 1.18.0 on purpose. With the newest
versions `atomic_lib` 0.42.6 does not compile.

Results are in docs/ATOMIC.md.
