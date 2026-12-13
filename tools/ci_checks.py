"""Select CI jobs for the complete change against the base commit."""
import json
import os
import re
import subprocess

from affected import ALWAYS, READ_BY, affected, workspace

CLIENT_JOBS = {"rust", "clippy", "desktop", "web", "android", "ipod", "windows"}
ALL = CLIENT_JOBS | {"nix"}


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
    if "nori-desktop" in tests or touches("tools/desktop-window-", "tools/touchpad-swipe.py", "tools/desktop-app.py"):
        jobs.add("desktop")
    if "nori-host" in tests:
        jobs.add("windows")

    build_tools = ("tools/with-resource.py", "tools/incremental.py", "tools/sccache_roots.py")
    fonts = "android/app/src/main/res/font/"
    if "nori-web" in tests or touches(
        "web/", "tools/check.sh", "tools/wasm-clang.sh", "tools/dev-server.sh", fonts, *build_tools,
    ):
        jobs.add("web")
    # Gradle runs the binding generator separately from nori-android.
    if "nori-android" in builds or touches(
        "android/", "crates/uniffi-bindgen/", "gradle", "build.gradle.kts", "settings.gradle.kts",
        "tools/android-startup.sh", "tools/app.sh", "tools/feature-e2e.sh", "tools/smoke.sh",
        "tools/e2e-lib.sh", "tools/ui-dump.sh", "tools/dev-server.sh", "tools/dev-user.py",
        "tools/lying-proxy.py", "tools/UiDump.java", "tools/test-avd.sh", "tools/emulator.sh", *build_tools,
    ):
        jobs.add("android")
    if "nori-ios" in builds or touches(
        "ios/", "tools/ipod.sh", "tools/ios-build/", "android/app/src/main/assets/licences/", fonts, *build_tools,
    ):
        jobs.add("ipod")
    return jobs, tests


def runner_jobs(jobs, tests):
    """The changes job can test and lint nori-testdir without installing client dependencies."""
    if "rust" in jobs and tests == {ALWAYS}:
        return jobs - {"rust", "clippy"}, True
    return jobs, False


if __name__ == "__main__":
    paths = changed_paths(os.environ.get("BASE"))
    jobs, tests = select(paths, *workspace())
    jobs, repository = runner_jobs(jobs, tests)
    print("Selected jobs:", ", ".join(sorted(jobs)) or "quick checks only")
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print("repository=" + json.dumps(repository), file=out)
        print("jobs=" + json.dumps(sorted(jobs)), file=out)
        print("tests=" + " | ".join(f"package({name})" for name in sorted(tests or [])), file=out)
