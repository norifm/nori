#!/usr/bin/env python3
"""Checks built widgets ($1) for one architecture ($2): what they contain and their signatures' hashes."""
import platform
import plistlib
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
info = plistlib.loads((host / "Contents/Info.plist").read_bytes())
assert info["CFBundleIconName"] == "Nori", "widget host must use the app icon catalog"
assert info["CFBundleIconFile"] == "nori", "widget host must keep the fallback icon"
catalog = (host / "Contents/Resources/Assets.car").read_bytes()
assert catalog and catalog == (app.ROOT / "macos/Assets.car").read_bytes(), "missing or mismatched widget host icon catalog"
resources = extension / "Contents/Resources"
for path in (resources / "Fonts/literata.ttf", resources / "Fonts/inter.ttf",
             resources / "Metadata.appintents/extract.actionsdata", host / "Contents/Resources/nori.icns"):
    assert path.is_file() and path.stat().st_size, f"missing or empty widget resource {path}"
if platform.system() == "Darwin":
    subprocess.run(["codesign", "--verify", "--deep", "--strict", str(host)], check=True)
    subprocess.run(["codesign", "--verify", "--strict", str(bridge)], check=True)
print(f"{arch} widgets verified")
