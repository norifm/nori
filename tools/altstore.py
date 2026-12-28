#!/usr/bin/env python3
"""Write the AltStore source for a built nori .ipa.

  tools/altstore.py build/iphone/nori-iphone-1.4.0.ipa build/iphone/altstore.json
  tools/altstore.py NEW.ipa OUT.json --previous OLD.json   # keep the versions already in OLD.json

AltStore refuses an app whose permissions differ from its source's, so everything about the app is read
from the .ipa itself: its Info.plist, its extensions' and the entitlements signed into them.
"""

from __future__ import annotations

import argparse
import datetime
import json
import plistlib
import struct
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPO = "https://github.com/norifm/nori"
RAW = "https://raw.githubusercontent.com/norifm/nori/master"
STORE = ROOT / "fastlane/metadata/android/en-US"
# Every app has these, and AltStore names them itself.
OWN_ENTITLEMENTS = {"application-identifier", "com.apple.developer.team-identifier", "get-task-allow", "keychain-access-groups"}


def bundles(app: Path) -> list[Path]:
    """The app and every extension in it."""
    return [app, *sorted((app / "PlugIns").glob("*.appex"))]


def info(bundle: Path) -> dict:
    return plistlib.loads((bundle / "Info.plist").read_bytes())


def entitlements(bundle: Path) -> dict:
    """What the bundle's signature grants it."""
    data = (bundle / info(bundle)["CFBundleExecutable"]).read_bytes()
    magic, _, _, _, commands = struct.unpack_from("<5I", data)
    if magic != 0xFEEDFACF:
        raise ValueError(f"{bundle.name}: not a 64-bit Mach-O executable")
    at = 32
    for _ in range(commands):
        command, size = struct.unpack_from("<2I", data, at)
        if command == 0x1D:  # LC_CODE_SIGNATURE: a list of blobs, one of them the entitlements
            start = struct.unpack_from("<I", data, at + 8)[0]
            for index in range(struct.unpack_from(">I", data, start + 8)[0]):
                blob = start + struct.unpack_from(">I", data, start + 16 + index * 8)[0]
                kind, length = struct.unpack_from(">2I", data, blob)
                if kind == 0xFADE7171:
                    return plistlib.loads(data[blob + 8:blob + length])
            return {}
        at += size
    raise ValueError(f"{bundle.name}: not signed")


def permissions(infos: list[dict], granted: list[dict]) -> dict:
    """The source's `appPermissions`: every entitlement by name, and every reason the system shows."""
    names = {name for e in granted for name in e} - OWN_ENTITLEMENTS
    privacy = {k: v for i in infos for k, v in i.items() if k.startswith("NS") and k.endswith("UsageDescription")}
    return {"entitlements": sorted(names), "privacy": dict(sorted(privacy.items()))}


def version(app: dict, size: int, notes: str, date: str) -> dict:
    number = app["CFBundleShortVersionString"]
    return {
        "version": number,
        "buildVersion": app["CFBundleVersion"],
        "date": date,
        "localizedDescription": notes,
        "downloadURL": f"{REPO}/releases/download/v{number}/nori-iphone-{number}.ipa",
        "size": size,
        "minOSVersion": app["MinimumOSVersion"],
    }


def source(app: dict, asks: dict, new: dict, previous: dict | None) -> dict:
    """The source with `new` first, over the versions `previous` had."""
    older = previous["apps"][0]["versions"] if previous else []
    versions = [new, *(v for v in older if (v["version"], v["buildVersion"]) != (new["version"], new["buildVersion"]))]
    return {
        "name": "nori",
        "identifier": "com.norifm.nori.altstore",
        "subtitle": (STORE / "short_description.txt").read_text().strip(),
        "website": "https://nori.fm",
        "iconURL": f"{RAW}/iphone/App/Assets.xcassets/AppIcon.appiconset/icon.png",
        "tintColor": "#B64D1D",
        "apps": [
            {
                "name": "nori",
                "bundleIdentifier": app["CFBundleIdentifier"],
                "developerName": "nori",
                "subtitle": (STORE / "short_description.txt").read_text().strip(),
                "localizedDescription": DESCRIPTION,
                "iconURL": f"{RAW}/iphone/App/Assets.xcassets/AppIcon.appiconset/icon.png",
                "tintColor": "#B64D1D",
                "category": "entertainment",
                "versions": versions,
                "appPermissions": asks,
            }
        ],
        "news": [],
    }


DESCRIPTION = """nori is a music player for the music you keep on your own server. It plays from Navidrome, any Subsonic or OpenSubsonic server and octo-fiesta. With plugins, it also plays YouTube Music and SoundCloud, with no server.

• Gapless albums, AutoMix transitions on the beat, an equalizer with AutoEQ curves and a sound profile for each output
• Lyrics from your server and online services, word by word where a service has that
• Remote control between your devices, and jams that guests join with a link or a QR code
• Downloads that play offline, widgets and a Live Activity
• No account and no analytics

An app signed with a free Apple ID opens for 7 days. AltStore refreshes it, and nori tells you before the time is up."""


def notes(number: str) -> str:
    """The version's highlights from CHANGELOG.md, as plain text; a plain line for one not in it yet."""
    section = (ROOT / "CHANGELOG.md").read_text().split(f"\n## [{number}]", 1)
    if len(section) < 2:
        return f"nori {number}"
    lines = section[1].split("\n## [", 1)[0].split("### Highlights", 1)[-1].split("\n### ", 1)[0].splitlines()
    said = [line[2:].replace("**", "") for line in lines if line.startswith("- ")]
    return "\n".join(f"• {line}" for line in said) or f"nori {number}"


def read(ipa: Path) -> tuple[dict, dict]:
    """The app's Info.plist and what it asks for."""
    with tempfile.TemporaryDirectory() as out:
        with zipfile.ZipFile(ipa) as z:
            z.extractall(out)
        app = next((Path(out) / "Payload").glob("*.app"))
        parts = bundles(app)
        infos = [info(b) for b in parts]
        return infos[0], permissions(infos, [entitlements(b) for b in parts])


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("ipa", type=Path)
    ap.add_argument("out", type=Path)
    ap.add_argument("--previous", type=Path, help="the source to keep older versions from")
    ap.add_argument("--date", default=datetime.date.today().isoformat())
    args = ap.parse_args()
    if not args.ipa.is_file():
        print(f"altstore: no {args.ipa}; run tools/iphone.sh ipa first", file=sys.stderr)
        return 1
    app, asks = read(args.ipa)
    new = version(app, args.ipa.stat().st_size, notes(app["CFBundleShortVersionString"]), args.date)
    previous = json.loads(args.previous.read_text()) if args.previous else None
    args.out.write_text(json.dumps(source(app, asks, new, previous), indent=2, ensure_ascii=False) + "\n")
    print(args.out)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
