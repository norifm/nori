#!/usr/bin/env python3
"""Package native desktop and terminal binaries without rebuilding them."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import os
import platform
import shutil
import subprocess
import tarfile
import tempfile
import zipfile
from pathlib import Path

import dmg
import pe
from app import sign

ROOT = Path(__file__).resolve().parents[2]


def windows_setup(stage, output, version):
    # The installer and portable ZIP carry the same executable and its app-local runtime.
    compiler = shutil.which("ISCC.exe") or Path(os.environ.get("ProgramFiles(x86)", "")) / "Inno Setup 6/ISCC.exe"
    setup = output / f"{stage.name}-setup.exe"
    subprocess.run([compiler, "/Qp", f"/DStage={stage.resolve()}", f"/DNoriVersion={version}",
                    f"/O{output.resolve()}", f"/F{setup.stem}", ROOT / "tools/host-release/windows.iss"], check=True)
    return setup


def build_deb(binary, stage, work, output, version, arch, client):
    deb_arch = {"x86_64": "amd64", "aarch64": "arm64"}[arch]
    deb_version = version.replace("-", "~", 1)
    deb = work / f"deb-{client}"
    (deb / "usr/bin").mkdir(parents=True)
    (deb / "DEBIAN").mkdir()
    shutil.copy2(binary, deb / "usr/bin" / binary.name)
    if client == "desktop":
        packaging = ROOT / "packaging/linux"
        applications = deb / "usr/share/applications"
        applications.mkdir(parents=True)
        shutil.copy2(packaging / "fm.nori.nori.desktop", applications / "fm.nori.nori.desktop")
        metainfo = deb / "usr/share/metainfo"
        metainfo.mkdir(parents=True)
        shutil.copy2(packaging / "fm.nori.nori.metainfo.xml", metainfo / "fm.nori.nori.metainfo.xml")
        icons = deb / "usr/share/icons/hicolor/512x512/apps"
        icons.mkdir(parents=True)
        shutil.copy2(packaging / "fm.nori.nori.png", icons / "fm.nori.nori.png")
    doc = deb / f"usr/share/doc/nori-{client}"
    doc.mkdir(parents=True)
    shutil.copy2(ROOT / "LICENSE", doc / "copyright")
    shutil.copy2(stage / "README.txt", doc / "README")
    metadata = work / f"metadata-{client}/debian"
    metadata.mkdir(parents=True)
    (metadata / "control").write_text(f"Source: nori-{client}\n\nPackage: nori-{client}\nArchitecture: any\n")
    # Its GTK windows are in a folder of its own, as the desktop's and the terminal's packages install together.
    windows = deb / f"usr/lib/nori-{client}/nori-gtk"
    windows.parent.mkdir(parents=True)
    shutil.copy2(stage / "nori-gtk", windows)
    deps = subprocess.check_output(["dpkg-shlibdeps", "-O", str(deb / "usr/bin" / binary.name), str(windows)], cwd=metadata.parent, text=True).strip().split("=", 1)[1]
    if client == "desktop":
        deps += ", libegl1, libgl1, libxkbcommon0, libwayland-client0, libwayland-cursor0, libwayland-egl1, libx11-6, libxrandr2, libxi6, libxcursor1, libx11-xcb1"
    (deb / "DEBIAN/control").write_text(
        f"Package: nori-{client}\nVersion: {deb_version}\nArchitecture: {deb_arch}\nMaintainer: nori <filipton@users.noreply.github.com>\n"
        f"Depends: {deps}\nSection: sound\nPriority: optional\nHomepage: https://nori.fm\nDescription: nori music {client} client\n")
    artifact = output / f"nori-{client}_{version}_{deb_arch}.deb"
    # A tenth smaller than Ubuntu's default, zstd.
    subprocess.run(["dpkg-deb", "--root-owner-group", "-Zxz", "--build", str(deb), str(artifact)], check=True)
    return artifact


def package_client(binaries, output, version, system, arch, work, client):
    if system == "macos" and client == "desktop":
        return [dmg.package(binaries / "nori-desktop", output, version, arch)]
    name = f"nori-{client}-{version}-{system}-{arch}"
    stage = work / name
    stage.mkdir()
    binary = binaries / f"nori-{client}{'.exe' if system == 'windows' else ''}"
    shutil.copy2(binary, stage / binary.name)
    if system == "windows":
        for dll in sorted(pe.runtime_needed(binary)):
            shutil.copy2(pe.runtime_folder() / dll, stage / dll)
    if system == "linux":
        shutil.copy2(binaries / "nori-gtk", stage / "nori-gtk")
    if system == "macos":
        sign(stage / binary.name)
    shutil.copy2(ROOT / "LICENSE", stage / "LICENSE")
    folder = "nori" if client == "desktop" else "nori-terminal"
    (stage / "README.txt").write_text(
        "nori music\nhttps://github.com/norifm/nori\n\n"
        + (f"Run {binary.name}.\nIts data is in %XDG_DATA_HOME%\\{folder} if XDG_DATA_HOME is set, else in %LOCALAPPDATA%\\{folder}.\n" if system == "windows" else
           f"Run ./{binary.name} or install it on your PATH{', with nori-gtk beside it' if system == 'linux' else ''}.\n"
           + f"Its data is in $XDG_DATA_HOME/{folder} if XDG_DATA_HOME is set, else in ~/.local/share/{folder}.\n")
        + ("Up to 1.3.0 the terminal used the desktop's nori folder too; it now starts in its own, empty.\n" if client == "cli" else ""))

    def make_archive():
        if system == "windows":
            archive = output / f"{name}.zip"
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zip:
                for file in stage.iterdir():
                    zip.write(file, f"{name}/{file.name}")
        else:
            archive = output / f"{name}.tar.gz"
            with tarfile.open(archive, "w:gz", compresslevel=6) as tar:
                tar.add(stage, arcname=name)
        return archive

    if system == "linux" and Path("/etc/debian_version").exists():
        with ThreadPoolExecutor(max_workers=2) as pool:
            archive_f = pool.submit(make_archive)
            deb_f = pool.submit(build_deb, binary, stage, work, output, version, arch, client)
            return [archive_f.result(), deb_f.result()]
    if system == "windows" and arch == "x86_64" and client == "desktop":
        # Both packagers only read the completed stage, including the signed executable and runtime DLLs.
        with ThreadPoolExecutor(max_workers=1) as pool:
            setup = pool.submit(windows_setup, stage, output, version)
            return [make_archive(), setup.result()]
    return [make_archive()]


def package(binaries, output, version, system, arch):
    output.mkdir(parents=True, exist_ok=True)
    artifacts = []
    with tempfile.TemporaryDirectory(prefix="nori-package-") as temporary:
        work = Path(temporary)
        with ThreadPoolExecutor(max_workers=2) as pool:
            futures = [pool.submit(package_client, binaries, output, version, system, arch, work, client)
                       for client in ("desktop", "cli")]
            for future in futures:
                artifacts.extend(future.result())
    sums = output / f"SHA256SUMS-{system}-{arch}"
    sums.write_text("".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in artifacts), newline="\n")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binaries", type=Path, default=ROOT / "target/dist")
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--version", required=True)
    p.add_argument("--arch", choices=("aarch64", "x86_64"))
    p.add_argument("--system", choices=("macos", "linux", "windows"))
    a = p.parse_args()
    system = a.system or {"Linux": "linux", "Darwin": "macos", "Windows": "windows"}[platform.system()]
    arch = a.arch or {"arm64": "aarch64", "aarch64": "aarch64", "ARM64": "aarch64", "x86_64": "x86_64", "AMD64": "x86_64"}[platform.machine()]
    package(a.binaries, a.output, a.version, system, arch)
