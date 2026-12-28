#!/usr/bin/env python3
"""Maintain and validate nori's Nix flake source pins (packaging/nix/sources.json).

  tools/nix.py --check    compare the pins with Cargo.lock and the Flatpak manifest
  tools/nix.py --update   refresh source hashes and Darwin Skia binary hashes
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import io
import json
import os
import re
import stat
import struct
import sys
import tarfile
import tempfile
import tomllib
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import urlsplit

import flatpak

APP_ID = "com.norifm.nori"
ROOT = Path(__file__).resolve().parent.parent
LOCKFILE = ROOT / "Cargo.lock"
SOURCES = ROOT / "packaging/nix/sources.json"
COMMON_NIX = ROOT / "packaging/nix/common.nix"
DESKTOP_NIX = ROOT / "packaging/nix/desktop.nix"

DARWIN_TARGETS = {
    "x86_64-darwin": ("x86_64-apple-darwin", "ganesh-gl-jpegd-jpege-metal-pdf"),
    "aarch64-darwin": ("aarch64-apple-darwin", "ganesh-gl-jpegd-jpege-metal-pdf"),
}


def hex_to_sri(digest_hex: str) -> str:
    return "sha256-" + base64.b64encode(bytes.fromhex(digest_hex)).decode("ascii")


def sri_to_hex(sri: str) -> str:
    if not sri.startswith("sha256-"):
        raise ValueError(f"expected sha256 SRI hash, got {sri!r}")
    raw = base64.b64decode(sri.removeprefix("sha256-"))
    if len(raw) != 32:
        raise ValueError(f"invalid sha256 SRI length: {sri!r}")
    return raw.hex()


def _nar_str(digest: hashlib._Hash, data: bytes) -> None:
    digest.update(struct.pack("<Q", len(data)))
    digest.update(data)
    rem = len(data) % 8
    if rem:
        digest.update(b"\x00" * (8 - rem))


def _nar_node(digest: hashlib._Hash, path: Path) -> None:
    _nar_str(digest, b"(")
    st = os.lstat(path)
    if stat.S_ISLNK(st.st_mode):
        _nar_str(digest, b"type")
        _nar_str(digest, b"symlink")
        _nar_str(digest, b"target")
        _nar_str(digest, os.fsencode(os.readlink(path)))
    elif stat.S_ISDIR(st.st_mode):
        _nar_str(digest, b"type")
        _nar_str(digest, b"directory")
        for name in sorted(os.listdir(os.fsencode(path))):
            if name == b".git":
                continue
            _nar_str(digest, b"entry")
            _nar_str(digest, b"(")
            _nar_str(digest, b"name")
            _nar_str(digest, name)
            _nar_str(digest, b"node")
            _nar_node(digest, Path(os.fsdecode(os.path.join(os.fsencode(path), name))))
            _nar_str(digest, b")")
    elif stat.S_ISREG(st.st_mode):
        _nar_str(digest, b"type")
        _nar_str(digest, b"regular")
        if st.st_mode & 0o111:
            _nar_str(digest, b"executable")
            _nar_str(digest, b"")
        _nar_str(digest, b"contents")
        _nar_str(digest, path.read_bytes())
    else:
        raise ValueError(f"unsupported file type in NAR: {path}")
    _nar_str(digest, b")")


def nar_sri_hash(root: Path) -> str:
    """Computes the Nix NAR SHA-256 SRI hash of `root` (excluding `.git`)."""
    digest = hashlib.sha256()
    _nar_str(digest, b"nix-archive-1")
    _nar_node(digest, root)
    return "sha256-" + base64.b64encode(digest.digest()).decode("ascii")


def lock_git_repos(lockfile: Path) -> dict[str, tuple[str, list[str]]]:
    """Maps git commit rev -> (repo_url, sorted [name-version, ...]) from Cargo.lock."""
    lock = tomllib.loads(lockfile.read_text(encoding="utf-8"))
    by_rev: dict[str, tuple[str, list[str]]] = {}
    for pkg in lock.get("package", []):
        src = pkg.get("source", "")
        if not src.startswith("git+"):
            continue
        parsed = urlsplit(src.removeprefix("git+"))
        rev = parsed.fragment
        if not rev:
            raise ValueError(f"git source has no commit fragment: {src}")
        repo_url = f"{parsed.scheme}://{parsed.netloc}{parsed.path}".removesuffix(".git")
        ident = f"{pkg['name']}-{pkg['version']}"
        by_rev.setdefault(rev, (repo_url, []))[1].append(ident)
    return {rev: (url, sorted(set(idents))) for rev, (url, idents) in by_rev.items()}


def lock_skia(lockfile: Path) -> dict:
    lock = tomllib.loads(lockfile.read_text(encoding="utf-8"))
    for pkg in lock.get("package", []):
        if pkg.get("name") == "skia-bindings":
            return pkg
    raise ValueError("skia-bindings not found in Cargo.lock")


def skia_sources(lockfile: Path) -> dict[str, dict[str, str]]:
    """Use the GitHub origins of the Flatpak manifest's pinned Git checkouts."""
    manifest = flatpak.MANIFEST.read_text(encoding="utf-8")
    flatpak.check_skia_tag(manifest, lockfile)
    sources = {}
    for owner, repo, rev, dest in re.findall(
        r" +url: https://(?:\S+\.googlesource\.com/external/)?github\.com/([^/\s]+)/(\S+)\n(?: +tag: \S+\n)?"
        r" +commit: ([a-f0-9]{40})\n +dest: (skia(?:/third_party/externals/\S+)?)\n",
        manifest,
    ):
        sources[Path(dest).name] = {"owner": owner, "repo": repo.removesuffix(".git"), "rev": rev}
    for name in ("skia", "vulkanmemoryallocator", "wuffs"):
        if name not in sources:
            raise ValueError(f"missing {name} commit in the Flatpak manifest")
    return sources


def check_sources(lockfile: Path, sources_path: Path) -> list[str]:
    """Returns a list of mismatch descriptions; empty means everything is in sync."""
    errors: list[str] = []
    data = json.loads(sources_path.read_text(encoding="utf-8"))

    # 1. Cargo.lock git dependencies match cargoGit entries.
    git_repos = lock_git_repos(lockfile)
    cargo_git = data.get("cargoGit", {})
    covered_revs: set[str] = set()
    for ident, entry in cargo_git.items():
        rev = entry.get("rev", "")
        sri = entry.get("hash", "")
        try:
            sri_to_hex(sri)
        except ValueError as err:
            errors.append(f"cargoGit.{ident}: {err}")
        if rev not in git_repos:
            errors.append(f"cargoGit.{ident} pins rev {rev} which is not in Cargo.lock")
            continue
        if ident not in git_repos[rev][1]:
            errors.append(f"cargoGit.{ident} is not a crate at rev {rev} in Cargo.lock")
            continue
        covered_revs.add(rev)
    for rev, (url, idents) in sorted(git_repos.items()):
        if rev not in covered_revs:
            errors.append(f"Cargo.lock git repo {url}@{rev} ({idents[0]}) missing from cargoGit")

    # 2. Linux builds from the same sources as Flatpak. Only Darwin downloads binaries.
    skia = data.get("skia", {})
    crate = lock_skia(lockfile)
    if skia.get("version") != crate["version"]:
        errors.append(f"skia.version is {skia.get('version')!r}, Cargo.lock has {crate['version']!r}")
    if skia.get("crateHash") != hex_to_sri(crate["checksum"]):
        errors.append("skia.crateHash differs from Cargo.lock")
    try:
        sri_to_hex(skia.get("cargoHash", ""))
    except ValueError as err:
        errors.append(f"skia.cargoHash: {err}")
    try:
        expected = skia_sources(lockfile)
    except ValueError as err:
        errors.append(str(err))
    else:
        for name, source in expected.items():
            entry = skia.get("sources", {}).get(name, {})
            if any(entry.get(key) != value for key, value in source.items()):
                errors.append(f"skia.sources.{name} differs from the Flatpak manifest")
            try:
                sri_to_hex(entry.get("hash", ""))
            except ValueError as err:
                errors.append(f"skia.sources.{name}: {err}")
    binaries = skia.get("darwinBinaries", {})
    if binaries.keys() - DARWIN_TARGETS.keys():
        errors.append("unexpected Skia binary target in skia.darwinBinaries")
    for system, (triple, features) in DARWIN_TARGETS.items():
        entry = binaries.get(system)
        if not entry:
            errors.append(f"skia.darwinBinaries.{system} missing")
            continue
        key = entry.get("key", "")
        if not key.endswith(f"-{triple}-{features}"):
            errors.append(f"skia.darwinBinaries.{system}.key {key!r} does not end with -{triple}-{features}")
        try:
            sri_to_hex(entry.get("hash", ""))
        except ValueError as err:
            errors.append(f"skia.darwinBinaries.{system}: {err}")

    return errors


def check_nix_files(root: Path) -> list[str]:
    errors: list[str] = []
    common_text = (root / "packaging/nix/common.nix").read_text(encoding="utf-8")
    for rel in re.findall(r"\.\./\.\./([A-Za-z0-9._/-]+)", common_text):
        if not (root / rel).exists():
            errors.append(f"packaging/nix/common.nix references missing path: {rel}")
    desktop_text = (root / "packaging/nix/desktop.nix").read_text(encoding="utf-8")
    for suffix in ("desktop", "metainfo.xml", "png"):
        expected = f"packaging/linux/{APP_ID}.{suffix}"
        if expected not in desktop_text:
            errors.append(f"packaging/nix/desktop.nix missing {expected}")
    return errors


def _fetch_json(url: str) -> dict:
    req = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json", "User-Agent": "nori-nix-tool"})
    with urllib.request.urlopen(req) as resp:
        return json.loads(resp.read().decode("utf-8"))


def _github_archive_nar_sri(repo_url: str, rev: str) -> str:
    url = f"{repo_url.rstrip('/')}/archive/{rev}.tar.gz"
    with urllib.request.urlopen(url) as resp:
        payload = resp.read()
    with tempfile.TemporaryDirectory(prefix="nori-nix-nar-") as tmp:
        with tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz") as tf:
            tf.extractall(tmp, filter="tar")
        extracted = next(Path(tmp).iterdir())
        return nar_sri_hash(extracted)


def _download_crate(crate: dict) -> bytes:
    url = f"https://static.crates.io/crates/{crate['name']}/{crate['version']}/download"
    with urllib.request.urlopen(url) as resp:
        data = resp.read()
    if hashlib.sha256(data).hexdigest() != crate["checksum"]:
        raise ValueError(f"checksum mismatch for {url}")
    return data


def skia_cargo_hash(crate: dict) -> str:
    """Hash fetchCargoVendor's staging tree for skia-bindings' own crates.io-only lockfile."""
    with tarfile.open(fileobj=io.BytesIO(_download_crate(crate)), mode="r:gz") as archive:
        lock = archive.extractfile(f"skia-bindings-{crate['version']}/Cargo.lock").read()
    with tempfile.TemporaryDirectory(prefix="nori-nix-skia-") as tmp:
        root = Path(tmp)
        (root / "Cargo.lock").write_bytes(lock)
        (root / "tarballs").mkdir()

        def vendor(pkg: dict) -> None:
            if "source" not in pkg:
                return
            if pkg["source"] != flatpak.CRATES_IO:
                raise ValueError(f"unexpected skia-bindings dependency source: {pkg['source']}")
            path = root / "tarballs" / f"{pkg['name']}-{pkg['version']}.tar.gz"
            path.write_bytes(_download_crate(pkg))

        with ThreadPoolExecutor(max_workers=5) as pool:
            list(pool.map(vendor, tomllib.loads(lock.decode())["package"]))
        return nar_sri_hash(root)


def update_sources(lockfile: Path, sources_path: Path) -> dict:
    existing = json.loads(sources_path.read_text(encoding="utf-8")) if sources_path.exists() else {}
    old_git_by_rev = {
        entry["rev"]: (ident, entry["hash"])
        for ident, entry in existing.get("cargoGit", {}).items()
        if "rev" in entry and "hash" in entry
    }

    cargo_git: dict[str, dict[str, str]] = {}
    for rev, (repo_url, idents) in sorted(lock_git_repos(lockfile).items()):
        if rev in old_git_by_rev and old_git_by_rev[rev][0] in idents:
            ident, sri = old_git_by_rev[rev]
        else:
            ident = idents[0]
            sri = _github_archive_nar_sri(repo_url, rev)
        cargo_git[ident] = {"rev": rev, "hash": sri}

    crate = lock_skia(lockfile)
    skia_version = crate["version"]
    sources = skia_sources(lockfile)
    for source in sources.values():
        url = f"https://github.com/{source['owner']}/{source['repo']}"
        source["hash"] = _github_archive_nar_sri(url, source["rev"])

    release = _fetch_json(f"https://api.github.com/repos/rust-skia/skia-binaries/releases/tags/{skia_version}")
    assets = release.get("assets", [])
    skia_binaries: dict[str, dict[str, str]] = {}
    for system, (triple, features) in DARWIN_TARGETS.items():
        suffix = f"-{triple}-{features}.tar.gz"
        matches = [a for a in assets if a["name"].startswith("skia-binaries-") and a["name"].endswith(suffix)]
        if len(matches) != 1:
            raise RuntimeError(f"expected 1 skia-binaries asset ending with {suffix} in {skia_version}, found {len(matches)}")
        asset = matches[0]
        key = asset["name"].removeprefix("skia-binaries-").removesuffix(".tar.gz")
        digest = asset.get("digest", "")
        if digest.startswith("sha256:"):
            sri = hex_to_sri(digest.removeprefix("sha256:"))
        else:
            with urllib.request.urlopen(asset["browser_download_url"]) as resp:
                sri = hex_to_sri(hashlib.sha256(resp.read()).hexdigest())
        skia_binaries[system] = {"key": key, "hash": sri}

    updated = {
        "cargoGit": cargo_git,
        "skia": {
            "version": skia_version,
            "crateHash": hex_to_sri(crate["checksum"]),
            "cargoHash": skia_cargo_hash(crate),
            "sources": sources,
            "darwinBinaries": skia_binaries,
        },
    }
    sources_path.write_text(json.dumps(updated, indent=2) + "\n", encoding="utf-8")
    return updated


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="verify packaging/nix/sources.json and Nix file references")
    parser.add_argument("--update", action="store_true", help="refresh packaging/nix/sources.json from Cargo.lock and GitHub")
    args = parser.parse_args()
    if not (args.check or args.update):
        parser.error("choose --check or --update")
    if args.update:
        update_sources(LOCKFILE, SOURCES)
        print(f"updated {SOURCES.relative_to(ROOT)}")
    if args.check:
        errors = check_sources(LOCKFILE, SOURCES) + check_nix_files(ROOT)
        if errors:
            for err in errors:
                print(f"error: {err}", file=sys.stderr)
            return 1
        print("nix sources and packaging metadata are in sync")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
