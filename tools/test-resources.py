#!/usr/bin/env python3
"""Exercise exclusion, nesting, pool allocation and cancellation with real processes."""
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import unittest
import uuid

WRAPPER = str(Path(__file__).with_name('with-resource.py'))

class Resources(unittest.TestCase):
    def setUp(self):
        self.resource = 'test-' + uuid.uuid4().hex
        self.children = []

    def tearDown(self):
        for child in self.children:
            if child.poll() is None:
                child.terminate()
            child.communicate(timeout=5)

    def start(self, resource, command=None, **environment):
        command = command or [sys.executable, '-u', '-c',
                              'import os,sys; print(os.environ.get("ANDROID_SERIAL", "ready"), flush=True); sys.stdin.readline()']
        child = subprocess.Popen([sys.executable, WRAPPER, resource, *command],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 text=True, env=dict(os.environ, **environment))
        self.children.append(child)
        return child

    def read(self, child):
        self.assertTrue(select.select([child.stdout], [], [], 5)[0], 'child did not acquire its resource')
        return child.stdout.readline().strip()

    def test_serializes_and_releases_after_cancellation(self):
        first = self.start(self.resource)
        self.read(first)
        second = self.start(self.resource)
        self.assertEqual(second.stderr.readline().strip(), 'waiting for nori resource: ' + self.resource)
        self.assertFalse(select.select([second.stdout], [], [], 0)[0])
        first.terminate()
        first.wait(timeout=5)
        self.read(second)

    def test_independent_resources_run_together(self):
        first = self.start(self.resource)
        self.read(first)
        self.read(self.start(self.resource + '-other'))
        self.assertIsNone(first.poll())

    def budget(self, command, **environment):
        """What a queued build is given, in a queue of its own."""
        with tempfile.TemporaryDirectory() as tmp:
            env = {k: v for k, v in os.environ.items() if k not in ("CARGO_BUILD_JOBS", "CARGO_MAKEFLAGS", "NORI_HELD_RESOURCES")}
            env.update(TMPDIR=tmp, RUSTC_WRAPPER="", CARGO_INCREMENTAL="0", **environment)
            done = subprocess.run([sys.executable, WRAPPER, "build", *command], env=env, capture_output=True, text=True, timeout=30)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual(list(Path(tmp).glob("*/build-jobs")), [])
            return done

    @unittest.skipUnless(hasattr(os, "mkfifo"), "needs named pipes")
    def test_a_queued_build_uses_the_machine_despite_its_own_job_limit(self):
        # Every script waits until six run at once, which `-j2` alone never allows.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            names = [f"part{n}" for n in range(6)]
            (root / "Cargo.toml").write_text(f"[workspace]\nresolver = '2'\nmembers = {names}\n")
            for name in names:
                (root / name / "src").mkdir(parents=True)
                (root / name / "src/lib.rs").write_text("")
                (root / name / "Cargo.toml").write_text(f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n')
                (root / name / "build.rs").write_text("""fn main() {
                    let here = std::path::PathBuf::from(std::env::var("MEET").unwrap());
                    std::fs::write(here.join(std::env::var("CARGO_PKG_NAME").unwrap()), "").unwrap();
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    while std::fs::read_dir(&here).unwrap().count() < 6 {
                        assert!(std::time::Instant::now() < until, "ran alone");
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                }""")
            (root / "meet").mkdir()
            command = ["cargo", "build", "-j2", "--offline", "--manifest-path", str(root / "Cargo.toml"),
                       "--target-dir", str(root / "target")]
            if (os.cpu_count() or 1) >= 10:
                self.budget(command, MEET=str(root / "meet"))

    def test_an_explicit_cap_wins(self):
        show = [sys.executable, "-c", "import os; print(os.environ.get('CARGO_MAKEFLAGS'))"]
        self.assertEqual(self.budget(show, CARGO_BUILD_JOBS="4").stdout.strip(), "None")

    @unittest.skipIf(os.name == "nt", "a shell script")
    def test_the_compiler_wrapper(self):
        wrapper = Path(__file__).with_name("sccache.sh")
        with tempfile.TemporaryDirectory() as tmp:
            for name in ("rustc", "clippy-driver", "sccache"):
                tool = Path(tmp) / name
                tool.write_text('#!/bin/sh\necho "${0##*/} bootstrap=$RUSTC_BOOTSTRAP primary=$CARGO_PRIMARY_PACKAGE $*"\n')
                tool.chmod(0o755)

            def compile(tool, crate, path="/usr/bin:/bin"):
                env = {k: v for k, v in os.environ.items() if k != "RUSTC_BOOTSTRAP"}
                return subprocess.check_output([wrapper, f"{tmp}/{tool}", "--crate-name", crate], text=True,
                                               env=dict(env, PATH=path, CARGO_PRIMARY_PACKAGE="1")).strip()

            # Without sccache it compiles directly.
            self.assertEqual(compile("rustc", "nori_core"), "rustc bootstrap= primary= --crate-name nori_core")
            self.assertEqual(compile("rustc", "nori_core", f"{tmp}:/usr/bin:/bin"),
                             f"sccache bootstrap= primary= {tmp}/rustc --crate-name nori_core")
            self.assertEqual(compile("rustc", "nori_desktop_ui"),
                             "rustc bootstrap=1 primary= --crate-name nori_desktop_ui -Zthreads=0")
            self.assertEqual(compile("clippy-driver", "nori_core"),
                             "clippy-driver bootstrap= primary=1 --crate-name nori_core")

    def test_nested_resource_does_not_deadlock(self):
        child = self.start(self.resource, [sys.executable, WRAPPER, self.resource,
                                          sys.executable, '-c', 'print("nested")'])
        self.assertEqual(child.communicate(timeout=5)[0].strip(), 'nested')
        self.assertEqual(child.returncode, 0)

    def test_pool_chooses_available_device(self):
        first = self.start('device:' + self.resource)
        self.read(first)
        available = self.resource + '-other'
        second = self.start('device', NORI_E2E_DEVICES=self.resource + ',' + available)
        self.assertEqual(self.read(second), available)

if __name__ == '__main__':
    unittest.main()
