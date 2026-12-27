#!/usr/bin/env python3
"""Build and verify desktop/CLI packages locally or on one native worker."""
import argparse
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PLATFORMS = ("macos-aarch64", "macos-x86_64", "linux-aarch64", "linux-x86_64", "windows-x86_64")
# Windows packages build only on a Windows worker (CI); the others here too, natively or in Docker.
LOCAL = tuple(p for p in PLATFORMS if not p.startswith("windows-"))
ARCHES = {"arm64": "aarch64", "aarch64": "aarch64", "ARM64": "aarch64", "x86_64": "x86_64", "AMD64": "x86_64"}


# Links the desktop and terminal apps in a fifth of the time fat LTO takes, on every core. Playing takes the
# same CPU. The apps are larger, since only fat LTO merges equal functions of different crates. The phone apps
# keep the profile's fat LTO.
os.environ.setdefault("CARGO_PROFILE_DIST_LTO", "thin")


def run(*args, **kwargs):
    print("+ " + " ".join(str(arg) for arg in args), flush=True)
    subprocess.run([str(arg) for arg in args], check=True, **kwargs)


def confirm_cross_tests(allowed):
    print("The Linux cross-builder can compile macOS packages, but cannot run Mac rendering tests or execute the Mac apps.", flush=True)
    if allowed:
        return
    if not sys.stdin.isatty():
        raise SystemExit("Use --allow-untested-macos to acknowledge these skipped checks on a worker.")
    if input("Build macOS packages with these checks skipped? [y/N] ").strip().lower() not in ("y", "yes"):
        raise SystemExit("macOS cross-build canceled")


def macos_container(workspace, output, target_platform, jobs, package_only):
    run("docker", "build", "--build-arg", f"NORI_UID={os.getuid()}", "--build-arg", f"NORI_GID={os.getgid()}",
        "-f", ROOT / "tools/host-release/Dockerfile.macos", "-t", "nori-macos-build", ROOT / "tools/host-release")
    output.parent.mkdir(parents=True, exist_ok=True)
    run("docker", "run", "--rm", "--init",
        "--mount", f"type=bind,source={workspace},target=/workspace,readonly",
        "--mount", f"type=bind,source={ROOT},target=/tooling,readonly",
        "--mount", f"type=bind,source={output.parent},target=/output",
        "--mount", "type=volume,source=nori-macos-cache,target=/cache",
        "--env", "CARGO_HOME=/cache/cargo", "--env", "CARGO_TARGET_DIR=/cache/target",
        "--env", "NORI_DESKTOP_UPDATE_PUBLIC_KEY", "--env", "NORI_SUPPORT_URL", "--env", "NORI_STRIPE_KEY",
        "--workdir", "/workspace", "nori-macos-build",
        "python3", "/tooling/tools/host-release/build.py", "--cross-macos", "--platform", target_platform,
        "--workspace", "/workspace", "--output", "/output", "--jobs", str(jobs),
        *(["--package-only"] if package_only else []))


def macos_cross_environment(target):
    """For Cargo on Linux, with macos-cc.sh on the PATH as macos-cc and macos-cxx and a macOS SDK in SDKROOT."""
    key = target.replace("-", "_")
    return {"NORI_MACOS_TARGET": target, f"CARGO_TARGET_{key.upper()}_LINKER": "macos-cc",
            f"CC_{key}": "macos-cc", f"CXX_{key}": "macos-cxx", f"AR_{key}": "llvm-ar"}


def cross_macos(workspace, output, target_platform, jobs, package_only):
    arch = target_platform.split("-", 1)[1]
    target = f"{arch}-apple-darwin"
    environment = dict(os.environ, RUSTC_WRAPPER="", **macos_cross_environment(target))
    binaries = Path(environment["CARGO_TARGET_DIR"]) / target / "dist"
    if not package_only:
        run("cargo", "build", "--locked", "--profile", "dist", f"-j{jobs}", "--target", target,
            "-p", "nori-cli", "-p", "nori-desktop", cwd=workspace, env=environment)
    version = re.search(r'^version = "([^"]+)"', (workspace / "Cargo.toml").read_text(), re.M).group(1)
    run(sys.executable, ROOT / "tools/host-release/package.py", "--binaries", binaries,
        "--version", version, "--system", "macos", "--arch", arch, "--output", output, env=environment)
    run(sys.executable, ROOT / "tools/host-release/check.py", "--checksums-only", output, env=environment)


def test_linux(workspace, jobs, environment):
    """The Mac's code is tested by the release's workspace tests; Linux's own (MPRIS, ALSA, X11) only here."""
    run("cargo", "test", "--locked", f"-j{jobs}", "-p", "nori-cli", "-p", "nori-desktop", "-p", "nori-mpris",
        "-p", "nori-output-cpal", "--", "--test-threads=1", cwd=workspace, env=environment)


def native(workspace, output, target_platform, jobs, test, package_only, target_dir, binaries=None, compile_into=None,
           flatpak="with"):
    """Builds and packages `target_platform` on this worker. `compile_into`: only compiles, cross-compiling a
    Linux of another architecture or a Mac from Linux, and leaves the binaries there; `binaries`: packages those instead.
    `flatpak`: "with" the other packages, "without" it, or "only" it (for another architecture too)."""
    system, arch = target_platform.split("-", 1)
    current = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}[platform.system()]
    macos_on_linux = system == "macos" and current == "linux" and compile_into is not None
    cross = macos_on_linux or arch != ARCHES[platform.machine()]
    if system != current and not macos_on_linux or (system == "linux" and cross and compile_into is None and flatpak != "only"):
        raise SystemExit(f"{target_platform} requires a matching native worker")
    environment = dict(os.environ)
    if system == "windows":
        # Line tables in a PDB beside the executables, which ship without it: a hang's or a crash's minidump
        # from a user then names our functions (build/symbols, a CI artifact of its own).
        environment.update(CARGO_PROFILE_DIST_DEBUG="line-tables-only", CARGO_PROFILE_DIST_STRIP="none")
    target_dir = Path(environment.get("CARGO_TARGET_DIR", target_dir)).resolve()
    environment["CARGO_TARGET_DIR"] = str(target_dir)
    target = None
    if cross:
        target = f"{arch}-apple-darwin" if system == "macos" else f"{arch}-unknown-linux-gnu"
    if cross and system == "linux":
        gnu = f"{arch}-linux-gnu"
        variable = target.replace("-", "_")
        environment.update({f"CARGO_TARGET_{variable.upper()}_LINKER": f"{gnu}-gcc", f"CC_{variable}": f"{gnu}-gcc",
                            f"CXX_{variable}": f"{gnu}-g++", "PKG_CONFIG_ALLOW_CROSS": "1",
                            f"PKG_CONFIG_PATH_{variable}": f"/usr/lib/{gnu}/pkgconfig:/usr/share/pkgconfig"})
    if macos_on_linux:
        # The versions rustc targets on a Mac.
        environment.update(macos_cross_environment(target),
                           MACOSX_DEPLOYMENT_TARGET="11.0" if arch == "aarch64" else "10.12")
    cargo_target = ["--target", target] if target else []
    built = target_dir / target / "dist" if target else target_dir / "dist"
    if not package_only:
        if target and system == "macos":
            run("rustup", "target", "add", target)
        if test and system == "linux" and not cross:
            test_linux(workspace, jobs, environment)
        run("cargo", "build", "--locked", "--profile", "dist", f"-j{jobs}", *cargo_target,
            "-p", "nori-cli", "-p", "nori-desktop", cwd=workspace, env=environment)
        if system == "windows":
            symbols = Path(workspace) / "build" / "symbols"
            symbols.mkdir(parents=True, exist_ok=True)
            for client in ("nori-cli", "nori-desktop"):
                shutil.copy2(built / (client.replace("-", "_") + ".pdb"), symbols)
    if compile_into is not None:
        for client in ("nori-cli", "nori-desktop"):
            name = client + (".exe" if system == "windows" else "")
            shutil.copy2(built / name, Path(compile_into) / name)
        return
    binaries = Path(binaries) if binaries else built
    version = re.search(r'^version = "([^"]+)"', (workspace / "Cargo.toml").read_text(), re.M).group(1)
    linux = ["dbus-run-session", "--", sys.executable, ROOT / "tools/host-release/linux.py",
             "--binaries", binaries, "--version", version, "--arch", arch, "--output", output]
    if flatpak == "only":
        run(*linux, "--only", "flatpak", env=environment)
        return
    run(sys.executable, ROOT / "tools/host-release/package.py", "--binaries", binaries,
        "--version", version, "--arch", arch, "--output", output, env=environment)
    if system == "linux":
        run(*linux, *(["--only", "appimage"] if flatpak == "without" else []), env=environment)
    run(sys.executable, ROOT / "tools/host-release/check.py", output, env=environment)


def container(workspace, output, target_platform, jobs, test, package_only):
    arch = target_platform.split("-", 1)[1]
    output.mkdir(parents=True, exist_ok=True)
    command = ["python3", "/tooling/tools/host-release/build.py", "--workspace", "/workspace", "--native",
               "--platform", target_platform, "--output", "/output", "--jobs", str(jobs)]
    if not test:
        command.append("--no-test")
    here = ARCHES[platform.machine()]
    if arch == here or package_only:
        in_linux(here if arch == here else arch, workspace, output, command + (["--package-only"] if package_only else []))
        return
    # Compiled by this machine's own architecture, cross, and the Flatpak made here too (bwrap cannot sandbox
    # under qemu); only the rest of the packaging, which runs the binaries, is emulated.
    with tempfile.TemporaryDirectory(prefix=".binaries-", dir=output.parent) as binaries:
        inside = f"/output/{Path(binaries).name}"
        in_linux(here, workspace, output, command + ["--compile-into", inside])
        in_linux(here, workspace, output, command + ["--package-only", "--flatpak", "only", "--binaries", inside])
        in_linux(arch, workspace, output, command + ["--package-only", "--binaries", inside, "--flatpak", "without"])


def in_linux(arch, workspace, output, command):
    """Runs `command` in the Linux builder of `arch`, emulated when it is not this machine's."""
    docker_platform = {"aarch64": "linux/arm64", "x86_64": "linux/amd64"}[arch]
    image = f"nori-host-build:{arch}"
    cache = f"nori-host-{arch}-cache"
    run("docker", "build", "--platform", docker_platform, "--build-arg", f"NORI_UID={os.getuid()}",
        "--build-arg", f"NORI_GID={os.getgid()}", "-t", image, ROOT / "tools/host-release")
    run("docker", "run", "--rm", "--init", "--privileged", "--platform", docker_platform,
        "--mount", f"type=bind,source={workspace},target=/workspace,readonly",
        "--mount", f"type=bind,source={ROOT},target=/tooling,readonly",
        "--mount", f"type=bind,source={output.parent},target=/output",
        "--mount", f"type=volume,source={cache},target=/cache",
        "--mount", f"type=volume,source=nori-host-{arch}-home,target=/home/build",
        "--env", "CARGO_HOME=/cache/cargo", "--env", "CARGO_TARGET_DIR=/cache/target",
        "--env", "NORI_DESKTOP_UPDATE_PUBLIC_KEY", "--env", "NORI_SUPPORT_URL", "--env", "NORI_STRIPE_KEY",
        "--env", "SCCACHE_DIR=/cache/sccache", "--workdir", "/workspace", image, *command)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", action="append", choices=PLATFORMS, dest="platforms")
    parser.add_argument("--native", action="store_true", help="build only on the current worker, without Docker")
    parser.add_argument("--workspace", type=Path, default=ROOT, help="source checkout to compile")
    parser.add_argument("--source", help="build a committed revision instead of the working tree")
    parser.add_argument("--output", type=Path, default=ROOT / "build/host-release")
    parser.add_argument("--jobs", type=int, default=int(os.environ.get("CARGO_BUILD_JOBS") or os.cpu_count()))
    parser.add_argument("--no-test", action="store_true")
    parser.add_argument("--test-only", action="store_true", help="only run the Linux clients' tests, on this worker")
    parser.add_argument("--package-only", action="store_true", help="package already built binaries and verify them")
    parser.add_argument("--docker-macos", action="store_true", help="cross-compile macOS in Docker, including on a Mac")
    parser.add_argument("--allow-untested-macos", action="store_true", help="acknowledge skipped macOS execution checks on Linux")
    parser.add_argument("--preflight", action="store_true", help="check requirements and confirm skipped checks before building")
    parser.add_argument("--cross-macos", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--compile-into", help=argparse.SUPPRESS)
    parser.add_argument("--binaries", help=argparse.SUPPRESS)
    parser.add_argument("--flatpak", choices=("with", "without", "only"), default="with", help=argparse.SUPPRESS)
    args = parser.parse_args()
    selected = args.platforms or list(LOCAL)
    if args.native and not args.platforms:
        parser.error("--native requires --platform")
    cross_platforms = {p for p in selected if p.startswith("macos-") and
                       (args.docker_macos or platform.system() != "Darwin" or
                        ARCHES[platform.machine()] == "x86_64" and p.endswith("aarch64"))}
    # Compiled here only: a Mac packages the binaries and runs them.
    if args.native and args.compile_into:
        cross_platforms = set()
    if not args.cross_macos and cross_platforms:
        if args.native:
            parser.error("this Mac target needs the Linux Docker cross-builder; omit --native")
        confirm_cross_tests(args.allow_untested_macos)
    if not args.native and not args.cross_macos and (cross_platforms or any(p.startswith("linux-") for p in selected)) and not shutil.which("docker"):
        parser.error("local cross-platform packages need Docker")
    if args.preflight:
        return
    output = args.output.resolve()
    workspace = args.workspace.resolve()
    if args.test_only:
        test_linux(workspace, args.jobs, dict(os.environ))
        return
    target_dir = workspace / "target"
    with tempfile.TemporaryDirectory(prefix="nori-host-source-") as directory:
        if args.source:
            archive = subprocess.check_output(["git", "archive", args.source], cwd=workspace)
            workspace = Path(directory)
            run("tar", "-xf", "-", "-C", workspace, input=archive)
        for target_platform in selected:
            target_output = output / target_platform
            if args.cross_macos:
                cross_macos(workspace, target_output, target_platform, args.jobs, args.package_only)
            elif target_platform in cross_platforms:
                macos_container(workspace, target_output, target_platform, args.jobs, args.package_only)
            elif args.native or target_platform.startswith(("macos-", "windows-")):
                native(workspace, target_output, target_platform, args.jobs, not args.no_test, args.package_only, target_dir,
                       args.binaries, args.compile_into, args.flatpak)
            else:
                container(workspace, target_output, target_platform, args.jobs, not args.no_test, args.package_only)
    print(f"Desktop and CLI packages: {output}")


if __name__ == "__main__":
    main()
