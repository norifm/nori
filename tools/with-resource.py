#!/usr/bin/env python3
"""Queue expensive host work or exclusive device checks across agent worktrees."""
from contextlib import contextmanager, nullcontext
import fcntl
import hashlib
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import threading
import time


# Test executables don't use Cargo's jobserver. Split those threads between the two places.
SPARE_CORES = 4
# The second place opens on a machine with this many cores, while this much memory is free: optimizing the
# desktop interface takes 9 GB, and a build that swaps is slower than one that waits.
SECOND_BUILD_CORES = 10
SECOND_BUILD_MEMORY = 8 * 1024**3


def free_memory():
    """Bytes programs can still get without swapping, or 0 where that is unknown."""
    try:
        if sys.platform == "darwin":
            level, size = subprocess.check_output(["sysctl", "-n", "kern.memorystatus_level", "hw.memsize"]).split()
            return int(level) * int(size) // 100
        fields = dict(line.split(":") for line in Path("/proc/meminfo").read_text().splitlines())
        return int(fields["MemAvailable"].split()[0]) * 1024
    except (OSError, ValueError, KeyError, subprocess.SubprocessError):
        return 0


def try_lock(lock):
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return False
    return True


def wait_for_build(open_lock, root):
    """Take one of the two places for builds. Returns its locks and whether it is the second place.

    The first place gets the machine. The second one keeps a long build from holding up every other worktree:
    it runs beside the first at a low priority. Builds of one worktree take turns, since
    they would wait for each other's Cargo lock.
    """
    worktree, first, second = (open_lock(name) for name in (f"build:{root}", "build", "build-second"))
    waiting = False
    if not try_lock(worktree):
        print("waiting for nori resource: build", file=sys.stderr, flush=True)
        waiting = True
        fcntl.flock(worktree, fcntl.LOCK_EX)
    if try_lock(first):
        return [worktree, first], False
    if not waiting:
        print("waiting for nori resource: build", file=sys.stderr, flush=True)
    # A thread waits in line for the first place, so whoever came first gets it, while this one watches the second.
    decision, ready = threading.Lock(), threading.Event()
    settled = False

    def queue():
        fcntl.flock(first, fcntl.LOCK_EX)
        with decision:
            if settled:
                first.close()
            else:
                ready.set()

    threading.Thread(target=queue, daemon=True).start()
    while not ready.wait(1):
        if (os.cpu_count() or 1) < SECOND_BUILD_CORES or free_memory() < SECOND_BUILD_MEMORY or not try_lock(second):
            continue
        with decision:
            if not ready.is_set():
                settled = True
                return [worktree, second], True
        second.close()
        break
    return [worktree, first], False


@contextmanager
def job_budget(directory, env, second):
    """Share one make jobserver so either build can use cores the other no longer needs."""
    if "CARGO_BUILD_JOBS" in env or "CARGO_MAKEFLAGS" in env or not hasattr(os, "mkfifo"):
        yield env
        return
    cores = os.cpu_count() or 4
    tests = SPARE_CORES if second else max(4, cores - SPARE_CORES)
    path = directory / "build-jobs-shared"
    # Serialize joining and leaving. A shared lock lasts for the whole build,
    # so the first entrant after a crash can replace an abandoned pipe.
    with (directory / "jobserver-lock").open("a") as guard, (directory / "jobserver-users").open("a") as users:
        fcntl.flock(guard, fcntl.LOCK_EX)
        first = try_lock(users)
        if first:
            path.unlink(missing_ok=True)
            os.mkfifo(path, 0o600)
        pipe = os.open(path, os.O_RDWR)
        try:
            if first:
                # Each Cargo runs one job without a token. Only large machines admit two builds.
                slots = 2 if cores >= SECOND_BUILD_CORES else 1
                os.write(pipe, b"+" * (cores - slots))
            fcntl.flock(users, fcntl.LOCK_SH)
            fcntl.flock(guard, fcntl.LOCK_UN)
            yield {"NEXTEST_TEST_THREADS": str(tests), **env, "CARGO_MAKEFLAGS": f"-j --jobserver-auth=fifo:{path}"}
        finally:
            fcntl.flock(guard, fcntl.LOCK_EX)
            os.close(pipe)
            if try_lock(users):
                path.unlink(missing_ok=True)


def main():
    if len(sys.argv) < 3:
        sys.exit("usage: with-resource.py build|device:SERIAL[,RESOURCE...] COMMAND [ARG...]")
    resources = sorted(set(sys.argv[1].split(",")))
    inherited = set(filter(None, os.environ.get("NORI_HELD_RESOURCES", "").split(",")))
    directory = Path(tempfile.gettempdir()) / f"nori-resources-{os.getuid()}"
    directory.mkdir(mode=0o700, exist_ok=True)
    root = Path(__file__).resolve().parent.parent
    outer_build = "build" in resources and "build" not in inherited
    second = False
    locks = []

    def open_lock(resource):
        return (directory / hashlib.sha256(resource.encode()).hexdigest()).open("a+")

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
                lock = open_lock(resource)
                if not try_lock(lock):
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
        if resource == "build":
            held, second = wait_for_build(open_lock, root)
            locks += held
            continue
        lock = open_lock(resource)
        if not try_lock(lock):
            print(f"waiting for nori resource: {resource}", file=sys.stderr, flush=True)
            fcntl.flock(lock, fcntl.LOCK_EX)
        locks.append(lock)
    for lock in locks:
        os.utime(lock.name)  # When a device was last used, for tools/emulator-idle.py.
    if outer_build and not second and os.environ.get("RUSTC_WRAPPER") != "":
        import sccache_roots
        try:
            # Registering a new worktree can restart the server. Keep both places
            # until registration finishes, or leave it to the next solo build.
            with open_lock("build-second") as other:
                if try_lock(other):
                    sccache_roots.share(root)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            print(f"sccache roots: {error}", file=sys.stderr)
    if outer_build and os.environ.get("NORI_COLD_BUILD") != "1":
        import warm_target
        try:
            source = warm_target.warm(root, sys.argv[2:])
            if source:
                print(f"started from the build in {source}", file=sys.stderr, flush=True)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            print(f"cold build: {error}", file=sys.stderr)
    env = dict(os.environ, NORI_HELD_RESOURCES=",".join(sorted(inherited | set(resources))))
    with job_budget(directory, env, second) if outer_build else nullcontext(env) as env:
        command = ["nice", "-n", "10", *sys.argv[2:]] if second else sys.argv[2:]
        child = subprocess.Popen(command, env=env, start_new_session=True)

        def forward(signum, _frame):
            try:
                os.killpg(child.pid, signum)
            except ProcessLookupError:
                pass

        for signum in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(signum, forward)
        code = child.wait()
    if outer_build and os.environ.get("CARGO_INCREMENTAL") != "0":
        from incremental import clean_worktree
        try:
            clean_worktree(root)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            print(f"incremental cleanup: {error}", file=sys.stderr)
    for lock in locks:
        lock.close()
    return code if code >= 0 else 128 - code


if __name__ == "__main__":
    sys.exit(main())
