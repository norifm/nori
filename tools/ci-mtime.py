#!/usr/bin/env python3
"""Save and restore source mtimes keyed by Git blob and tree IDs, so Cargo treats unchanged
workspace and vendor crates from a CI cache as fresh while rebuilding any file whose content changed.

Usage:
  tools/ci-mtime.py save <state-file>
  tools/ci-mtime.py restore <state-file>
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

FOLLOW = os.utime in os.supports_follow_symlinks


def git(root, *args):
    return subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True).stdout


def clean_tracked(root):
    """Include directories because Cargo watches their own mtimes for rerun-if-changed."""
    entries = {}
    for entry in git(root, "ls-tree", "-rtz", "HEAD").split(b"\0"):
        if not entry:
            continue
        meta, path = entry.split(b"\t", 1)
        _, kind, oid = meta.split(b" ")
        if kind != b"commit":
            entries[os.fsdecode(path)] = oid.decode()
    # A Git tree describes the directory only if no local changes or generated files are present.
    changed = git(root, "diff", "--no-renames", "--name-only", "-z", "HEAD")
    others = git(root, "ls-files", "--others", "--directory", "-z")
    for path in (changed + others).split(b"\0"):
        rel = os.fsdecode(path).rstrip("/")
        while rel:
            entries.pop(rel, None)
            rel = rel.rpartition("/")[0]
    return entries


def set_mtime(path, mtime_ns):
    kwargs = {"follow_symlinks": False} if FOLLOW else {}
    os.utime(path, ns=(mtime_ns, mtime_ns), **kwargs)


def save(root, state_path):
    entries = {}
    for rel, oid in clean_tracked(root).items():
        p = root / rel
        try:
            st = os.stat(p, follow_symlinks=False)
        except OSError:
            continue
        entries[rel] = [oid, st.st_mtime_ns]
    state_path.parent.mkdir(parents=True, exist_ok=True)
    tmp = state_path.with_suffix(f".{os.getpid()}.tmp")
    tmp.write_text(json.dumps(entries, separators=(",", ":")))
    tmp.replace(state_path)
    print(f"ci-mtime: saved {len(entries)} mtimes to {state_path}", file=sys.stderr)


def newest_fingerprint_ns(root):
    """Newest mtime among Cargo's fingerprints in the restored target folder."""
    target = Path(os.environ.get("CARGO_TARGET_DIR") or root / "target")
    newest = 0
    # Fingerprints sit at <target>/<profile>/.fingerprint or <target>/<triple>/<profile>/.fingerprint.
    for folder in [*target.glob("*/.fingerprint"), *target.glob("*/*/.fingerprint")]:
        for dirpath, _, files in os.walk(folder):
            for name in files:
                try:
                    newest = max(newest, os.stat(os.path.join(dirpath, name), follow_symlinks=False).st_mtime_ns)
                except OSError:
                    pass
    return newest


def restore(root, state_path):
    if not state_path.is_file():
        print(f"ci-mtime: no saved state at {state_path}; leaving mtimes unchanged", file=sys.stderr)
        return
    try:
        saved = json.loads(state_path.read_text())
    except (OSError, ValueError) as exc:
        print(f"ci-mtime: ignoring unreadable state ({exc})", file=sys.stderr)
        return
    restored = 0
    changed = 0
    # Changed files must be newer than every cached artifact, whichever runner's clock dated it.
    newer_ns = max(time.time_ns(), state_path.stat().st_mtime_ns, newest_fingerprint_ns(root)) + 1_000_000_000
    for rel, oid in clean_tracked(root).items():
        p = root / rel
        prev = saved.get(rel)
        if prev is not None and prev[0] == oid:
            try:
                set_mtime(p, int(prev[1]))
                restored += 1
            except OSError:
                changed += 1
        else:
            try:
                set_mtime(p, newer_ns)
            except OSError:
                pass
            changed += 1
    print(f"ci-mtime: restored {restored} mtimes ({changed} changed or new)", file=sys.stderr)


def main():
    if len(sys.argv) != 3 or sys.argv[1] not in ("save", "restore"):
        print("usage: ci-mtime.py save|restore <state-file>", file=sys.stderr)
        return 2
    root = Path(git(Path.cwd(), "rev-parse", "--show-toplevel").decode().strip())
    state_path = Path(sys.argv[2])
    if not state_path.is_absolute():
        state_path = root / state_path
    if sys.argv[1] == "save":
        save(root, state_path)
    else:
        restore(root, state_path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
