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

    def builds(self, memory, *, registrations=None, command=None):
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
            child = subprocess.Popen([sys.executable, script, "build", sys.executable, "-c", command or show], env=env, text=True,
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

    @unittest.skipUnless(hasattr(os, "mkfifo") and (os.cpu_count() or 1) >= 3, "needs a shared token")
    def test_a_second_build_can_take_over_the_first_builds_cores(self):
        start = self.builds(memory=0, command="""
import os, sys
path = os.environ["CARGO_MAKEFLAGS"].split("fifo:")[1]
pipe = os.open(path, os.O_RDWR | os.O_NONBLOCK)
try:
    tokens = os.read(pipe, os.cpu_count())
except BlockingIOError:
    tokens = b""
print(len(tokens), flush=True)
sys.stdin.readline()
if tokens:
    os.write(pipe, tokens)
else:
    print(len(os.read(pipe, os.cpu_count())), flush=True)
""")
        first = start("one")
        tokens = os.cpu_count() - 2
        self.assertEqual(self.read(first), str(tokens))
        second = start("two")
        self.assertEqual(self.read(second), "0")
        first.communicate("\n", timeout=5)
        self.assertEqual(second.communicate("\n", timeout=5)[0].strip(), str(tokens))

    def test_a_second_worktree_builds_at_lower_priority(self):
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

    def test_server_uses_the_same_cache_limit_as_cargo(self):
        from sccache_roots import server_env
        root = Path.cwd()
        defaults = {"SCCACHE_CACHE_SIZE": "16G"}
        self.assertEqual(server_env(root, [], defaults, {})["SCCACHE_CACHE_SIZE"], "16G")
        override = {"SCCACHE_CACHE_SIZE": "5G"}
        self.assertEqual(server_env(root, [], defaults, override)["SCCACHE_CACHE_SIZE"], "5G")

    def test_idle_cache_reports_requested_roots_before_the_server_starts(self):
        import json
        from unittest.mock import patch
        import sccache_roots

        root = Path(__file__).resolve().parent.parent
        with (
            patch.dict(os.environ, {}, clear=True),
            patch.object(shutil, "which", return_value="sccache"),
            patch.object(sccache_roots, "worktrees", return_value=[str(root)]),
            patch.object(subprocess, "run") as run,
        ):
            for mode, expected in ((None, ["--show-stats", "--start-server"]), ("ReadWrite", ["--show-stats"])):
                run.reset_mock()
                run.return_value.returncode = 0
                run.return_value.stdout = json.dumps({"basedirs": [str(root)], "effective_cache_mode": mode})
                sccache_roots.share(root)
                self.assertEqual([call.args[0][1] for call in run.call_args_list], expected)

    @unittest.skipIf(os.name == "nt", "a shell script")
    def test_the_compiler_wrapper(self):
        wrapper = Path(__file__).with_name("sccache.sh")
        with tempfile.TemporaryDirectory() as tmp:
            for name in ("rustc", "clippy-driver", "sccache"):
                tool = Path(tmp) / name
                tool.write_text('#!/bin/sh\necho "${0##*/} bootstrap=$RUSTC_BOOTSTRAP primary=$CARGO_PRIMARY_PACKAGE $*"\n')
                tool.chmod(0o755)

            def compile(tool, crate, path="/usr/bin:/bin", *args, ci="", out_dir="", cwd=None, major=""):
                env = {k: v for k, v in os.environ.items() if k != "RUSTC_BOOTSTRAP"}
                return subprocess.check_output([wrapper, f"{tmp}/{tool}", "--crate-name", crate, *args], text=True, cwd=cwd,
                                               env=dict(env, PATH=path, TMPDIR=tmp, CI=ci, OUT_DIR=out_dir, CARGO_PRIMARY_PACKAGE="1",
                                                        CARGO_PKG_NAME=crate.replace("_", "-"), CARGO_PKG_VERSION_MAJOR=major)).strip()

            # Inspect the wrapper's environment directly. Debian's /bin/sh drops names with a hyphen.
            env = {"PATH": "/usr/bin:/bin", "CARGO_BIN_EXE_nori-cli": "here"}
            self.assertIn("CARGO_BIN_EXE_nori-cli=here", subprocess.check_output([wrapper, "env"], text=True, env=env).splitlines())
            # Without sccache it compiles directly.
            self.assertEqual(compile("rustc", "nori_core"), "rustc bootstrap= primary= --crate-name nori_core")
            self.assertEqual(compile("rustc", "nori_core", f"{tmp}:/usr/bin:/bin"),
                             f"sccache bootstrap= primary= {tmp}/rustc --crate-name nori_core")
            self.assertEqual(compile("rustc", "nori_beat_model", f"{tmp}:/usr/bin:/bin"),
                             "rustc bootstrap= primary= --crate-name nori_beat_model")
            self.assertEqual(compile("rustc", "nori_desktop_ui"),
                             "rustc bootstrap=1 primary= --crate-name nori_desktop_ui -Zthreads=0")
            def linked(crate, *options):
                return compile("rustc", crate, "/usr/bin:/bin", "--emit=dep-info,metadata,link", *options)

            for crate in ("nori_core", "nori_player", "nori_mix", "nori_remote"):
                self.assertIn("-Zthreads=0", linked(crate, "-C", "strip=debuginfo"))
            self.assertNotIn("-Zthreads", linked("nori_model", "-C", "strip=debuginfo"))
            self.assertNotIn("-Zthreads", linked("nori_core", "-C", "opt-level=3", "-C", "strip=debuginfo"))
            self.assertIn("-Zthreads=0", linked("nori_desktop", "-C", "strip=debuginfo"))
            self.assertNotIn("-Zthreads", linked("nori_desktop", "-C", "opt-level=3", "-C", "strip=debuginfo"))
            self.assertIn("-Zthreads=0", linked("i_slint_compiler", "-C", "strip=debuginfo"))
            self.assertIn("-C lto=off", linked("i_slint_compiler", "-C", "opt-level=1"))
            self.assertIn("-C lto=off", linked("i_slint_compiler", "-C", "opt-level=2"))
            self.assertIn("-Zthreads=0", linked("i_slint_compiler", "-C", "opt-level=2"))
            for flags in [("-C", "lto=thin"), ("-Clto=fat",), ("-C", "debuginfo=1"), ("-C", "linker-plugin-lto")]:
                self.assertNotIn("lto=off", linked("i_slint_compiler", "-C", "opt-level=2", *flags))
            self.assertNotIn("lto=off", linked("i_slint_compiler", "-C", "opt-level=3"))

            def parser(*flags, major="2", profile="debug"):
                return compile("rustc", "syn", "/usr/bin:/bin", "--emit=dep-info,metadata,link",
                               "-C", "opt-level=1", *flags, "--out-dir", f"target/{profile}/deps",
                               "-C", "strip=debuginfo", major=major)

            self.assertTrue(parser().endswith("-C opt-level=0"))
            self.assertNotIn("opt-level=0", parser(major="3"))
            self.assertNotIn("opt-level=0", parser(profile="android-dev"))
            for flag in ["lto=off", "lto=thin", "debuginfo=1", "instrument-coverage"]:
                self.assertNotIn("opt-level=0", parser("-C", flag))

            # Make the codegen output path and query cache relocatable together.
            def incremental(crate, folder, *extra):
                return linked(crate, "--out-dir", str(folder), "-C", "incremental=cache",
                              "-C", "strip=debuginfo", *extra)

            local = Path.cwd() / "target/debug/build/an output"
            self.assertIn("--out-dir target/debug/build/an output ", incremental("nori_model", local))
            self.assertIn("-Zremap-cwd-prefix=.", incremental("nori_model", local))
            self.assertNotIn("-Zremap", incremental("syn", local))
            self.assertNotIn("-Zremap", incremental("nori_model", Path(tmp) / "target/debug"))
            self.assertNotIn("-Zremap", incremental("nori_model", local, "-C", "debuginfo=1"))
            self.assertNotIn("-Zremap", incremental("nori_model", local, "--remap-path-prefix=/root=/src"))
            generated = f"{tmp}/target/debug/build/rustversion/hash/out"
            version = compile("rustc", "rustversion", "/usr/bin:/bin", "-C", "strip=debuginfo", out_dir=generated)
            self.assertIn(f"--remap-path-prefix={generated}=.", version)
            self.assertNotIn("--remap", linked("rustversion", "-C", "strip=debuginfo"))
            self.assertIn(f"--remap-path-prefix={Path.cwd()}=.", linked(
                "nori_beat_model", "--out-dir", str(local), "-C", "strip=debuginfo"))
            self.assertNotIn("--remap", linked("nori_beat_model", "--out-dir", str(local), "-C", "debuginfo=1"))
            generated = f"{tmp}/target/dist/build/rustversion/hash/out"
            version = compile("rustc", "rustversion", "/usr/bin:/bin", "-C", "strip=symbols", out_dir=generated)
            self.assertIn(f"--remap-path-prefix={generated}=.", version)
            for crate, folder in (("nori_beat_model", "x86_64-unknown-linux-gnu/dist"), ("nori_settings_derive", "dist")):
                flags = ("--out-dir", str(Path.cwd() / "target" / folder / "build/out"), "-C", "strip=symbols")
                self.assertIn(f"--remap-path-prefix={Path.cwd()}=.", linked(crate, *flags))
                self.assertNotIn("--remap", linked(crate, *flags, "-C", "debuginfo=1"))
                self.assertNotIn("--remap", linked("nori_core", *flags))

            # A matching feature set AND local incremental session identify repeated edits.
            root = Path(tmp).resolve() / "two words"
            for folder in ("target/debug", "target/release", "target/aarch64-linux-android/android-dev", "custom/debug"):
                profile = root / folder
                output = profile / "build/nori-core/hash/out"
                output.mkdir(parents=True)
                inc = profile / "incremental"
                graph = inc / "nori_core-ab12-main/s-1-final/dep-graph.bin"
                graph.parent.mkdir(parents=True)
                marker = output.parent / "fingerprint/dep-lib-nori_core"
                marker.parent.mkdir()

                def compiler(ci=""):
                    return compile("rustc", "nori_core", f"{tmp}:/usr/bin:/bin", "--out-dir", str(output),
                                   "-C", f"incremental={inc}", "-C", "strip=debuginfo", ci=ci, cwd=root).split()[0]

                self.assertEqual(compiler(), "sccache")
                graph.touch()
                self.assertEqual(compiler(), "sccache")
                marker.touch()
                self.assertEqual(compiler(), "rustc")
                self.assertEqual(compiler(ci="true"), "sccache")
                graph.unlink()
                self.assertEqual(compiler(), "sccache")

            # A local non-incremental library has no dep-graph to check.
            with tempfile.TemporaryDirectory() as root:
                output = Path(root) / "target/debug/build/nori-audio/abc/out"
                output.mkdir(parents=True)
                marker = output.parent / "fingerprint/dep-lib-nori_audio"
                marker.parent.mkdir()

                def local(crate="nori_audio", ci=""):
                    return compile("rustc", crate, f"{tmp}:/usr/bin:/bin", "--out-dir", str(output),
                                   "-C", "strip=debuginfo", ci=ci, cwd=root).split()[0]

                self.assertEqual(local(), "sccache")
                marker.touch()
                self.assertEqual(local(), "rustc")
                self.assertEqual(local(ci="true"), "sccache")
                marker.with_name("dep-lib-nori_desktop_ui").touch()
                self.assertEqual(local("nori_desktop_ui"), "sccache")

            self.assertIn("symbol-mangling-version=hashed", linked("nori_desktop_ui", "-C", "strip=debuginfo"))
            ci = compile("rustc", "nori_desktop_ui", "/usr/bin:/bin", "-C", "strip=debuginfo", ci="true")
            self.assertIn("-Zthreads=0", ci)
            self.assertNotIn("hashed", ci)
            self.assertNotIn("hashed", linked("nori_desktop_ui", "-C", "opt-level=3", "-C", "strip=debuginfo"))
            self.assertNotIn("hashed", linked("nori_desktop_ui", "-C", "debuginfo=1"))

            lib = ("--crate-type", "lib", "--emit=dep-info,metadata,link", "--out-dir", "target/debug/deps",
                   "-C", "strip=debuginfo")
            for crate in ("wasmtime", "cranelift_codegen"):
                command = compile("rustc", crate, "/usr/bin:/bin", *lib)
                self.assertIn("-Zthreads=0", command)
                self.assertIn("symbol-mangling-version=hashed", command)
                for flag in ("-Cdebuginfo=1", "-Copt-level=2", "-Cinstrument-coverage"):
                    self.assertNotIn("-Zthreads", compile("rustc", crate, "/usr/bin:/bin", *lib, flag))
                self.assertNotIn("-Zthreads", compile("rustc", crate, "/usr/bin:/bin", *lib[:4], "target/dist/deps", *lib[5:]))
            self.assertIn("symbol-mangling-version=hashed", compile("rustc", "serde", "/usr/bin:/bin", *lib))
            self.assertNotIn("hashed", compile("rustc", "nori_model", "/usr/bin:/bin", *lib))
            self.assertNotIn("hashed", compile("rustc", "serde", "/usr/bin:/bin", *lib, ci="true"))
            for flag in ("-Cdebuginfo=1", "-Copt-level=2", "-Cinstrument-coverage", "-Csymbol-mangling-version=v0"):
                self.assertNotIn("hashed", compile("rustc", "serde", "/usr/bin:/bin", *lib, flag))
            self.assertNotIn("hashed", compile("rustc", "serde", "/usr/bin:/bin", *lib[:4], "target/dist/deps", *lib[5:]))

            # A Mac's linker leaves out the debug information that rustc would strip in a second pass.
            strip = "-C strip=none -C link-arg=-Wl,-S"
            app = linked("nori_desktop", "-C", "strip=debuginfo")
            (self.assertIn if sys.platform == "darwin" else self.assertNotIn)(strip, app)
            self.assertNotIn(strip, linked("nori_desktop", "-C", "opt-level=3", "-C", "strip=debuginfo"))
            self.assertNotIn(strip, linked("nori_desktop", "-C", "debuginfo=line-tables-only"))
            self.assertNotIn(strip, linked("nori_desktop", "-C", "strip=debuginfo", "--target", "x86_64-apple-darwin"))
            self.assertNotIn(strip, linked("nori_desktop", "-C", "strip=symbols"))
            self.assertNotIn(strip, linked("nori_cli", "-C", "strip=debuginfo"))
            self.assertNotIn(strip, compile("rustc", "nori_desktop", "/usr/bin:/bin", "--emit=dep-info,link",
                                            "-C", "strip=debuginfo", ci="true"))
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
