#!/usr/bin/env python3
"""F-Droid's release notes, made from CHANGELOG.md.

    python3 tools/fdroid.py --sync-changelogs    # write fastlane/.../changelogs/<versionCode>.txt
    python3 tools/fdroid.py --check-changelogs   # fail when they differ from CHANGELOG.md

F-Droid builds one APK per ABI, each with its own versionCode (android/app/build.gradle.kts), and shows
the notes named after an APK's versionCode, so each release gets one file per ABI.
"""

from __future__ import annotations

import argparse
import re
from pathlib import Path

import flatpak

ROOT = Path(__file__).resolve().parent.parent
CHANGELOG = ROOT / "CHANGELOG.md"
CHANGELOGS = ROOT / "fastlane/metadata/android/en-US/changelogs"
# The ABIs' places in the versionCode, as android/app/build.gradle.kts adds them.
ABI_PLACES = (1, 2, 3)
# F-Droid keeps the last few versions; older notes would only be dead files.
RELEASES = 3
# The limit F-Droid and fastlane put on one version's notes, counted here in bytes to be safe.
MAX_BYTES = 500
ISSUE = re.compile(r"\s*\((?:fixes )?#\d+\)")


def version_code(version: str) -> int:
    """The release's versionCode, as tools/bump-version.sh writes it."""
    major, minor, patch = (int(n) for n in version.split("."))
    return major * 1000000 + minor * 10000 + patch * 100 + 99


def notes(items: list[str]) -> str:
    """The items, one per line, as many as fit in F-Droid's limit."""
    lines: list[str] = []
    for item in items:
        line = "- " + ISSUE.sub("", item)
        if len("\n".join([*lines, line]).encode()) + 1 > MAX_BYTES:
            break
        lines.append(line)
    return "\n".join(lines) + "\n"


def expected(changelog: Path) -> dict[str, str]:
    files = {}
    for version, _date, items in flatpak.parse_changelog(changelog, limit=RELEASES):
        text = notes(items)
        for place in ABI_PLACES:
            files[f"{version_code(version) * 10 + place}.txt"] = text
    return files


def sync(changelog: Path, directory: Path, *, check: bool = False) -> bool:
    """Write the notes; with `check`, only report whether they already match."""
    want = expected(changelog)
    have = {f.name: f.read_text(encoding="utf-8") for f in directory.glob("*.txt")} if directory.exists() else {}
    if want == have:
        return True
    if check:
        return False
    directory.mkdir(parents=True, exist_ok=True)
    for name in have.keys() - want.keys():
        (directory / name).unlink()
    for name, text in want.items():
        (directory / name).write_text(text, encoding="utf-8")
    return True


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--sync-changelogs", action="store_true")
    parser.add_argument("--check-changelogs", action="store_true")
    args = parser.parse_args()
    if args.sync_changelogs:
        sync(CHANGELOG, CHANGELOGS)
        print(f"Synced {CHANGELOGS}")
    elif args.check_changelogs:
        if not sync(CHANGELOG, CHANGELOGS, check=True):
            raise SystemExit(f"{CHANGELOGS} is out of date; run: python3 tools/fdroid.py --sync-changelogs")
        print(f"{CHANGELOGS} matches {CHANGELOG}")
    else:
        parser.error("nothing to do")


if __name__ == "__main__":
    main()
