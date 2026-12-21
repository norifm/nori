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
import time


# Left to the editor, the emulator and other worktrees while a queued build runs.
SPARE_CORES = 4


@contextmanager
def job_budget(path, env):
    """Give one queued build most of the machine through a make jobserver.

    The queue already runs one build at a time, so a fixed `-j4` only leaves cores idle. Cargo and the
    rustc processes it starts share these tokens, and Cargo ignores its own `-j` when it inherits them.
    CARGO_BUILD_JOBS still caps the build, as in CI. Real `make` reads MAKEFLAGS, which stays as it was.
    """
    if "CARGO_BUILD_JOBS" in env or "CARGO_MAKEFLAGS" in env or not hasattr(os, "mkfifo"):
        yield env
        return
    jobs = max(4, (os.cpu_count() or 4) - SPARE_CORES)
    # A fixed name keeps the environment equal between runs. Only the holder of the build lock gets here,
    # so an existing pipe was left by a wrapper that was killed.
    path.unlink(missing_ok=True)
    os.mkfifo(path, 0o600)
    pipe = os.open(path, os.O_RDWR)
    try:
        # Each client may always run one job without a token.
        os.write(pipe, b"+" * (jobs - 1))
        yield dict(env, CARGO_MAKEFLAGS=f"-j --jobserver-auth=fifo:{path}")
    finally:
        os.close(pipe)
        path.unlink(missing_ok=True)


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
    root = Path(__file__).resolve().parent.parent
    outer_build = "build" in resources and "build" not in inherited
    if outer_build and os.environ.get("RUSTC_WRAPPER") != "":
        import sccache_roots
        try:
            sccache_roots.share(root)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            print(f"sccache roots: {error}", file=sys.stderr)
    env = dict(os.environ, NORI_HELD_RESOURCES=",".join(sorted(inherited | set(resources))))
    with job_budget(directory / "build-jobs", env) if outer_build else nullcontext(env) as env:
        child = subprocess.Popen(sys.argv[2:], env=env, start_new_session=True)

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
