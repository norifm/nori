#!/usr/bin/env python3
"""Build nori's macOS WidgetKit extension (NoriWidgets.appex) and WidgetCenter reload bridge."""
import argparse
import os
import platform
import plistlib
import shutil
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SOURCES_DIR = HERE / "Sources"
BRIDGE_SRC = HERE / "Bridge" / "WidgetBridge.swift"
FONTS_DIR = ROOT / "android" / "app" / "src" / "main" / "res" / "font"


def find_developer_dir() -> Path:
    env = os.environ.get("DEVELOPER_DIR")
    if env and (Path(env) / "Platforms/MacOSX.platform").exists():
        return Path(env)
    xcode = Path("/Applications/Xcode.app/Contents/Developer")
    if (xcode / "Platforms/MacOSX.platform").exists():
        return xcode
    out = subprocess.check_output(["xcode-select", "-p"], text=True).strip()
    return Path(out)


def macos_sdk(dev_dir: Path) -> Path:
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
        "xcrun", "swiftc",
        "-emit-library",
        "-parse-as-library",
        "-O",
        "-target", target,
        "-sdk", str(sdk),
        "-Xlinker", "-install_name",
        "-Xlinker", "@executable_path/../Frameworks/libNoriWidgetBridge.dylib",
        "-D", "NORI_DESKTOP",
        str(BRIDGE_SRC), str(SOURCES_DIR / "WidgetCommand.swift"),
        "-o", str(out_dylib),
    ], check=True, env=env)
    subprocess.run(["codesign", "--force", "--sign", "-", str(out_dylib)], check=True)
    return out_dylib


def verify_extension_entrypoint(binary: Path, arch: str, env: dict[str, str]) -> None:
    """Ensure LC_MAIN points at Foundation's _NSExtensionMain stub, not Swift's _main."""
    load_cmds = subprocess.check_output(
        ["xcrun", "otool", "-l", "-arch", arch, str(binary)], text=True, env=env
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
        ["xcrun", "otool", "-Iv", "-arch", arch, str(binary)], text=True, env=env
    )
    matched = [line.strip() for line in stubs.splitlines() if entry_addr in line]
    assert any("_NSExtensionMain" in line for line in matched), (
        f"{binary} ({arch}) LC_MAIN {entry_addr} must resolve to _NSExtensionMain, got: {matched}"
    )


def build_appex(dev_dir: Path, sdk: Path, arch: str, version: str, output_dir: Path) -> Path:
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
    sources.append(ROOT / "ios/Sources/Iconoir.swift")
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
            "xcrun", "swiftc",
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

    # Copy Nori Seasons fonts (Literata + Inter).
    for font_name in ("literata.ttf", "inter.ttf"):
        src_font = FONTS_DIR / font_name
        assert src_font.is_file(), f"missing widget font: {src_font}"
        shutil.copy2(src_font, fonts_dst / font_name)

    # Stamp Info.plist with matching version.
    info = plistlib.loads((HERE / "Info.plist").read_bytes())
    info["CFBundleShortVersionString"] = version.split("-", 1)[0]
    info["CFBundleVersion"] = version.replace("-beta.", "b").replace("-nightly.", "d")
    (appex / "Contents/Info.plist").write_bytes(plistlib.dumps(info))

    # Sign the extension with App Sandbox entitlement (works with ad-hoc or Developer ID).
    subprocess.run([
        "codesign", "--force", "--sign", "-",
        "--entitlements", str(HERE / "NoriWidgets.entitlements"),
        str(appex),
    ], check=True)
    return appex


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True, help="Output directory for NoriWidgets.appex and libNoriWidgetBridge.dylib")
    parser.add_argument("--version", default="1.3.5", help="Bundle version string")
    parser.add_argument("--arch", default=platform.machine(), choices=("arm64", "x86_64"))
    args = parser.parse_args()

    dev_dir = find_developer_dir()
    sdk = macos_sdk(dev_dir)
    appex = build_appex(dev_dir, sdk, args.arch, args.version, args.output)
    bridge = build_bridge(dev_dir, sdk, args.arch, args.output)
    print(f"Built {appex}")
    print(f"Built {bridge}")


if __name__ == "__main__":
    main()
