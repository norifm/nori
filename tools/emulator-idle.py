#!/usr/bin/env python3
"""Stop an emulator nobody has used for a while. tools/emulator.sh starts this beside each emulator it boots.

An emulator keeps gigabytes of memory until someone stops it, and agent sessions end without doing so.

  tools/emulator-idle.py SERIAL PID MINUTES
"""
import fcntl
import hashlib
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time

CHECK_EVERY = 5 * 60
# Taps, keys and `adb shell input` count as user activity. An app opened with `am start` shows in the event log.
LAST_USED = """cat /proc/uptime; date +%s; dumpsys power | grep -m1 ' lastUserActivityTime=';
logcat -b events -v epoch -d -s wm_on_resume_called wm_restart_activity | tail -n 1"""


def adb(serial, *args):
    try:
        return subprocess.run(["adb", "-s", serial, *args], capture_output=True, text=True, timeout=30).stdout
    except (OSError, subprocess.TimeoutExpired):
        return ""


def idle_seconds(reply):
    """Seconds since the last input or opened screen in the answer to LAST_USED, or None without an answer."""
    lines = reply.splitlines()
    try:
        uptime, now = float(lines[0].split()[0]), int(lines[1])
    except (IndexError, ValueError):
        return None
    idle = uptime
    for line in lines[2:]:
        if tapped := re.search(r"lastUserActivityTime=(\d+)", line):
            idle = min(idle, uptime - int(tapped[1]) / 1000)
        elif opened := re.match(r"\s*(\d+\.\d+)\s", line):
            idle = min(idle, now - float(opened[1]))
    return max(idle, 0)


def open_lease(serial):
    """The lock tools/with-resource.py holds while a check uses the device."""
    directory = Path(tempfile.gettempdir()) / f"nori-resources-{os.getuid()}"
    directory.mkdir(mode=0o700, exist_ok=True)
    return (directory / hashlib.sha256(f"device:{serial}".encode()).hexdigest()).open("a+")


def running(serial, pid):
    """Whether `pid` is still this emulator, and not a later process or another emulator with its number."""
    found = subprocess.run(["ps", "-ww", "-o", "command=", "-p", str(pid)], capture_output=True, text=True).stdout
    return "-avd" in found and f"-port {serial.rsplit('-', 1)[-1]} " in found.strip() + " "


def stop(serial, pid):
    adb(serial, "emu", "kill")
    # One that hangs doesn't answer adb, and may not end on the first signal either.
    for signum in (signal.SIGTERM, signal.SIGKILL):
        for _ in range(30):
            if not running(serial, pid):
                return
            time.sleep(1)
        try:
            os.kill(pid, signum)
        except ProcessLookupError:
            return


def watch(serial, pid, limit, every=CHECK_EVERY):
    used = time.monotonic()
    while True:
        time.sleep(every)
        with open_lease(serial) as lease:
            try:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                used = time.monotonic()
                continue
            # Under the lease, so no new emulator takes the port meanwhile.
            if not running(serial, pid):
                return
            # Whoever took the lease since the last look used it, also to ask for an emulator that already ran.
            used = max(used, time.monotonic() - (time.time() - os.fstat(lease.fileno()).st_mtime))
            # An emulator that stopped answering counts as unused.
            idle = idle_seconds(adb(serial, "shell", LAST_USED))
            if idle is not None:
                used = max(used, time.monotonic() - idle)
            if time.monotonic() - used >= limit:
                print(f"{serial} was not used for {limit // 60:.0f} minutes: stopping it", flush=True)
                # Under the lease, so no check starts on it meanwhile.
                stop(serial, pid)
                return


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit("usage: emulator-idle.py SERIAL PID MINUTES")
    watch(sys.argv[1], int(sys.argv[2]), float(sys.argv[3]) * 60)
