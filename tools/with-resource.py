#!/usr/bin/env python3
"""Queue expensive host work or exclusive device checks across agent worktrees."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time


# Builds share these slots. The second opens only while the machine has room for another build: a build
# at -j4 peaks at about 10 GB (rustc on the Slint crate, mold on the test binaries).
BUILD_SLOTS = ("build", "build#2")
# A cargo command on named packages may also take this one, so it need not wait out two long builds.
SMALL_SLOT = "build-small"
SMALL_JOBS = 2
# More packages than this is a long build, which would hold the small slot like a workspace one.
SMALL_PACKAGES = 3
# The variable and default GiB of MemAvailable that open a slot; the first is always open. The small
# slot's is half the second's, for half the jobs.
SLOT_ROOM = {BUILD_SLOTS[1]: ("NORI_BUILD_SECOND_SLOT_GIB", 12), SMALL_SLOT: ("NORI_BUILD_SMALL_SLOT_GIB", 6)}


def lock_file(directory, resource):
    return (directory / hashlib.sha256(resource.encode()).hexdigest()).open("a+")


def try_lock(directory, resource):
    """The resource's lock, taken, or None when another process holds it."""
    lock = lock_file(directory, resource)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        lock.close()
        return None
    return lock


def room_for_another_build(meminfo, slot=BUILD_SLOTS[1]):
    """Whether /proc/meminfo's text shows the memory available that opens the slot."""
    variable, default = SLOT_ROOM[slot]
    wanted = float(os.environ.get(variable, default)) * 1024 * 1024
    for line in meminfo.splitlines():
        if line.startswith("MemAvailable:"):
            return int(line.split()[1]) >= wanted
    return False


def scoped_to_packages(command):
    """Whether it is a cargo command on a few named packages and not on the whole workspace."""
    options = command[1:command.index("--") if "--" in command else None]
    named = sum(option.startswith(("-p", "--package=")) or option == "--package" for option in options)
    return (Path(command[0]).name == "cargo" and 0 < named <= SMALL_PACKAGES
            and not {"--workspace", "--all"} & set(options))


def with_few_jobs(command):
    """The cargo command with its job flags, which beat CARGO_BUILD_JOBS, lowered to SMALL_JOBS."""
    lowered = list(command)
    for index in range(1, command.index("--") if "--" in command else len(command)):
        match = re.fullmatch(r"(-j|--jobs=|--build-jobs=)?(\d+)", command[index])
        if match and (match[1] or command[index - 1] in ("-j", "--jobs", "--build-jobs")):
            lowered[index] = f"{match[1] or ''}{min(int(match[2]), SMALL_JOBS)}"
    return lowered


def take_build_slot(directory, small):
    """A build slot's lock and its name: the first free one, any but the first only when memory allows.
    The small slot, tried last, is only for a `small` command."""
    waiting = False
    while True:
        for slot in (*BUILD_SLOTS, SMALL_SLOT) if small else BUILD_SLOTS:
            if slot in SLOT_ROOM:
                try:
                    meminfo = Path("/proc/meminfo").read_text()
                except OSError:
                    meminfo = ""
                if not room_for_another_build(meminfo, slot):
                    continue
            lock = try_lock(directory, slot)
            if lock:
                return lock, slot
        if not waiting:
            print("waiting for nori resource: build", file=sys.stderr, flush=True)
            waiting = True
        time.sleep(0.2)


def worktree_roots(porcelain):
    """The absolute path of every worktree in `git worktree list --porcelain` output."""
    return sorted(line[len("worktree "):] for line in porcelain.splitlines() if line.startswith("worktree /"))


def supports_basedirs(version_output):
    """Whether `sccache --version` output names 0.21 or newer, the first with basedirs for Rust."""
    try:
        major, minor = (int(part) for part in version_output.split()[-1].split(".")[:2])
    except (IndexError, ValueError):
        return False
    return (major, minor) >= (0, 21)


def server_basedirs(stats_json):
    """The basedirs a running server reports in `sccache --show-stats --stats-format json`, or None."""
    try:
        return sorted(path.rstrip("/") for path in json.loads(stats_json)["basedirs"])
    except (ValueError, KeyError, TypeError, AttributeError):
        return None


def server_listening():
    """Whether an sccache server is up, asked without starting one (`--show-stats` would start one that
    ignores SCCACHE_BASEDIRS)."""
    with socket.socket() as probe:
        probe.settimeout(0.5)
        return probe.connect_ex(("127.0.0.1", int(os.environ.get("SCCACHE_SERVER_PORT", "4226")))) == 0


def share_sccache_across_worktrees(directory, slot):
    """Point sccache at every worktree as a basedir, so they hit each other's workspace crates.

    The server reads SCCACHE_BASEDIRS when it starts. The list is written beside the locks, where
    tools/sccache.sh reads it for every compile, so each start carries it. A server running with other
    basedirs (a new worktree) is stopped; the next compile starts it again. Only the first slot's holder
    stops it, after waiting for the other slots to be idle; a build in another slot meanwhile compiles with
    misses.
    """
    if shutil.which("sccache") is None:
        return
    version = subprocess.run(["sccache", "--version"], capture_output=True, text=True).stdout
    listing = subprocess.run(["git", "-C", str(Path(__file__).parent), "worktree", "list", "--porcelain"],
                             capture_output=True, text=True).stdout
    roots = worktree_roots(listing)
    if not supports_basedirs(version) or not roots:
        return
    os.environ["SCCACHE_BASEDIRS"] = ":".join(roots)
    written = directory / f"sccache-basedirs.{os.getpid()}"
    written.write_text(os.environ["SCCACHE_BASEDIRS"] + "\n")
    written.replace(directory / "sccache-basedirs")
    if not server_listening():
        return
    stats = subprocess.run(["sccache", "--show-stats", "--stats-format", "json"], capture_output=True, text=True).stdout
    if server_basedirs(stats) != roots and slot == BUILD_SLOTS[0]:
        others = [lock_file(directory, other) for other in (*BUILD_SLOTS[1:], SMALL_SLOT)]
        for other in others:
            fcntl.flock(other, fcntl.LOCK_EX)
        subprocess.run(["sccache", "--stop-server"], capture_output=True)
        for other in others:
            other.close()


def main():
    if len(sys.argv) < 3:
        sys.exit("usage: with-resource.py build|device:SERIAL[,RESOURCE...] COMMAND [ARG...]")
    resources = sorted(set(sys.argv[1].split(",")))
    command = sys.argv[2:]
    inherited = set(filter(None, os.environ.get("NORI_HELD_RESOURCES", "").split(",")))
    directory = Path(tempfile.gettempdir()) / f"nori-resources-{os.getuid()}"
    directory.mkdir(mode=0o700, exist_ok=True)
    locks = []
    if resources == ["device"]:
        devices = os.environ.get("NORI_E2E_DEVICES", os.environ.get("ANDROID_SERIAL", "emulator-5554")).split(",")
        if not devices or any(not device.strip() for device in devices):
            sys.exit("NORI_E2E_DEVICES must contain device serials")
        devices = [device.strip() for device in devices]
        waiting = False
        selected = "device:" + os.environ.get("ANDROID_SERIAL", "")
        if selected in inherited:
            resources = [selected]
        while resources == ["device"] and not locks:
            for device in devices:
                resource = f"device:{device}"
                lock = try_lock(directory, resource)
                if lock is None:
                    continue
                locks.append(lock)
                resources = [resource]
                os.environ["ANDROID_SERIAL"] = device
                break
            if not locks:
                if not waiting:
                    print("waiting for a nori emulator", file=sys.stderr, flush=True)
                    waiting = True
                time.sleep(0.2)
    for resource in resources:
        if locks and resource.startswith("device:") and sys.argv[1] == "device":
            continue
        if resource in inherited:
            continue
        if resource == "build":
            lock, slot = take_build_slot(directory, scoped_to_packages(command))
            locks.append(lock)
            if slot == SMALL_SLOT:
                os.environ["CARGO_BUILD_JOBS"] = str(SMALL_JOBS)
                command = with_few_jobs(command)
            share_sccache_across_worktrees(directory, slot)
            continue
        lock = try_lock(directory, resource)
        if lock is None:
            print(f"waiting for nori resource: {resource}", file=sys.stderr, flush=True)
            lock = lock_file(directory, resource)
            fcntl.flock(lock, fcntl.LOCK_EX)
        locks.append(lock)
    env = dict(os.environ, NORI_HELD_RESOURCES=",".join(sorted(inherited | set(resources))))
    child = subprocess.Popen(command, env=env, start_new_session=True)

    def forward(signum, _frame):
        try:
            os.killpg(child.pid, signum)
        except ProcessLookupError:
            pass

    for signum in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(signum, forward)
    code = child.wait()
    for lock in locks:
        lock.close()
    return code if code >= 0 else 128 - code


if __name__ == "__main__":
    sys.exit(main())
