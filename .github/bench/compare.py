"""Compares the paired runs in a directory: unit CPU by crate and test time by binary."""
import collections, glob, json, os, re, sys

d = sys.argv[1]


def units(path):
    html = open(path).read()
    return json.loads(re.search(r"const UNIT_DATA = (\[.*?\]);", html, re.S).group(1))


def tests(path):
    out = {}
    for line in open(path, errors="replace"):
        m = re.search(r"(?:PASS|SLOW|FAIL|LEAK)\S* *\[\s*([0-9.]+)s\]\s+(?:\(\s*\d+/\s*\d+\)\s+)?(\S+)\s+(\S+)", line)
        if m:
            out[(m.group(2), m.group(3))] = (float(m.group(1)), "FAIL" in line)
    return out


for kind in ("test", "clippy"):
    b, a = (units(f"{d}/timings-{kind}-{w}.html") for w in ("BEFORE", "AFTER"))
    print(f"== {kind}: CPU {sum(u['duration'] for u in b):.0f}s -> {sum(u['duration'] for u in a):.0f}s, units {len(b)} -> {len(a)}")
    bc, ac = collections.Counter(), collections.Counter()
    for u in b:
        bc[(u["name"], u["target"].strip())] += u["duration"]
    for u in a:
        ac[(u["name"], u["target"].strip())] += u["duration"]
    for k in sorted(bc.keys() | ac.keys(), key=lambda k: -abs(bc[k] - ac[k]))[:25]:
        print(f"  {bc[k]:7.1f} -> {ac[k]:7.1f}  {k[0]} {k[1]}")
    for w, us in (("BEFORE", b), ("AFTER", a)):
        ui = [u for u in us if u["name"] == "nori-desktop-ui" and u["target"].strip() in ("", "(check)")]
        print(f"  desktop-ui starts {w}: {[round(u['start']) for u in ui]}")

b, a = (tests(f"{d}/run-{w}.log") for w in ("BEFORE", "AFTER"))
print(f"== tests: {len(b)} -> {len(a)}, failed {sum(f for _, f in b.values())} -> {sum(f for _, f in a.values())}")
print(f"  summed test time {sum(t for t, _ in b.values()):.0f}s -> {sum(t for t, _ in a.values()):.0f}s")
bb, ab = collections.Counter(), collections.Counter()
for k, (t, _) in b.items():
    bb[k[0]] += t
for k, (t, _) in a.items():
    ab[k[0]] += t
for k in sorted(bb.keys() | ab.keys(), key=lambda k: -abs(bb[k] - ab[k]))[:15]:
    print(f"  {bb[k]:7.1f} -> {ab[k]:7.1f}  {k}")
print("  slowest tests that changed most:")
for k in sorted(b.keys() & a.keys(), key=lambda k: -abs(b[k][0] - a[k][0]))[:12]:
    print(f"  {b[k][0]:7.2f} -> {a[k][0]:7.2f}  {k[0]} {k[1]}")
