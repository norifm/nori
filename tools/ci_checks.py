"""Select CI jobs for the complete change against the base commit."""
import hashlib
import json
import os
import re
import subprocess
from datetime import datetime, timedelta, timezone

from affected import ALWAYS, CHECKS, READ_BY, affected, workspace

CLIENT_JOBS = {"rust", "clippy", "desktop", "web", "android", "iphone", "windows"}
ALL = CLIENT_JOBS | {"macos-widgets", "nix"}
# Macs are scarce: a job whose files all passed before is not run on them again.
MAC_JOBS = ("iphone", "macos-widgets")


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
    if not paths:
        return set(), set()

    def touches(*prefixes):
        return any(p.startswith(prefixes) for p in paths)

    jobs = set()
    if touches("flake.nix", "flake.lock", "packaging/nix/", ".github/workflows/nix.yml", "tools/nix.py"):
        jobs.add("nix")
    fonts = "android/app/src/main/res/font/"
    if touches("macos/Widgets/", "iphone/Shared/Iconoir.swift", fonts):
        jobs.add("macos-widgets")

    tests = affected(paths, dirs, users)
    if tests is None:
        return jobs | CLIENT_JOBS, None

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
        "web/", ".github/actions/web-toolchain/", "tools/check.sh", "tools/wasm-clang.sh",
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
    if "nori-ios" in builds or touches(
        "iphone/", "tools/iphone.sh", "tools/altstore.py", "android/app/src/main/assets/licences/", fonts, *build_tools,
    ):
        jobs.add("iphone")
    return jobs, tests


def runner_jobs(jobs, tests):
    """The changes job can test and lint nori-testdir without installing client dependencies."""
    if "rust" in jobs and tests == {ALWAYS}:
        return jobs - {"rust", "clippy"}, True
    return jobs, False


def fingerprints(dirs, users, revision="HEAD"):
    """Names each Mac job's record after every file that selects the job, and the workflow."""
    digests = {job: hashlib.sha256() for job in MAC_JOBS}
    listing = subprocess.check_output(["git", "ls-tree", "-r", "-z", revision])
    for entry in filter(None, listing.split(b"\0")):
        path = os.fsdecode(entry.split(b"\t", 1)[1])
        jobs = set(MAC_JOBS) if path == CHECKS else select([path], dirs, users)[0]
        for job in jobs.intersection(MAC_JOBS):
            digests[job].update(entry + b"\0")
    return {job: f"passed-{job}-{digest.hexdigest()}" for job, digest in digests.items()}


def github(path):
    """The answer to an Actions API request, or None: the job then runs."""
    found = subprocess.run(
        ["gh", "api", f"repos/{os.environ.get('GITHUB_REPOSITORY')}/actions/{path}"], capture_output=True, text=True,
    )
    if found.returncode:
        print(f"::warning::Cannot look up earlier Mac checks: {found.stderr.strip()}")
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


def has_fresh_cache(now):
    """Whether master saved the iPhone job's Cargo cache in the last day. Only master's runs save it for everyone."""
    found = github("caches?per_page=100&key=cargo-iphone-sim-&ref=refs/heads/master")
    return found is not None and any(
        now - datetime.fromisoformat(cache["created_at"]) < timedelta(days=1) for cache in found["actions_caches"]
    )


def repeated(jobs, records):
    """The Mac jobs that passed before with the same files."""
    # Started by hand, everything runs.
    if os.environ.get("GITHUB_EVENT_NAME") not in ("pull_request", "push"):
        return set()
    passed = {job for job in jobs.intersection(MAC_JOBS) if has_passed(records[job])}
    if "iphone" in passed and os.environ.get("GITHUB_REF") == "refs/heads/master" and not has_fresh_cache(datetime.now(timezone.utc)):
        passed.remove("iphone")
    return passed


def workflow(revision):
    # The runner already uses Ruby's YAML parser for issue forms.
    source = subprocess.check_output(["git", "show", f"{revision}:{CHECKS}"])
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
    return jobs | edited, tests, repository


if __name__ == "__main__":
    crates = workspace()
    jobs, tests, repository = plan(os.environ.get("BASE"), *crates)
    records = fingerprints(*crates)
    passed = repeated(jobs, records)
    if passed:
        print("Passed before with the same files:", ", ".join(sorted(passed)))
        jobs = jobs - passed
    print("Selected jobs:", ", ".join(sorted(jobs)) or "quick checks only")
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print("repository=" + json.dumps(repository), file=out)
        print("jobs=" + json.dumps(sorted(jobs)), file=out)
        for job, record in records.items():
            print(f"{job}={record}", file=out)
        print("tests=" + " | ".join(f"package({name})" for name in sorted(tests or [])), file=out)
