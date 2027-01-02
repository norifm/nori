#!/usr/bin/env python3
"""Check that a cloned build is reused for what is the same, and only for that."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import warm_target
from incremental import lock_profile

MAIN = 'fn main() { println!("{} {}", one::VALUE, two::VALUE); }\n'


def run(*command, cwd):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CARGO", "RUSTC", "NORI", "GIT_"))}
    done = subprocess.run(command, cwd=cwd, env=env, capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
    return done.stdout + done.stderr


class LinuxDesktop(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        root = Path(folder.name).resolve()
        self.source, self.new = root / "source", root / "new"
        self.new.mkdir()
        for name in ("debug", "dist", "x86_64-unknown-linux-gnu/dist"):
            profile = self.source / "target" / name
            (profile / ".fingerprint/app-0123456789abcdef").mkdir(parents=True)
            (profile / ".cargo-lock").touch()
        self.binary = self.source / "target/x86_64-unknown-linux-gnu/dist/nori-desktop"
        self.binary.write_text("desktop")
        for checkout, version in ((self.source, "1"), (self.new, "2")):
            (checkout / "Cargo.lock").write_text(f'name = "nori-desktop"\nversion = "{version}"\n')
        self.command = "cargo build --target=x86_64-unknown-linux-gnu --profile dist -p nori-desktop".split()
        for mock in (patch.object(warm_target.sys, "platform", "linux"),
                     patch.object(warm_target, "worktrees", return_value=[self.source]),
                     patch.object(warm_target, "match_times", return_value=True)):
            mock.start()
            self.addCleanup(mock.stop)

    def test_only_copy_the_requested_profiles_across_a_version_bump(self):
        def copy(source, target, *, allow_copy):
            self.assertTrue(allow_copy)
            shutil.copytree(source, target)

        with patch.object(warm_target, "clone", copy), patch.object(shutil, "disk_usage") as disk:
            disk.return_value.free = 20 * 1024**3
            self.assertEqual(warm_target.warm(self.new, self.command), self.source)
        self.assertFalse((self.new / "target/debug").exists())
        self.assertTrue((self.new / "target/dist/.cargo-lock").exists())
        moved = self.new / self.binary.relative_to(self.source)
        self.assertEqual(moved.read_text(), "desktop")
        self.assertFalse(moved.samefile(self.binary))

    def test_a_local_test_clones_only_debug_and_never_physically_copies(self):
        def clone(source, target, *, allow_copy):
            self.assertFalse(allow_copy)
            self.assertEqual(source, self.source / "target/debug")
            shutil.copytree(source, target)

        with patch.object(warm_target.sys, "platform", "darwin"), patch.object(warm_target, "clone", clone):
            for command in ["cargo tree", "cargo test --target-dir elsewhere", "bash unrelated.sh"]:
                self.assertIsNone(warm_target.warm(self.new, command.split()))
            command = "cargo nextest run --profile ci -p nori-player".split()
            self.assertEqual(warm_target.warm(self.new, command), self.source)
            self.assertEqual({p.name for p in (self.new / "target").iterdir()}, {"debug", "CACHEDIR.TAG"})

    def test_cross_build_clones_only_the_matching_host_and_target(self):
        command = "cargo build --target aarch64-apple-ios-sim --profile dev -p nori-ios".split()
        self.assertEqual(warm_target.build_profiles(command), (("debug", "aarch64-apple-ios-sim/debug"), False))

    def test_physical_copies_are_bounded(self):
        with (patch.object(warm_target, "clone") as clone, patch.object(warm_target, "size") as size,
              patch.object(warm_target, "move_paths", return_value=False), patch.object(shutil, "disk_usage") as disk):
            def would_copy(command):
                clone.reset_mock()
                warm_target.warm(self.new, command)
                return any(call.kwargs["allow_copy"] for call in clone.call_args_list)

            disk.return_value.free = 20 * 1024**3
            size.return_value = 2 * 1024**3  # Two profiles exceed the budget together.
            self.assertFalse(would_copy(self.command))
            size.return_value = 1024**3
            disk.return_value.free = 5 * 1024**3
            self.assertFalse(would_copy(self.command))
            disk.return_value.free = 20 * 1024**3
            self.assertTrue(would_copy(self.command))
            self.assertFalse(would_copy(self.command + ["--target-dir=elsewhere"]))
            self.assertFalse(would_copy(["cargo", "build", "-p", "nori-cli", "--", "nori-desktop"]))
            (self.new / "Cargo.lock").write_text('name = "nori-desktop"\nversion = "2"\nsource = "registry"\n')
            self.assertFalse(would_copy(self.command))


class WarmTarget(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        # Cargo reads the configuration of every folder above, so this is outside the checkout.
        self.first, self.second = (Path(folder.name).resolve() / name for name in ("first", "second"))
        try:
            probe = self.first.parent / "probe"
            probe.mkdir()
            (probe / "file").write_text("test clone support")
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
        self.assertEqual(warm_target.warm(self.second), self.first)

    def first_build(self, rebuilt):
        self.warm()
        self.assertEqual(self.build(), rebuilt)

    def test_unchanged_sources_are_reused(self):
        self.first_build(set())
        self.assertEqual(self.app(), "one two")
        run("cargo", "clean", "--profile", "dev", "--target-dir", str(self.second / "target"), cwd=self.second)
        self.assertFalse((self.second / "target/debug/app").exists())

    def test_existing_directory_is_not_marked_as_disposable(self):
        self.write(self.second, "target/research.md", "notes")
        self.warm()
        self.assertFalse((self.second / "target/CACHEDIR.TAG").exists())
        self.assertEqual((self.second / "target/research.md").read_text(), "notes")

    def test_edit_reuses_unchanged_objects_from_the_other_checkout(self):
        # Use the real wrapper, without talking to the user's sccache server. Multiple modules
        # give rustc independent codegen units. A changed output path invalidates all of them.
        wrapper = Path(__file__).with_name("sccache.sh").resolve()
        stub = self.first.parent / "sccache"
        stub.write_text('#!/bin/sh\nexec "$@"\n')
        stub.chmod(0o755)
        self.write(self.first, ".cargo/config.toml", f'[build]\nrustc-wrapper = "{wrapper}"\n')
        manifest = self.first / "Cargo.toml"
        with manifest.open("a") as out:
            out.write("\n[profile.dev]\ndebug = false\nincremental = true\n")
        package = self.first / "one/Cargo.toml"
        package.write_text(package.read_text().replace('name = "one"', 'name = "nori-one"'))
        consumer = self.first / "app/Cargo.toml"
        consumer.write_text(consumer.read_text().replace('one = {', 'one = { package = "nori-one",'))
        modules = ''.join(f'pub mod m{i} {{ pub fn get() -> i32 {{ {i} }} }}\n' for i in range(10))
        self.write(self.first, "one/src/lib.rs", modules + 'pub const VALUE: &str = "one";\n')

        def objects():
            root = self.second / "target/debug/incremental"
            sessions = (p for p in root.glob("nori_one-*/s-*") if p.is_dir())
            newest = max(sessions, key=lambda p: p.stat().st_mtime_ns)
            return {(p.name, p.stat().st_ino) for p in newest.glob("*.o")}

        with patch.dict(os.environ, PATH=f"{self.first.parent}{os.pathsep}{os.environ['PATH']}"):
            self.commit_and_build(tests=False)
            self.warm()
            original = objects()
            self.assertTrue(original)
            edited = modules.replace("{ 0 }", "{ 42 }")
            self.write(self.second, "one/src/lib.rs", edited + 'pub const VALUE: &str = "new";\n')
            self.assertEqual(self.build(), {"nori-one", "app"})
            self.assertEqual(self.app(), "new two")
            self.assertTrue(objects() & original)

    def test_build_scripts_can_leave_auxiliary_files(self):
        if not self.split:
            self.skipTest("requires split units")
        self.write(self.first, "target/debug/build/app/SLINT_DEFAULT_STYLE.txt", "cupertino")
        self.first_build(set())

    def test_output_path_used_as_a_string_is_rebuilt(self):
        self.write(self.first, "app/build.rs", "fn main() {}")
        self.write(self.first, "app/src/main.rs", 'fn main() { println!("{}", env!("OUT_DIR")); }')
        self.commit_and_build()
        self.first_build({"app"})
        self.assertTrue(self.app().startswith(str(self.second / "target")))

    def test_a_generated_file_does_not_make_an_embedded_output_directory_portable(self):
        self.write(self.first, "app/build.rs", """fn main() {
            let folder = std::env::var("OUT_DIR").unwrap();
            std::fs::write(format!("{folder}/code.rs"), "const N: u32 = 42;").unwrap();
        }""")
        self.write(self.first, "app/src/main.rs", """
            include!(concat!(env!("OUT_DIR"), "/code.rs"));
            fn main() { println!("{} {N}", env!("OUT_DIR")); }
        """)
        self.commit_and_build()
        self.first_build({"app"})
        self.assertTrue(self.app().startswith(str(self.second / "target")))

    def test_a_generated_file_moves_with_the_build(self):
        self.write(self.first, "app/build.rs", """fn main() {
            let folder = std::env::var("OUT_DIR").unwrap();
            std::fs::write(format!("{folder}/code.rs"), r#"fn main() { println!("42"); }"#).unwrap();
            println!("cargo:rustc-env=SLINT_INCLUDE_GENERATED={folder}/code.rs");
        }""")
        self.write(self.first, "app/src/main.rs", 'include!(env!("SLINT_INCLUDE_GENERATED"));')
        self.commit_and_build()
        self.first_build(set())
        self.assertEqual(self.app(), "42")

    def test_a_generated_source_directory_moves_without_rebuilding_dependents(self):
        self.write(self.first, "one/build.rs", """fn main() {
            let folder = std::env::var("OUT_DIR").unwrap();
            std::fs::copy("value", format!("{folder}/value")).unwrap();
            println!("cargo:rerun-if-changed=value");
            println!("cargo:rustc-env=NORI_GENERATED_SOURCE_DIR={folder}");
        }""")
        self.write(self.first, "one/value", "original")
        self.write(self.first, "one/src/lib.rs",
                   'pub const VALUE: &str = include_str!(concat!(env!("NORI_GENERATED_SOURCE_DIR"), "/value"));')
        self.commit_and_build(tests=False)
        self.first_build(set())
        self.assertEqual(self.app(), "original two")
        (self.first / "target").rename(self.first / "removed-build")
        with (self.second / "one/src/lib.rs").open("a") as source:
            source.write("\n")
        self.assertEqual(self.build(), {"one", "app"})
        self.assertEqual(self.app(), "original two")
        self.write(self.second, "one/value", "changed")
        self.assertEqual(self.build(), {"one", "app"})
        self.assertEqual(self.app(), "changed two")

    def test_the_vendored_compiler_reads_widgets_from_its_own_tree(self):
        compiler = "vendor/i-slint-compiler"
        self.write(self.first, f"{compiler}/Cargo.toml",
                   '[package]\nname = "i-slint-compiler"\nedition = "2021"\n[lib]\npath = "lib.rs"\n')
        self.write(self.first, f"{compiler}/widgets/value", "original")
        self.write(self.first, f"{compiler}/build.rs", """fn main() {
            let path = format!("{}/included.rs", std::env::var("OUT_DIR").unwrap());
            std::fs::write(&path,
                r#"macro_rules! widgets { () => { include_str!("widgets/value") } }"#).unwrap();
            println!("cargo:rerun-if-changed=widgets");
            println!("cargo:rustc-env=SLINT_WIDGETS_LIBRARY={path}");
        }""")
        self.write(self.first, f"{compiler}/lib.rs",
                   'include!(env!("SLINT_WIDGETS_LIBRARY")); pub const VALUE: &str = widgets!();')
        with (self.first / "app/Cargo.toml").open("a") as out:
            out.write('i-slint-compiler = { path = "../vendor/i-slint-compiler" }\n')
        self.write(self.first, "app/src/main.rs", 'fn main() { print!("{}", i_slint_compiler::VALUE); }')
        self.commit_and_build(tests=False)
        self.warm()
        (self.first / compiler).rename(self.first / "removed")
        (self.first / "target").rename(self.first / "removed-build")
        self.assertEqual(self.build(), set())
        self.assertEqual(self.app(), "original")
        self.write(self.second, f"{compiler}/widgets/value", "edited")
        self.assertEqual(self.build(), {"i-slint-compiler", "app"})
        self.assertEqual(self.app(), "edited")

    def test_mixed_and_unknown_layouts_are_skipped(self):
        profile = self.first / "target/debug"
        if self.split:
            (profile / "build/app/unknown/fingerprint").mkdir(parents=True)
            self.assertIsNone(warm_target.warm(self.second))
            (profile / "build/app/unknown").rename(self.first.parent / "unknown")
            (profile / ".fingerprint/one-0123456789abcdef").mkdir(parents=True)
        else:
            (profile / "build/app/0123456789abcdef/fingerprint").mkdir(parents=True)
        self.assertIsNone(warm_target.warm(self.second))
        self.assertEqual([p.name for p in self.second.glob("target/*")], ["CACHEDIR.TAG"])

    def test_a_missing_compiler_listing_rebuilds_its_unit(self):
        if not self.split:
            self.skipTest("requires split units")
        listing, = (self.first / "target/debug/build/app").glob("*/out/*.d")
        listing.rename(self.first.parent / "missing.d")
        self.first_build({"app"})

    def test_a_link_in_the_cloned_profile_cannot_change_an_external_record(self):
        profile = self.first / "target/debug"
        folder = next(profile.glob("build/app/*/fingerprint" if self.split else ".fingerprint/app-*"))
        outside = self.first.parent / "outside"
        folder.rename(outside)
        folder.symlink_to(outside, target_is_directory=True)
        record, = outside.glob("dep-*")
        path = os.fsencode(self.first / "shared")
        data = len(path).to_bytes(4, "little") + path
        record.write_bytes(data)
        self.assertIsNone(warm_target.warm(self.second))
        self.assertEqual(record.read_bytes(), data)

    def test_a_linked_target_is_left_alone(self):
        outside = self.first.parent / "outside"
        (outside / ".warming-1").mkdir(parents=True)
        (self.second / "target").symlink_to(outside, target_is_directory=True)
        self.assertIsNone(warm_target.warm(self.second))
        self.assertEqual(list(outside.iterdir()), [outside / ".warming-1"])

    def test_unowned_sources_and_symlinks_keep_their_times(self):
        source = self.second / "one/src/lib.rs"
        outside = self.first.parent / "outside"
        outside.write_text("external")
        (self.second / "link").symlink_to(outside)
        for path in (source, outside):
            os.utime(path, (1, 1))
        with patch.object(os, "getuid", return_value=os.getuid() + 1):
            warm_target.match_times(self.second, self.first)
        self.assertEqual(source.stat().st_mtime, 1)
        warm_target.match_times(self.second, self.first)
        self.assertEqual(outside.stat().st_mtime, 1)

    def test_legacy_records_are_relocated_or_invalidated(self):
        profile = self.first.parent / "legacy"
        unit = "0123456789abcdef"
        folder = profile / ".fingerprint" / f"app-{unit}"
        folder.mkdir(parents=True)
        record = folder / "dep-bin-app"
        path = os.fsencode(self.first / "shared")
        record.write_bytes(len(path).to_bytes(4, "little") + path)
        self.write(profile, f"build/app-{unit}/output", f"cargo:rerun-if-changed={self.first}/data")
        self.assertTrue(warm_target.move_paths(profile, self.first, self.second))
        moved = os.fsencode(self.second / "shared")
        self.assertEqual(record.read_bytes(), len(moved).to_bytes(4, "little") + moved)
        self.assertFalse((profile / f"build/app-{unit}/output").exists())
        self.write(profile, f"deps/app-{unit}.d", f"# env-dep:CARGO_MANIFEST_DIR={self.first}/app")
        self.assertTrue(warm_target.move_paths(profile, self.first, self.second))
        self.assertFalse(record.exists())

    def test_an_edit_older_than_the_other_build_is_compiled(self):
        self.write(self.second, "two/src/lib.rs", 'pub const VALUE: &str = "edited";\n')
        os.utime(self.second / "two/src/lib.rs", (1, 1))
        self.first_build({"two", "app"})
        self.assertEqual(self.app(), "one edited")

    def test_an_older_edit_on_a_shared_inode_cannot_reuse_stale_code(self):
        for kind in ("hardlink", "symlink"):
            with self.subTest(kind=kind):
                source = self.second / "two/src/lib.rs"
                outside = self.first.parent / kind
                outside.write_text('pub const VALUE: &str = "edited";\n')
                os.utime(outside, (1, 1))
                source.unlink()
                if kind == "hardlink":
                    os.link(outside, source)
                else:
                    source.symlink_to(outside)
                self.assertIsNone(warm_target.warm(self.second))
                self.assertEqual([p.name for p in self.second.glob("target/*")], ["CACHEDIR.TAG"])
                self.assertEqual(outside.stat().st_mtime, 1)
        self.build()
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

    def commit_and_build(self, *, tests=True):
        run("git", "add", ".", cwd=self.first)
        run("git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "more", cwd=self.first)
        run("cargo", "build", "--offline", cwd=self.first)
        if tests:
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
        other = left.with_name(".warming-notes")
        other.write_text("notes")
        linked = left.with_name(".warming-2")
        linked.symlink_to(other)
        self.first_build(set())
        self.assertFalse(left.exists())
        self.assertEqual(linked.read_text(), "notes")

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
