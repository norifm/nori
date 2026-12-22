"""Reclaim unused rustc sessions and superseded units in a worktree's Cargo build directory."""
from collections import defaultdict
from contextlib import ExitStack
import fcntl
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import time

MAX_BYTES = 8 * 1024**3
MAX_AGE = 14 * 24 * 60 * 60
# Cargo hashes a unit's dependencies into its name and never removes the older ones.
KEEP_UNITS = 2
KEEP_UNITS_FOR = 24 * 60 * 60
# Reading thousands of fingerprints takes seconds, so do it a few times a day.
PRUNE_UNITS_EVERY = 6 * 60 * 60


def size(directory):
    with os.scandir(directory) as entries:
        return sum(size(entry.path) if entry.is_dir(follow_symlinks=False)
                   else entry.stat(follow_symlinks=False).st_blocks * 512 for entry in entries)


def lock_profile(profile, locks):
    """Keep Cargo out of a profile until `locks` closes. False if Cargo is using it."""
    with ExitStack() as held:
        try:
            # Cargo used .cargo-lock before separating its build and artifact locks.
            for name in (".cargo-build-lock", ".cargo-lock"):
                lock = held.enter_context((profile / name).open("a+b"))
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        locks.enter_context(held.pop_all())
    return True


def units(profile):
    """Each compiled unit's (hash, fingerprint folder), in the layouts before and since Cargo 1.100."""
    for folder in profile.glob(".fingerprint/*-*"):
        yield folder.name.rpartition("-")[2], folder
    for folder in profile.glob("build/*/*/fingerprint"):
        yield folder.parent.name, folder


def superseded(profile, now):
    """Units that differ from newer ones only in the hashes of their dependencies."""
    same = defaultdict(list)
    for unit, folder in units(profile):
        for record in folder.glob("*.json"):
            try:
                facts = json.loads(record.read_text())
                built = record.stat().st_mtime
            except (OSError, ValueError):
                continue
            # The source path tells two versions of a crate apart.
            key = [facts.get(name) for name in
                   ("rustc", "features", "target", "profile", "path", "rustflags", "config", "compile_kind")]
            same[record.name, json.dumps(key)].append((built, unit, folder))
    for group in same.values():
        for built, unit, folder in sorted(group, key=lambda item: item[0], reverse=True)[KEEP_UNITS:]:
            if built < now - KEEP_UNITS_FOR:
                yield unit, folder


def prune_units(target, *, now=None):
    """Remove superseded units. Cargo rebuilds one from sccache if an older selection needs it again."""
    now = time.time() if now is None else now
    profiles = {path.parent for pattern in ("*/deps", "*/*/deps", "*/build", "*/*/build")
                for path in target.glob(pattern) if path.is_dir()}
    for profile in sorted(profiles):
        with ExitStack() as locks:
            if profile.resolve() != profile or not lock_profile(profile, locks):
                continue
            gone = dict(superseded(profile, now))
            if not gone:
                continue
            # The fingerprints go first: a unit without one is rebuilt, whatever else is left of it.
            for folder in gone.values():
                shutil.rmtree(folder)
            for folder in ("deps", "examples", "build"):
                if not (profile / folder).is_dir():
                    continue
                for entry in list(os.scandir(profile / folder)):
                    match = re.search(r"-([0-9a-f]{16})(?:\.|$)", entry.name)
                    if match and match[1] in gone:
                        if entry.is_dir(follow_symlinks=False):
                            shutil.rmtree(entry.path)
                        else:
                            os.unlink(entry.path)
            for unit, folder in gone.items():
                if folder.name == "fingerprint":
                    shutil.rmtree(folder.parent, ignore_errors=True)


def prune(target, *, limit=MAX_BYTES, now=None):
    cutoff = (time.time() if now is None else now) - MAX_AGE
    kept = []
    with ExitStack() as locks:
        for folder in sorted([*target.glob("*/incremental"), *target.glob("*/*/incremental")]):
            if not folder.is_dir() or folder.resolve() != folder:
                continue
            if not lock_profile(folder.parent, locks):
                continue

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
        stamp = build / ".nori-pruned"
        if not stamp.exists() or stamp.stat().st_mtime < time.time() - PRUNE_UNITS_EVERY:
            prune_units(build)
            stamp.touch()
