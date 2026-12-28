#!/usr/bin/env python3
"""Create and verify a macOS disk image from a native desktop binary."""
import argparse
import hashlib
import platform
import subprocess
import sys
import tempfile
from pathlib import Path

from app import bundle

ROOT = Path(__file__).resolve().parents[2]


def package(binary, output, version, arch):
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    artifact = output / f"nori-desktop-{version}-macos-{arch}.dmg"
    with tempfile.TemporaryDirectory(prefix="nori-dmg-") as temporary:
        stage = Path(temporary) / "stage"
        bundle(binary.resolve(), stage, version, arch)
        if platform.system() != "Darwin":
            subprocess.run([sys.executable, str(ROOT / "tools/host-release/dmg-layout.py"), "build-linux", str(stage), str(artifact)], check=True)
            return artifact
        layout = str(ROOT / "tools/host-release/dmg-layout.py")
        subprocess.run([sys.executable, layout, "build", str(stage), str(artifact)], check=True)
        subprocess.run([sys.executable, layout, "verify", str(artifact)], check=True)
    verify(artifact)
    return artifact


def runs_here(binary):
    """Whether the binary is native to this Mac; an Intel one would start Rosetta."""
    return platform.machine() in subprocess.check_output(["lipo", "-archs", str(binary)], text=True).split()


def verify(artifact):
    subprocess.run(["hdiutil", "verify", str(artifact)], check=True)
    with tempfile.TemporaryDirectory(prefix="nori-dmg-check-") as temporary:
        subprocess.run(["hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", temporary, str(artifact)], check=True)
        try:
            root = Path(temporary)
            assert (root / "Applications").readlink() == Path("/Applications")
            subprocess.run(["codesign", "--verify", "--deep", "--strict", str(root / "nori.app")], check=True)
            binary = root / "nori.app/Contents/MacOS/nori"
            host = root / "nori.app/Contents/Helpers/nori.app/Contents"
            host_bin = host / "MacOS/NoriWidgetHost"
            appex_bin = host / "PlugIns/NoriWidgets.appex/Contents/MacOS/NoriWidgets"
            bridge = root / "nori.app/Contents/Frameworks/libNoriWidgetBridge.dylib"
            if bridge.is_file() or appex_bin.is_file():
                want = subprocess.check_output(["lipo", "-archs", str(binary)], text=True).split()
                for nested in (host_bin, appex_bin, bridge):
                    got = subprocess.check_output(["lipo", "-archs", str(nested)], text=True).split()
                    assert got == want, f"{nested.name} arch {got} != {want}"
            if runs_here(binary):
                result = subprocess.run([str(binary), "--help"], capture_output=True, text=True)
                assert "usage: nori-desktop" in result.stdout + result.stderr, result.stderr
        finally:
            subprocess.run(["hdiutil", "detach", temporary], check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--arch", choices=("aarch64", "x86_64"), help="the binary's, if not this machine's")
    args = parser.parse_args()
    arch = args.arch or {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64"}[platform.machine()]
    artifact = package(args.binary, args.output, args.version, arch)
    sums = args.output / f"SHA256SUMS-macos-{arch}"
    existing = sums.read_text() if sums.exists() else ""
    existing = "".join(line + "\n" for line in existing.splitlines() if line.split("  ", 1)[1] != artifact.name)
    sums.write_text(existing + f"{hashlib.sha256(artifact.read_bytes()).hexdigest()}  {artifact.name}\n")
