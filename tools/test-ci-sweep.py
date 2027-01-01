#!/usr/bin/env python3
"""The cache sweep, over units laid out as Cargo 1.100 leaves them."""
import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location("ci_sweep", Path(__file__).with_name("ci-sweep.py"))
ci_sweep = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_sweep)


class Sweep(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.target = Path(directory.name)

    def unit(self, path):
        unit = self.target / path
        for name in ("fingerprint/lib-a", "fingerprint/lib-a.json", "out/liba.rlib"):
            (unit / name).parent.mkdir(parents=True, exist_ok=True)
            (unit / name).write_text(name)
        return unit

    def read(self, unit):
        """As a build does, whether or not this file system records it."""
        file = unit / "fingerprint/lib-a"
        os.utime(file, ns=(file.stat().st_mtime_ns, file.stat().st_mtime_ns))

    def test_only_units_the_build_read_or_wrote_stay(self):
        fresh = self.unit("debug/build/a/1111")
        stale = self.unit("debug/build/a/2222")
        other_target = self.unit("wasm32-unknown-unknown/web/build/a/3333")
        stale_target = self.unit("wasm32-unknown-unknown/web/build/a/4444")
        before = (fresh / "fingerprint/lib-a").stat().st_mtime_ns
        ci_sweep.mark(self.target)
        # Cargo compares these times with the sources'.
        self.assertEqual((fresh / "fingerprint/lib-a").stat().st_mtime_ns, before)
        self.read(fresh)
        self.read(other_target)
        compiled = self.unit("debug/build/a/5555")
        with mock.patch.object(ci_sweep, "records_reads", return_value=True):
            ci_sweep.sweep(self.target)
        self.assertEqual([unit.exists() for unit in (fresh, other_target, compiled)], [True] * 3)
        self.assertEqual([unit.exists() for unit in (stale, stale_target)], [False] * 2)

    def test_engine_cache_keeps_only_the_latest_library_and_test_sessions(self):
        incremental = self.target / "debug/incremental"
        for name in ("engine-old", "engine-current", "nori_engine-current", "nori_core-other"):
            (incremental / name).mkdir(parents=True)
        os.utime(incremental / "engine-old", (1, 1))
        ci_sweep.sweep_engine_sessions(self.target)
        self.assertEqual({path.name for path in incremental.iterdir()}, {"engine-current", "nori_engine-current"})

    def test_main_and_lto_belong_to_the_same_engine_compilation(self):
        incremental = self.target / "debug/incremental"
        for i, name in enumerate(("engine-new-main", "engine-old-main", "engine-old-lto", "engine-new-lto")):
            (incremental / name).mkdir(parents=True)
            os.utime(incremental / name, (i, i))
        ci_sweep.sweep_engine_sessions(self.target)
        self.assertEqual({path.name for path in incremental.iterdir()}, {"engine-new-main", "engine-new-lto"})

    def test_android_sweeps_only_the_profiles_cargo_built(self):
        bindings = self.unit("debug/build/bindgen/1111")
        host = self.unit("android-dev/build/a/2222")
        native = self.unit("x86_64-linux-android/android-dev/build/a/3333")
        stale = self.unit("x86_64-linux-android/android-dev/build/a/4444")
        ci_sweep.mark(self.target)
        self.read(native)
        with mock.patch.object(ci_sweep, "records_reads", return_value=True):
            ci_sweep.sweep(self.target, by_profile=True)
        self.assertTrue(bindings.exists() and host.exists() and native.exists())
        self.assertFalse(stale.exists())

    def test_a_complete_build_also_sweeps_wholly_unused_profiles(self):
        unused = self.unit("debug/build/a/1111")
        ci_sweep.mark(self.target)
        compiled = self.unit("web/build/a/2222")
        with mock.patch.object(ci_sweep, "records_reads", return_value=True):
            ci_sweep.sweep(self.target)
        self.assertFalse(unused.exists())
        self.assertTrue(compiled.exists())

    def test_a_file_system_without_access_times_keeps_everything(self):
        read = self.unit("debug/build/a/1111")
        ci_sweep.mark(self.target)
        # A unit just compiled has a recent time there too, which says nothing about the others.
        compiled = self.unit("debug/build/a/2222")
        with mock.patch.object(ci_sweep, "records_reads", return_value=False):
            ci_sweep.sweep(self.target)
        self.assertTrue(read.exists() and compiled.exists())

    def test_a_job_that_built_nothing_keeps_everything(self):
        unit = self.unit("debug/build/a/1111")
        ci_sweep.mark(self.target)
        ci_sweep.sweep(self.target)
        self.assertTrue(unit.exists())
        self.assertFalse((self.target / ".ci-sweep-probe").exists())


if __name__ == "__main__":
    unittest.main()
