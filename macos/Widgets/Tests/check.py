#!/usr/bin/env python3
"""Checks built widgets ($1) for one architecture ($2): what they contain and their signatures' hashes."""
import platform
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tools/host-release"))
import app  # noqa: E402

out, arch = Path(sys.argv[1]), sys.argv[2]
host = out / "NoriWidgetHost.app"
extension = host / "Contents/PlugIns/NoriWidgets.appex"
bridge = out / "libNoriWidgetBridge.dylib"
binaries = {host: host / "Contents/MacOS/NoriWidgetHost", extension: extension / "Contents/MacOS/NoriWidgets", bridge: bridge}
for bundle, binary in binaries.items():
    assert app.macho_arch(binary) == arch, f"{binary.name} is not {arch}"
    app.verify_signature(binary, bundle if bundle.is_dir() else None)
for path in ("Fonts/literata.ttf", "Fonts/inter.ttf", "Metadata.appintents/extract.actionsdata"):
    assert (extension / "Contents/Resources" / path).is_file(), f"no {path}"
assert (host / "Contents/Resources/nori.icns").is_file(), "no icon"
if platform.system() == "Darwin":
    subprocess.run(["codesign", "--verify", "--deep", "--strict", str(host)], check=True)
    subprocess.run(["codesign", "--verify", "--strict", str(bridge)], check=True)
print(f"{arch} widgets verified")
