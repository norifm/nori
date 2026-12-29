#!/usr/bin/env python3
"""Exercise exclusion, nesting, pool allocation and cancellation with real processes."""
import os
from pathlib import Path
import select
import shutil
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

    def read(self, child, *, waiting=False):
        stream = child.stderr if waiting else child.stdout
        self.assertTrue(select.select([stream], [], [], 10)[0], 'no response from resource wrapper')
        # A failed command makes the pipe readable at EOF too.
        line = stream.readline()
        self.assertTrue(line, f'child exited without reporting readiness: {child.args}')
        return line.strip()

    def test_serializes_and_releases_after_cancellation(self):
        first = self.start(self.resource)
        self.read(first)
        second = self.start(self.resource)
        self.assertEqual(self.read(second, waiting=True), 'waiting for nori resource: ' + self.resource)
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
            env.update(TMPDIR=tmp, RUSTC_WRAPPER="", CARGO_INCREMENTAL="0", NORI_COLD_BUILD="1", **environment)
            done = subprocess.run([sys.executable, WRAPPER, "build", *command], env=env, capture_output=True, text=True, timeout=30)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual(list(Path(tmp).glob("*/build-jobs*")), [])
            return done

    @unittest.skipUnless(hasattr(os, "mkfifo"), "needs named pipes")
    @unittest.skipUnless((os.cpu_count() or 1) >= 10, "requires six build jobs and four spare cores")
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
            self.budget(command, MEET=str(root / "meet"))
            self.assertCountEqual([path.name for path in (root / "meet").iterdir()], names)

    def test_an_explicit_cap_wins(self):
        show = [sys.executable, "-c", "import os; print(os.environ.get('CARGO_MAKEFLAGS'))"]
        self.assertEqual(self.budget(show, CARGO_BUILD_JOBS="4").stdout.strip(), "None")

    def builds(self, memory, *, registrations=None):
        """Start builds of worktrees by name, on a large machine where a second build needs `memory` free."""
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        text = Path(WRAPPER).read_text()
        for line in ("SECOND_BUILD_CORES = 10\n", "SECOND_BUILD_MEMORY = 8 * 1024**3\n"):
            self.assertIn(line, text)
        text = text.replace("SECOND_BUILD_CORES = 10\n", "SECOND_BUILD_CORES = 1\n")
        text = text.replace("SECOND_BUILD_MEMORY = 8 * 1024**3\n", f"SECOND_BUILD_MEMORY = {memory}\n")
        env = {k: v for k, v in os.environ.items()
               if k not in ("CARGO_BUILD_JOBS", "CARGO_MAKEFLAGS", "NEXTEST_TEST_THREADS", "NORI_HELD_RESOURCES")}
        env.update(TMPDIR=tmp.name, RUSTC_WRAPPER="", CARGO_INCREMENTAL="0", NORI_COLD_BUILD="1")
        if registrations is not None:
            env.update(RUSTC_WRAPPER="sccache", REGISTRATIONS=str(registrations))
        # nice(0) tries to set the priority, which can fail at the limit inside a queued build.
        show = ("import os,sys; print(os.getpriority(os.PRIO_PROCESS, 0), os.environ['NEXTEST_TEST_THREADS'], "
                "flush=True); sys.stdin.readline()")

        def start(worktree):
            script = Path(tmp.name) / worktree / "tools/with-resource.py"
            script.parent.mkdir(parents=True, exist_ok=True)
            script.write_text(text)
            if registrations is not None:
                # Never touch the developer's running cache server.
                script.with_name("sccache_roots.py").write_text(
                    "import os\n"
                    "def share(root):\n"
                    "    with open(os.environ['REGISTRATIONS'], 'a') as log:\n"
                    "        print(root.name, file=log)\n")
            child = subprocess.Popen([sys.executable, script, "build", sys.executable, "-c", show], env=env, text=True,
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            self.children.append(child)
            return child
        return start

    def test_cache_registration_waits_for_an_idle_server(self):
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "registrations"
            start = self.builds(memory=0, registrations=log)
            first = start("one")
            self.read(first)
            second = start("two")
            self.read(second)
            first.communicate("\n", timeout=5)
            # The first place is free again, but the second build is still using the server.
            third = start("three")
            self.read(third)
            self.assertEqual(log.read_text().splitlines(), ["one"])
            second.communicate("\n", timeout=5)
            third.communicate("\n", timeout=5)
            self.read(start("two"))
            self.assertEqual(log.read_text().splitlines(), ["one", "two"])

    def waits(self, child):
        self.assertEqual(self.read(child, waiting=True), "waiting for nori resource: build")
        self.assertFalse(select.select([child.stdout], [], [], 2.5)[0], "ran beside the others")

    def test_a_second_worktree_builds_on_the_spare_cores(self):
        start = self.builds(memory=0)
        nice = os.getpriority(os.PRIO_PROCESS, 0)
        limit = 20 if sys.platform == "darwin" else 19
        first = start("one")
        self.assertEqual(self.read(first), f"{nice} {max(4, os.cpu_count() - 4)}")
        same = start("one")
        second = start("two")
        self.assertEqual(self.read(second), f"{min(nice + 10, limit)} 4")
        third = start("three")
        self.waits(third)
        self.waits(same)
        # Either may get the machine next, one at a time. The second one's wait for it ended with its own place.
        first.communicate("\n", timeout=5)
        waiting = [same, third]
        while waiting:
            ran = select.select([child.stdout for child in waiting], [], [], 5)[0]
            self.assertEqual(len(ran), 1)
            child = next(child for child in waiting if child.stdout in ran)
            self.assertEqual(self.read(child), f"{nice} {max(4, os.cpu_count() - 4)}")
            child.communicate("\n", timeout=5)
            waiting.remove(child)
        self.assertIsNone(second.poll())

    def test_a_second_build_waits_for_memory(self):
        start = self.builds(memory=1 << 60)
        first = start("one")
        self.read(first)
        second = start("two")
        self.waits(second)
        first.communicate("\n", timeout=5)
        self.read(second)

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
                                               env=dict(env, PATH=path, TMPDIR=tmp, CARGO_PRIMARY_PACKAGE="1")).strip()

            # Inspect the wrapper's environment directly. Debian's /bin/sh drops names with a hyphen.
            env = {"PATH": "/usr/bin:/bin", "CARGO_BIN_EXE_nori-cli": "here"}
            self.assertIn("CARGO_BIN_EXE_nori-cli=here", subprocess.check_output([wrapper, "env"], text=True, env=env).splitlines())
            # Without sccache it compiles directly.
            self.assertEqual(compile("rustc", "nori_core"), "rustc bootstrap= primary= --crate-name nori_core")
            self.assertEqual(compile("rustc", "nori_core", f"{tmp}:/usr/bin:/bin"),
                             f"sccache bootstrap= primary= {tmp}/rustc --crate-name nori_core")
            self.assertEqual(compile("rustc", "nori_desktop_ui"),
                             "rustc bootstrap=1 primary= --crate-name nori_desktop_ui -Zthreads=0")
            self.assertEqual(compile("clippy-driver", "nori_core"),
                             "clippy-driver bootstrap= primary=1 --crate-name nori_core")

    @unittest.skipUnless(shutil.which("lockf") or shutil.which("flock"), "needs a lock command")
    def test_two_worktrees_take_turns_with_the_interface(self):
        wrapper = Path(__file__).with_name("sccache.sh")
        with tempfile.TemporaryDirectory() as tmp:
            for tool in ("rustc", "clippy-driver"):
                (Path(tmp) / tool).write_text('#!/bin/sh\necho start; read line; exit 3\n')
                (Path(tmp) / tool).chmod(0o755)

            def compile(tool):
                child = subprocess.Popen([wrapper, f"{tmp}/{tool}", "--crate-name", "nori_desktop_ui"], text=True,
                                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                         env=dict(os.environ, PATH="/usr/bin:/bin", TMPDIR=tmp))
                self.children.append(child)
                return child

            first = compile("rustc")
            self.assertEqual(self.read(first), "start")
            second = compile("rustc")
            # Clippy runs beside the tests of the same build.
            self.assertEqual(self.read(compile("clippy-driver")), "start")
            self.assertFalse(select.select([second.stdout], [], [], 0.5)[0], "ran beside the other")
            first.communicate("\n", timeout=5)
            self.assertEqual(first.returncode, 3)
            self.assertEqual(self.read(second), "start")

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
