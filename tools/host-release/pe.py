"""What a Windows executable needs of the Visual C++ runtime, and where Visual Studio keeps its copies.

A fresh Windows has no Visual C++ Redistributable, so the runtime DLLs an executable imports ship beside
it (Microsoft's app-local deployment): without them it never starts there, while it does on CI's workers,
which have them installed. The runtime is not linked in statically: Skia has no static-runtime build to
download for our features, and building it from source fails with the workers' compilers.
"""
import struct
import subprocess
from pathlib import Path

# The redistributable DLLs, as an executable imports them (lowercased).
RUNTIME = {"vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll", "msvcp140_1.dll", "msvcp140_2.dll", "concrt140.dll"}


def imported_dlls(exe: Path) -> set[str]:
    """The DLLs `exe` loads at start, from its PE import table, lowercased."""
    data = exe.read_bytes()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    assert data[pe:pe + 4] == b"PE\0\0", exe
    sections, optional = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    assert struct.unpack_from("<H", data, opt)[0] == 0x20B, f"{exe}: not PE32+"
    imports = struct.unpack_from("<I", data, opt + 112 + 8)[0]
    table = [struct.unpack_from("<IIII", data, opt + optional + 40 * i + 8) for i in range(sections)]

    def offset(rva):
        return next(raw + rva - va for size, va, _, raw in table if va <= rva < va + size)
    names, at = set(), offset(imports)
    while (name := struct.unpack_from("<I", data, at + 12)[0]) != 0:
        start = offset(name)
        names.add(data[start:data.index(b"\0", start)].decode().lower())
        at += 20
    return names


def runtime_needed(exe: Path) -> set[str]:
    """The redistributable DLLs `exe` imports."""
    return imported_dlls(exe) & RUNTIME


def runtime_folder() -> Path:
    """The newest x64 runtime folder of the newest Visual Studio here (VC/Redist/MSVC/<version>/x64/Microsoft.VC*.CRT)."""
    vswhere = Path(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe")
    studio = subprocess.check_output([str(vswhere), "-latest", "-products", "*", "-property", "installationPath"], text=True).strip()
    found = sorted(Path(studio).glob("VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT"), key=lambda p: [int(n) if n.isdigit() else 0 for n in p.parts[-3].split(".")])
    if not found:
        raise SystemExit(f"no Visual C++ runtime under {studio}")
    return found[-1]
