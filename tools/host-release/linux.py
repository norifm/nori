#!/usr/bin/env python3
"""Build desktop AppImage and Flatpak bundles from native release binaries."""
import argparse
import hashlib
import os
import platform
import shutil
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
APP_ID = "fm.nori.nori"
PACKAGING = ROOT / "packaging/linux"
# GNOME's runtime: it carries WebKitGTK, which the sign-in window uses.
RUNTIME = "51"


def run(*args, **kwargs):
    subprocess.run([str(a) for a in args], check=True, **kwargs)


def appimage_executable(image, directory):
    executable = directory / f"{image.name}.elf"
    shutil.copy2(image, executable)
    # AppImage's marker collides with the ELF mask used by Rosetta.
    with executable.open("r+b") as file:
        file.seek(8)
        file.write(bytes(3))
    return executable


def ensure_runtime(arch):
    run("flatpak", "remote-add", "--user", "--if-not-exists", "flathub", "https://dl.flathub.org/repo/flathub.flatpakrepo")
    # Prebuilt binaries never invoke `flatpak build`, so org.gnome.Sdk and related locales/codecs (~75 s)
    # are not needed; only org.gnome.Platform is needed for `flatpak run` verification.
    installed = subprocess.run(
        ["flatpak", "info", "--user", f"org.gnome.Platform/{arch}/{RUNTIME}"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    ).returncode == 0
    if not installed:
        run("flatpak", "install", "--user", "--noninteractive", "--no-related", f"--arch={arch}", "flathub", f"org.gnome.Platform//{RUNTIME}")


def package(binaries, output, version, arch, parts, write_sums=True):
    """Builds `parts` of the desktop's Linux packages for `arch`: the AppImage (this machine's architecture
    only, as it is run to check it) and the Flatpak (any architecture: Flatpak builds for another one, and
    runs it in its own sandbox under binfmt emulation, which bwrap cannot set up when it is emulated itself)."""
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="nori-linux-") as temporary:
        work = Path(temporary)
        icon = PACKAGING / f"{APP_ID}.png"
        desktop = PACKAGING / f"{APP_ID}.desktop"
        metainfo = PACKAGING / f"{APP_ID}.metainfo.xml"
        made = []
        if "appimage" in parts:
            made.append(appimage(binaries, output, version, arch, work, icon, desktop, metainfo))
        if "flatpak" in parts:
            made.append(flatpak(binaries, output, version, arch, work, icon, desktop, metainfo))
        if write_sums:
            sums = output / f"SHA256SUMS-linux-{arch}"
            existing = sums.read_text() if sums.exists() else ""
            names = {p.name for p in made}
            existing = "".join(line + "\n" for line in existing.splitlines() if line.split("  ", 1)[1] not in names)
            sums.write_text(existing + "".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in made))
    return made


def install_appimage_metadata(app, desktop, metainfo):
    """Check the files we ship. appimagetool 1.9.1 only looks for the older .appdata.xml name."""
    (app / desktop.name).write_text(desktop.read_text().replace(f"Icon={APP_ID}", "Icon=nori"))
    metainfo_dir = app / "usr/share/metainfo"
    metainfo_dir.mkdir(parents=True)
    shutil.copy2(metainfo, metainfo_dir / metainfo.name)
    component = ET.parse(metainfo_dir / metainfo.name)
    if component.findtext("id") != APP_ID or component.findtext("launchable[@type='desktop-id']") != desktop.name:
        raise ValueError(f"{metainfo.name} must identify {APP_ID} and launch {desktop.name}")


def appimage(binaries, output, version, arch, work, icon, desktop, metainfo):
    app = work / "AppDir"
    (app / "usr/bin").mkdir(parents=True)
    for program in ("nori-desktop", "nori-gtk"):
        shutil.copy2(binaries / program, app / "usr/bin" / program)
    shutil.copy2(icon, app / "nori.png")
    install_appimage_metadata(app, desktop, metainfo)
    licenses = app / "usr/share/licenses/nori"
    licenses.mkdir(parents=True)
    shutil.copy2(ROOT / "LICENSE", licenses / "LICENSE")
    # No libraries are bundled: the sign-in window's WebKitGTK and the GTK and GLib under it must be the
    # system's, and any older copy of a library they share (libmount, libsystemd) breaks them on newer systems.
    (app / "AppRun").symlink_to("usr/bin/nori-desktop")
    (app / ".DirIcon").symlink_to("nori.png")
    env = dict(os.environ, APPIMAGE_EXTRACT_AND_RUN="1", ARCH=arch)
    # Installed by appimagetool.sh.
    tool = Path("/usr/local/lib/appimagetool.AppImage")
    image = output / f"nori-desktop-{version}-linux-{arch}.AppImage"
    run(appimage_executable(tool, work), "--no-appstream", app, image, env=env)
    result = subprocess.run([str(appimage_executable(image, work)), "--appimage-extract-and-run", "--help"], capture_output=True, text=True)
    assert "usage: nori-desktop" in result.stdout + result.stderr, result.stderr
    return image


def flatpak(binaries, output, version, arch, work, icon, desktop, metainfo):
    # Another architecture's app runs under binfmt emulation, whose syscalls are this machine's: its sandbox
    # goes without the syscall filter Flatpak makes for the app's architecture.
    if arch != platform.machine():
        os.environ["FLATPAK_BWRAP"] = str(ROOT / "tools/host-release/emulated-bwrap.py")
    ensure_runtime(arch)
    bundle = work / "flatpak"
    files = bundle / "files"
    (files / "bin").mkdir(parents=True)
    (bundle / "var").mkdir(parents=True)
    # Write the same metadata `flatpak build-init` writes without requiring org.gnome.Sdk locally.
    (bundle / "metadata").write_text(
        f"[Application]\nname={APP_ID}\nruntime=org.gnome.Platform/{arch}/{RUNTIME}\nsdk=org.gnome.Sdk/{arch}/{RUNTIME}\n"
    )
    for program in ("nori-desktop", "nori-cli", "nori-gtk"):
        shutil.copy2(binaries / program, files / "bin" / program)
    applications = files / "share/applications"
    applications.mkdir(parents=True)
    shutil.copy2(desktop, applications / desktop.name)
    metainfo_dir = files / "share/metainfo"
    metainfo_dir.mkdir(parents=True)
    shutil.copy2(metainfo, metainfo_dir / metainfo.name)
    icons = files / "share/icons/hicolor/512x512/apps"
    icons.mkdir(parents=True)
    shutil.copy2(icon, icons / icon.name)
    licenses = files / f"share/licenses/{APP_ID}"
    licenses.mkdir(parents=True)
    shutil.copy2(ROOT / "LICENSE", licenses / "LICENSE")
    run("flatpak", "build-finish", "--command=nori-desktop", "--share=network", "--share=ipc", "--socket=wayland", "--socket=fallback-x11", "--socket=pulseaudio", "--device=dri", "--filesystem=xdg-music:ro", "--system-talk-name=org.bluez", bundle)
    repo = work / "repo"
    # Skip throwaway zlib compression on the temporary export repo; build-bundle still compresses the .flatpak.
    if shutil.which("ostree"):
        run("ostree", "init", "--mode=archive", f"--repo={repo}")
        run("ostree", "config", f"--repo={repo}", "set", "core.zlib-compression-level", "0")
    branch = next((kind for kind in ("beta", "nightly") if f"-{kind}." in version), "stable")
    run("flatpak", "build-export", f"--arch={arch}", repo, bundle, branch)
    artifact = output / f"nori-desktop-{version}-linux-{arch}.flatpak"
    run("flatpak", "build-bundle", f"--arch={arch}", "--runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo", repo, artifact, APP_ID, branch)
    run("flatpak", "install", "--user", "--noninteractive", "--no-related", artifact)
    result = subprocess.run(["flatpak", "run", f"--arch={arch}", "--command=nori-cli", APP_ID, "--help"], capture_output=True, text=True)
    assert "usage: nori-cli" in result.stdout + result.stderr, result.stderr
    result = subprocess.run(["flatpak", "run", f"--arch={arch}", APP_ID, "--help"], capture_output=True, text=True)
    assert "usage: nori-desktop" in result.stdout + result.stderr, result.stderr
    result = subprocess.run(["flatpak", "run", f"--arch={arch}", "--command=nori-gtk", APP_ID, "--help"], capture_output=True, text=True)
    assert "nori's own windows" in result.stderr, result.stderr
    return artifact


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binaries", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--version")
    parser.add_argument("--arch", choices=("x86_64", "aarch64"), default=platform.machine())
    parser.add_argument("--only", choices=("appimage", "flatpak"))
    parser.add_argument("--no-sums", action="store_true")
    parser.add_argument("--prepare-flatpak", action="store_true", help="only install the Flatpak runtime")
    args = parser.parse_args()
    if args.prepare_flatpak:
        ensure_runtime(args.arch)
    else:
        if not (args.binaries and args.output and args.version):
            parser.error("--binaries, --output, and --version are required")
        package(args.binaries.resolve(), args.output, args.version, args.arch,
                [args.only] if args.only else ["appimage", "flatpak"], write_sums=not args.no_sums)
