#!/usr/bin/env python3
"""Verify packaged clients load on their native platform."""
import argparse
import hashlib
import platform
import plistlib
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

import dmg
import pe

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("output", type=Path)
parser.add_argument("--checksums-only", action="store_true", help="verify downloads without executing foreign binaries")
args = parser.parse_args()


def check_gtk(helper):
    """The sign-in window and the file pickers of Linux: missing or unable to start, the client cannot open them."""
    result = subprocess.run([str(helper), "--help"], capture_output=True, text=True)
    assert "nori's own windows" in result.stderr, f"{helper}: {result.stderr}"


output = args.output.resolve()
for sums in output.rglob("SHA256SUMS*"):
    for line in sums.read_text().splitlines():
        digest, name = line.split("  ", 1)
        assert hashlib.sha256((sums.parent / name).read_bytes()).hexdigest() == digest, name
if args.checksums_only:
    sys.exit(0)
for archive in output.glob("*.tar.gz"):
    with tempfile.TemporaryDirectory(prefix="nori-package-check-") as directory:
        subprocess.run(["tar", "-xzf", str(archive), "-C", directory], check=True)
        root = next(Path(directory).iterdir())
        client = "cli" if archive.name.startswith("nori-cli-") else "desktop"
        binary = root / f"nori-{client}"
        if platform.system() == "Darwin":
            if client == "desktop":
                bundle = root / "nori.app"
                info = plistlib.loads((bundle / "Contents/Info.plist").read_bytes())
                binary = bundle / "Contents/MacOS" / info["CFBundleExecutable"]
                subprocess.run(["codesign", "--verify", "--strict", str(bundle)], check=True)
            else:
                subprocess.run(["codesign", "--verify", "--strict", str(binary)], check=True)
            if not dmg.runs_here(binary):
                print(f"Verified {archive.name} without running it")
                continue
        result = subprocess.run([str(binary), "--help"], capture_output=True, text=True)
        assert f"usage: nori-{client}" in result.stdout + result.stderr, result.stderr
        if platform.system() == "Linux":
            check_gtk(root / "nori-gtk")
        print(f"Verified {archive.name}")

for archive in output.glob("*.zip"):
    with tempfile.TemporaryDirectory(prefix="nori-package-check-") as directory:
        zipfile.ZipFile(archive).extractall(directory)
        client = "cli" if archive.name.startswith("nori-cli-") else "desktop"
        binary = next(Path(directory).iterdir()) / f"nori-{client}.exe"
        # The runtime it imports ships beside it (pe.py): CI's workers have it installed, a fresh Windows doesn't.
        missing = {dll for dll in pe.runtime_needed(binary) if not (binary.parent / dll).exists()}
        assert not missing, f"{archive.name} lacks the Visual C++ runtime it needs: {sorted(missing)}"
        result = subprocess.run([str(binary), "--help"], capture_output=True, text=True)
        assert f"usage: nori-{client}" in result.stdout + result.stderr, result.stderr
        print(f"Verified {archive.name}")
for deb in output.glob("*.deb"):
    subprocess.run(["dpkg-deb", "--info", str(deb)], check=True)
    dependencies = subprocess.check_output(["dpkg-deb", "--field", str(deb), "Depends"], text=True)
    assert dependencies.strip(), deb
    with tempfile.TemporaryDirectory(prefix="nori-package-check-") as directory:
        subprocess.run(["dpkg-deb", "--extract", str(deb), directory], check=True)
        check_gtk(Path(directory, "usr/lib", deb.name.split("_", 1)[0], "nori-gtk"))

for image in output.glob("*.AppImage"):
    import linux
    with tempfile.TemporaryDirectory(prefix="nori-package-check-") as directory:
        subprocess.run([str(linux.appimage_executable(image, Path(directory))), "--appimage-extract", "usr/bin/nori-gtk"],
                       cwd=directory, check=True, stdout=subprocess.DEVNULL)
        check_gtk(Path(directory, "squashfs-root/usr/bin/nori-gtk"))

for image in output.glob("*.dmg"):
    dmg.verify(image)
