#!/usr/bin/env python3
"""Generate the version files for the guided preview and the release bot."""
import argparse
import base64
import json
import os
from pathlib import Path
import re
import subprocess

import changelog
import flatpak


def version_key(version):
    match = re.fullmatch(r"(\d+)\.(\d+)\.(\d+)(?:-beta\.([1-9]\d?))?", version)
    if not match or match[4] == "99":
        raise ValueError(f"invalid release version: {version}")
    return tuple(map(int, match.groups("99")))


def prepare(version, notes):
    gradle = Path("android/app/build.gradle.kts").read_text()
    current = re.search(r'versionName = "([^"]+)"', gradle)[1]
    if version_key(version) <= version_key(current):
        raise ValueError(f"{version} must be newer than {current}")
    if subprocess.check_output(["git", "tag", "--list", f"v{version}"]):
        raise ValueError(f"v{version} is already tagged")
    if subprocess.check_output(["git", "status", "--porcelain"]):
        raise ValueError("release preparation needs a clean checkout")
    subprocess.run(["tools/bump-version.sh", version], check=True)
    if "-beta." not in version:
        if notes and re.search(r"^## ", notes, re.M):
            raise ValueError("use ### headings inside the release notes")
        if changelog.notes(current) and not subprocess.check_output(["git", "tag", "--list", f"v{current}"]):
            changelog.retitle(current, version)
        else:
            log = changelog.render(changelog.last_tag())
            highlights = Path(os.environ.get("NORI_HIGHLIGHTS", ""))
            if not notes and highlights.is_file() and (summary := highlights.read_text().strip()):
                log = f"### Highlights\n\n{summary}\n\n{log}"
            changelog.write_unreleased(log)
            changelog.release(version)
        if notes:
            sections = changelog.split_sections(changelog.read_changelog())
            changelog.write_dated("".join(
                h + ("\n" + notes.strip("\n") + "\n\n" if h.startswith(f"## [{version}]") else body)
                for h, body in sections
            ))
        flatpak.stamp_release(flatpak.MANIFEST, flatpak.METAINFO, f"v{version}")
        subprocess.run(["python3", "tools/flatpak.py", "--generate-sources"], check=True)
        subprocess.run(["python3", "tools/nix.py", "--check"], check=True)
    subprocess.run(["tools/release.sh", "--check-notes"], check=True)


def file_changes():
    # The app can bypass the PR rule. Only send the release files to its job.
    subprocess.run(["git", "add", "-A", "--", "fastlane/metadata/android/en-US/changelogs"], check=True)
    paths = subprocess.check_output(["git", "diff", "--no-renames", "--name-only", "-z", "HEAD"]).decode()
    additions, deletions = [], []
    for path in paths.rstrip("\0").split("\0"):
        if path not in {
            "Cargo.toml", "Cargo.lock", "crates/plugins/fixture/Cargo.lock", "android/app/build.gradle.kts",
            "CHANGELOG.md", "packaging/linux/com.norifm.nori.metainfo.xml",
            "packaging/flatpak/com.norifm.nori.yml", "packaging/flatpak/cargo-sources.json",
        } and not re.fullmatch(r"crates/[\w-]+/BUILD\.bazel|fastlane/metadata/android/en-US/changelogs/\d+\.txt", path):
            raise ValueError(f"unexpected release change: {path}")
        file = Path(path)
        if file.is_symlink():
            raise ValueError(f"unexpected symlink: {path}")
        if file.is_file():
            additions.append({"path": path, "contents": base64.b64encode(file.read_bytes()).decode()})
        elif path.startswith("fastlane/"):
            deletions.append({"path": path})
        else:
            raise ValueError(f"missing release file: {path}")
    return {"additions": additions, "deletions": deletions}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    prepare(args.version, os.environ.get("NORI_RELEASE_NOTES", ""))
    if args.output:
        args.output.write_text(json.dumps(file_changes()))
