#!/usr/bin/env python3
"""Three devices as three programs, one device list. See README.md."""
import json, pathlib, shutil, statistics, subprocess, sys, time

HERE = pathlib.Path(__file__).parent
BIN = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else HERE / "target/release/device-list-trial"
RUN = HERE / ".run"
ROUNDS = 10
failed = []


class Device:
    def __init__(self, name):
        self.name = name
        self.start()

    def start(self):
        self.p = subprocess.Popen([BIN, RUN / self.name, self.name], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=open(RUN / f"{self.name}.log", "a"), text=True)

    def ready(self):
        hello = json.loads(self.p.stdout.readline())
        self.key, self.port, self.node = hello["key"], str(hello["port"]), hello["node"]

    def send(self, *words):
        self.p.stdin.write(" ".join(words) + "\n")
        self.p.stdin.flush()

    def read(self):
        return json.loads(self.p.stdout.readline())

    def __call__(self, *words):
        self.send(*words)
        answer = self.read()
        if "error" in answer:
            raise RuntimeError(f"{self.name}: {' '.join(words)[:60]}: {answer['error']}")
        return answer["ok"]

    def views(self, host):
        return self("view", host.key, host.port)

    def join(self, drive, other):
        return self("join", drive, other.node["id"], *other.node["addrs"])

    def stop(self):
        self.p.stdin.close()
        self.p.wait(10)


def check(what, got, want):
    print(f"{'ok  ' if got == want else 'FAIL'} {what}: {got}")
    if got != want:
        failed.append(what)


shutil.rmtree(RUN, ignore_errors=True)
RUN.mkdir()
devices = desktop, laptop, phone = [Device(n) for n in ("desktop", "laptop", "phone")]
for d in devices:
    d.ready()

drive = desktop("create")
check("phone gets into desktop before it is on the list", phone.views(desktop), False)
desktop("add", laptop.key, "write")
print("     laptop joins the list:", laptop.join(drive, desktop))
desktop("add", phone.key, "read")
laptop("wait", phone.key, "yes", "20")
print("     phone joins the list:", phone.join(drive, desktop))
check("phone gets into desktop, where it was added", phone.views(desktop), True)
check("phone gets into laptop, where it was never paired", phone.views(laptop), True)

delays = {"add": [], "remove": []}
for _ in range(ROUNDS):
    for action, want in (("remove", "no"), ("add", "yes")):
        laptop.send("wait", phone.key, want, "20")
        done = desktop(action, phone.key, *(["read"] if action == "add" else []))
        seen = laptop.read()
        if "error" in seen:
            check(f"{action} reaches laptop", seen, "in time")
        else:
            delays[action].append(seen["ok"] - done)
        time.sleep(0.6)
for action, ms in delays.items():
    if ms:
        print(f"     {action} reaches laptop, ms after it was saved: median {statistics.median(ms):.0f}, "
              f"slowest {max(ms)}, n={len(ms)}")

# A phone that is only a reader rewrites its own copy of the list.
desktop("remove", phone.key)
laptop("wait", phone.key, "no", "20")
check("removed phone gets into desktop", phone.views(desktop), False)
check("removed phone gets into laptop", phone.views(laptop), False)
for attempt in ("add", "join"):
    try:
        phone("add", phone.key, "write") if attempt == "add" else phone.join(drive, desktop)
        print(f"     removed phone, {attempt}: done on the phone itself")
    except RuntimeError as e:
        print(f"     removed phone, {attempt}: {str(e)[:150]}")
time.sleep(3)
check("removed phone gets into desktop after rewriting its own copy", phone.views(desktop), False)
check("removed phone gets into laptop after rewriting its own copy", phone.views(laptop), False)

# The laptop is off while the phone is removed.
desktop("add", phone.key, "read")
laptop("wait", phone.key, "yes", "20")
laptop.stop()
desktop("remove", phone.key)
laptop.start()
laptop.ready()
print("     laptop was off during a removal; right after its start it lets the phone in:", phone.views(laptop))
t = time.time()
try:
    laptop("wait", phone.key, "no", "60")
    print(f"     and refuses it by itself after {time.time() - t:.1f} s")
except RuntimeError:
    check("laptop learns of the removal by itself within 60 s", False, True)
check("phone gets into laptop after that", phone.views(laptop), False)

for d in devices:
    d.stop()
print("FAILED: " + ", ".join(failed) if failed else "all checks passed")
sys.exit(bool(failed))
