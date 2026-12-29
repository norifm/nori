#!/usr/bin/env python3
"""Create the desktop app bundle on macOS or a Linux cross-builder."""
import argparse
from datetime import datetime, timezone
import hashlib
import os
import platform
import plistlib
import shutil
import subprocess
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def verify_signature(binary, app=None):
    data = binary.read_bytes()
    magic, cpu, _, kind, commands = struct.unpack_from("<5I", data)
    assert magic == 0xFEEDFACF and cpu in (0x1000007, 0x100000C) and kind in (2, 6), "macOS executable or library"
    at = 32
    signature = None
    for _ in range(commands):
        command, size = struct.unpack_from("<2I", data, at)
        if command == 0x1D:
            offset, length = struct.unpack_from("<2I", data, at + 8)
            signature = data[offset:offset + length]
        at += size
    assert signature is not None, "Mach-O code signature"
    magic, length, count = struct.unpack_from(">3I", signature)
    assert magic == 0xFADE0CC0 and length <= len(signature), "code signature superblob"
    directories = 0
    for index in range(count):
        _, offset = struct.unpack_from(">2I", signature, 12 + index * 8)
        if struct.unpack_from(">I", signature, offset)[0] != 0xFADE0C02:
            continue
        directory = signature[offset:]
        _, length, _, flags, hashes, _, special, slots, limit, hash_size, hash_type, _, page = struct.unpack_from(">9I4B", directory)
        assert flags & 2, "ad-hoc signature"
        algorithm = {1: "sha1", 2: "sha256", 3: "sha256", 4: "sha384"}[hash_type]
        page_size = 1 << page
        assert slots == (limit + page_size - 1) // page_size, "code signature page count"
        assert hashes + slots * hash_size <= length, "code signature hash table"
        for slot in range(slots):
            payload = data[slot * page_size:min((slot + 1) * page_size, limit)]
            digest = hashlib.new(algorithm, payload).digest()[:hash_size]
            assert digest == directory[hashes + slot * hash_size:hashes + (slot + 1) * hash_size], f"code signature page {slot}"
        if app:
            for slot, name in ((1, "Info.plist"), (3, "_CodeSignature/CodeResources")):
                assert special >= slot, f"signed {name}"
                digest = hashlib.new(algorithm, (app / "Contents" / name).read_bytes()).digest()[:hash_size]
                assert digest == directory[hashes - slot * hash_size:hashes - (slot - 1) * hash_size], f"code signature {name}"
        directories += 1
    assert directories, "signed code directory"


def sign(path):
    command = ["codesign", "--force", "--sign", "-"] if platform.system() == "Darwin" else ["rcodesign", "sign", *(["--shallow"] if path.is_dir() else [])]
    subprocess.run([*command, str(path)], check=True)
    if platform.system() != "Darwin":
        binary = path / "Contents/MacOS/nori" if path.is_dir() else path
        verify_signature(binary, path if path.is_dir() else None)


def macho_arch(binary):
    data = binary.read_bytes()
    if len(data) < 8:
        return None
    magic, cpu = struct.unpack_from("<2I", data)
    if magic != 0xFEEDFACF:
        return None
    return {0x1000007: "x86_64", 0x100000C: "arm64"}.get(cpu)


def widget_arch(binary, arch=None):
    if arch is None:
        arch = macho_arch(binary) or platform.machine()
    return {"aarch64": "arm64", "arm64": "arm64", "x86_64": "x86_64"}[arch]


def bundle_versions(version):
    # LaunchServices drops the b3 in 1.4.0b3. WidgetKit rejects archives when
    # their bundle version differs from the registered version. Split the
    # bump-version.sh version code into Apple's four/two/two digit fields.
    release, _, suffix = version.partition("-")
    if suffix.startswith("nightly."):
        stamp = datetime.strptime(suffix.removeprefix("nightly."), "%Y%m%d%H%M")
        code = int(stamp.replace(tzinfo=timezone.utc).timestamp() // 60)
    else:
        major, minor, patch = map(int, release.split("."))
        stage = int(suffix.removeprefix("beta.")) if suffix else 99
        code = major * 1_000_000 + minor * 10_000 + patch * 100 + stage
    return {
        "CFBundleShortVersionString": release,
        "CFBundleVersion": f"{code // 10000}.{code // 100 % 100}.{code % 100}",
    }


def verify_widget_icon(host, catalog):
    """The gallery uses the background helper's icon, even when the Dock icon is current."""
    info = plistlib.loads((host / "Contents/Info.plist").read_bytes())
    if info.get("CFBundleIconName") != "Nori" or info.get("CFBundleIconFile") != "nori":
        raise ValueError("widget host icon keys do not match nori")
    data = (host / "Contents/Resources/Assets.car").read_bytes()
    if not data or data != catalog.read_bytes():
        raise ValueError("widget host icon catalog does not match nori")


def bundle(binary, directory, version, arch=None):
    app = directory / "nori.app"
    if app.exists():
        shutil.rmtree(app)
    executable = app / "Contents/MacOS/nori"
    resources = app / "Contents/Resources"
    executable.parent.mkdir(parents=True)
    resources.mkdir()
    shutil.copy2(binary, executable)
    # The brand kit compiles Nori.icon for macOS so Linux can package the same
    # appearances. Keep the full-size .icns for older systems and the DMG.
    shutil.copy2(ROOT / "macos/Assets.car", resources / "Assets.car")
    icon = ROOT / "docs/brand/nori-macos.png"
    if platform.system() == "Darwin":
        import tempfile
        with tempfile.TemporaryDirectory(prefix="nori-icon-") as temporary:
            iconset = Path(temporary) / "nori.iconset"
            iconset.mkdir()
            for size in (16, 32, 128, 256, 512):
                for scale in (1, 2):
                    name = f"icon_{size}x{size}{'@2x' if scale == 2 else ''}.png"
                    subprocess.run(["sips", "-z", str(size * scale), str(size * scale), str(icon), "--out", str(iconset / name)], check=True, stdout=subprocess.DEVNULL)
            subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(resources / "nori.icns")], check=True)
    else:
        from PIL import Image
        with Image.open(icon) as image:
            image.save(resources / "nori.icns", format="ICNS")
    info = {
        "CFBundleName": "nori", "CFBundleDisplayName": "nori",
        "CFBundleIdentifier": "dev.nori.desktop", "CFBundleExecutable": "nori",
        "CFBundleIconFile": "nori", "CFBundleIconName": "Nori", "CFBundlePackageType": "APPL",
        **bundle_versions(version),
        "LSMinimumSystemVersion": "11.0",
        "LSApplicationCategoryType": "public.app-category.music", "NSHighResolutionCapable": True,
        "NSBluetoothAlwaysUsageDescription": "Plugins control the Bluetooth devices they are made for, such as headphones.",
        # Pairing codes and jam invitations: crates/desktop/src/macos_links.rs takes them.
        "CFBundleURLTypes": [{"CFBundleURLName": "dev.nori.desktop.links", "CFBundleURLSchemes": ["nori"]}],
    }
    (app / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
    shutil.copy2(ROOT / "LICENSE", resources / "LICENSE")
    prebuilt = os.environ.get("NORI_PREBUILT_WIDGETS")
    if prebuilt:
        wout = Path(prebuilt)
        helpers = app / "Contents/Helpers"
        frameworks = app / "Contents/Frameworks"
        helpers.mkdir(exist_ok=True)
        frameworks.mkdir(exist_ok=True)
        host = helpers / "nori.app"
        shutil.copytree(wout / "NoriWidgetHost.app", host)
        verify_widget_icon(host, resources / "Assets.car")
        # copytree preserves the artifact's directory dates. At the same install path
        # macOS can reuse both cached icons even after registering a newer version.
        os.utime(host / "Contents/PlugIns/NoriWidgets.appex", None)
        os.utime(host, None)
        shutil.copy2(wout / "libNoriWidgetBridge.dylib", frameworks / "libNoriWidgetBridge.dylib")
    elif platform.system() == "Darwin" or "NORI_SWIFT_RESOURCES" in os.environ:
        widget_builder = ROOT / "macos/Widgets/build.py"
        if widget_builder.is_file():
            import tempfile
            with tempfile.TemporaryDirectory(prefix="nori-widgets-bundle-") as wtmp:
                wout = Path(wtmp)
                subprocess.run(
                    [
                        sys.executable, str(widget_builder),
                        "--output", str(wout),
                        "--version", version,
                        "--arch", widget_arch(binary, arch),
                        "--icon", str(resources / "nori.icns"),
                    ],
                    check=True,
                )
                helpers = app / "Contents/Helpers"
                frameworks = app / "Contents/Frameworks"
                helpers.mkdir(exist_ok=True)
                frameworks.mkdir(exist_ok=True)
                # The macOS widget gallery uses the containing app's filename even
                # when CFBundleDisplayName is set. Keep the helper's bundle ID stable.
                shutil.copytree(wout / "NoriWidgetHost.app", helpers / "nori.app")
                shutil.copy2(wout / "libNoriWidgetBridge.dylib", frameworks / "libNoriWidgetBridge.dylib")
    sign(app)
    return app


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--arch", choices=("aarch64", "arm64", "x86_64"))
    args = parser.parse_args()
    print(bundle(args.binary, args.directory, args.version, args.arch))
