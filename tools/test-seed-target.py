#!/usr/bin/env python3
"""seed-target.py on a small workspace with two worktrees: what it leaves fresh and what builds again."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SEED = str(Path(__file__).with_name("seed-target.py"))
ENV = {k: v for k, v in os.environ.items() if k != "CARGO_TARGET_DIR"} | {"RUSTC_WRAPPER": "", "CARGO_INCREMENTAL": "0"}
# Cargo's other target/ layout, PROFILE/build/NAME/HASH (the default in newer releases).
NEW_LAYOUT = {"RUSTC_BOOTSTRAP": "1", "CARGO_UNSTABLE_BUILD_DIR_NEW_LAYOUT": "true"}

FILES = {
    # No debuginfo, as in nori's dev profile: DWARF names the directory every unit was built in.
    "Cargo.toml": '[workspace]\nmembers = ["app", "gen", "fixtures"]\nresolver = "2"\n[profile.dev]\ndebug = false\n',
    "app/Cargo.toml": '[package]\nname = "app"\nversion = "0.1.0"\nedition = "2021"\n[dependencies]\ngen = { path = "../gen" }\n',
    # A file outside its package: Cargo records it by its absolute path.
    "app/src/lib.rs": 'pub const SHARED: &str = include_str!("../../shared.txt");\npub fn answer() -> u32 { gen::generated() + 1 }\n',
    "gen/Cargo.toml": '[package]\nname = "gen"\nversion = "0.1.0"\nedition = "2021"\n',
    "gen/build.rs": 'fn main() {\n    let out = std::env::var("OUT_DIR").unwrap();\n'
                    '    std::fs::write(format!("{out}/gen.rs"), "pub fn generated() -> u32 { 41 }").unwrap();\n}\n',
    "gen/src/lib.rs": 'include!(concat!(env!("OUT_DIR"), "/gen.rs"));\n',
    "fixtures/Cargo.toml": '[package]\nname = "fixtures"\nversion = "0.1.0"\nedition = "2021"\n',
    "fixtures/src/lib.rs": "",
    "fixtures/tests/read.rs": '#[test]\nfn reads_its_fixture() {\n'
                              '    print!("{}", std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/fixture.txt")).unwrap());\n}\n',
    "fixtures/fixture.txt": "first\n",
    "shared.txt": "shared\n",
}


class Seed(unittest.TestCase):
    env = ENV

    def run_in(self, cwd, *command):
        done = subprocess.run(command, cwd=cwd, env=self.env, capture_output=True, text=True)
        if done.returncode:
            raise AssertionError(f"{command} failed:\n{done.stdout}\n{done.stderr}")
        return done

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.donor = Path(self.dir.name) / "donor"
        for name, text in FILES.items():
            (self.donor / name).parent.mkdir(parents=True, exist_ok=True)
            (self.donor / name).write_text(text)
        (self.donor / ".gitignore").write_text("/target/\nCargo.lock\n")
        self.run_in(self.donor, "cargo", "generate-lockfile", "--offline")
        self.run_in(self.donor, "git", "init", "-q")
        self.run_in(self.donor, "git", "add", "-A")
        self.run_in(self.donor, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base")
        self.run_in(self.donor, "cargo", "test", "--no-run", "--offline")
        self.worktree = Path(self.dir.name) / "new"
        self.run_in(self.donor, "git", "worktree", "add", "-q", str(self.worktree))
        (self.worktree / "Cargo.lock").write_bytes((self.donor / "Cargo.lock").read_bytes())

    def tearDown(self):
        self.dir.cleanup()

    def build(self):
        """The crates Cargo compiled for the tests, and what the fixture test printed."""
        built = self.run_in(self.worktree, "cargo", "test", "--offline", "--no-run", "-v")
        compiled = sorted(line.split("--crate-name ", 1)[1].split()[0]
                          for line in built.stderr.splitlines() if "Running `" in line and "--crate-name " in line)
        return compiled, self.run_in(self.worktree, "cargo", "test", "--offline", "--test", "read", "--", "--nocapture").stdout

    def test_the_same_commit_builds_only_what_kept_the_donor_path(self):
        self.run_in(self.worktree, sys.executable, SEED)
        compiled, printed = self.build()
        self.assertEqual(compiled, ["read"])
        self.assertIn("first", printed)

    def test_a_file_changed_here_builds_again(self):
        (self.worktree / "app/src/lib.rs").write_text('pub const SHARED: &str = include_str!("../../shared.txt");\npub fn answer() -> u32 { gen::generated() + 2 }\n')
        (self.worktree / "fixtures/fixture.txt").write_text("second\n")
        self.run_in(self.worktree, sys.executable, SEED)
        compiled, printed = self.build()
        self.assertEqual(compiled, ["app", "app", "read"])
        self.assertIn("second", printed)

    def test_a_file_outside_its_package_changed_here_builds_again(self):
        (self.worktree / "shared.txt").write_text("changed\n")
        self.run_in(self.worktree, sys.executable, SEED)
        compiled, _ = self.build()
        self.assertEqual(compiled, ["app", "app", "read"])

    def test_a_file_the_donor_changed_after_its_build_builds_again(self):
        (self.donor / "app/src/lib.rs").write_text("pub fn answer() -> u32 { 0 }\n")
        self.run_in(self.worktree, sys.executable, SEED)
        compiled, _ = self.build()
        self.assertEqual(compiled, ["app", "app", "read"])

    def test_the_build_does_not_read_the_donor(self):
        self.run_in(self.worktree, sys.executable, SEED)
        (self.donor / "target").rename(self.donor / "gone")
        compiled, printed = self.build()
        self.assertEqual(compiled, ["read"])
        self.assertIn("first", printed)

    def test_a_worktree_with_a_build_is_left_alone(self):
        self.run_in(self.worktree, "cargo", "build", "--offline")
        target = self.worktree / "target"
        before = sorted(target.rglob("*"))
        self.run_in(self.worktree, sys.executable, SEED)
        self.assertEqual(sorted(target.rglob("*")), before)

    def test_a_worktree_with_a_release_build_is_left_alone(self):
        lib = self.worktree / "app/src/lib.rs"
        original = lib.read_text()
        lib.write_text(original + '\n#[test]\nfn deleted_after_build() { panic!("stale release test ran"); }\n')
        self.run_in(self.worktree, "cargo", "test", "--release", "--no-run", "--offline", "-p", "app")
        lib.write_text(original)
        self.run_in(self.worktree, sys.executable, SEED)
        self.assertFalse((self.worktree / "target/debug").exists())
        self.run_in(self.worktree, "cargo", "test", "--release", "--offline", "-p", "app")

    def test_concurrent_seeders_do_not_race(self):
        procs = [
            subprocess.Popen([sys.executable, SEED], cwd=self.worktree, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            for _ in range(4)
        ]
        results = [(p.communicate()[1], p.returncode) for p in procs]
        for err, rc in results:
            self.assertEqual(rc, 0, f"concurrent seeder failed:\n{err}")
        compiled, printed = self.build()
        self.assertEqual(compiled, ["read"])
        self.assertIn("first", printed)

    def test_a_build_script_exporting_out_dir_rebuilds(self):
        (self.donor / "gen/build.rs").write_text(
            'fn main() {\n'
            '    let out = std::env::var("OUT_DIR").unwrap();\n'
            '    std::fs::write(format!("{out}/gen.rs"), "pub fn generated() -> u32 { 41 }").unwrap();\n'
            '    println!("cargo:rustc-env=GEN_OUT={out}");\n'
            '}\n'
        )
        (self.donor / "gen/tests").mkdir(exist_ok=True)
        (self.donor / "gen/tests/out_dir.rs").write_text(
            '#[test]\nfn out_dir_belongs_to_this_worktree() {\n'
            '    println!("OUT={}", env!("GEN_OUT"));\n'
            '}\n'
        )
        self.run_in(self.donor, "git", "add", "-A")
        self.run_in(self.donor, "git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "out_dir")
        self.run_in(self.donor, "cargo", "test", "--no-run", "--offline")
        wt = Path(self.dir.name) / "out-dir-wt"
        self.run_in(self.donor, "git", "worktree", "add", "-q", str(wt))
        (wt / "Cargo.lock").write_bytes((self.donor / "Cargo.lock").read_bytes())
        self.run_in(wt, sys.executable, SEED)
        out = self.run_in(wt, "cargo", "test", "--offline", "--test", "out_dir", "--", "--nocapture").stdout
        self.assertIn(f"OUT={wt.resolve()}", out)
        self.assertNotIn(str(self.donor.resolve()), out)


class SeedNewLayout(Seed):
    env = ENV | NEW_LAYOUT


if __name__ == "__main__":
    unittest.main()
