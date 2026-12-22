#!/usr/bin/env python3
"""F-Droid's release notes, made from CHANGELOG.md, and the recipe to submit there.

    python3 tools/fdroid.py --sync-changelogs    # write fastlane/.../changelogs/<versionCode>.txt
    python3 tools/fdroid.py --check-changelogs   # fail when they differ from CHANGELOG.md
    python3 tools/fdroid.py --recipe v1.4.0       # print the recipe that builds that release

F-Droid builds one APK per ABI, each with its own versionCode (android/app/build.gradle.kts), and shows
the notes named after an APK's versionCode, so each release gets one file per ABI.
"""

from __future__ import annotations

import argparse
import re
import subprocess
from pathlib import Path

import flatpak

ROOT = Path(__file__).resolve().parent.parent
CHANGELOG = ROOT / "CHANGELOG.md"
CHANGELOGS = ROOT / "fastlane/metadata/android/en-US/changelogs"
RECIPE = ROOT / "packaging/fdroid/com.norifm.nori.yml"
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


def recipe(text: str, version: str, commit: str) -> str:
    """The recipe `text` building release `version` at `commit`, without this repository's comments."""
    code = version_code(version)
    text = "".join(line for line in text.splitlines(keepends=True) if not line.startswith("#"))
    for pattern, value, count in (
        (r"(?<=versionName: )\S+", version, len(ABI_PLACES)),
        (r"(?<=versionCode: )\d+(?=\d\n)", str(code), len(ABI_PLACES)),
        (r"(?<=commit: )\S+", commit, len(ABI_PLACES)),
        (r"(?<=CurrentVersion: )\S+", version, 1),
        (r"(?<=CurrentVersionCode: )\d+(?=\d\n)", str(code), 1),
    ):
        text, n = re.subn(pattern, value, text)
        if n != count:
            raise RuntimeError(f"{RECIPE}: {pattern} matches {n} times, not {count}")
    return text


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--sync-changelogs", action="store_true")
    parser.add_argument("--check-changelogs", action="store_true")
    parser.add_argument("--recipe", metavar="TAG")
    args = parser.parse_args()
    if args.sync_changelogs:
        sync(CHANGELOG, CHANGELOGS)
        print(f"Synced {CHANGELOGS}")
    elif args.check_changelogs:
        if not sync(CHANGELOG, CHANGELOGS, check=True):
            raise SystemExit(f"{CHANGELOGS} is out of date; run: python3 tools/fdroid.py --sync-changelogs")
        print(f"{CHANGELOGS} matches {CHANGELOG}")
    elif args.recipe:
        commit = subprocess.check_output(["git", "rev-parse", f"{args.recipe}^{{commit}}"], cwd=ROOT, text=True).strip()
        print(recipe(RECIPE.read_text(encoding="utf-8"), args.recipe.removeprefix("v"), commit), end="")
    else:
        parser.error("nothing to do")


if __name__ == "__main__":
    main()
