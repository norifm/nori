#!/usr/bin/env python3
"""Build nori's macOS WidgetKit extension (NoriWidgets.appex) and WidgetCenter reload bridge.

With Xcode on a Mac, or on Linux in the image of tools/host-release/Dockerfile.macos."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
import platform
import plistlib
import runpy
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
bundle_versions = runpy.run_path(str(ROOT / "tools/host-release/app.py"))["bundle_versions"]
SOURCES_DIR = HERE / "Sources"
BRIDGE_SRC = HERE / "Bridge" / "WidgetBridge.swift"
HOST_DIR = HERE / "Host"
HOST_SRC = HOST_DIR / "WidgetHost.swift"
ICON_SRC = ROOT / "docs" / "brand" / "nori-macos.png"
FONTS_DIR = ROOT / "android" / "app" / "src" / "main" / "res" / "font"
METADATA = HERE / "Metadata.appintents"
LINUX = platform.system() == "Linux"

sys.path.insert(0, str(ROOT / "tools/host-release"))
import apple  # noqa: E402


def swiftc(module_cache: Path | None = None) -> list[str]:
    if not LINUX:
        return ["xcrun", "swiftc"]
    cmd = apple.swiftc()
    cache = module_cache or (Path(os.environ["NORI_SWIFT_MODULE_CACHE"]) if "NORI_SWIFT_MODULE_CACHE" in os.environ else None)
    if cache is not None:
        cmd.extend(["-module-cache-path", str(cache)])
    return cmd


def sign(path: Path, entitlements: Path | None = None) -> None:
    if LINUX:
        apple.sign(path, entitlements)
        return
    extra = ["--entitlements", str(entitlements)] if entitlements else []
    subprocess.run(["codesign", "--force", "--sign", "-", *extra, str(path)], check=True)


def find_developer_dir() -> Path:
    if LINUX:
        return Path("/")
    env = os.environ.get("DEVELOPER_DIR")
    if env and (Path(env) / "Platforms/MacOSX.platform").exists():
        return Path(env)
    xcode = Path("/Applications/Xcode.app/Contents/Developer")
    if (xcode / "Platforms/MacOSX.platform").exists():
        return xcode
    out = subprocess.check_output(["xcode-select", "-p"], text=True).strip()
    return Path(out)


def macos_sdk(dev_dir: Path) -> Path:
    if LINUX:
        return Path(os.environ["SDKROOT"])
    env = {**os.environ, "DEVELOPER_DIR": str(dev_dir)}
    out = subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-path"], text=True, env=env).strip()
    return Path(out)


def xcode_build_version(dev_dir: Path) -> str:
    env = {**os.environ, "DEVELOPER_DIR": str(dev_dir)}
    try:
        out = subprocess.check_output(["xcodebuild", "-version"], text=True, env=env)
        for line in out.splitlines():
            if "Build version" in line:
                return line.split()[-1]
    except Exception:
        pass
    return "16A242d"


def build_bridge(dev_dir: Path, sdk: Path, arch: str, output_dir: Path) -> Path:
    """Build libNoriWidgetBridge.dylib for runtime WidgetCenter reloads from Rust."""
    env = {**os.environ, "DEVELOPER_DIR": str(dev_dir)}
    out_dylib = output_dir / "libNoriWidgetBridge.dylib"
    out_dylib.parent.mkdir(parents=True, exist_ok=True)
    target = f"{arch}-apple-macos14.0"
    subprocess.run([
        *swiftc(),
        "-emit-library",
        "-parse-as-library",
        "-O",
        "-target", target,
        "-sdk", str(sdk),
        "-Xlinker", "-install_name",
        "-Xlinker", "@executable_path/../Frameworks/libNoriWidgetBridge.dylib",
        "-D", "NORI_DESKTOP",
        "-framework", "CoreServices",
        str(BRIDGE_SRC), str(SOURCES_DIR / "WidgetCommand.swift"),
        "-o", str(out_dylib),
    ], check=True, env=env)
    sign(out_dylib)
    return out_dylib


def build_icon(dest: Path) -> None:
    """Build nori.icns from the macOS brand PNG using sips and iconutil, or Pillow on Linux."""
    if LINUX:
        from PIL import Image
        with Image.open(ICON_SRC) as image:
            image.save(dest, format="ICNS")
        return
    with tempfile.TemporaryDirectory(prefix="nori-widget-icon-") as tmp:
        iconset = Path(tmp) / "nori.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            for scale in (1, 2):
                name = f"icon_{size}x{size}{'@2x' if scale == 2 else ''}.png"
                subprocess.run(
                    ["sips", "-z", str(size * scale), str(size * scale), str(ICON_SRC), "--out", str(iconset / name)],
                    check=True,
                    stdout=subprocess.DEVNULL,
                )
        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(dest)], check=True)


def stamp_widgets(host: Path, version: str) -> None:
    """The version belongs to the two plists. Sign from the nested extension outwards."""
    extension = host / "Contents/PlugIns/NoriWidgets.appex"
    for bundle, source, entitlements in (
        (extension, HERE, HERE / "NoriWidgets.entitlements"),
        (host, HOST_DIR, None),
    ):
        info = plistlib.loads((source / "Info.plist").read_bytes())
        info.update(bundle_versions(version))
        (bundle / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
        sign(bundle, entitlements)


def build_host(dev_dir: Path, sdk: Path, arch: str, version: str, output_dir: Path, icon: Path | None = None) -> Path:
    """Build NoriWidgetHost.app (LSBackgroundOnly) containing PlugIns/NoriWidgets.appex."""
    env = {**os.environ, "DEVELOPER_DIR": str(dev_dir)}
    host = output_dir / "NoriWidgetHost.app"
    if host.exists():
        shutil.rmtree(host)

    macos_dir = host / "Contents/MacOS"
    resources_dir = host / "Contents/Resources"
    plugins_dir = host / "Contents/PlugIns"
    macos_dir.mkdir(parents=True)
    resources_dir.mkdir(parents=True)
    plugins_dir.mkdir(parents=True)

    target = f"{arch}-apple-macos14.0"
    binary = macos_dir / "NoriWidgetHost"
    subprocess.run([
        *swiftc(),
        "-parse-as-library",
        "-O",
        "-target", target,
        "-sdk", str(sdk),
        "-D", "NORI_DESKTOP",
        "-framework", "AppKit",
        "-framework", "WidgetKit",
        "-framework", "Foundation",
        str(HOST_SRC), str(SOURCES_DIR / "WidgetCommand.swift"),
        "-o", str(binary),
    ], check=True, env=env)

    # Bundle nori's icon so Widget Gallery lists the background host under nori's icon.
    shutil.copy2(ROOT / "macos/Assets.car", resources_dir / "Assets.car")
    if icon and icon.is_file():
        shutil.copy2(icon, resources_dir / "nori.icns")
    else:
        build_icon(resources_dir / "nori.icns")

    build_appex(dev_dir, sdk, arch, plugins_dir)
    stamp_widgets(host, version)
    return host


def verify_extension_entrypoint(binary: Path, arch: str, env: dict[str, str]) -> None:
    """Ensure LC_MAIN points at Foundation's _NSExtensionMain stub, not Swift's _main."""
    otool = ["llvm-otool-20"] if LINUX else ["xcrun", "otool"]
    load_cmds = subprocess.check_output(
        [*otool, "-l", "-arch", arch, str(binary)], text=True, env=env
    )
    in_main = False
    entryoff = None
    for line in load_cmds.splitlines():
        if "cmd LC_MAIN" in line:
            in_main = True
        elif in_main and "entryoff" in line:
            entryoff = int(line.split()[-1])
            break
    assert entryoff is not None, f"missing LC_MAIN in {binary}"
    entry_addr = f"0x{0x100000000 + entryoff:016x}"
    stubs = subprocess.check_output(
        [*otool, "-Iv", "-arch", arch, str(binary)], text=True, env=env
    )
    matched = [line.strip() for line in stubs.splitlines() if entry_addr in line]
    assert any("_NSExtensionMain" in line for line in matched), (
        f"{binary} ({arch}) LC_MAIN {entry_addr} must resolve to _NSExtensionMain, got: {matched}"
    )


def build_appex(dev_dir: Path, sdk: Path, arch: str, output_dir: Path) -> Path:
    """Compile NoriWidgets.appex with SwiftUI, WidgetKit, AppIntents metadata, and bundled fonts."""
    env = {**os.environ, "DEVELOPER_DIR": str(dev_dir)}
    appex = output_dir / "NoriWidgets.appex"
    if appex.exists():
        shutil.rmtree(appex)

    macos_dir = appex / "Contents/MacOS"
    resources_dir = appex / "Contents/Resources"
    fonts_dst = resources_dir / "Fonts"
    macos_dir.mkdir(parents=True)
    fonts_dst.mkdir(parents=True)

    sources = sorted(SOURCES_DIR.glob("*.swift"))
    sources.append(ROOT / "iphone/Shared/Iconoir.swift")
    target = f"{arch}-apple-macos14.0"
    binary = macos_dir / "NoriWidgets"

    with tempfile.TemporaryDirectory(prefix="nori-widgets-build-") as tmp:
        import json
        tmp_path = Path(tmp)
        const_path = tmp_path / "NoriWidgets.swiftconstvalues"
        protocols_path = tmp_path / "const_protocols.json"
        protocols_path.write_text(json.dumps([
            "AppIntent",
            "AppEnum",
            "AppEntity",
            "TransientAppEntity",
            "WidgetConfigurationIntent",
            "AppShortcutsProvider",
            "AudioPlaybackIntent",
            "OpenIntent",
            "ForegroundContinuableIntent",
            "ControlConfigurationIntent",
        ]))

        subprocess.run([
            *swiftc(),
            "-module-name", "NoriWidgets",
            "-parse-as-library",
            "-whole-module-optimization",
            "-O",
            "-target", target,
            "-sdk", str(sdk),
            "-application-extension",
            # The driver manages supplementary outputs. Only the protocol list is frontend-only.
            "-emit-const-values",
            "-emit-const-values-path", str(const_path),
            "-Xfrontend", "-const-gather-protocols-file", "-Xfrontend", str(protocols_path),
            "-framework", "WidgetKit",
            "-framework", "SwiftUI",
            "-framework", "AppIntents",
            "-framework", "AppKit",
            "-framework", "Foundation",
            "-framework", "CoreText",
            # WidgetKit extensions must enter through Foundation's _NSExtensionMain so
            # ExtensionFoundation initializes before WidgetBundle.main() bootstraps.
            "-Xlinker", "-e", "-Xlinker", "_NSExtensionMain",
            "-Xlinker", "-rpath", "-Xlinker", "@executable_path/../Frameworks",
            "-Xlinker", "-rpath", "-Xlinker", "@executable_path/../../../../Frameworks",
            *[str(s) for s in sources],
            *([str(apple.runtime(target, sdk, tmp_path))] if LINUX else []),
            "-o", str(binary),
        ], check=True, env=env)
        verify_extension_entrypoint(binary, arch, env)

        # Generate Metadata.appintents so interactive AppIntent buttons & Edit Widget work in Chrono.
        processor = dev_dir / "Toolchains/XcodeDefault.xctoolchain/usr/bin/appintentsmetadataprocessor"
        if processor.exists():
            assert const_path.is_file(), f"missing const values output: {const_path}"
            src_list = tmp_path / "sources.txt"
            src_list.write_text("\n".join(str(s) for s in sources) + "\n")
            const_list = tmp_path / "const.txt"
            const_list.write_text(str(const_path) + "\n")
            subprocess.run([
                str(processor),
                "--output", str(resources_dir),
                "--toolchain-dir", str(dev_dir / "Toolchains/XcodeDefault.xctoolchain"),
                "--module-name", "NoriWidgets",
                "--sdk-root", str(sdk),
                "--xcode-version", xcode_build_version(dev_dir),
                "--platform-family", "macOS",
                "--deployment-target", "14.0",
                "--target-triple", target,
                "--source-file-list", str(src_list),
                "--swift-const-vals-list", str(const_list),
                "--force",
                "--no-app-shortcuts-localization",
            ], check=True, env=env)
            assert (resources_dir / "Metadata.appintents").is_dir(), "missing Metadata.appintents"
        else:
            shutil.copytree(METADATA, resources_dir / "Metadata.appintents")
        if "NORI_WRITE_INTENTS" in os.environ:  # tools/iphone.sh compiled
            shutil.copytree(resources_dir / "Metadata.appintents", METADATA, dirs_exist_ok=True)
        apple.check_intents(const_path, METADATA)

    # Copy Nori Seasons fonts (Literata + Inter).
    for font_name in ("literata.ttf", "inter.ttf"):
        src_font = FONTS_DIR / font_name
        assert src_font.is_file(), f"missing widget font: {src_font}"
        shutil.copy2(src_font, fonts_dst / font_name)

    return appex


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True, help="Output directory for NoriWidgetHost.app and libNoriWidgetBridge.dylib")
    parser.add_argument("--version", default="1.3.5", help="Bundle version string")
    parser.add_argument("--arch", default=platform.machine(), choices=("arm64", "x86_64"))
    parser.add_argument("--icon", type=Path, default=None, help="Optional pre-built nori.icns to copy into NoriWidgetHost.app")
    parser.add_argument("--restamp", action="store_true", help="Update and sign a cached widget build without Swift")
    args = parser.parse_args()

    if args.restamp:
        stamp_widgets(args.output / "NoriWidgetHost.app", args.version)
        return

    dev_dir = find_developer_dir()
    sdk = macos_sdk(dev_dir)
    with tempfile.TemporaryDirectory(prefix="nori-swift-modules-") as cache:
        if LINUX and "NORI_SWIFT_MODULE_CACHE" not in os.environ:
            os.environ["NORI_SWIFT_MODULE_CACHE"] = cache
        with ThreadPoolExecutor(max_workers=2) as pool:
            host_f = pool.submit(build_host, dev_dir, sdk, args.arch, args.version, args.output, args.icon)
            bridge_f = pool.submit(build_bridge, dev_dir, sdk, args.arch, args.output)
            host, bridge = host_f.result(), bridge_f.result()
    print(f"Built {host}")
    print(f"Built {bridge}")


if __name__ == "__main__":
    main()
