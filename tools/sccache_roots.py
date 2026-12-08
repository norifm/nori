"""Let the one sccache server share workspace crates between worktrees.

The server strips each worktree's root from the paths in its cache keys (SCCACHE_BASEDIRS), so a crate
compiled in one worktree is a hit in another. It reads the roots when it starts: a queued build from a
worktree it doesn't know restarts it with every worktree's root. A compile that loses the server on the
way runs locally instead.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess


def worktrees(root):
    out = subprocess.run(["git", "-C", str(root), "worktree", "list", "--porcelain"],
                         check=True, capture_output=True, text=True).stdout
    return [line.removeprefix("worktree ") for line in out.splitlines() if line.startswith("worktree ")]


def server_env(root, roots, cargo_env, environ):
    """The server's environment: the sccache settings Cargo gives compiles, and every worktree's root."""
    sccache = {k: v for k, v in cargo_env.items() if k.startswith("SCCACHE_") and isinstance(v, str)}
    return {**environ, **sccache, "SCCACHE_BASEDIRS": ":".join(sorted({*roots, str(root)}))}


def knows(root, basedirs):
    return str(root) in {d.rstrip("/") for d in basedirs}


def share(root):
    if shutil.which("sccache") is None or "SCCACHE_BASEDIRS" in os.environ:
        return
    import tomllib
    cargo_env = tomllib.loads((root / ".cargo/config.toml").read_text()).get("env", {})
    env = server_env(root, worktrees(root), cargo_env, os.environ)
    # Starts the server with this environment if none runs.
    stats = subprocess.run(["sccache", "--show-stats", "--stats-format", "json"], env=env,
                           capture_output=True, text=True)
    basedirs = json.loads(stats.stdout).get("basedirs") if stats.returncode == 0 else None
    # An sccache without basedirs has nothing to restart for.
    if basedirs is None or knows(root, basedirs):
        return
    subprocess.run(["sccache", "--stop-server"], env=env, capture_output=True)
    subprocess.run(["sccache", "--start-server"], env=env, capture_output=True, check=True)


if __name__ == "__main__":
    share(Path(__file__).resolve().parent.parent)
