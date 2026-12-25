"""Start a new worktree's builds from another worktree's: a copy-on-write clone of its Cargo output.

A worktree without build output compiles, or at best fetches from sccache, every crate, and links every test
program. Where the disk can clone files (APFS, Btrfs, XFS), another worktree's `target/` takes a moment and no
space to clone. Cargo then builds what differs between the two: it goes by modification times, so a file that is
the same in both gets the other's, and any other file one newer than everything cloned.
"""
import ctypes
from contextlib import ExitStack
from importlib import import_module
import os
from pathlib import Path
import subprocess
import sys
import time

from incremental import lock_profile
from sccache_roots import worktrees

ci_mtime = import_module("ci-mtime")


def profiles(target):
    """The folders Cargo builds in, as `debug` or `wasm32-unknown-unknown/web`."""
    found = {lock.parent for pattern in ("*/.cargo-*lock", "*/*/.cargo-*lock") for lock in target.glob(pattern)
             if not lock.relative_to(target).parts[0].startswith(".")}
    return sorted(found)


def units(target):
    """How many units Cargo has built in `target`."""
    return sum(1 for profile in profiles(target) for _ in profile.glob(".fingerprint/*"))


def lock_file(root):
    try:
        return (root / "Cargo.lock").read_bytes()
    except OSError:
        return None


def clone(source, copy):
    """Clone a folder with its times, sharing its blocks. Fails where the disk can't, rather than copy them."""
    if sys.platform == "darwin":
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.clonefile(os.fsencode(source), os.fsencode(copy), 0):
            raise OSError(ctypes.get_errno(), "clonefile", str(source))
    else:
        subprocess.run(["cp", "-a", "--reflink=always", str(source), str(copy)], check=True, capture_output=True)


def match_times(root, other):
    """Give each file and folder that is the same in both checkouts the other's time, and all else a newer one.

    That includes edited, untracked and ignored files: one written before the other worktree's last build would
    look as if that build had read it.
    """
    theirs, ours = ci_mtime.clean_tracked(other), ci_mtime.clean_tracked(root)
    same = {rel for rel, oid in ours.items() if theirs.get(rel) == oid}
    paths = ci_mtime.git(root, "ls-files", "-z", "--cached", "--others", "--", ".", ":!target", ":!build",
                         ":(exclude,glob)**/node_modules/**")
    everything = {os.fsdecode(path) for path in paths.split(b"\0") if path}
    everything |= {str(folder) for path in everything for folder in Path(path).parents if folder != Path(".")}
    newer = time.time_ns()
    for rel in everything:
        path = root / rel
        if os.path.lexists(path):
            ci_mtime.set_mtime(path, (other / rel).lstat().st_mtime_ns if rel in same else newer)


def move_paths(profile, other, root):
    """Turn Cargo's records of absolute paths in the other checkout into this one's, or have it build the unit again.

    Cargo keeps paths in a unit's own package and in the build folder relative, and moves those itself. Left as they
    are, the others would have it watch the other checkout's files, and tests start the other checkout's programs.
    """
    source, build = os.fsencode(f"{other}/"), os.fsencode(f"{other}/target/")
    for record in profile.glob("build/*/output"):
        if source in record.read_bytes().replace(build, b""):
            record.unlink()
    for record in profile.glob(".fingerprint/*/dep-*"):
        old = record.read_bytes()
        if source not in old:
            continue
        # Each path follows its length, in four bytes.
        new, end = b"", 0
        while (at := old.find(source, end)) >= 0:
            size = int.from_bytes(old[at - 4:at], "little")
            path = os.fsencode(f"{root}/") + old[at + len(source):at + size]
            if at - 4 < end or not len(source) < size <= len(old) - at:
                new = None
                break
            new += old[end:at - 4] + len(path).to_bytes(4, "little") + path
            end = at + size
        if new is None:
            record.unlink()
            continue
        # Cargo compares the files' times with this one's.
        when = record.stat().st_mtime_ns
        record.write_bytes(new + old[end:])
        ci_mtime.set_mtime(record, when)
    # The program an integration test starts is compiled in, as is a package's folder where the code asks for it
    # (CARGO_MANIFEST_DIR). Cargo doesn't look at either again.
    for listing in profile.glob("deps/*.d"):
        compiled_in = [line for line in listing.read_bytes().splitlines() if line.startswith(b"# env-dep:")]
        if any(line.startswith(b"# env-dep:CARGO_BIN_EXE_") or source in line.replace(build, b"") + b"/"
               for line in compiled_in):
            # A library for C (nori-android's, the web's) has no hash in its name.
            name, _, unit = listing.stem.rpartition("-")
            for record in profile.glob(f".fingerprint/*-{unit}/dep-*" if name else f".fingerprint/*/dep-*-{unit}"):
                record.unlink()


def warm(root):
    """Clone another worktree's build into `root`, if it has none. Returns where it came from.

    That is the build with the most units, among those with the same dependencies if there are any: the latest one
    is often of a single crate.
    """
    root = Path(root).resolve()
    target = root / "target"
    # What a warm-up that was killed left. The queue lets one build at a time into a worktree.
    for left in target.glob(".warming-*"):
        subprocess.run(["rm", "-rf", str(left)], check=False)
    if "CARGO_TARGET_DIR" in os.environ or profiles(target):
        return None
    others = [Path(path).resolve() for path in worktrees(root)]
    # Cargo 1.100 records its units elsewhere, which move_paths doesn't know.
    others = [other for other in others if other != root and units(other / "target")
              and not any(next(profile.glob("build/*/*/fingerprint"), None) for profile in profiles(other / "target"))]
    ours = lock_file(root)
    for other in sorted(others, key=lambda path: (lock_file(path) == ours, units(path / "target")), reverse=True):
        with ExitStack() as locks:
            # Cargo is using it: its files and their times change while they are cloned.
            if not all(lock_profile(profile, locks) for profile in profiles(other / "target")):
                continue
            fresh = target / f".warming-{os.getpid()}"
            fresh.mkdir(parents=True)
            try:
                for profile in profiles(other / "target"):
                    copy = fresh / profile.relative_to(other / "target")
                    copy.parent.mkdir(parents=True, exist_ok=True)
                    clone(profile, copy)
                    move_paths(copy, other, root)
                match_times(root, other)
                for entry in list(fresh.iterdir()):
                    entry.rename(target / entry.name)
            finally:
                subprocess.run(["rm", "-rf", str(fresh)], check=False)
        return other
    return None
