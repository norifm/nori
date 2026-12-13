"""Store Cargo metadata once in the disposable CI target directory."""
import hashlib
import json
import mmap
import os
from pathlib import Path
import sys


def pack(lib, meta):
    if not meta.is_file() or meta.is_symlink() or not lib.stat().st_size:
        return
    data = meta.read_bytes()
    if not data:
        return
    with lib.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as archive:
        # A short prefix locates the candidate quickly even in a very large library.
        start = archive.find(data[:128])
        if start < 0 or archive[start:start + len(data)] != data:
            return
    entry = start, len(data), meta.stat().st_mtime_ns, hashlib.sha256(data).hexdigest()
    meta.unlink()
    return entry


def restore(lib, meta, entry):
    start, size, mtime, digest = entry
    with lib.open("rb") as f:
        f.seek(start)
        data = f.read(size)
    if hashlib.sha256(data).hexdigest() != digest:
        # Discard the mismatched library too, so Cargo has to rebuild the pair.
        lib.unlink()
        return False
    with meta.open("xb") as f:
        f.write(data)
    os.utime(meta, ns=(mtime, mtime))
    return True


def main(mode):
    target = Path("target")
    index = target / ".nori-rmeta.json"
    if mode == "restore" and not index.is_file():
        return
    entries = json.loads(index.read_text()) if mode == "restore" else {}
    # Cargo 1.100 moved outputs from deps to each build unit's out directory.
    for pattern in ("*/deps/*.rlib", "*/*/deps/*.rlib", "*/build/*/*/out/*.rlib", "*/*/build/*/*/out/*.rlib"):
        for lib in target.glob(pattern):
            if lib.is_symlink():
                continue
            meta = lib.with_suffix(".rmeta")
            key = lib.as_posix()
            if mode == "pack":
                if entry := pack(lib, meta):
                    entries[key] = entry
            elif key in entries and not meta.exists() and not restore(lib, meta, entries[key]):
                print(f"ci-rmeta: discarding inconsistent cache entry for {lib}")
                del entries[key]
    if mode == "pack" and entries:
        index.write_text(json.dumps(entries))
    elif mode == "restore":
        index.unlink()
    print(f"ci-rmeta: {mode} {len(entries)} files ({sum(v[1] for v in entries.values()) // 2**20} MiB)")


if __name__ == "__main__":
    if sys.argv[1:] not in (["pack"], ["restore"]):
        sys.exit("usage: ci-rmeta.py pack|restore")
    main(sys.argv[1])
