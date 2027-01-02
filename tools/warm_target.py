"""Start a new worktree's builds from another worktree's Cargo output.

A worktree without build output compiles, or at best fetches from sccache, every crate, and links every test
program. Where the disk can clone files (APFS, Btrfs, XFS), another worktree's `target/` takes a moment and no
space to clone. Cargo then builds what differs between the two: it goes by modification times, so a file that is
the same in both gets the other's, and any other file one newer than everything cloned.
"""
import ctypes
from contextlib import ExitStack
from importlib import import_module
from itertools import chain
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

from incremental import lock_profile, size, units as profile_units
from sccache_roots import worktrees

ci_mtime = import_module("ci-mtime")


def profiles(target):
    """The folders Cargo builds in, as `debug` or `wasm32-unknown-unknown/web`."""
    found = {lock.parent for pattern in ("*/.cargo-*lock", "*/*/.cargo-*lock") for lock in target.glob(pattern)
             if not lock.relative_to(target).parts[0].startswith(".")}
    return sorted(found)


def safe_tree(folder):
    """Reject links anywhere in a clone, including parents of Cargo records."""
    with os.scandir(folder) as entries:
        return all(not entry.is_symlink() and (not entry.is_dir() or safe_tree(entry.path))
                   for entry in entries)


def lock_file(root):
    try:
        data = (root / "Cargo.lock").read_bytes()
    except OSError:
        return None
    # A beta bump changes local package versions. Cargo still checks those
    # fingerprints, but their dependencies are just as useful to copy.
    return re.sub(rb'(?m)^(name = "nori-[\w-]+"\nversion = )"[^"]+"(?!\nsource = )', rb'\1"local"', data)


def clone(source, copy, *, allow_copy=False):
    """Keep hard links within each copy but never between two checkouts."""
    if sys.platform == "darwin":
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.clonefile(os.fsencode(source), os.fsencode(copy), 0):
            raise OSError(ctypes.get_errno(), "clonefile", str(source))
    else:
        mode = "auto" if allow_copy else "always"
        subprocess.run(["cp", "-a", f"--reflink={mode}", str(source), str(copy)], check=True, capture_output=True)


def build_profiles(command):
    """Select Cargo output directories and whether Linux may make a physical copy."""
    args = list(command)
    if "--" in args:
        args = args[:args.index("--")]
    if "--target-dir" in args or any(arg.startswith("--target-dir=") for arg in args):
        return (), False
    if ("linux-x86_64" in args and "--native" in args and "--package-only" not in args
            and any(arg.endswith(("host-release.sh", "host-release/build.py")) for arg in args)):
        return ("dist", "x86_64-unknown-linux-gnu/dist"), sys.platform == "linux"
    if not any(Path(arg).name == "cargo" for arg in args):
        # The local check and UI scripts invoke Cargo with its default profile.
        if any(arg.endswith(("check-changed.py", "ui-dump.sh")) for arg in args):
            return ("debug",), False
        return (), False
    if not any(arg in ("build", "check", "clippy", "run", "test", "nextest", "bench") for arg in args):
        return (), False

    def option(flag, default):
        for arg, value in zip(args, args[1:] + [""]):
            if arg == flag:
                return value
            if arg.startswith(flag + "="):
                return arg[len(flag) + 1:]
        return default

    # nextest's --profile selects test settings, independent of the Cargo build.
    flag = "--cargo-profile" if "nextest" in args else "--profile"
    profile = option(flag, "release" if "--release" in args or "-r" in args or "bench" in args else "debug")
    profile = {"dev": "debug", "test": "debug", "bench": "release"}.get(profile, profile)
    target = option("--target", os.environ.get("CARGO_BUILD_TARGET", ""))
    wanted = (profile, f"{target}/{profile}") if target else (profile,)
    desktop = (sys.platform == "linux" and ("build" in args or "run" in args) and "nextest" not in args
               and any(arg in ("nori-desktop", "--package=nori-desktop", "-pnori-desktop") for arg in args))
    return wanted, desktop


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
        if not os.path.lexists(path):
            continue
        info = path.lstat()
        if (path.is_symlink() or path.resolve() != path or info.st_uid != os.getuid()
                or (not path.is_dir() and info.st_nlink != 1)):
            # An older edit Cargo cannot see would reuse the other checkout's program.
            # Don't retime a file outside this checkout or follow a link to do it.
            if rel not in same:
                return False
            continue
        ci_mtime.set_mtime(path, (other / rel).lstat().st_mtime_ns if rel in same else newer)
    return True


def move_paths(profile, other, root):
    """Turn Cargo's records of absolute paths in the other checkout into this one's, or have it build the unit again.

    Cargo keeps paths in a unit's own package and in the build folder relative, and moves those itself. Left as they
    are, the others would have it watch the other checkout's files, and tests start the other checkout's programs.
    """
    if not safe_tree(profile):
        return False
    checkout = os.fsencode(other)
    split = not (profile / ".fingerprint").exists()
    folders = []
    for unit, _, folder in profile_units(profile):
        if (folder.name == "fingerprint") != split or not re.fullmatch("[0-9a-f]{16}", unit):
            return False
        folders.append(folder)
    if not folders:
        return False

    build = checkout + b"/target/"

    def compiled_in(listing):
        # Cargo relocates generated sources and native link search paths. The executable a test
        # launches or a checkout path compiled into the program must instead be built here.
        data = listing.read_bytes()
        files, _, _ = data.partition(b"\n# env-dep:")
        # A local crate can both include generated code and print its output directory.
        # Local crates can mark a directory used exclusively in include! paths.
        generated = {b"SLINT_INCLUDE_GENERATED", b"SLINT_WIDGETS_LIBRARY", b"NORI_GENERATED_SOURCE_DIR"}
        first_source = files.partition(b": ")[2].split(b" ", 1)[0]
        if b"/registry/src/" in first_source:
            generated.update((b"OUT_DIR", b"ISLE_DIR"))
        for line in data.splitlines():
            if line.startswith(b"# env-dep:CARGO_BIN_EXE_"):
                return True
            if line.startswith(b"# env-dep:") and checkout in line:
                key, _, value = line[10:].partition(b"=")
                if key not in generated or not value.startswith(build) or value not in files:
                    return True
        return False

    def stale_output(output):
        return checkout in output.read_bytes().replace(build, b"")

    if split:
        # A stale legacy build or an unfamiliar layout may have records we can't relocate.
        # Cargo test also creates output directories without fingerprints. Cargo
        # cannot reuse them, but their presence doesn't invalidate other units.
        # Slint also leaves SLINT_DEFAULT_STYLE.txt beside the unit directories.
        if any(path.is_dir() and not re.fullmatch("[0-9a-f]{16}", path.name)
               for path in (profile / "build").glob("*/*")):
            return False
        for folder in folders:
            output = folder.parent / "run/stdout"
            if output.is_file():
                if any(folder.glob("dep-*")):
                    return False
                if stale_output(output):
                    output.unlink()
                continue
            listings = list((folder.parent / "out").glob("*.d"))
            # The unit directory identifies even unhashed cdylibs and build scripts.
            if len(listings) != 1 or compiled_in(listings[0]):
                for record in folder.glob("dep-*"):
                    record.unlink()
    else:
        if set((profile / ".fingerprint").iterdir()) != set(folders):
            return False
        for output in profile.glob("build/*/output"):
            if stale_output(output):
                output.unlink()
        for listing in profile.glob("deps/*.d"):
            if compiled_in(listing):
                name, _, unit = listing.stem.rpartition("-")
                pattern = f"*-{unit}/dep-*" if name else f"*/dep-*-{unit}"
                for record in (profile / ".fingerprint").glob(pattern):
                    record.unlink()

    source = checkout + b"/"
    for record in chain.from_iterable(folder.glob("dep-*") for folder in folders):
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
    return True


def warm(root, command=()):
    """Clone another worktree's build into `root`, if it has none. Returns where it came from.

    That is the build with the most units, among those with the same dependencies if there are any: the latest one
    is often of a single crate.
    """
    root = Path(root).resolve()
    target = root / "target"
    if target.is_symlink():
        return None
    # What a warm-up that was killed left. The queue lets one build at a time into a worktree.
    for left in target.glob(".warming-*"):
        if re.fullmatch(r"\.warming-[0-9]+", left.name) and not left.is_symlink() and left.is_dir():
            subprocess.run(["rm", "-rf", str(left)], check=False)
    if "CARGO_TARGET_DIR" in os.environ or profiles(target):
        return None
    wanted, desktop = build_profiles(command)
    if command and not wanted:
        return None
    ours = lock_file(root)
    candidates = []
    for path in worktrees(root):
        other = Path(path).resolve()
        source = other / "target"
        if other == root or source.is_symlink():
            continue
        builds = profiles(source)
        if wanted:
            builds = [p for p in builds if str(p.relative_to(source)) in wanted]
            if desktop and not any(str(p.relative_to(source)) == wanted[-1] and (p / "nori-desktop").is_file() for p in builds):
                continue
        count = sum(1 for profile in builds for _ in profile_units(profile))
        if count:
            candidates.append((lock_file(other) == ours, count, other, builds))
    for same_lock, _, other, builds in sorted(candidates, reverse=True):
        with ExitStack() as locks:
            # Cargo is using it: its files and their times change while they are cloned.
            if not all(lock_profile(profile, locks) for profile in builds):
                continue
            # A dist build takes about 2 GiB. Never duplicate a large history of
            # debug builds or spend the last few GiB of free space on a copy.
            allow_copy = False
            if desktop and ours and same_lock:
                total = sum(size(p) for p in builds)
                allow_copy = total <= 3 * 1024**3 and shutil.disk_usage(root).free >= total + 4 * 1024**3
            # Cargo tags a target directory only when it creates it. cargo clean
            # needs the tag, but an existing directory may contain unrelated files.
            try:
                target.mkdir()
            except FileExistsError:
                pass
            else:
                with (target / "CACHEDIR.TAG").open("x", encoding="ascii") as tag:
                    tag.write("Signature: 8a477f597d28d172789f06886806bc55\n")
            fresh = target / f".warming-{os.getpid()}"
            fresh.mkdir()
            try:
                for profile in builds:
                    copy = fresh / profile.relative_to(other / "target")
                    copy.parent.mkdir(parents=True, exist_ok=True)
                    clone(profile, copy, allow_copy=allow_copy)
                    if not move_paths(copy, other, root):
                        break
                else:
                    if not match_times(root, other):
                        continue
                    for entry in list(fresh.iterdir()):
                        entry.rename(target / entry.name)
                    return other
            except subprocess.CalledProcessError:
                # Another worktree may have a smaller profile that fits on ext4.
                if not desktop or allow_copy:
                    raise
            finally:
                subprocess.run(["rm", "-rf", str(fresh)], check=False)
    return None
