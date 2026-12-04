#!/usr/bin/env python3
"""Save and restore tracked source file mtimes keyed by git blob SHA, so Cargo treats unchanged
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
    """Map of tracked path -> git blob hex for every clean working-tree file (skipping submodules)."""
    blobs = {}
    for entry in git(root, "ls-files", "-s", "-z").split(b"\0"):
        if not entry:
            continue
        meta, path = entry.split(b"\t", 1)
        mode, blob, _ = meta.split(b" ")
        if mode != b"160000":
            blobs[os.fsdecode(path)] = blob.decode()
    for path in git(root, "diff", "--name-only", "-z").split(b"\0"):
        if path:
            blobs.pop(os.fsdecode(path), None)
    return blobs


def set_mtime(path, mtime_ns):
    kwargs = {"follow_symlinks": False} if FOLLOW else {}
    os.utime(path, ns=(mtime_ns, mtime_ns), **kwargs)


def save(root, state_path):
    entries = {}
    for rel, blob in clean_tracked(root).items():
        p = root / rel
        try:
            st = os.stat(p, follow_symlinks=False)
        except OSError:
            continue
        entries[rel] = [blob, st.st_mtime_ns]
    state_path.parent.mkdir(parents=True, exist_ok=True)
    tmp = state_path.with_suffix(f".{os.getpid()}.tmp")
    tmp.write_text(json.dumps(entries, separators=(",", ":")))
    tmp.replace(state_path)
    print(f"ci-mtime: saved {len(entries)} file mtimes to {state_path}", file=sys.stderr)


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
    for rel, blob in clean_tracked(root).items():
        p = root / rel
        prev = saved.get(rel)
        if prev is not None and prev[0] == blob:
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
    print(f"ci-mtime: restored {restored} file mtimes ({changed} changed or new)", file=sys.stderr)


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
