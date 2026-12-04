#!/usr/bin/env python3
"""Start a new worktree's target/ from a copy of another worktree's build, so its first build compiles
only what differs.

Cargo judges freshness by file times and records paths relative to the package or target/, so a copied
target/ stays valid: it is copied with its times, each tracked file that is the same in both worktrees
gets the donor file's time, and every other file here is touched, so Cargo rebuilds exactly what changed.
A file a unit read from outside its package is recorded by its absolute path, which is moved to this
worktree. The units that kept the donor's path where it can't be moved are removed and built again: a
build script that watches a file by its absolute path, and code that holds one (a file include!d by it).

The donor is the other worktree with a build of the same Cargo.lock, Cargo.toml and .cargo/config.toml
whose files differ least. tools/check.sh runs this when target/ has no build yet.
"""
import argparse
import contextlib
import ctypes
import fcntl
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

# Files whose difference changes every unit's hash: a donor must match them.
SAME_BUILD = ("Cargo.lock", "Cargo.toml", ".cargo/config.toml")
# What no check reads, in target/ or target/TRIPLE: optimized profiles, documentation, scratch, per-test plugins.
SKIPPED = {"tmp", "release", "dist", "profiling", "doc", "cargo-timings", ".rustc_info.json", "plugin-fixture"}
LOCKS = {".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"}


def git(root, *args):
    return subprocess.run(["git", "-C", str(root), *args], check=True, capture_output=True).stdout


def tracked(root):
    """Path -> blob of every tracked file whose worktree copy matches the index."""
    blobs = {}
    for entry in git(root, "ls-files", "-s", "-z").split(b"\0"):
        if entry:
            meta, path = entry.split(b"\t", 1)
            mode, blob, _ = meta.split(b" ")
            if mode != b"160000":
                blobs[os.fsdecode(path)] = blob
    for path in git(root, "diff", "--name-only", "-z").split(b"\0"):
        blobs.pop(os.fsdecode(path), None)
    return blobs


def contents(path):
    """A file as Cargo reads it: TOML parsed, so comments don't count."""
    if not path.exists():
        return None
    return tomllib.loads(path.read_text()) if path.suffix == ".toml" else path.read_bytes()


def has_debug_build(root):
    debug = root / "target" / "debug"
    return (debug / ".fingerprint").is_dir() or any(debug.glob("build/*/*/fingerprint"))


def has_any_build(root):
    """Whether `root`'s target/ already holds any Cargo build (any profile or target triple)."""
    target = root / "target"
    if not target.is_dir():
        return False
    for dirpath, dirnames, _ in os.walk(target):
        dirnames[:] = [d for d in dirnames if not d.startswith(".seed")]
        if ".fingerprint" in dirnames:
            return True
        if "fingerprint" in dirnames and Path(dirpath).parent.parent.name == "build":
            return True
    return False


def pick_donor(root, ours):
    """The other worktree with a build of the same dependencies whose files differ least from these."""
    best = None
    for line in git(root, "worktree", "list", "--porcelain").decode().splitlines():
        if not line.startswith("worktree "):
            continue
        donor = Path(line[len("worktree "):])
        if donor == root or not has_debug_build(donor):
            continue
        try:
            if any(contents(donor / f) != contents(root / f) for f in SAME_BUILD):
                continue
            theirs = tracked(donor)
        except (OSError, subprocess.CalledProcessError):
            continue
        differing = sum(theirs.get(path) != blob for path, blob in ours.items())
        if best is None or differing < best[0]:
            best = (differing, donor)
    return best and best[1]


def units(target):
    """(directory, fingerprint directory, dep-info files, build-script output files) of each unit Cargo built
    into `target`, its nested targets included. Removing the directory builds the unit again. Cargo lays them
    out one of two ways: PROFILE/.fingerprint/NAME-HASH, its outputs in PROFILE/deps, examples or
    build/NAME-HASH; or PROFILE/build/NAME/HASH holding fingerprint/, out/ and run/."""
    for fingerprints in target.rglob(".fingerprint"):
        profile = fingerprints.parent
        dep_info = {}
        for d in (*profile.glob("deps/*.d"), *profile.glob("examples/*.d"), *profile.glob("build/*/*.d")):
            dep_info.setdefault(d.stem.rsplit("-", 1)[-1], []).append(d)
        for unit in fingerprints.iterdir():
            out = profile / "build" / unit.name / "output"
            yield unit, unit, dep_info.get(unit.name.rsplit("-", 1)[-1], []), [out] if out.is_file() else []
    for fingerprint in target.rglob("fingerprint"):
        unit = fingerprint.parent
        if unit.parent.parent.name == "build":
            outs = [p for p in (unit / "run" / "output", unit / "output") if p.is_file()]
            yield unit, fingerprint, list(unit.glob("out/*.d")), outs


def out_dir_unit(target, path):
    """The unit (as `units` names it) of the build script run whose OUT_DIR holds `path`, relative to target/."""
    parts = path.parts
    for i, part in enumerate(parts[:-2]):
        if part == "build" and parts[i + 2] == "out":
            return target.joinpath(*parts[:i], ".fingerprint", parts[i + 1])
        if part == "build" and parts[i + 3:i + 4] == ("out",):
            return target.joinpath(*parts[:i + 3])
    return None


def profiles(target):
    """The directories Cargo builds into and locks: target/PROFILE, target/TRIPLE/PROFILE and nested targets."""
    return [lock.parent for lock in target.rglob(".cargo-lock")]


@contextlib.contextmanager
def held(target):
    """Holds off Cargo in every profile of `target`; waits for a build that is running."""
    handles = []
    try:
        for profile in profiles(target):
            handle = (profile / ".cargo-lock").open("a")
            handles.append(handle)
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                print(f"seed-target: waiting for the build in {profile}", file=sys.stderr, flush=True)
                fcntl.flock(handle, fcntl.LOCK_EX)
        yield
    finally:
        for handle in handles:
            handle.close()


def copy_target(donor_target, target):
    """Copies the donor's target/ with its file times, using copy-on-write clones on APFS/btrfs/xfs when
    available and leaving out what no check reads."""
    def ignore(directory, names):
        depth = len(Path(directory).relative_to(donor_target).parts)
        return [n for n in names if n in LOCKS or n == "incremental" or n.startswith(".seed") or (depth < 2 and n in SKIPPED)]

    # Linux FICLONE ioctl or macOS clonefile(2); disabled after the first EOPNOTSUPP/EXDEV so ext4 pays nothing.
    cow = [sys.platform.startswith("linux") or sys.platform == "darwin"]
    mac_clone = ctypes.CDLL("libSystem.B.dylib").clonefile if sys.platform == "darwin" else None

    def copy_file(src, dst):
        if cow[0] and not os.path.islink(src):
            if mac_clone is not None:
                if mac_clone(os.fsencode(src), os.fsencode(dst), 0) == 0:
                    shutil.copystat(src, dst, follow_symlinks=False)
                    return dst
                cow[0] = False
            else:
                try:
                    with open(src, "rb") as sf, open(dst, "wb") as df:
                        fcntl.ioctl(df.fileno(), 0x40049409, sf.fileno())
                    shutil.copystat(src, dst, follow_symlinks=False)
                    return dst
                except OSError:
                    try:
                        os.unlink(dst)
                    except OSError:
                        pass
                    cow[0] = False
        return shutil.copy2(src, dst)

    shutil.copytree(donor_target, target, symlinks=True, ignore=ignore, copy_function=copy_file, dirs_exist_ok=True)


def code_has(path, needle):
    """Whether a unit's compiled code holds the donor's path; an rlib's metadata member, which records its
    directory, is left out."""
    try:
        data = path.read_bytes()
    except OSError:
        return False
    if not data.startswith(b"!<arch>\n"):
        return needle in data
    at = 8
    while at + 60 <= len(data):
        size = int(data[at + 48:at + 58])
        if not data[at:at + 16].startswith(b"lib.rmeta") and needle in data[at + 60:at + 60 + size]:
            return True
        at += 60 + size + (size & 1)
    return False


def rebased(data, old, new):
    """Cargo's encoded dep-info `data` with each path and value under `old` moved under `new`: each is a string
    after its u32 length. None if an occurrence is not such a string."""
    out, at = bytearray(), 0
    i = data.find(old)
    while i >= 0:
        size = int.from_bytes(data[i - 4:i], "little") if i >= 4 else 0
        end = i + size
        if size < len(old) or end > len(data) or (size > len(old) and data[i + len(old)] != ord("/")):
            return None
        value = new + data[i + len(old):end]
        out += data[at:i - 4] + len(value).to_bytes(4, "little") + value
        at = end
        i = data.find(old, end)
    return bytes(out + data[at:])


def adopt_units(target, donor_root, donor_target, root):
    """Moves the paths the units recorded from the donor to this worktree; returns the directories of the units
    that kept the donor's path where it can't be moved: in their code, build-script output, or a fingerprint
    Cargo hashes."""
    needle, ours = os.fsencode(donor_root), os.fsencode(root)
    found = list(units(target))
    stale, dep_files = set(), []
    for unit, fingerprint, dep_infos, build_outputs in found:
        # Cached compiler messages (output-*) are only replayed. Encoded dep-info (dep-*) names the files a unit
        # read, outside its package by their absolute path; Cargo only checks their times.
        for f in fingerprint.iterdir():
            if f.is_file() and not f.name.startswith("output-") and needle in f.read_bytes():
                if f.name.startswith("dep-"):
                    dep_files.append((unit, f))
                else:
                    stale.add(unit)
        if any(needle in out.read_bytes() for out in build_outputs):
            stale.add(unit)
        for dep_info in dep_infos:
            lines = dep_info.read_bytes().splitlines()
            leaked = [line.split(b"=", 1)[1] for line in lines
                      if line.startswith(b"# env-dep:") and b"=" in line and needle in line.split(b"=", 1)[1]]
            if not leaked:
                continue
            outputs = [Path(os.fsdecode(line.split(b": ", 1)[0].replace(b"\\ ", b" ")))
                       for line in lines if b": " in line and not line.startswith(b"#")]
            outputs = [target / o.relative_to(donor_target) for o in outputs if o.is_relative_to(donor_target)]
            if not any(code_has(o, needle) for o in outputs if o.suffix not in (".d", ".rmeta")):
                continue
            stale.add(unit)
            # The build script whose generated code holds the path runs again too.
            for value in leaked:
                path = Path(os.fsdecode(value))
                if path.is_relative_to(donor_target):
                    stale.add(out_dir_unit(target, path.relative_to(donor_target)))
    stale &= {unit for unit, _, _, _ in found}
    for unit, f in dep_files:
        if unit not in stale:
            moved = rebased(f.read_bytes(), needle, ours)
            if moved is None:
                stale.add(unit)
            else:
                # Cargo compares the files' times with the dep-info's own, so it keeps the donor build's.
                kept = f.stat()
                f.write_bytes(moved)
                os.utime(f, ns=(kept.st_atime_ns, kept.st_mtime_ns))
    return stale


@contextlib.contextmanager
def recipient_lock(root):
    """Serializes concurrent seeders in `root` using a lockfile inside its private git directory."""
    git_dir = Path(git(root, "rev-parse", "--git-dir").decode().strip())
    if not git_dir.is_absolute():
        git_dir = root / git_dir
    with (git_dir / "nori-seed.lock").open("a") as handle:
        fcntl.flock(handle, fcntl.LOCK_EX)
        yield


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--from", dest="donor", type=Path, help="the worktree to copy from (default: the closest)")
    args = parser.parse_args()
    root = Path(git(Path.cwd(), "rev-parse", "--show-toplevel").decode().strip())
    if has_any_build(root):
        return 0
    with recipient_lock(root):
        if has_any_build(root):
            return 0
        ours = tracked(root)
        donor = args.donor.resolve() if args.donor else pick_donor(root, ours)
        if donor is None:
            print("seed-target: no finished build of the same dependencies to start from", file=sys.stderr)
            return 0
        print(f"seed-target: copying {donor}/target", file=sys.stderr, flush=True)
        donor_target = donor / "target"
        target = root / "target"
        # Built aside and moved in at the end: an interrupted copy leaves no half-written unit Cargo trusts.
        staging = target / ".seed"
        shutil.rmtree(staging, ignore_errors=True)
        with held(donor_target):
            # Read while the donor can't build, so its outputs match these files.
            theirs = tracked(donor)
            copy_target(donor_target, staging)
            same = {path: os.stat(donor / path, follow_symlinks=False) for path, blob in ours.items() if theirs.get(path) == blob}
        for path, source in same.items():
            os.utime(root / path, ns=(source.st_atime_ns, source.st_mtime_ns), follow_symlinks=False)
        # Everything else here is newer than the copied build.
        changed = git(root, "diff", "--name-only", "-z").split(b"\0") + git(root, "ls-files", "-z", "--others", "--exclude", "/target/").split(b"\0")
        for path in [*(p for p in ours if p not in same), *(os.fsdecode(p) for p in changed if p)]:
            if os.path.lexists(root / path):
                os.utime(root / path, follow_symlinks=False)
        stale = adopt_units(staging, str(donor), donor_target, str(root))
        for unit in stale:
            shutil.rmtree(unit)
        for entry in staging.iterdir():
            if not (target / entry.name).exists():
                entry.rename(target / entry.name)
        shutil.rmtree(staging)
        print(f"seed-target: {len(ours) - len(same)} files differ from {donor}; they and {len(stale)} units that kept "
              "its path build again", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
