"""Select CI jobs for the complete change against the base commit."""
import json
import os
import re
import subprocess

from affected import ALWAYS, CHECKS, READ_BY, affected, workspace

CLIENT_JOBS = {"rust", "clippy", "desktop", "web", "android", "iphone", "ipod", "windows"}
ALL = CLIENT_JOBS | {"macos-widgets", "nix"}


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
    if "nori-web" in tests or touches(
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
    iphone_shared = (
        "iphone/Shared/Iconoir.swift", "iphone/Shared/GlyphPath.swift",
        "iphone/App/Core/Say.swift", "iphone/App/Core/Model.swift",
        "iphone/App/Core/Bonjour.swift", "iphone/App/Core/SystemVolume.swift",
        "iphone/App/Look/Fonts.swift", "iphone/App/nori_ios.h", "iphone/Sound/",
    )
    if "nori-ios" in builds or touches(
        "iphone/", "tools/iphone.sh", "tools/altstore.py", "android/app/src/main/assets/licences/", fonts, *build_tools,
    ):
        jobs.add("iphone")
    if "nori-ios" in builds or touches(
        "ios/", *iphone_shared, "tools/ipod.sh", "tools/ios-build/", "android/app/src/main/assets/licences/", fonts, *build_tools,
    ):
        jobs.add("ipod")
    return jobs, tests


def runner_jobs(jobs, tests):
    """The changes job can test and lint nori-testdir without installing client dependencies."""
    if "rust" in jobs and tests == {ALWAYS}:
        return jobs - {"rust", "clippy"}, True
    return jobs, False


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


def changed_jobs(base):
    try:
        before, after = workflow(base), workflow("HEAD")
        old, new = before.pop("jobs"), after.pop("jobs")
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError, TypeError, StopIteration):
        print("::warning::Cannot compare Checks workflows. Running all checks.")
        return ALL
    if before != after or old.keys() != new.keys():
        return ALL
    changed = {job for job in new if old[job] != new[job]}
    return changed if changed <= ALL else ALL


def plan(base, dirs, users):
    paths = changed_paths(base)
    edited = set()
    if paths and CHECKS in paths:
        edited = changed_jobs(base)
        if edited == ALL:
            return ALL, None, False
        paths.remove(CHECKS)
    jobs, tests = select(paths, dirs, users)
    jobs, repository = runner_jobs(jobs, tests)
    if "rust" in edited:
        tests = None  # Exercise every shard of the changed test job.
    return jobs | edited, tests, repository


if __name__ == "__main__":
    jobs, tests, repository = plan(os.environ.get("BASE"), *workspace())
    print("Selected jobs:", ", ".join(sorted(jobs)) or "quick checks only")
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print("repository=" + json.dumps(repository), file=out)
        print("jobs=" + json.dumps(sorted(jobs)), file=out)
        print("tests=" + " | ".join(f"package({name})" for name in sorted(tests or [])), file=out)
