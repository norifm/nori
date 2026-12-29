"""Run Binaryen on a web module. Only local release builds can reuse a previous result."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys


def digest(path):
    return hashlib.sha256(path.read_bytes()).digest()


def optimize(name, level, previous):
    web = Path(__file__).resolve().parent
    pkg = web / "dist/pkg"
    source = pkg / f"{name}_bg.wasm"
    output = pkg / f"{name}.wasm"
    # Strip names and build metadata after wasm-bindgen has read the module's target features.
    options = [level, "--strip-debug", "--strip-producers", "--enable-bulk-memory", "--enable-nontrapping-float-to-int",
               "--enable-sign-ext", "--enable-mutable-globals", "--enable-reference-types", "--enable-simd"]
    # These are seconds of arithmetic: for speed, not size.
    if name in ("rhythm", "letters"):
        options[0] = "-O3" if level == "-Oz" else level
    cmd = ["wasm-opt", *options, source, "-o", output]
    if level != "-Oz" or os.environ.get("CI"):
        subprocess.run(cmd, check=True)
        return

    # The executable can use a separate Binaryen library. Check its reported version too.
    version = subprocess.check_output(["wasm-opt", "--version"])
    key = hashlib.sha256(version + b"\0" + "\0".join(options).encode()).digest()
    key += digest(Path(shutil.which("wasm-opt"))) + digest(source)
    stamp = web.parent / "target" / f"web-{name}.stamp"
    old = Path(previous) / "pkg" / output.name
    if previous and old.is_file() and stamp.is_file() and stamp.read_bytes() == key + digest(old):
        shutil.move(old, output)
        return
    subprocess.run(cmd, check=True)
    stamp.write_bytes(key + digest(output))


if __name__ == "__main__":
    optimize(*sys.argv[1:])
