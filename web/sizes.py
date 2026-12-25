"""The web size table in one pass over the built files and their Brotli copies."""

import json
from pathlib import Path
import re
import sys

dist = Path(sys.argv[1])
kept = json.loads(sys.argv[2])


def sizes(label, *names):
    files = [dist / name for name in names]
    raw = sum(path.stat().st_size for path in files)
    sent = sum((p if p.suffix == ".woff2" else Path(f"{p}.br")).stat().st_size for p in files)
    print(f"{label:22} {raw:9} raw {sent:8} br")


for name in ["core.wasm", "core.js", "player.wasm", "player.js", "player-codecs.wasm", "rhythm.wasm", "letters.wasm", "solo.weights"]:
    sizes(name + (" (glue)" if name.endswith(".js") else ""), f"pkg/{name}")
for name in ["index.html", "sw.js", "decoder.js"]:
    sizes(name, name)
for path in sorted((dist / "assets").iterdir()):
    if path.suffix not in {".br", ".gz"}:
        name = str(path.relative_to(dist))
        sizes(name, name)

assets = set(re.findall(r'assets/[^"]*', (dist / "index.html").read_text()))
sizes("first paint", "index.html", *assets)
sizes("full load", *kept, "sw.js")
