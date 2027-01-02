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

from sccache_roots import worktrees

MAX_BYTES = 8 * 1024**3
MAX_AGE = 14 * 24 * 60 * 60
# Cargo hashes a unit's dependencies into its name and never removes the older ones: a day of edits left 12 of
# 33 GB. sccache has the libraries if an older one is needed again. What was built in the last hours stays, for
# branches and crate selections in use by turns.
KEEP_UNITS = 1
KEEP_UNITS_FOR = 4 * 60 * 60
# Reading thousands of fingerprints takes a second or two.
PRUNE_UNITS_EVERY = 60 * 60
STAMP = ".nori-pruned"
IDLE_STAMP = ".nori-idle-pruned"
INCREMENTAL_DIR = re.compile(r"(\w+)-([a-z0-9]+)(?:-(?:main|lto))?")


def size(directory):
    with os.scandir(directory) as entries:
        return sum(size(entry.path) if entry.is_dir(follow_symlinks=False)
                   else entry.stat(follow_symlinks=False).st_blocks * 512 for entry in entries)


def lock_profile(profile, locks):
    """Keep Cargo out of a profile until `locks` closes. False if Cargo is using it."""
    names = (".cargo-build-lock", ".cargo-lock")
    paths = [profile / name for name in names]
    if profile.resolve() != profile or not any(path.is_file() for path in paths):
        return False
    if any(path.is_symlink() or (path.exists() and not path.is_file()) for path in paths):
        return False
    with ExitStack() as held:
        try:
            # Cargo used .cargo-lock before separating its build and artifact locks.
            for path in paths:
                lock = held.enter_context(path.open("a+b"))
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        locks.enter_context(held.pop_all())
    return True


def units(profile):
    """Each compiled unit's (hash, crate, fingerprint folder), in the layouts before and since Cargo 1.100."""
    for folder in profile.glob(".fingerprint/*-*"):
        crate, _, unit = folder.name.rpartition("-")
        if not folder.is_symlink():
            yield unit, crate, folder
    for folder in profile.glob("build/*/*/fingerprint"):
        if not any(path.is_symlink() for path in (folder, folder.parent, folder.parent.parent)):
            yield folder.parent.name, folder.parent.parent.name, folder


def superseded(profile, now):
    """Units that differ from newer ones only in the hashes of their dependencies, and that nothing kept uses.

    An older one can be in use: a crate is built twice when the app and a build script need it with other
    features below it.
    """
    same, by_hash, folders = defaultdict(list), defaultdict(set), {}
    for unit, crate, folder in units(profile):
        if not re.fullmatch("[0-9a-f]{16}", unit):
            return {}
        for record in folder.glob("*.json"):
            try:
                facts = json.loads(record.read_text())
                built = record.stat().st_mtime
                # What the units that depend on this one name it by.
                own = int.from_bytes(bytes.fromhex(record.with_suffix("").read_text()), "little")
            except (OSError, ValueError):
                continue
            # The source path tells two versions of a crate apart.
            key = [facts.get(name) for name in
                   ("rustc", "features", "target", "profile", "path", "rustflags", "config", "compile_kind")]
            uses = [dependency[-1] for dependency in facts.get("deps", ())]
            same[crate, record.name, json.dumps(key)].append((built, unit, uses))
            by_hash[own].add(unit)
            folders[unit] = folder
    uses = defaultdict(set)
    kept = set()
    for group in same.values():
        group.sort(key=lambda item: item[0], reverse=True)
        for place, (built, unit, dependencies) in enumerate(group):
            uses[unit].update(dependencies)
            if place < KEEP_UNITS or built >= now - KEEP_UNITS_FOR:
                kept.add(unit)
    unseen = list(kept)
    while unseen:
        for dependency in uses[unseen.pop()]:
            unseen += by_hash[dependency] - kept
            kept |= by_hash[dependency]
    return {unit: folder for unit, folder in folders.items() if unit not in kept}


def superseded_sessions(profile, gone, now):
    """Count rustc hashes, keeping the main and LTO caches of each compilation together."""
    if not gone:
        return
    retained, obsolete = defaultdict(list), defaultdict(list)
    for unit, _, folder in units(profile):
        for record in folder.glob("*.json"):
            target = re.fullmatch(r"(?:test-)?(?:lib|bin|integration-test|example|bench|build-script)-(.+)",
                                  record.stem)
            if target:
                times = obsolete if unit in gone else retained
                times[target[1].replace("-", "_")].append(record.stat().st_mtime)

    sessions = defaultdict(lambda: defaultdict(list))
    for folder in (profile / "incremental").glob("*-*"):
        match = INCREMENTAL_DIR.fullmatch(folder.name)
        if match and not folder.is_symlink() and folder.is_dir():
            sessions[match[1]][match[2]].append(folder)
    for crate, removed in obsolete.items():
        kept = retained[crate]
        groups = sessions[crate]
        # Cargo and rustc hashes cannot be joined directly. Only trim an older prefix
        # when the counts agree and it predates every retained profile or test build.
        if not kept or len(groups) != len(kept) + len(removed):
            continue
        cutoff = min(now - KEEP_UNITS_FOR, min(kept))
        count = sum(built < cutoff for built in removed)
        ordered = sorted((max(path.stat().st_mtime for path in group), group) for group in groups.values())
        for used, group in ordered[:count]:
            if used < min(cutoff, ordered[count][0]):
                yield from group


def prune_units(target, *, now=None):
    """Remove superseded units. Cargo rebuilds one from sccache if an older selection needs it again."""
    now = time.time() if now is None else now
    profiles = {path.parent for pattern in ("*/.cargo-*lock", "*/*/.cargo-*lock") for path in target.glob(pattern)}
    complete = True
    for profile in sorted(profiles):
        with ExitStack() as locks:
            if not lock_profile(profile, locks):
                complete = False
                continue
            if any((profile / name).is_symlink() for name in
                   (".fingerprint", "incremental", "deps", "examples", "build")):
                continue
            gone = superseded(profile, now)
            for folder in list(superseded_sessions(profile, gone, now)):
                # Leave unrelated files and unrecognized layouts alone.
                for session in list(session_dirs(folder)):
                    remove(session)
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
    return complete


def session_lock(session):
    return session.parent / (session.name.rsplit("-", 1)[0] + ".lock")


def session_dirs(crate):
    for session in crate.glob("s-*-*-*"):
        lock = session_lock(session)
        if not session.is_symlink() and session.is_dir() and not lock.is_symlink() and lock.is_file():
            yield session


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
                if not INCREMENTAL_DIR.fullmatch(crate.name) or crate.is_symlink() or not crate.is_dir():
                    continue
                sessions = [(session.stat().st_mtime, session) for session in session_dirs(crate)]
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
    session_lock(session).unlink(missing_ok=True)
    if not any(session.parent.iterdir()):
        session.parent.rmdir()


def clean_worktree(root):
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--format-version=1", "--no-deps"], cwd=root,
        stderr=subprocess.DEVNULL,
    ))
    build = Path(meta.get("build_directory", meta["target_directory"])).resolve()
    if build.is_dir() and build.is_relative_to(root) and not (build / STAMP).is_symlink():
        prune(build)
        if not cleaned_since(build, time.time() - PRUNE_UNITS_EVERY):
            prune_units(build)
            (build / STAMP).touch()
    for other in worktrees(root):
        if Path(other) != root:
            clean_idle(Path(other) / "target")


def clean_idle(build):
    # A local sweep runs at most once an hour. Once all the units from that
    # last hour have aged out, the dependency graph stays put until another build.
    active, idle = build / STAMP, build / IDLE_STAMP
    if build.is_symlink() or active.is_symlink() or not active.is_file() or idle.is_symlink():
        return
    last = active.stat().st_mtime
    swept = idle.stat().st_mtime if idle.is_file() else 0
    if max(last, swept) > time.time() - KEEP_UNITS_FOR:
        return
    prune(build)  # Incremental sessions keep aging even when the worktree is idle.
    if swept < last + PRUNE_UNITS_EVERY + KEEP_UNITS_FOR and not prune_units(build):
        return  # A busy profile still needs its sweep.
    idle.touch()


def cleaned_since(build, when):
    stamp = build / STAMP
    return stamp.exists() and stamp.stat().st_mtime >= when
