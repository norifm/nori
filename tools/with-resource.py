#!/usr/bin/env python3
"""Queue expensive host work or exclusive device checks across agent worktrees."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time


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


def share_sccache_across_worktrees():
    """Point sccache at every worktree as a basedir, so they hit each other's workspace crates.

    The server reads SCCACHE_BASEDIRS when it starts, so one running with other basedirs (a new worktree, or
    started by a compile outside the queue) is stopped; the next compile starts it again with the list in its
    environment. Only called holding the build lock, when no queued compile is running.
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
    if not server_listening():
        return
    stats = subprocess.run(["sccache", "--show-stats", "--stats-format", "json"], capture_output=True, text=True).stdout
    if server_basedirs(stats) != roots:
        subprocess.run(["sccache", "--stop-server"], capture_output=True)


def main():
    if len(sys.argv) < 3:
        sys.exit("usage: with-resource.py build|device:SERIAL[,RESOURCE...] COMMAND [ARG...]")
    resources = sorted(set(sys.argv[1].split(",")))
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
                lock = (directory / hashlib.sha256(resource.encode()).hexdigest()).open("a+")
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    lock.close()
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
        path = directory / hashlib.sha256(resource.encode()).hexdigest()
        lock = path.open("a+")
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            print(f"waiting for nori resource: {resource}", file=sys.stderr, flush=True)
            fcntl.flock(lock, fcntl.LOCK_EX)
        locks.append(lock)
    if "build" in resources and "build" not in inherited:
        share_sccache_across_worktrees()
    env = dict(os.environ, NORI_HELD_RESOURCES=",".join(sorted(inherited | set(resources))))
    child = subprocess.Popen(sys.argv[2:], env=env, start_new_session=True)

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
