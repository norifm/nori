#!/usr/bin/env python3
"""Maintain and validate nori's Flathub Flatpak manifest, offline Cargo sources, and AppStream metainfo.

  tools/flatpak.py --generate-sources       write packaging/flatpak/cargo-sources.json from Cargo.lock
  tools/flatpak.py --check-sources          fail if cargo-sources.json is out of sync with Cargo.lock
  tools/flatpak.py --sync-metainfo          update <releases> in com.norifm.nori.metainfo.xml from CHANGELOG.md
  tools/flatpak.py --check-metainfo         fail if metainfo.xml <releases> differs from CHANGELOG.md
  tools/flatpak.py --release-tag v1.2.2    set the source and screenshot tags before merging
  tools/flatpak.py --stamp v1.2.2 <commit>  point the manifest and screenshot URLs at a release tag
  tools/flatpak.py --local-manifest OUT     write a manifest that builds this checkout instead of the release tag
  tools/flatpak.py --vendor-git GIT VENDOR LOCK  link git workspace crates into cargo/vendor during offline builds
  tools/flatpak.py --lint                   validate the desktop file, metainfo, sources, and Flatpak manifest
"""
from __future__ import annotations

import argparse
import html
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

APP_ID = "com.norifm.nori"
ROOT = Path(__file__).resolve().parent.parent
DESKTOP = ROOT / "packaging/linux" / f"{APP_ID}.desktop"
METAINFO = ROOT / "packaging/linux" / f"{APP_ID}.metainfo.xml"
MANIFEST = ROOT / "packaging/flatpak" / f"{APP_ID}.yml"
CARGO_SOURCES = ROOT / "packaging/flatpak/cargo-sources.json"
CHANGELOG = ROOT / "CHANGELOG.md"
LOCKFILE = ROOT / "Cargo.lock"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
LINT_IMAGE = "ghcr.io/flathub/flatpak-builder-lint:latest"
MAX_RELEASES = 10
MAX_RELEASE_ITEMS = 8


def parse_git_source(source: str) -> tuple[str, str, dict[str, str]]:
    """Parses a Cargo.lock `git+...` source into (repo_url, commit, selector)."""
    raw = source.removeprefix("git+")
    parsed = urlsplit(raw)
    commit = parsed.fragment
    if not commit:
        raise ValueError(f"git source has no commit fragment: {source}")
    repo_url = f"{parsed.scheme}://{parsed.netloc}{parsed.path}"
    query = parse_qs(parsed.query)
    selector: dict[str, str] = {}
    for key in ("rev", "tag", "branch"):
        if key in query and query[key]:
            selector[key] = query[key][0]
    return repo_url, commit, selector


def cargo_sources_for(lockfile: Path) -> list[dict[str, object]]:
    """Builds Flatpak offline source entries and cargo/config.toml from `lockfile`."""
    lock = tomllib.loads(lockfile.read_text(encoding="utf-8"))
    sources: list[dict[str, object]] = []
    crates_seen: set[tuple[str, str]] = set()
    git_repos: dict[tuple[str, str], str] = {}
    git_configs: dict[str, tuple[str, dict[str, str]]] = {}

    for pkg in sorted(lock.get("package", []), key=lambda p: (p["name"], p["version"], p.get("source", ""))):
        src = pkg.get("source")
        if not src:
            continue
        if src == CRATES_IO:
            key = (pkg["name"], pkg["version"])
            if key in crates_seen:
                continue
            crates_seen.add(key)
            checksum = pkg["checksum"]
            dest = f"cargo/vendor/{pkg['name']}-{pkg['version']}"
            sources.append({
                "type": "archive",
                "archive-type": "tar-gzip",
                "url": f"https://static.crates.io/crates/{pkg['name']}/{pkg['name']}-{pkg['version']}.crate",
                "sha256": checksum,
                "dest": dest,
            })
            sources.append({
                "type": "inline",
                "contents": json.dumps({"package": checksum, "files": {}}),
                "dest": dest,
                "dest-filename": ".cargo-checksum.json",
            })
        elif src.startswith("git+"):
            repo_url, commit, selector = parse_git_source(src)
            slug = repo_url.rstrip("/").rsplit("/", 1)[-1].removesuffix(".git")
            git_repos[(repo_url, commit)] = f"cargo/git/{slug}-{commit[:12]}"
            config_key = src.split("#", 1)[0]
            git_configs[config_key] = (repo_url, selector)
        else:
            raise ValueError(f"unsupported Cargo.lock source: {src}")

    for (repo_url, commit), dest in sorted(git_repos.items()):
        sources.append({
            "type": "git",
            "url": repo_url,
            "commit": commit,
            "dest": dest,
        })

    config_lines = [
        "[source.vendored-sources]",
        'directory = "cargo/vendor"',
        "",
        "[source.crates-io]",
        'replace-with = "vendored-sources"',
    ]
    for config_key, (repo_url, selector) in sorted(git_configs.items()):
        config_lines.extend(["", f'[source."{config_key}"]', f'git = "{repo_url}"'])
        for field, value in selector.items():
            config_lines.append(f'{field} = "{value}"')
        config_lines.append('replace-with = "vendored-sources"')

    sources.append({
        "type": "inline",
        "contents": "\n".join(config_lines) + "\n",
        "dest": "cargo",
        "dest-filename": "config.toml",
    })
    return sources


def render_cargo_sources(lockfile: Path) -> str:
    return json.dumps(cargo_sources_for(lockfile), indent=2) + "\n"


def vendor_git(git_dir: Path, vendor_dir: Path, lockfile: Path) -> int:
    """Links crates from checked-out git repos under `git_dir` into `vendor_dir` for offline Cargo builds."""
    lock = tomllib.loads(lockfile.read_text(encoding="utf-8"))
    wanted = {
        (pkg["name"], pkg["version"])
        for pkg in lock.get("package", [])
        if pkg.get("source", "").startswith("git+")
    }
    if not wanted:
        return 0
    vendor_dir.mkdir(parents=True, exist_ok=True)
    linked: set[tuple[str, str]] = set()
    if git_dir.is_dir():
        manifests: list[Path] = []
        for dirpath, dirnames, filenames in os.walk(git_dir, followlinks=True):
            dirnames[:] = sorted(d for d in dirnames if d != ".git")
            if "Cargo.toml" in filenames:
                manifests.append(Path(dirpath) / "Cargo.toml")
        for manifest in manifests:
            try:
                data = tomllib.loads(manifest.read_text(encoding="utf-8"))
            except (OSError, tomllib.TOMLDecodeError):
                continue
            pkg = data.get("package")
            if not isinstance(pkg, dict):
                continue
            name, version = pkg.get("name"), pkg.get("version")
            if not isinstance(name, str) or not isinstance(version, str):
                continue
            key = (name, version)
            if key not in wanted or key in linked:
                continue
            dest = vendor_dir / f"{name}-{version}"
            if dest.exists():
                shutil.rmtree(dest)
            dest.mkdir(parents=True)
            for item in manifest.parent.iterdir():
                if item.name == ".git":
                    continue
                target = dest / item.name
                os.symlink(os.path.relpath(item.resolve(), dest.resolve()), target)
            (dest / ".cargo-checksum.json").write_text(json.dumps({"files": {}, "package": None}), encoding="utf-8")
            linked.add(key)
    missing = sorted(wanted - linked)
    if missing:
        raise RuntimeError(f"missing git crates under {git_dir}: {missing}")
    return len(linked)


def clean_markdown(text: str) -> str:
    """Converts one changelog bullet from Markdown into plain text suitable for AppStream XML."""
    text = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", text)
    text = text.replace("`", "")
    text = re.sub(r"\*\*([^*]+)\*\*", r"\1", text)
    text = re.sub(r"\s+", " ", text).strip()
    return text


def parse_changelog(changelog: Path, limit: int = MAX_RELEASES) -> list[tuple[str, str, list[str]]]:
    """Reads up to `limit` dated stable releases from `changelog` as (version, date, items)."""
    releases: list[tuple[str, str, list[str]]] = []
    current: tuple[str, str, list[str]] | None = None
    heading = re.compile(r"^## \[(\d+\.\d+\.\d+)\] - (\d{4}-\d{2}-\d{2})\s*$")
    highlights = False
    for line in changelog.read_text(encoding="utf-8").splitlines():
        match = heading.match(line)
        if match:
            if current is not None:
                releases.append(current)
                if len(releases) >= limit:
                    break
            current = (match.group(1), match.group(2), [])
            highlights = False
        elif line.startswith("## ") or (highlights and line.startswith("### ") and current and current[2]):
            # A store listing ends after the highlights, before the detailed list.
            if current is not None:
                releases.append(current)
                current = None
                if len(releases) >= limit:
                    break
        elif current is not None and line == "### Highlights":
            highlights = True
        elif current is not None and line.startswith("- "):
            item = clean_markdown(line[2:])
            if item and len(current[2]) < MAX_RELEASE_ITEMS:
                current[2].append(item)
    if current is not None and len(releases) < limit:
        releases.append(current)
    return releases


def render_releases_xml(releases: list[tuple[str, str, list[str]]]) -> str:
    lines = ["  <releases>"]
    for version, date, items in releases:
        lines.append(f'    <release version="{version}" date="{date}">')
        lines.append(f"      <url type=\"details\">https://github.com/norifm/nori/releases/tag/v{version}</url>")
        if items:
            lines.append("      <description>")
            lines.append("        <ul>")
            for item in items:
                lines.append(f"          <li>{html.escape(item, quote=False)}</li>")
            lines.append("        </ul>")
            lines.append("      </description>")
        lines.append("    </release>")
    lines.append("  </releases>")
    return "\n".join(lines)


def sync_metainfo(changelog: Path, metainfo: Path, *, check: bool = False) -> bool:
    releases = parse_changelog(changelog)
    if not releases:
        raise RuntimeError(f"no dated releases found in {changelog}")
    block = render_releases_xml(releases)
    original = metainfo.read_text(encoding="utf-8")
    updated, count = re.subn(r"  <releases>.*?</releases>", block, original, count=1, flags=re.S)
    if count != 1:
        raise RuntimeError(f"no <releases> block found in {metainfo}")
    if updated == original:
        return True
    if check:
        return False
    metainfo.write_text(updated, encoding="utf-8")
    return True


def release_manifest(text: str, tag: str, commit: str | None) -> str:
    if not re.fullmatch(r"v\d+\.\d+\.\d+", tag):
        raise ValueError(f"expected release tag like v1.2.1, got: {tag}")
    if commit is not None and not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError(f"expected 40-char commit SHA, got: {commit}")
    pin = r"\n\g<2>commit: " + commit if commit else ""
    text, n = re.subn(
        r"(url: https://github\.com/norifm/nori\.git\n)( +)tag: [^\n]+(?:\n\2commit: [0-9a-f]+)?",
        rf"\g<1>\g<2>tag: {tag}{pin}",
        text,
        count=1,
    )
    if n != 1:
        raise RuntimeError("could not locate the nori git source in the manifest")
    return text


def local_manifest(text: str, checkout: Path, sources: Path) -> str:
    """The manifest with nori's own source taken from `checkout`, so a change is built before it is tagged."""
    text, n = re.subn(
        r"( +)- type: git\n +url: https://github\.com/norifm/nori\.git\n +tag: [^\n]+\n(?: +commit: [0-9a-f]+\n)?",
        rf"\g<1>- type: dir\n\g<1>  path: {checkout}\n\g<1>  skip: [.git, target, build, .flatpak-builder]\n",
        text,
    )
    if n != 1:
        raise RuntimeError("could not locate the nori git source in the manifest")
    return text.replace("- cargo-sources.json\n", f"- {sources}\n")


def check_skia_tag(text: str, lockfile: Path) -> None:
    """The manifest's Skia source must be the milestone the locked skia-bindings is written for."""
    packages = tomllib.loads(lockfile.read_text(encoding="utf-8"))["package"]
    version = next(p["version"] for p in packages if p["name"] == "skia-bindings")
    tag = re.search(r"url: https://github\.com/rust-skia/skia\.git\n +tag: (m(\d+)\.\d+)\n", text)
    if tag is None:
        raise ValueError("no Skia source in the Flatpak manifest")
    if tag[2] != version.split(".")[1]:
        raise ValueError(f"the Flatpak manifest has Skia {tag[1]}, but Cargo.lock has skia-bindings {version}: "
                         "use the tag and DEPS commits its Cargo.toml names")


def release_archive(directory: Path, tag: str, commit: str, output: Path) -> None:
    manifest = directory / f"{APP_ID}.yml"
    pinned = release_manifest(manifest.read_text(encoding="utf-8"), tag, commit)
    # Use fixed ZIP timestamps so a retry produces the same checksum.
    with zipfile.ZipFile(output, "w") as archive:
        archive.writestr(zipfile.ZipInfo(manifest.name), pinned, zipfile.ZIP_DEFLATED)
        for name in ("cargo-sources.json", "flathub.json"):
            archive.writestr(zipfile.ZipInfo(name), (directory / name).read_bytes(), zipfile.ZIP_DEFLATED)


def stamp_release(manifest: Path, metainfo: Path, tag: str, commit: str | None = None) -> None:
    text = release_manifest(manifest.read_text(encoding="utf-8"), tag, commit)
    manifest.write_text(text, encoding="utf-8")
    meta = metainfo.read_text(encoding="utf-8")
    meta = re.sub(
        r"(https://raw\.githubusercontent\.com/norifm/nori/)[^/]+(/docs/screenshots/)",
        rf"\g<1>{tag}\g<2>",
        meta,
    )
    metainfo.write_text(meta, encoding="utf-8")


def run_flatpak_lint(kind: str, rel_path: str) -> None:
    if shutil.which("flatpak"):
        info = subprocess.run(["flatpak", "info", "org.flatpak.Builder"], capture_output=True)
        if info.returncode == 0:
            subprocess.run(
                ["flatpak", "run", "--command=flatpak-builder-lint", "org.flatpak.Builder", kind, str(ROOT / rel_path)],
                check=True,
            )
            return
    for engine in ("podman", "docker"):
        if shutil.which(engine):
            mount = f"{ROOT}:/work:ro,Z" if engine == "podman" else f"{ROOT}:/work:ro"
            subprocess.run([engine, "run", "--rm", "-v", mount, LINT_IMAGE, kind, f"/work/{rel_path}"], check=True)
            return
    raise RuntimeError("flatpak-builder-lint requires org.flatpak.Builder, podman, or docker")


def run_appstream_offline(rel_path: str) -> None:
    if shutil.which("appstreamcli"):
        subprocess.run(["appstreamcli", "validate", "--pedantic", "--no-net", str(ROOT / rel_path)], check=True)
        return
    for engine in ("podman", "docker"):
        if shutil.which(engine):
            mount = f"{ROOT}:/work:ro,Z" if engine == "podman" else f"{ROOT}:/work:ro"
            subprocess.run(
                [engine, "run", "--rm", "--entrypoint", "appstreamcli", "-v", mount, LINT_IMAGE, "validate", "--pedantic", "--no-net", f"/work/{rel_path}"],
                check=True,
            )
            return
    raise RuntimeError("offline AppStream validation requires appstreamcli, podman, or docker")


def lint(*, offline: bool = False) -> None:
    if shutil.which("desktop-file-validate"):
        subprocess.run(["desktop-file-validate", str(DESKTOP)], check=True)
    if not sync_metainfo(CHANGELOG, METAINFO, check=True):
        raise SystemExit("metainfo <releases> is out of date; run: python3 tools/flatpak.py --sync-metainfo")
    if not CARGO_SOURCES.exists() or CARGO_SOURCES.read_text(encoding="utf-8") != render_cargo_sources(LOCKFILE):
        raise SystemExit("cargo-sources.json is out of date; run: python3 tools/flatpak.py --generate-sources")
    check_skia_tag(MANIFEST.read_text(encoding="utf-8"), LOCKFILE)
    if offline:
        run_appstream_offline(f"packaging/linux/{APP_ID}.metainfo.xml")
    else:
        run_flatpak_lint("appstream", f"packaging/linux/{APP_ID}.metainfo.xml")
    run_flatpak_lint("manifest", f"packaging/flatpak/{APP_ID}.yml")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--generate-sources", action="store_true")
    parser.add_argument("--check-sources", action="store_true")
    parser.add_argument("--sync-metainfo", action="store_true")
    parser.add_argument("--check-metainfo", action="store_true")
    parser.add_argument("--release-tag", metavar="TAG")
    parser.add_argument("--release-archive", nargs=3, metavar=("TAG", "COMMIT", "ZIP"))
    parser.add_argument("--local-manifest", type=Path, metavar="OUT")
    parser.add_argument("--stamp", nargs=2, metavar=("TAG", "COMMIT"))
    parser.add_argument("--vendor-git", nargs=3, metavar=("GIT_DIR", "VENDOR_DIR", "LOCKFILE"))
    parser.add_argument("--lint", action="store_true")
    parser.add_argument("--offline", action="store_true", help="skip remote screenshot URL fetch during --lint")
    parser.add_argument("--lockfile", type=Path, default=LOCKFILE)
    parser.add_argument("--output", type=Path, default=CARGO_SOURCES)
    args = parser.parse_args()

    acted = False
    if args.generate_sources:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(render_cargo_sources(args.lockfile), encoding="utf-8")
        print(f"Wrote {args.output}")
        acted = True
    if args.check_sources:
        expected = render_cargo_sources(args.lockfile)
        if not args.output.exists() or args.output.read_text(encoding="utf-8") != expected:
            raise SystemExit(f"{args.output} is out of date; run: python3 tools/flatpak.py --generate-sources")
        print(f"{args.output} matches {args.lockfile}")
        acted = True
    if args.sync_metainfo:
        sync_metainfo(CHANGELOG, METAINFO, check=False)
        print(f"Synced {METAINFO}")
        acted = True
    if args.check_metainfo:
        if not sync_metainfo(CHANGELOG, METAINFO, check=True):
            raise SystemExit(f"{METAINFO} <releases> is out of date; run: python3 tools/flatpak.py --sync-metainfo")
        print(f"{METAINFO} matches {CHANGELOG}")
        acted = True
    if args.release_tag:
        stamp_release(MANIFEST, METAINFO, args.release_tag)
        acted = True
    if args.release_archive:
        tag, commit, output = args.release_archive
        # The release workflow checks out the selected source separately from the tooling.
        release_archive(Path("packaging/flatpak"), tag, commit, Path(output))
        acted = True
    if args.stamp:
        stamp_release(MANIFEST, METAINFO, args.stamp[0], args.stamp[1])
        print(f"Stamped {args.stamp[0]} ({args.stamp[1][:10]})")
        acted = True
    if args.local_manifest:
        text = local_manifest(MANIFEST.read_text(encoding="utf-8"), ROOT, CARGO_SOURCES)
        args.local_manifest.write_text(text, encoding="utf-8")
        acted = True
    if args.vendor_git:
        git_dir, vendor_dir, lock = (Path(p) for p in args.vendor_git)
        count = vendor_git(git_dir, vendor_dir, lock)
        print(f"Vendored {count} git crates into {vendor_dir}")
        acted = True
    if args.lint:
        lint(offline=args.offline)
        acted = True
    if not acted:
        parser.print_help()
        sys.exit(2)


if __name__ == "__main__":
    main()
