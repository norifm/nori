#!/usr/bin/env python3
"""Check that a cloned build is reused for what is the same, and only for that."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import warm_target
from incremental import lock_profile

MAIN = 'fn main() { println!("{} {}", one::VALUE, two::VALUE); }\n'


def run(*command, cwd):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CARGO", "RUSTC", "NORI", "GIT_"))}
    done = subprocess.run(command, cwd=cwd, env=env, capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
    return done.stdout + done.stderr


class WarmTarget(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        # Cargo reads the configuration of every folder above, so this is outside the checkout.
        self.first, self.second = (Path(folder.name).resolve() / name for name in ("first", "second"))
        try:
            probe = self.first.parent / "probe"
            probe.mkdir()
            warm_target.clone(probe, self.first.parent / "copy")
        except (OSError, subprocess.SubprocessError):
            self.skipTest("this disk can't clone files")
        for name in ("one", "two"):
            self.write(self.first, f"{name}/Cargo.toml", f'[package]\nname = "{name}"\nedition = "2021"\n')
            self.write(self.first, f"{name}/src/lib.rs", f'pub const VALUE: &str = "{name}";\n')
        self.write(self.first, "app/Cargo.toml", '[package]\nname = "app"\nedition = "2021"\n[dependencies]\n'
                   'one = { path = "../one" }\ntwo = { path = "../two" }\n')
        self.write(self.first, "app/src/main.rs", MAIN)
        self.write(self.first, "Cargo.toml", '[workspace]\nmembers = ["one", "two", "app"]\nresolver = "2"\n')
        self.write(self.first, ".gitignore", "target\n")
        run("cargo", "build", "--offline", cwd=self.first)
        # Cargo 1.100 moved fingerprints into each unit. These builds cannot be relocated.
        self.split = any((self.first / "target/debug/build").glob("app/*/fingerprint"))
        run("git", "init", "-q", cwd=self.first)
        run("git", "add", ".", cwd=self.first)
        run("git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one", cwd=self.first)
        run("git", "worktree", "add", "-q", str(self.second), cwd=self.first)

    def write(self, root, path, text):
        path = root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def build(self):
        out = run("cargo", "build", "--offline", cwd=self.second)
        return {line.split()[1] for line in out.splitlines() if "Compiling" in line}

    def app(self):
        return subprocess.check_output([self.second / "target/debug/app"], text=True).strip()

    def warm(self):
        source = warm_target.warm(self.second)
        if self.split:
            self.assertIsNone(source)
            self.assertFalse(list(self.second.glob("target/*")))
        else:
            self.assertEqual(source, self.first)

    def first_build(self, rebuilt):
        self.warm()
        self.assertEqual(self.build(), {"one", "two", "app"} if self.split else rebuilt)

    def test_unchanged_sources_are_reused_only_for_relocatable_builds(self):
        if self.split:
            # An old fingerprint left by a toolchain upgrade must not make a split build eligible.
            (self.first / "target/debug/.fingerprint/one-0123456789abcdef").mkdir(parents=True)
        self.first_build(set())
        self.assertEqual(self.app(), "one two")

    def test_an_edit_older_than_the_other_build_is_compiled(self):
        self.write(self.second, "two/src/lib.rs", 'pub const VALUE: &str = "edited";\n')
        os.utime(self.second / "two/src/lib.rs", (1, 1))
        self.first_build({"two", "app"})
        self.assertEqual(self.app(), "one edited")

    def test_an_edit_the_other_worktree_built_is_not_taken_over(self):
        self.write(self.first, "one/src/lib.rs", 'pub const VALUE: &str = "theirs";\n')
        run("cargo", "build", "--offline", cwd=self.first)
        self.first_build({"one", "app"})
        self.assertEqual(self.app(), "one two")

    def test_a_build_in_use_or_already_here_is_left_alone(self):
        from contextlib import ExitStack
        with ExitStack() as locks:
            self.assertTrue(lock_profile(self.first / "target/debug", locks))
            self.assertIsNone(warm_target.warm(self.second))
        self.assertFalse(list(self.second.glob("target/*")))
        self.build()
        self.assertIsNone(warm_target.warm(self.second))

    def with_absolute_paths(self):
        """The first worktree with a build script that watches a file by its absolute path, as Slint's does, and a
        program that has its own folder compiled in."""
        self.write(self.first, "app/data.txt", "shared")
        self.write(self.first, "app/build.rs", """fn main() {
            let data = std::env::var("CARGO_MANIFEST_DIR").unwrap() + "/data.txt";
            println!("cargo:rerun-if-changed={data}");
            println!("cargo:rustc-env=DATA={}", std::fs::read_to_string(data).unwrap());
        }""")
        self.write(self.first, "app/src/main.rs",
                   'fn main() { println!("{} {}", env!("DATA"), env!("CARGO_MANIFEST_DIR")); }')
        run("git", "add", ".", cwd=self.first)
        run("git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "two", cwd=self.first)
        run("cargo", "build", "--offline", cwd=self.first)
        run("git", "reset", "-q", "--hard", run("git", "rev-parse", "HEAD", cwd=self.first).strip(), cwd=self.second)

    def test_a_program_names_its_own_worktree(self):
        self.with_absolute_paths()
        self.warm()
        self.build()
        self.assertEqual(self.app(), f"shared {self.second}/app")

    def test_a_build_script_watches_its_own_worktree(self):
        self.with_absolute_paths()
        self.write(self.second, "app/data.txt", "mine")
        self.warm()
        self.build()
        self.assertEqual(self.app(), f"mine {self.second}/app")
        self.write(self.second, "app/data.txt", "later")
        self.build()
        self.assertEqual(self.app(), f"later {self.second}/app")

    def test_a_build_script_watches_its_own_file_outside_its_package(self):
        self.with_absolute_paths()
        script = self.first / "app/build.rs"
        script.write_text(script.read_text().replace('+ "/data.txt"', '.trim_end_matches("app").to_string() + "shared.txt"'))
        self.write(self.first, "shared.txt", "shared")
        run("git", "add", ".", cwd=self.first)
        run("git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "three", cwd=self.first)
        run("cargo", "build", "--offline", cwd=self.first)
        run("git", "reset", "-q", "--hard", run("git", "rev-parse", "HEAD", cwd=self.first).strip(), cwd=self.second)
        self.write(self.second, "shared.txt", "mine")
        self.warm()
        self.build()
        self.assertEqual(self.app(), f"mine {self.second}/app")

    def commit_and_build(self):
        run("git", "add", ".", cwd=self.first)
        run("git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "more", cwd=self.first)
        run("cargo", "build", "--offline", cwd=self.first)
        run("cargo", "test", "--offline", "--no-run", cwd=self.first)
        run("git", "reset", "-q", "--hard", run("git", "rev-parse", "HEAD", cwd=self.first).strip(), cwd=self.second)

    def test_an_included_file_is_watched_here(self):
        self.write(self.first, "shared/data.txt", "shared")
        self.write(self.first, "app/src/main.rs", 'fn main() { print!("{}", include_str!("../../shared/data.txt")); }')
        self.commit_and_build()
        self.first_build(set())
        run("cargo", "test", "--offline", "--no-run", cwd=self.second)
        self.assertEqual(self.build(), set())
        self.write(self.first, "shared/data.txt", "theirs")
        self.assertEqual(self.build(), set())
        self.write(self.second, "shared/data.txt", "mine")
        self.assertEqual(self.build(), {"app"})
        self.assertEqual(self.app(), "mine")

    def test_a_program_without_a_build_script_names_its_own_worktree(self):
        self.write(self.first, "app/src/main.rs", 'fn main() { println!("{}", env!("CARGO_MANIFEST_DIR")); }')
        self.commit_and_build()
        self.first_build({"app"})
        self.assertEqual(self.app(), f"{self.second}/app")

    def test_a_library_for_c_names_its_own_worktree(self):
        self.write(self.first, "app/Cargo.toml", '[package]\nname = "app"\nedition = "2021"\n'
                   '[lib]\nname = "for_c"\ncrate-type = ["cdylib"]\n')
        self.write(self.first, "app/src/lib.rs",
                   '#[no_mangle] pub static FOLDER: &str = env!("CARGO_MANIFEST_DIR");')
        self.write(self.first, "app/src/main.rs", "fn main() {}")
        self.commit_and_build()
        self.first_build({"app"})
        library, = (self.second / "target/debug").glob("*for_c.*[!d]")
        self.assertIn(os.fsencode(f"{self.second}/app"), library.read_bytes())

    def test_a_warm_up_that_was_killed_is_cleared(self):
        left = self.second / "target/.warming-1"
        warm_target.clone(self.first / "target", self.first.parent / "partial")
        left.parent.mkdir()
        (self.first.parent / "partial").rename(left)
        self.first_build(set())
        self.assertFalse(left.exists())

    def test_an_integration_test_starts_this_worktrees_program(self):
        self.write(self.first, "app/tests/start.rs",
                   '#[test] fn path() { println!("starts {}", env!("CARGO_BIN_EXE_app")); }')
        self.commit_and_build()
        self.warm()
        out = run("cargo", "test", "--offline", "--test", "start", "--", "--nocapture", cwd=self.second)
        self.assertIn(f"starts {self.second}/target/debug/app", out)

    def test_the_fullest_build_is_taken_not_the_latest(self):
        third = self.first.parent / "third"
        run("git", "worktree", "add", "-q", "--detach", str(third), cwd=self.first)
        run("cargo", "build", "--offline", "-p", "one", cwd=third)
        self.warm()

    def test_both_builds_go_their_own_ways(self):
        self.warm()
        self.write(self.second, "one/src/lib.rs", 'pub const VALUE: &str = "mine";\n')
        self.build()
        self.assertEqual(self.app(), "mine two")
        self.assertEqual(subprocess.check_output([self.first / "target/debug/app"], text=True).strip(), "one two")


if __name__ == "__main__":
    unittest.main()
