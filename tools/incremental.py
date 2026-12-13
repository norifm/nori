"""Reclaim unused rustc sessions in a worktree's Cargo build directory."""
from contextlib import ExitStack
import fcntl
import json
import os
from pathlib import Path
import shutil
import subprocess
import time

MAX_BYTES = 8 * 1024**3
MAX_AGE = 14 * 24 * 60 * 60


def size(directory):
    with os.scandir(directory) as entries:
        return sum(size(entry.path) if entry.is_dir(follow_symlinks=False)
                   else entry.stat(follow_symlinks=False).st_blocks * 512 for entry in entries)


def prune(target, *, limit=MAX_BYTES, now=None):
    cutoff = (time.time() if now is None else now) - MAX_AGE
    kept = []
    with ExitStack() as locks:
        for folder in sorted([*target.glob("*/incremental"), *target.glob("*/*/incremental")]):
            if not folder.is_dir() or folder.resolve() != folder:
                continue
            with ExitStack() as profile:
                try:
                    # Cargo used .cargo-lock before separating its build and artifact locks.
                    for name in (".cargo-build-lock", ".cargo-lock"):
                        lock = profile.enter_context((folder.parent / name).open("a+b"))
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    continue
                locks.enter_context(profile.pop_all())

            for crate in folder.iterdir():
                if crate.is_symlink() or not crate.is_dir():
                    continue
                sessions = [(session.stat().st_mtime, session) for session in crate.glob("s-*-*-*")
                            if not session.is_symlink() and session.is_dir()]
                finished = max((item for item in sessions if not item[1].name.endswith("-working")), default=None)
                for entry in sessions:
                    used, session = entry
                    if entry == finished and used >= cutoff:
                        kept.append((used, session, size(session)))
                    else:
                        remove(session)

        used_bytes = sum(entry[2] for entry in kept)
        for _, session, session_bytes in sorted(kept):
            if used_bytes <= limit:
                break
            remove(session)
            used_bytes -= session_bytes


def remove(session):
    shutil.rmtree(session)
    lock = session.parent / (session.name.rsplit("-", 1)[0] + ".lock")
    lock.unlink(missing_ok=True)
    if not any(session.parent.iterdir()):
        session.parent.rmdir()


def clean_worktree(root):
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--format-version=1", "--no-deps"], cwd=root,
        stderr=subprocess.DEVNULL,
    ))
    build = Path(meta.get("build_directory", meta["target_directory"])).resolve()
    if build.is_relative_to(root):
        prune(build)
