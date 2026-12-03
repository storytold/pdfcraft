"""Keep the base app lock; change only the two Git source identities under review."""
import json, os, subprocess, tomllib
from pathlib import Path
base = "6afe03f5b6de3c288ddcd3dbf0bb0320a2b20ca8"
shared = "bd8d1fa6f9ddda3bb8227a1ab28dc6492e88e573"
winbase = "8ae097ef941b432b0e7671b1ec3a506800e65e57"
winhead = "6262857d8209d819610c2e6e7a20f6215230bf62"
for name in subprocess.check_output(["git","ls-files","*Cargo.toml"], text=True).splitlines():
    p = Path(name)
    old = p.read_bytes()
    if base.encode() in old:
        p.write_bytes(old.replace(base.encode(),shared.encode()))
lock = Path("Cargo.lock")
original = lock.read_text()
expected = original.replace(base,shared).replace(winbase,winhead)
lock.write_bytes(expected.encode())
host = next(l[6:] for l in subprocess.check_output(["rustc","-vV"],text=True).splitlines() if l.startswith("host: "))
cmd = ["cargo","metadata","--format-version","1","--filter-platform",host]
graph = json.loads(subprocess.check_output(cmd))
packages = graph["packages"]
p, = [p for p in packages if p["name"]=="craft-print" and shared in p.get("source","")]
assert p["source"].endswith("#"+shared),p
assert any(p["name"]=="winprint" and (p.get("source") or "").endswith("#"+winhead) for p in packages)
def identities(lock):
    return {(p["name"],p["version"],p.get("source")) for p in tomllib.loads(lock)["package"]}
expected_packages = identities(expected)
actual_packages = identities(lock.read_text())
extra = actual_packages - expected_packages
assert not extra, sorted(extra,key=str)
Path('graph-notes.txt').write_text("Shared "+shared+"\nWindows print backend "+winhead+"\nUnused lock entries removed: "+str(sorted(expected_packages-actual_packages,key=str)))
subprocess.run(cmd+["--locked"], stdout=subprocess.DEVNULL, check=True)
