#!/usr/bin/env python3
"""The iPhone app without a Mac: build/iphone/nori-iphone-<version>.ipa as `tools/iphone.sh ipa` makes it with Xcode.
Runs in the image of Dockerfile.macos; `tools/iphone.sh ipa` starts it on Linux."""
import argparse
import hashlib
import os
import plistlib
import re
import shutil
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import apple

ROOT = Path(__file__).resolve().parents[2]
TARGET = "arm64-apple-ios18.0"
FRAMEWORKS = ("AVFoundation", "AudioToolbox", "MediaPlayer", "Security", "SystemConfiguration")


def catalog(root):
    """Names the asset catalog's contents, so that a test sees when iphone/Compiled is behind it."""
    whole = hashlib.sha256()
    folder = root / "iphone/App/Assets.xcassets"
    for path in sorted(p for p in folder.rglob("*") if p.is_file() and p.name != ".DS_Store"):
        whole.update(path.relative_to(folder).as_posix().encode() + b"\0" + path.read_bytes())
    return whole.hexdigest() + "\n"


def run(*args, **kwargs):
    print("+ " + " ".join(str(a) for a in args)[:300], flush=True)
    subprocess.run([str(a) for a in args], check=True, **kwargs)


def rust(root, profile, sdk):
    ar = shutil.which("llvm-ar") or shutil.which("llvm-ar-20") or "llvm-ar"
    environment = dict(os.environ, SDKROOT=str(sdk), IPHONEOS_DEPLOYMENT_TARGET="18.0", RUSTC_WRAPPER="",
                       CC_aarch64_apple_ios="iphone-cc", CXX_aarch64_apple_ios="iphone-cc", AR_aarch64_apple_ios=ar,
                       CARGO_TARGET_AARCH64_APPLE_IOS_LINKER="iphone-cc")
    run("cargo", "build", "--locked", "--profile", profile, "--target", "aarch64-apple-ios", "-p", "nori-ios",
        cwd=root, env=environment)
    target = Path(environment.get("CARGO_TARGET_DIR", root / "target"))
    return target / "aarch64-apple-ios" / ("debug" if profile == "dev" else profile) / "libnori_ios.a"


def swift(root, sdk, work, name, folders, *extra):
    """Compiles one target of iphone/project.yml and checks its intents' committed metadata."""
    protocols = work / "protocols.json"
    values = work / f"{name}.values"
    sources = sorted(path for folder in folders for path in (root / "iphone" / folder).rglob("*.swift"))
    run(*apple.swiftc(), "-target", TARGET, "-sdk", sdk, "-swift-version", "5", "-O", "-whole-module-optimization",
        "-parse-as-library", "-module-name", name, "-module-cache-path", work / f"modules-{name}", "-D", "NORI_IPHONE",
        "-emit-const-values", "-emit-const-values-path", values,
        "-Xfrontend", "-const-gather-protocols-file", "-Xfrontend", protocols,
        *extra, *sources, "-emit-object", "-o", work / f"{name}.o")
    apple.check_intents(values, root / "iphone/Compiled" / ("app" if name == "nori" else "widgets") / "Metadata.appintents")
    return work / f"{name}.o"


def link(sdk, output, *args):
    run("clang", "-target", TARGET, "-isysroot", sdk, "-fuse-ld=lld", "-Wl,-dead_strip", f"-L{sdk}/usr/lib/swift",
        "-Wl,-rpath,/usr/lib/swift", "-Wl,-rpath,@executable_path/Frameworks", *args, "-o", output)


def strings(path):
    """A .strings file of tools/i18n.py's, which writes one "key" = "value"; to a line."""
    out = {}
    escapes = {"n": "\n", "t": "\t", '"': '"', "\\": "\\"}
    for line in re.sub(r"^/\*.*?\*/$", "", path.read_text(), flags=re.M).splitlines():
        if not line.strip():
            continue
        entry = re.fullmatch(r'"((?:[^"\\]|\\.)*)" = "((?:[^"\\]|\\.)*)";', line)
        if not entry:
            raise SystemExit(f"{path}: cannot read {line!r}")
        key, value = (re.sub(r"\\(.)", lambda m: escapes[m[1]], text) for text in entry.groups())
        out[key] = value
    return out


def resources(root, bundle, only=None):
    """What both targets carry: the texts, as Xcode's binary property lists, and the fonts."""
    for folder in sorted((root / "iphone/Resources").glob("*.lproj")):
        for path in sorted(folder.iterdir()):
            if only and path.stem != only:
                continue
            (bundle / folder.name).mkdir(exist_ok=True)
            data = strings(path) if path.suffix == ".strings" else plistlib.loads(path.read_bytes())
            (bundle / folder.name / path.name).write_bytes(plistlib.dumps(data, fmt=plistlib.FMT_BINARY))
    for font in sorted((root / "android/app/src/main/res/font").glob("*.ttf")):
        shutil.copy2(font, bundle)


def info(root, folder, bundle, identifier, name, version, build, libraries, sdk):
    text = (root / "iphone" / folder / "Info.plist").read_text()
    for key, value in {"EXECUTABLE_NAME": name, "PRODUCT_BUNDLE_IDENTIFIER": identifier, "MARKETING_VERSION": version,
                       "CURRENT_PROJECT_VERSION": build, "NORI_LIBRARIES": libraries}.items():
        text = text.replace(f"$({key})", value)
    if "$(" in text:
        raise SystemExit(f"iphone/{folder}/Info.plist has a variable this build does not know")
    kit = plistlib.loads((sdk / "SDKSettings.plist").read_bytes())
    plist = plistlib.loads(text.encode())
    plist.update(CFBundleSupportedPlatforms=["iPhoneOS"], MinimumOSVersion="18.0", UIDeviceFamily=[1, 2],
                 UIRequiredDeviceCapabilities=["arm64"], DTPlatformName="iphoneos", DTPlatformVersion=kit["Version"],
                 DTSDKName=kit["CanonicalName"])
    if folder == "App":
        icon = {"CFBundleIconFiles": ["AppIcon60x60"], "CFBundleIconName": "AppIcon"}
        plist["CFBundleIcons"] = {"CFBundlePrimaryIcon": icon}
        plist["CFBundleIcons~ipad"] = {"CFBundlePrimaryIcon": {**icon, "CFBundleIconFiles": ["AppIcon60x60", "AppIcon76x76"]}}
    (bundle / "Info.plist").write_bytes(plistlib.dumps(plist, fmt=plistlib.FMT_BINARY))


def compile_swift_objects(root, sdk, out_dir):
    """Compile Swift and Objective-C object files into `out_dir` so Swift can run separately from Cargo."""
    out_dir.mkdir(parents=True, exist_ok=True)
    source = root / "iphone"
    with tempfile.TemporaryDirectory(prefix="nori-iphone-swift-") as temporary:
        work = Path(temporary)
        (work / "protocols.json").write_text(str(list(apple.INTENT_PROTOCOLS)).replace("'", '"'))
        with ThreadPoolExecutor(max_workers=2) as pool:
            code_f = pool.submit(swift, root, sdk, work, "nori", ("App", "Shared"), "-import-objc-header", source / "App/nori_iphone.h",
                                 "-Xcc", f"-I{source / 'App'}", "-Xcc", f"-I{source / 'Sound'}")
            widgets_f = pool.submit(swift, root, sdk, work, "noriWidgets", ("Widgets", "Shared"), "-application-extension", "-D", "NORI_WIDGETS")
            code, widgets = code_f.result(), widgets_f.result()
        run("clang", "-target", TARGET, "-isysroot", sdk, "-fobjc-arc", "-fmodules", f"-fmodules-cache-path={work / 'clang'}", "-Os",
            f"-I{source / 'App'}", "-c", source / "Sound/NoriAudio.m", "-o", work / "audio.o")
        shutil.copy2(code, out_dir / "nori.o")
        shutil.copy2(widgets, out_dir / "noriWidgets.o")
        shutil.copy2(work / "audio.o", out_dir / "audio.o")


def build(root, output, version, number, profile, library, objects=None):
    sdk = Path(os.environ["NORI_IPHONE_SDK"])
    lock = (root / "Cargo.lock").read_text()
    libraries = "".join(f"{name}={v} " for name, v in re.findall(r'^name = "(symphonia|rusqlite|rustfft)"\nversion = "(.*?)"', lock, re.M))
    with tempfile.TemporaryDirectory(prefix="nori-iphone-") as temporary:
        work = Path(temporary)
        source = root / "iphone"
        if objects is not None:
            code, widgets, audio = objects / "nori.o", objects / "noriWidgets.o", objects / "audio.o"
            library = library or rust(root, profile, sdk)
        else:
            (work / "protocols.json").write_text(str(list(apple.INTENT_PROTOCOLS)).replace("'", '"'))
            with ThreadPoolExecutor() as pool:
                code = pool.submit(swift, root, sdk, work, "nori", ("App", "Shared"), "-import-objc-header", source / "App/nori_iphone.h",
                                   "-Xcc", f"-I{source / 'App'}", "-Xcc", f"-I{source / 'Sound'}")
                widgets = pool.submit(swift, root, sdk, work, "noriWidgets", ("Widgets", "Shared"), "-application-extension", "-D", "NORI_WIDGETS")
                library = library or rust(root, profile, sdk)
                code, widgets = code.result(), widgets.result()
            audio = work / "audio.o"
            run("clang", "-target", TARGET, "-isysroot", sdk, "-fobjc-arc", "-fmodules", f"-fmodules-cache-path={work / 'clang'}", "-Os",
                f"-I{source / 'App'}", "-c", source / "Sound/NoriAudio.m", "-o", audio)

        app = work / "Payload/nori.app"
        extension = app / "PlugIns/noriWidgets.appex"
        extension.mkdir(parents=True)
        runtime = apple.runtime(TARGET, sdk, work)
        # Match iphone/project.yml. Hide Rust's internal names while keeping the C entry points.
        link(sdk, app / "nori", code, audio, library, runtime, "-lc++", "-Wl,-x,-unexported_symbol,__R*",
             *(part for name in FRAMEWORKS for part in ("-framework", name)))
        link(sdk, extension / "noriWidgets", widgets, runtime, "-fapplication-extension", "-Wl,-e,_NSExtensionMain",
             "-Wl,-rpath,@executable_path/../../Frameworks")

        compiled = source / "Compiled"
        for name in ("Assets.car", "AppIcon60x60@2x.png", "AppIcon76x76@2x~ipad.png"):
            shutil.copy2(compiled / name, app)
        shutil.copytree(root / "android/app/src/main/assets/licences", app / "licences")
        (app / "PkgInfo").write_text("APPL????")
        for bundle, kind, only in ((app, "app", None), (extension, "widgets", "Localizable")):
            resources(root, bundle, only)
            shutil.copytree(compiled / kind / "Metadata.appintents", bundle / "Metadata.appintents")
        info(root, "App", app, "dev.nori.music.iphone", "nori", version, number, libraries, sdk)
        info(root, "Widgets", extension, "dev.nori.music.iphone.widgets", "noriWidgets", version, number, libraries, sdk)
        # AltStore reads the entitlements before it signs with the listener's own account.
        apple.sign(extension, source / "Widgets/widgets.entitlements")
        apple.sign(app, source / "App/nori.entitlements")

        output.mkdir(parents=True, exist_ok=True)
        ipa = output / f"nori-iphone-{version}.ipa"
        ipa.unlink(missing_ok=True)
        run("zip", "-qry", ipa, "Payload", cwd=work)
    print(ipa)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", type=Path, default=ROOT)
    parser.add_argument("--output", type=Path, default=ROOT / "build/iphone")
    parser.add_argument("--version")
    parser.add_argument("--build", default="1")
    parser.add_argument("--stamp", action="store_true", help="only record the asset catalog iphone/Compiled is made from")
    parser.add_argument("--profile", default="dist")
    parser.add_argument("--library", type=Path, help="link this libnori_ios.a instead of building one")
    parser.add_argument("--swift-only", type=Path, help="only compile Swift/ObjC objects into this directory")
    parser.add_argument("--objects", type=Path, help="link precompiled Swift/ObjC objects from this directory")
    args = parser.parse_args()
    if args.stamp:
        (ROOT / "iphone/Compiled/catalog.sha256").write_text(catalog(ROOT))
        raise SystemExit
    if args.swift_only:
        compile_swift_objects(args.workspace, Path(os.environ["NORI_IPHONE_SDK"]), args.swift_only)
        raise SystemExit
    if not args.version:
        parser.error("--version is needed")
    build(args.workspace, args.output.resolve(), args.version, args.build, args.profile, args.library, args.objects)
