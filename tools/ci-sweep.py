#!/usr/bin/env python3
"""Drop what a complete build no longer uses from a restored Cargo cache.

Each change of a manifest or of Cargo.lock gives the crates above it new build units, and the old ones stay in
target/ from one cache to the next. In four days the tests' cache grew from 0.7 to 4 GB, which took every Rust job
two minutes more to restore and pushed the nightly's caches out of the repository's 10 GB.

Cargo reads the fingerprint of every unit of a build, fresh or not, and the file system records the read.

  tools/ci-sweep.py mark     after restoring target/: forget earlier reads
  tools/ci-sweep.py sweep    after the job has built everything the cache is for: delete the units it never read
"""
import os
from pathlib import Path
import shutil
import sys

UNREAD_NS = 946_684_800_000_000_000  # 2000-01-01. Linux records a read when the last one is older than a day.


def units(target):
    """Cargo's units and their fingerprint files, for the host and for --target (Cargo 1.100's layout)."""
    # The last one is for a target folder inside this one (web/build.sh).
    for pattern in ("*/build/*/*/fingerprint", "*/*/build/*/*/fingerprint", "*/*/*/build/*/*/fingerprint"):
        for fingerprint in target.glob(pattern):
            with os.scandir(fingerprint) as entries:
                yield fingerprint.parent, [file for file in entries if file.is_file()]


def mark(target):
    for _, files in units(target):
        for file in files:
            os.utime(file, ns=(UNREAD_NS, file.stat().st_mtime_ns))


def records_reads(target):
    """Whether this file system keeps the time of a read. Windows' runners do not by default, and there every unit
    but the ones just compiled would look unused."""
    probe = target / ".ci-sweep-probe"
    probe.write_text("probe")
    try:
        os.utime(probe, ns=(UNREAD_NS, probe.stat().st_mtime_ns))
        probe.read_text()
        return probe.stat().st_atime_ns > UNREAD_NS
    finally:
        probe.unlink()


def sweep_engine_sessions(target):
    """Keep the latest compilation of each engine target, including both main and LTO data."""
    latest = {}
    sessions = (target / "debug/incremental").glob("*")
    for session in sorted(sessions, key=lambda path: path.lstat().st_mtime_ns, reverse=True):
        if session.is_symlink() or not session.is_dir():
            continue
        crate, _, version = session.name.partition("-")
        unit = version.removesuffix("-main").removesuffix("-lto")
        if crate in {"engine", "nori_engine"} and unit == latest.setdefault(crate, unit):
            continue
        shutil.rmtree(session)


def sweep(target, *, by_profile=False):
    found = list(units(target))
    if not found:
        return
    if not records_reads(target):
        print(f"ci-sweep: this file system does not record reads; keeping {len(found)} units")
        return
    if by_profile:
        # A task satisfied by Gradle never calls Cargo. Apply the no-reads safeguard to each
        # <profile>/build/<crate>/<hash> tree separately, including the host and cross builds.
        profiles = {}
        for unit, files in found:
            profiles.setdefault(unit.parents[2], []).append((unit, files))
        for group in profiles.values():
            sweep_units(group)
    else:
        sweep_units(found)


def sweep_units(found):
    unread = [unit for unit, files in found if all(file.stat().st_atime_ns <= UNREAD_NS for file in files)]
    # Nothing was built since the restore.
    if len(unread) == len(found):
        print(f"ci-sweep: none of {len(found)} units was used; keeping them")
        return
    for unit in unread:
        shutil.rmtree(unit)
    print(f"ci-sweep: removed {len(unread)} of {len(found)} units, which this build did not use")


if __name__ == "__main__":
    if sys.argv[1:] not in (["mark"], ["sweep"], ["sweep-profiles"]):
        sys.exit("usage: ci-sweep.py mark|sweep|sweep-profiles")
    target = Path(os.environ.get("CARGO_TARGET_DIR") or "target")
    if sys.argv[1] == "mark":
        mark(target)
    else:
        if os.getenv("NORI_CARGO_CACHE_TO_SAVE") == "workspace-engine":
            sweep_engine_sessions(target)
        sweep(target, by_profile=sys.argv[1] == "sweep-profiles")
