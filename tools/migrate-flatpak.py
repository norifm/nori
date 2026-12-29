#!/usr/bin/env python3
"""Copy nori's old Flatpak profiles before the first launch of fm.nori.nori."""
from contextlib import ExitStack
import fcntl
from pathlib import Path
import shutil
import tempfile


def migrate(apps):
    old = apps / "com.norifm.nori" / "data"
    new = apps / "fm.nori.nori" / "data"
    profiles = [old / name for name in ("nori", "nori-terminal") if (old / name).is_dir()]
    if not profiles:
        raise SystemExit(f"No nori profiles found in {old}.")
    if new.parent.is_symlink() or new.is_symlink() or (new.exists() and any(new.iterdir())):
        raise SystemExit(f"Won't overwrite {new}. Keep both copies and check the new profile first.")

    with ExitStack() as locks:
        for profile in profiles:
            if profile.is_symlink():
                raise SystemExit(f"Cannot copy a linked profile: {profile}")
            # Both clients hold desktop.lock while using a profile, including its SQLite files.
            lock = profile / "desktop.lock"
            if lock.exists():
                file = locks.enter_context(lock.open("rb"))
                try:
                    fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    raise SystemExit(f"Quit nori before copying {profile}.") from None

        new.parent.mkdir(mode=0o700, exist_ok=True)
        # A failed copy (for example a full disk) must not leave a partial profile at startup.
        with tempfile.TemporaryDirectory(dir=new.parent) as work:
            staged = Path(work) / "data"
            staged.mkdir(mode=0o700)
            for profile in profiles:
                shutil.copytree(profile, staged / profile.name, symlinks=True)
            staged.rename(new)
    print(f"Copied {', '.join(p.name for p in profiles)} to {new}. The originals are still in {old}.")


if __name__ == "__main__":
    try:
        migrate(Path.home() / ".var/app")
    except OSError as error:
        raise SystemExit(f"Could not copy the Flatpak data: {error}") from None
