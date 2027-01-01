"""Select CI jobs for the complete change against the base commit."""
import hashlib
import json
import os
import re
import subprocess

from affected import ALWAYS, CHECKS, READ_BY, affected, workspace

CARGO_JOBS = {"rust", "clippy", "desktop", "web", "android", "windows"}
# The Apple apps build slowly: a job whose files all passed before is not run again.
MAC_JOBS = ("iphone", "macos-widgets")
ALL = CARGO_JOBS | set(MAC_JOBS) | {"nix"}

# Only these inputs have a narrower scope than affected()'s workspace fallback.
# Unknown actions still select every client.
NEXTEST = {"rust", "desktop", "windows"}
APT = {"rust", "clippy", "desktop", "web", "android"}
CHECK_INPUTS = {
    ".config/nextest.toml": NEXTEST,
    ".github/actions/nextest.sh": NEXTEST,
    ".github/actions/apt/action.yml": APT,
    ".github/actions/apt/install.sh": APT,
    ".github/actions/wait-artifacts.sh": {"android"},
    "tools/tested.py": {"rust"},
}


def comparison_range(env):
    """Return the diff base and the intervening first-parent commits before HEAD."""
    if env.get("GITHUB_EVENT_NAME") != "push" or env.get("GITHUB_REF") != "refs/heads/master":
        return env.get("BASE"), []
    try:
        runs = github("workflows/checks.yml/runs?event=push&branch=master&status=success&per_page=30")
        if runs is not None:
            passed = {run["head_sha"] for run in runs["workflow_runs"]}
            history = subprocess.check_output(["git", "rev-list", "--first-parent", "--max-count=64", "HEAD"], text=True)
            earlier = []
            for sha in history.splitlines()[1:]:
                if sha in passed:
                    return sha, earlier
                earlier.append(sha)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
        pass
    print("::warning::No successful master ancestor found. Running all checks.")
    return None, []


def changed_paths(base):
    """The checkout is the proposed merge on PRs. Count both sides of a rename."""
    if not base or not base.strip("0"):
        return None
    diff = subprocess.run(
        ["git", "diff", "--no-renames", "--name-only", "-z", base, "HEAD", "--"],
        stdout=subprocess.PIPE,
    )
    if diff.returncode:
        print("::warning::Cannot compare with the base commit. Running all checks.")
        return None
    return [os.fsdecode(name) for name in diff.stdout.split(b"\0") if name]


def select(paths, dirs, users):
    if paths is None:
        return ALL, None
    jobs = set()
    sources = []
    for path in paths:
        if path in CHECK_INPUTS:
            jobs.update(CHECK_INPUTS[path])
        else:
            sources.append(path)
    # A runner edit exercises the whole job even on a PR with a focused source change.
    full_rust = "rust" in jobs
    if not sources:
        return jobs, None if full_rust else set()
    paths = sources

    def touches(*prefixes):
        return any(p.startswith(prefixes) for p in paths)

    if touches("flake.nix", "flake.lock", "packaging/nix/", ".github/workflows/nix.yml", "tools/nix.py", "tools/ci_nix.py"):
        jobs.add("nix")
    fonts = "android/app/src/main/res/font/"
    apple_image = ("tools/host-release/Dockerfile.macos", "tools/host-release/apple",
                   "tools/host-release/macos-entrypoint.sh", "tools/host-release/availability.c")
    if touches("macos/Widgets/", "macos/Assets.car", "docs/brand/nori-macos.png", "tools/host-release/app.py",
               "iphone/Shared/Iconoir.swift", fonts, *apple_image):
        jobs.add("macos-widgets")
    # The automatic iPhone check compiles native sources without packaging Rust or resources.
    # Select it here so a mixed PR keeps its Swift result across changes to Cargo inputs.
    if touches("tools/host-release/iphone", "tools/host-release/apple.py", "tools/host-release/apple-swift.sh",
               "tools/host-release/apple-tools.sh") or any(
        p.startswith("iphone/") and p.endswith((".swift", ".m", ".h", ".actionsdata")) for p in paths
    ):
        jobs.add("iphone")

    tests = affected(paths, dirs, users)
    if tests is None:
        return jobs | CARGO_JOBS, None

    # Mobile builds don't read the integration tests, examples or benchmarks.
    production = [p for p in paths if not re.match(r"crates/[^/]+/(tests|examples|benches)/", p)]
    builds = affected(production, dirs, users) if production else set()

    # Rust tests also read the host scripts, Android inputs and web compression code.
    if (touches(*READ_BY, "web/compress.sh") or any(re.fullmatch(r"tools/[^/]+\.sh", p) for p in paths)
            or any(p.startswith("crates/") and p != "crates/README.md" for p in paths)):
        jobs.update(("rust", "clippy"))
    if "nori-desktop" in tests or touches("tools/desktop-window-", "tools/touchpad-swipe.py", "tools/desktop-app.py", "tools/sccache.sh"):
        jobs.add("desktop")
    if "nori-host" in tests:
        jobs.add("windows")

    build_tools = ("tools/with-resource.py", "tools/incremental.py", "tools/sccache_roots.py", "tools/sccache.sh")
    if tests & {"nori-web", "nori-web-codecs", "nori-web-letters", "nori-web-rhythm"} or touches(
        "web/", "support/worker/", ".github/actions/web-toolchain/", "tools/check.sh", "tools/wasm-clang.sh",
        "tools/dev-server.sh", fonts, *build_tools,
    ):
        jobs.add("web")
    # Gradle runs the binding generator separately from nori-android.
    if "nori-android" in builds or touches(
        ".github/workflows/android-tests.yml", ".github/actions/android-toolchain/",
        "android/", "crates/uniffi-bindgen/", "gradle", "build.gradle.kts", "settings.gradle.kts",
        "tools/android-startup.sh", "tools/app.sh", "tools/feature-e2e.sh", "tools/smoke.sh",
        "tools/e2e-lib.sh", "tools/ui-dump.sh", "tools/dev-server.sh", "tools/dev-user.py",
        "tools/lying-proxy.py", "tools/UiDump.java", "tools/test-avd.sh", "tools/emulator.sh", *build_tools,
    ):
        jobs.add("android")
    return jobs, None if full_rust else tests


def runner_jobs(jobs, tests):
    """The changes job can test and lint nori-testdir without installing client dependencies."""
    if "rust" in jobs and tests == {ALWAYS}:
        return jobs - {"rust", "clippy"}, True
    return jobs, False


def workflow_inputs(revision, entry, jobs):
    # Resolve YAML aliases before separating jobs. Fall back to the whole file
    # if we cannot tell which settings apply to each build.
    try:
        settings = parse_workflow(entry) if revision is None else workflow(revision)
        definitions = settings.pop("jobs")
        return {job: json.dumps([settings, definitions[job]], sort_keys=True).encode() for job in jobs}
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError, TypeError, StopIteration):
        return dict.fromkeys(jobs, entry)


def fingerprints(dirs, users, revision="HEAD"):
    """Names each Mac job's record after every file that selects the job, and the workflow."""
    digests = {job: hashlib.sha256() for job in MAC_JOBS}
    listing = subprocess.check_output(["git", "ls-tree", "-r", "-z", revision])
    for entry in filter(None, listing.split(b"\0")):
        path = os.fsdecode(entry.split(b"\t", 1)[1])
        if path == CHECKS:
            for job, inputs in workflow_inputs(revision, entry, MAC_JOBS).items():
                digests[job].update(inputs + b"\0")
            continue
        jobs = select([path], dirs, users)[0]
        for job in jobs.intersection(MAC_JOBS):
            digests[job].update(entry + b"\0")
    return {job: f"passed-{job}-{digest.hexdigest()}" for job, digest in digests.items()}


def github(path):
    """The answer to an Actions API request, or None: the job then runs."""
    found = subprocess.run(
        ["gh", "api", f"repos/{os.environ.get('GITHUB_REPOSITORY')}/actions/{path}"], capture_output=True, text=True,
    )
    if found.returncode:
        print(f"::warning::Cannot look up earlier checks: {found.stderr.strip()}")
        return None
    return json.loads(found.stdout)


def has_passed(record):
    """Whether a run of this repository left the record. A fork's run could leave any it likes."""
    found = github(f"artifacts?per_page=100&name={record}")
    return found is not None and any(
        artifact["name"] == record and not artifact["expired"]
        and artifact["workflow_run"]["head_repository_id"] == artifact["workflow_run"]["repository_id"]
        for artifact in found["artifacts"]
    )


def repeated(jobs, records):
    """The Mac jobs that passed before with the same files."""
    return {job for job in jobs.intersection(MAC_JOBS) if has_passed(records[job])}


def to_run(jobs, records):
    """The jobs worth a runner. Started by hand, everything runs."""
    if os.environ.get("GITHUB_EVENT_NAME") not in ("pull_request", "push"):
        return jobs
    passed = repeated(jobs, records)
    if passed:
        print("Passed before with the same files:", ", ".join(sorted(passed)))
    return jobs - passed


def workflow(revision):
    return parse_workflow(subprocess.check_output(["git", "show", f"{revision}:{CHECKS}"]))


def parse_workflow(source):
    # The runner already uses Ruby's YAML parser for issue forms.
    parsed = subprocess.check_output([
        "ruby", "-ryaml", "-rjson", "-e", "puts JSON.generate(YAML.safe_load(STDIN.read, aliases: true))",
    ], input=source)
    data = json.loads(parsed)
    # Checks after the selector run in the changes job itself.
    steps = data["jobs"]["changes"]["steps"]
    selector = next(i for i, step in enumerate(steps) if step.get("id") == "touched")
    del steps[selector + 1:]
    return data


def shared_edit(before, after, old, new):
    """The jobs an edit outside a single job reaches. Nix builds in a workflow of its own (nix.yml), where Checks'
    environment doesn't apply: only its job here and the permissions it gets can change it."""
    if old.get("nix") == new.get("nix") and before.get("permissions") == after.get("permissions"):
        return ALL - {"nix"}
    return ALL


def changed_jobs(base):
    try:
        before, after = workflow(base), workflow("HEAD")
        old, new = before.pop("jobs"), after.pop("jobs")
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError, TypeError, StopIteration):
        print("::warning::Cannot compare Checks workflows. Running all checks.")
        return ALL
    changed = {job for job in new if old.get(job) != new[job]}
    if before != after or old.keys() != new.keys() or not changed <= ALL:
        return shared_edit(before, after, old, new)
    return changed


def plan(base, dirs, users):
    paths = changed_paths(base)
    edited = set()
    if paths and CHECKS in paths:
        edited = changed_jobs(base)
        paths.remove(CHECKS)
        if edited >= ALL - {"nix"}:
            return edited | select(paths, dirs, users)[0], None, False
    jobs, tests = select(paths, dirs, users)
    jobs, repository = runner_jobs(jobs, tests)
    if "rust" in edited:
        tests = None  # Exercise every shard of the changed test job.
    elif tests:
        # Keep the Rust job for workspace doctests. Its nextest run excludes the desktop crates.
        tests = tests - {"nori-desktop", "nori-desktop-ui", "nori-glsl"}
    return jobs | edited, tests, repository


if __name__ == "__main__":
    crates = workspace()
    base, earlier = comparison_range(os.environ)
    jobs, tests, repository = plan(base, *crates)
    records = fingerprints(*crates)
    jobs = to_run(jobs, records)
    print("Selected jobs:", ", ".join(sorted(jobs)) or "quick checks only")
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print("earlier-merges=" + " ".join(earlier), file=out)
        print("repository=" + json.dumps(repository), file=out)
        print("jobs=" + json.dumps(sorted(jobs)), file=out)
        for job, record in records.items():
            print(f"{job}={record}", file=out)
        print("tests=" + " | ".join(f"package({name})" for name in sorted(tests or [])), file=out)
