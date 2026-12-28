"""Swift for Apple's systems on Linux, in the image of Dockerfile.macos."""
import json
import os
import subprocess
from pathlib import Path

# What `swiftc -const-gather-protocols-file` looks for: the types Shortcuts and widget buttons run.
INTENT_PROTOCOLS = ("AppIntent", "AppEnum", "AppEntity", "TransientAppEntity", "WidgetConfigurationIntent",
                    "AppShortcutsProvider", "AudioPlaybackIntent", "OpenIntent", "ForegroundContinuableIntent",
                    "ControlConfigurationIntent")


def swiftc():
    """The Linux compiler as Xcode's. Overlays between two frameworks (SwiftUI's PhotosPicker) are on in Xcode."""
    return ["swiftc", "-resource-dir", os.environ["NORI_SWIFT_RESOURCES"], "-use-ld=lld",
            "-Xfrontend", "-enable-cross-import-overlays"]


def runtime(target, sdk, work):
    """A library with what Apple's compiler runtime adds; the linker takes from it only what is missing."""
    built, library = Path(work) / "availability.o", Path(work) / "libavailability.a"
    subprocess.run(["clang", "-target", target, "-isysroot", str(sdk), "-Os", "-c",
                    str(Path(__file__).with_name("availability.c")), "-o", str(built)], check=True)
    subprocess.run(["llvm-ar", "rcs", str(library), str(built)], check=True)
    return library


def sign(path, entitlements=None):
    """Ad hoc, as `codesign --sign -`. Bundles inside must be signed first."""
    extra = ["--entitlements-xml-file", str(entitlements)] if entitlements else []
    subprocess.run(["rcodesign", "sign", *(["--shallow"] if Path(path).is_dir() else []), *extra, str(path)], check=True)


def check_intents(values, metadata):
    """Only Xcode writes Metadata.appintents, so it is committed. `values`, which Swift read from the code now,
    must still name the same intents, parameters, titles, entities and enum cases."""
    data = json.loads((Path(metadata) / "extract.actionsdata").read_text())
    known = {**{a["fullyQualifiedTypeName"]: a for a in data["actions"].values()},
             **{e["fullyQualifiedTypeName"]: e for e in data["entities"].values()},
             **{e["fullyQualifiedTypeName"]: e for e in data["enums"]}}
    wrong, found = [], set()
    for kind in json.loads(Path(values).read_text()):
        protocols = {name.rsplit(".", 1)[1] for name in kind["conformances"]}
        name = kind["typeName"]
        if not protocols & {"AppIntent", "AppEntity", "AppEnum"}:
            continue
        found.add(name)
        if name not in known:
            wrong.append(f"{name} is missing")
            continue
        if "AppIntent" in protocols:
            literal = {p["label"]: p.get("value") for p in kind["properties"] if p.get("valueKind") == "RawLiteral"}
            if isinstance(literal.get("title"), str) and literal["title"] != known[name]["title"]["key"]:
                wrong.append(f"{name} is titled {literal['title']!r} now")
            parameters = {p["label"][1:] for p in kind["properties"] if p["label"].startswith("$")}
            if parameters != {p["name"] for p in known[name]["parameters"]}:
                wrong.append(f"{name} takes {sorted(parameters)} now")
    wrong += [f"{name} is gone" for name in sorted(known.keys() - found)]
    if wrong:
        raise SystemExit(f"{metadata} is out of date; make it again on a Mac (docs/developers/building.md, Mac builds):\n  "
                         + "\n  ".join(wrong))
