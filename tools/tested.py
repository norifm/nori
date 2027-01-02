#!/usr/bin/env python3
"""Skip test programs that came out the same as when their tests last passed.

An edit in a shared crate rebuilds every program above it, but the linker leaves out what a program never
calls: after most edits nearly all of them are byte for byte the same, and their tests can only give the same
answer. A program's key is its bytes, those of the binaries it starts, and the files its tests can read.

  tools/tested.py RECORD CARGO_METADATA [NEXTEST ARGS...]    as CI runs it (.github/actions/nextest.sh)
"""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

from affected import ALWAYS, CHECKS, EVERYWHERE, READ_BY, checkout_only, workspace

# The plugin host's tests compile these while they run. Other Rust sources only reach a test through its program.
COMPILED_BY_TESTS = ("crates/plugins/fixture/", "crates/plugin-sdk/")
# The record is one for every checkout of this user, whose programs are the same at the same sources. Enough
# keys for the edits and branches of all of them.
RECORD = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache", "nori-tests/passed.json")
KEEP = 100


def git_paths(*args):
    return [os.fsdecode(p) for p in subprocess.check_output(["git", *args, "-z"]).split(b"\0") if p]


def add_file(digest, path):
    digest.update(os.fsencode(path) + b"\0")
    path = Path(path)
    try:
        mode = path.lstat().st_mode
        if stat.S_ISLNK(mode):
            digest.update(os.fsencode(os.readlink(path)) + b"\0")
        if path.is_file():
            digest.update(mode.to_bytes(4, "little"))
            digest.update(hashlib.sha256(path.read_bytes()).digest())
    except FileNotFoundError:
        pass


class Inputs:
    """Digests of what builds and tests read: `shared` by every crate, `tree` by the repository checks, and each
    crate's `sources`, or only what its tests can `read` while they run."""

    def __init__(self, packages, context):
        self.shared, self.tree = hashlib.sha256(), hashlib.sha256()
        self.sources = {name: hashlib.sha256() for name in packages.values()}
        self.read = {name: hashlib.sha256() for name in packages.values()}
        for path in sorted(set(git_paths("ls-files", "--cached", "--others", "--exclude-standard"))):
            crate = next((name for directory, name in packages.items() if path.startswith(directory)), None)
            crates = {crate} if crate else set()
            for prefix, names in READ_BY.items():
                if path.startswith(prefix):
                    crates.update(self.sources.keys() & set(names))
            if path == CHECKS and os.getenv("NORI_TESTED"):
                # Repository checks read the entire workflow. Other programs only
                # depend on shared settings and the job running them.
                from ci_checks import workflow_inputs
                add_file(self.tree, path)
                job = workflow_inputs(None, Path(path).read_bytes(), ("rust",))["rust"]
                self.shared.update(hashlib.sha256(job).digest())
            elif checkout_only(path) or not crates and not path.startswith(EVERYWHERE):
                add_file(self.tree, path)
            # Every manifest can affect feature unification, including in an unrelated crate.
            elif not crates or Path(path).name == "Cargo.toml":
                add_file(self.shared, path)
            else:
                for name in crates:
                    add_file(self.sources[name], path)
                    if not path.endswith(".rs") or path.startswith(COMPILED_BY_TESTS):
                        add_file(self.read[name], path)
        for name, digest in sorted(self.sources.items()):
            self.tree.update(name.encode() + b"\0" + digest.digest())
        cargo_home = Path(os.getenv("CARGO_HOME", Path.home() / ".cargo"))
        for cargo_dir in dict.fromkeys([*(p / ".cargo" for p in Path.cwd().parents), cargo_home]):
            for name in ("config", "config.toml"):
                add_file(self.shared, cargo_dir / name)
        self.shared.update(json.dumps(context).encode())

    @classmethod
    def with_tools(cls, packages, context):
        # Read the checkout while the tools start. Hash their replies in a fixed order.
        commands = (["rustc", "-vV"], ["cargo", "-vV"], ["cargo", "nextest", "--version"],
                    ["rustup", "target", "list", "--installed"], ["ffmpeg", "-version"])
        with ThreadPoolExecutor(max_workers=len(commands)) as pool:
            versions = [pool.submit(subprocess.check_output, cmd, stderr=subprocess.DEVNULL)
                        for cmd in commands if shutil.which(cmd[0])]
            inputs = cls(packages, context)
        for version in versions:
            inputs.shared.update(version.result() + b"\0")
        return inputs

    def key(self, name, dependencies, files, *more):
        """A key over the shared inputs and the `files` of `name` and every crate below it."""
        digest = self.shared.copy()
        if name == ALWAYS:
            digest.update(self.tree.digest())
        else:
            unseen, seen = {name}, set()
            while unseen:
                dep = unseen.pop()
                seen.add(dep)
                unseen.update(dependencies[dep] - seen)
            for dep in sorted(seen):
                digest.update(dep.encode() + b"\0" + files[dep].digest())
        for part in more:
            digest.update(part)
        return digest.hexdigest()


def crate_of(program):
    return program.partition("::")[0]


def program_keys(listing, inputs, dependencies, crates=None):
    """The key of each test program in `nextest list --list-type binaries-only`, of `crates` or all of them."""
    meta = listing["rust-build-meta"]
    programs = {name: at for name, at in listing["rust-binaries"].items() if crates is None or crate_of(name) in crates}
    started = {package: [Path(meta["target-directory"], binary["path"]) for binary in binaries]
               for package, binaries in meta["non-test-binaries"].items()}
    files = {name: [Path(at["binary-path"]), *started.get(at["package-id"], [])] for name, at in programs.items()}

    def content(path):
        with path.open("rb") as file:
            return hashlib.file_digest(file, "sha256").digest()

    unique = sorted({path for paths in files.values() for path in paths})
    with ThreadPoolExecutor(max_workers=4) as pool:
        digests = dict(zip(unique, pool.map(content, unique)))
    return {name: inputs.key(crate_of(name), dependencies, inputs.read, *(digests[path] for path in paths))
            for name, paths in files.items()}


def run(metadata, binaries, keys, record, options=(), again=False):
    """Run the tests of the programs in `keys`, but for those with a key in `record` unless they run `again`.
    Returns nextest's exit code and records the programs that passed."""
    saved = {} if again else load(record)
    pending = {name for name, key in keys.items() if key not in saved.get(name, ())}
    if len(pending) < len(keys):
        print(f"Skipped {len(keys) - len(pending)} of {len(keys)} test programs: "
              "they are the same as when they last passed", flush=True)
    if not pending:
        return 0
    given = ["--cargo-metadata", metadata, "--binaries-metadata", binaries,
             "-E", " | ".join(f"binary_id(={name})" for name in sorted(pending)), "--no-tests=pass"]
    report = Path(json.loads(Path(metadata).read_text())["target_directory"], "nextest/default/junit.xml")
    report.unlink(missing_ok=True)
    # Without stopping at the first failure: one run then shows them all, and the programs that passed stay passed.
    code = subprocess.run(["cargo", "nextest", "run", *given, "--no-fail-fast", *options]).returncode
    if code == 0 and os.getenv("NORI_TESTED") and report.is_file():
        # Tests overlap. Sum their durations to show which programs kept the runners busy.
        totals = []
        for suite in ET.parse(report).iter("testsuite"):
            cases = [(float(case.get("time", 0)), case.get("name")) for case in suite.findall("testcase")]
            if cases:
                totals.append((sum(t for t, _ in cases), suite.get("name"), max(cases)))
        for total, name, (seconds, slowest) in sorted(totals, reverse=True)[:5]:
            print(f"{name} summed {total:.2f} test-seconds, longest {slowest} ({seconds:.2f}s)", flush=True)
    good = pending if code == 0 else passed(report, given) & pending if report.exists() else set()
    # Read it again: another checkout may have added to it.
    saved = load(record)
    for name in good:
        saved[name] = [*(key for key in saved.get(name, []) if key != keys[name]), keys[name]][-KEEP:]
    store(record, saved)
    return code


def passed(report, given):
    """The programs in a failed run's report whose tests all ran and passed."""
    listed = subprocess.run(["cargo", "nextest", "list", *(arg for arg in given if arg != "--no-tests=pass"),
                             "--message-format", "json"], capture_output=True)
    if listed.returncode:
        return set()
    wanted = {name: sum(not case["ignored"] and case["filter-match"]["status"] == "matches"
                        for case in suite.get("testcases", {}).values())
              for name, suite in json.loads(listed.stdout)["rust-suites"].items()}
    good = set()
    for suite in ET.parse(report).getroot().iter("testsuite"):
        cases = suite.findall("testcase")
        broken = any(case.find(kind) is not None for case in cases for kind in ("failure", "error", "skipped"))
        if not broken and len(cases) == wanted.get(suite.get("name")):
            good.add(suite.get("name"))
    return good


def load(path):
    try:
        saved = json.loads(Path(path).read_text())
        return saved if isinstance(saved, dict) else {}
    except (OSError, ValueError):
        return {}


def store(path, saved):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(f".{os.getpid()}")
    tmp.write_text(json.dumps(saved) + "\n")
    tmp.replace(path)


def dependencies_of(users):
    below = {name: set() for name in users}
    for dep, dependents in users.items():
        for name in dependents:
            below[name].add(dep)
    return below


def workspace_checks(mode, build):
    """Reuse the current job's dependencies for examples and doctests."""
    workspace = ["--workspace", "--exclude", "nori-desktop", "--exclude", "nori-desktop-ui", "--exclude", "nori-glsl"]
    # Only nextest uses the RAM disk. Rustdoc may need to execute binaries in its temporary directory.
    env = os.environ.copy()
    env.pop("TMPDIR", None)
    if mode in ("examples", "examples-and-docs"):
        # Selecting only examples changes how Cargo builds proc macros and
        # recompiles their users. Keep the exact targets nextest just built.
        subprocess.run(["cargo", "build", *build, "--profile", "test", "--examples"], env=env, check=True)
        if mode == "examples":
            return
    elif mode != "docs":
        raise ValueError(f"Unknown workspace checks: {mode}")
    # Cargo skips the mobile cdylib and staticlib, but their feature choices
    # keep rustdoc from building another copy of Cranelift and Wasmtime.
    subprocess.run(["cargo", "test", *workspace, "--doc"], env=env, check=True)


def main():
    record, metadata, *args = sys.argv[1:]
    build, options, crates = [], [], None
    rest = iter(args)
    for arg in rest:
        if arg == "-E":  # As tools/affected.py --tests prints it.
            crates = {part.removeprefix("package(").removesuffix(")") for part in next(rest).split(" | ")}
        elif arg == "--test-threads":
            options += [arg, next(rest)]
        elif not arg.startswith("--no-tests"):
            build.append(arg)
    packages, users = workspace()
    # The workflows and actions, which set a job's variables, are files too. Only the image is not.
    inputs = Inputs.with_tools(packages, [os.environ.get("ImageOS"), os.environ.get("ImageVersion")])
    with tempfile.TemporaryDirectory(prefix="nori-tested-") as scratch:
        binaries = Path(scratch, "binaries.json")
        with binaries.open("wb") as out:
            built = subprocess.run(["cargo", "nextest", "list", "--cargo-metadata", metadata, *build,
                                    "--list-type", "binaries-only", "--message-format", "json"], stdout=out)
        if built.returncode:
            return built.returncode
        keys = program_keys(json.loads(binaries.read_text()), inputs, dependencies_of(users), crates)
        code = run(metadata, binaries, keys, record, options)
        # Both nextest and Cargo use the full runner. Compiling examples or
        # doctests during integration tests also distorts their timeouts.
        if code == 0 and (mode := os.getenv("NORI_WORKSPACE_CHECKS")):
            workspace_checks(mode, build)
        return code


if __name__ == "__main__":
    sys.exit(main())
