#!/usr/bin/env python3
"""Check artifact handoff and checksum failures without building or publishing."""
import hashlib
import os
import runpy
import sys
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent
VERSION = "1.2.3-beta.4"


class Release(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="nori-release-test-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / "tools/host-release").mkdir(parents=True)
        (self.root / "android/app").mkdir(parents=True)
        (self.root / "android/app/build.gradle.kts").write_text(f'versionName = "{VERSION}"\n')
        for name in ("release.sh", "host-release/check.py", "host-release/dmg.py", "host-release/app.py", "host-release/pe.py"):
            shutil.copy2(ROOT / "tools" / name, self.root / "tools" / name)
        (self.root / "gradlew").write_text("#!/bin/sh\necho 'unexpected build' >&2\nexit 99\n")
        (self.root / "gradlew").chmod(0o755)
        self.output = self.root / "artifacts"
        self.output.mkdir()
        self.apks = [self.output / f"nori-music-{VERSION}-{abi}.apk" for abi in ("arm64-v8a", "armeabi-v7a", "x86_64")]
        for apk in self.apks:
            apk.write_bytes(f"the worker's signed APK for {apk.name}".encode())
        self.apk = self.apks[0]
        self.environment = dict(os.environ, ANDROID_HOME=str(self.root / "sdk"))
        self.environment.pop("NORI_RELEASE_WORKSPACE", None)

    def stage(self, hosts=False):
        return subprocess.run(["bash", str(self.root / "tools/release.sh"), "--build", "--from", str(self.output),
                               "--no-ipod", *([] if hosts else ["--no-hosts"])],
                              env=self.environment, capture_output=True, text=True)

    def test_stage_worker_artifacts_without_building(self):
        result = self.stage()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        sums = [line.split("  ") for line in (self.output / "SHA256SUMS").read_text().strip().splitlines()]
        self.assertEqual(sums, [[hashlib.sha256(apk.read_bytes()).hexdigest(), apk.name] for apk in self.apks], "one APK per ABI")
        self.assertFalse((self.root / "nori-release.jks").exists())
        self.assertFalse((self.root / "keystore.properties").exists())

    def test_missing_host_worker_is_left_out(self):
        result = self.stage(hosts=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("missing desktop/CLI packages for: macos-aarch64 macos-x86_64 linux-aarch64 linux-x86_64", result.stderr)
        self.assertTrue((self.output / "RELEASE.txt").exists())

    def test_reject_corrupted_worker_download(self):
        digest = hashlib.sha256(self.apk.read_bytes()).hexdigest()
        (self.output / "SHA256SUMS-android").write_text(f"{digest}  {self.apk.name}\n")
        self.apk.write_bytes(b"truncated download")
        result = self.stage()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(self.apk.name, result.stderr)
        self.assertFalse((self.output / "RELEASE.txt").exists())


class EmulatedSandbox(unittest.TestCase):
    def test_preserve_environment_and_program_arguments(self):
        with tempfile.TemporaryFile() as arguments:
            arguments.write(b"\0".join([
                b"--setenv", b"EMPTY", b"", b"--seccomp", b"42",
                b"--ro-bind", b"/runtime", b"/usr", b"--", b"nori-cli", b"--seccomp",
            ]) + b"\0")
            arguments.seek(0)
            with patch.object(sys, "argv", ["bwrap", "--args", str(arguments.fileno())]), patch("os.execv") as execute:
                runpy.run_path(str(ROOT / "tools/host-release/emulated-bwrap.py"))
            execute.assert_called_once_with("/usr/bin/bwrap", [
                "bwrap", "--setenv", "EMPTY", "", "--ro-bind", "/runtime", "/usr", "--", "nori-cli", "--seccomp",
            ])


class MacCrossBuild(unittest.TestCase):
    def setUp(self):
        self.builder = runpy.run_path(str(ROOT / "tools/host-release/build.py"))

    def test_noninteractive_build_requires_acknowledgment(self):
        with patch("sys.stdin.isatty", return_value=False), self.assertRaises(SystemExit):
            self.builder["confirm_cross_tests"](False)

    def test_confirmation_accepts_only_yes(self):
        for answer in ("n", "", "yes", "y", "Y"):
            with self.subTest(answer=answer), patch("sys.stdin.isatty", return_value=True), patch("builtins.input", return_value=answer):
                if answer.lower() in ("y", "yes"):
                    self.builder["confirm_cross_tests"](False)
                else:
                    with self.assertRaises(SystemExit):
                        self.builder["confirm_cross_tests"](False)

    def test_explicit_acknowledgment_never_prompts(self):
        with patch("builtins.input", side_effect=AssertionError("worker prompted")):
            self.builder["confirm_cross_tests"](True)


class WindowsPackaging(unittest.TestCase):
    def test_checksum_names_work_with_unix_readers(self):
        tools = ROOT / "tools/host-release"
        with patch.object(sys, "path", [str(tools), *sys.path]):
            packager = runpy.run_path(str(tools / "package.py"))
        write = Path.write_text

        def windows_text(path, text, **options):
            options.setdefault("newline", "\r\n")
            return write(path, text, **options)

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for client in ("desktop", "cli"):
                (root / f"nori-{client}.exe").write_bytes(client.encode())
            with patch.object(packager["pe"], "runtime_needed", return_value=[]), patch.object(Path, "write_text", windows_text):
                packager["package"](root, root, VERSION, "windows", "x86_64")
            expected = [f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n".encode() for p in root.glob("*.zip")]
            self.assertEqual(len(expected), 2)
            self.assertCountEqual((root / "SHA256SUMS-windows-x86_64").read_bytes().splitlines(keepends=True), expected)


class FlatpakPackaging(unittest.TestCase):
    def setUp(self):
        self.flatpak = runpy.run_path(str(ROOT / "tools/flatpak.py"))

    def test_generate_sources_handles_registry_and_git_packages(self):
        with tempfile.TemporaryDirectory(prefix="nori-flatpak-test-") as temporary:
            root = Path(temporary)
            lock = root / "Cargo.lock"
            lock.write_text(
                'version = 4\n\n'
                '[[package]]\n'
                'name = "demo"\n'
                'version = "1.0.0"\n'
                'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                'checksum = "abc123"\n\n'
                '[[package]]\n'
                'name = "uniffi"\n'
                'version = "0.32.1"\n'
                'source = "git+https://github.com/mozilla/uniffi-rs?rev=1111222233334444555566667777888899990000#1111222233334444555566667777888899990000"\n'
            )
            sources = self.flatpak["cargo_sources_for"](lock)
            self.assertEqual(sources[0]["type"], "archive")
            self.assertEqual(sources[0]["url"], "https://static.crates.io/crates/demo/demo-1.0.0.crate")
            self.assertEqual(sources[0]["sha256"], "abc123")
            self.assertEqual(sources[1]["dest-filename"], ".cargo-checksum.json")
            self.assertEqual(sources[2]["type"], "git")
            self.assertEqual(sources[2]["commit"], "1111222233334444555566667777888899990000")
            config = sources[-1]
            self.assertEqual((config["dest"], config["dest-filename"]), ("cargo", "config.toml"))
            self.assertIn('[source.crates-io]\nreplace-with = "vendored-sources"', config["contents"])
            self.assertIn('[source."git+https://github.com/mozilla/uniffi-rs?rev=1111222233334444555566667777888899990000"]', config["contents"])

    def test_vendor_git_links_matching_workspace_members(self):
        with tempfile.TemporaryDirectory(prefix="nori-flatpak-git-") as temporary:
            root = Path(temporary)
            lock = root / "Cargo.lock"
            lock.write_text(
                '[[package]]\n'
                'name = "member_a"\n'
                'version = "0.2.0"\n'
                'source = "git+https://example.com/repo?rev=deadbeef#deadbeef"\n'
            )
            member = root / "git/repo/nested/member_a"
            member.mkdir(parents=True)
            (member / "Cargo.toml").write_text('[package]\nname = "member_a"\nversion = "0.2.0"\n')
            (member / "lib.rs").write_text("pub fn ok() {}\n")
            vendor = root / "vendor"
            count = self.flatpak["vendor_git"](root / "git", vendor, lock)
            self.assertEqual(count, 1)
            self.assertTrue((vendor / "member_a-0.2.0/Cargo.toml").exists())
            self.assertEqual((vendor / "member_a-0.2.0/.cargo-checksum.json").read_text(), '{"files": {}, "package": null}')

    def test_sync_metainfo_and_stamp_release(self):
        with tempfile.TemporaryDirectory(prefix="nori-flatpak-meta-") as temporary:
            root = Path(temporary)
            changelog = root / "CHANGELOG.md"
            changelog.write_text(
                "# Changelog\n\n## [Unreleased]\n\n## [2.0.0] - 2026-12-10\n\n### Added\n\n"
                "- Added `Flathub` support with [docs](https://norifm.com/docs/)\n"
            )
            metainfo = root / "com.norifm.nori.metainfo.xml"
            metainfo.write_text(
                '<component>\n  <screenshots><screenshot><image>https://raw.githubusercontent.com/norifm/nori/v1.0.0/docs/screenshots/desktop-now-playing.png</image></screenshot></screenshots>\n'
                '  <releases>\n    <release version="1.0.0" date="2026-01-01" />\n  </releases>\n</component>\n'
            )
            manifest = root / "com.norifm.nori.yml"
            manifest.write_text(
                "sources:\n"
                "  - type: git\n"
                "    url: https://github.com/norifm/nori.git\n"
                "    tag: v1.0.0\n"
                "    commit: 0000000000000000000000000000000000000000\n"
            )
            self.assertFalse(self.flatpak["sync_metainfo"](changelog, metainfo, check=True))
            self.assertTrue(self.flatpak["sync_metainfo"](changelog, metainfo, check=False))
            self.assertTrue(self.flatpak["sync_metainfo"](changelog, metainfo, check=True))
            text = metainfo.read_text()
            self.assertIn('version="2.0.0" date="2026-12-10"', text)
            self.assertIn("<li>Added Flathub support with docs</li>", text)
            commit = "a" * 40
            self.flatpak["stamp_release"](manifest, metainfo, "v2.0.0", commit)
            self.assertIn(f"tag: v2.0.0\n    commit: {commit}", manifest.read_text())
            self.assertIn("/v2.0.0/docs/screenshots/desktop-now-playing.png", metainfo.read_text())

    def test_app_id_and_generated_files_stay_in_sync(self):
        app_id = self.flatpak["APP_ID"]
        self.assertIn(f'const APP_ID: &str = "{app_id}";', (ROOT / "crates/desktop/src/main.rs").read_text())
        self.assertIn(f'APP_ID = "{app_id}"', (ROOT / "tools/host-release/linux.py").read_text())
        self.assertIn(f"Icon={app_id}", (ROOT / "packaging/linux" / f"{app_id}.desktop").read_text())
        self.assertIn(f"<id>{app_id}</id>", (ROOT / "packaging/linux" / f"{app_id}.metainfo.xml").read_text())
        self.assertIn(f"id: {app_id}", (ROOT / "packaging/flatpak" / f"{app_id}.yml").read_text())
        self.assertTrue(self.flatpak["sync_metainfo"](ROOT / "CHANGELOG.md", ROOT / "packaging/linux" / f"{app_id}.metainfo.xml", check=True))
        self.assertEqual((ROOT / "packaging/flatpak/cargo-sources.json").read_text(), self.flatpak["render_cargo_sources"](ROOT / "Cargo.lock"))


class FdroidNotes(unittest.TestCase):
    def setUp(self):
        self.fdroid = runpy.run_path(str(ROOT / "tools/fdroid.py"))

    def test_sync_writes_one_file_per_abi_within_the_limit(self):
        with tempfile.TemporaryDirectory(prefix="nori-fdroid-notes-") as temporary:
            root = Path(temporary)
            changelog = root / "CHANGELOG.md"
            items = "".join(f"- A change long enough that eight of them pass F-Droid's limit on notes, number {n} (#{n})\n" for n in range(8))
            changelog.write_text(f"# Changelog\n\n## [Unreleased]\n\n## [2.1.0] - 2026-12-10\n\n### Added\n\n{items}")
            notes = root / "changelogs"
            notes.mkdir()
            (notes / "10000991.txt").write_text("a release F-Droid no longer keeps\n")
            self.assertFalse(self.fdroid["sync"](changelog, notes, check=True))
            self.assertTrue(self.fdroid["sync"](changelog, notes))
            self.assertTrue(self.fdroid["sync"](changelog, notes, check=True))
            self.assertEqual(sorted(f.name for f in notes.iterdir()), ["20100991.txt", "20100992.txt", "20100993.txt"])
            text = (notes / "20100992.txt").read_text()
            self.assertLessEqual(len(text.encode()), 500)
            self.assertTrue(text.startswith("- A change long enough that eight of them pass F-Droid's limit on notes, number 0\n"), text)
            self.assertIn("number 4\n", text)
            self.assertNotIn("number 7", text)
            self.assertNotIn("#", text)

    def test_repo_notes_match_the_changelog(self):
        self.assertTrue(self.fdroid["sync"](ROOT / "CHANGELOG.md", self.fdroid["CHANGELOGS"], check=True))


class NixPackaging(unittest.TestCase):
    def setUp(self):
        self.nix = runpy.run_path(str(ROOT / "tools/nix.py"))

    def test_nar_sri_hash_ignores_git_dir_and_tracks_mode_and_symlinks(self):
        with tempfile.TemporaryDirectory(prefix="nori-nix-nar-") as temporary:
            root = Path(temporary)
            (root / "a.txt").write_text("hello\n", encoding="utf-8")
            (root / "link").symlink_to("a.txt")
            base = self.nix["nar_sri_hash"](root)
            self.assertTrue(base.startswith("sha256-"))
            # Adding .git must not affect the NAR hash (matches fetchgit leaveDotGit = false).
            (root / ".git").mkdir()
            (root / ".git/HEAD").write_text("ref: refs/heads/main\n", encoding="utf-8")
            self.assertEqual(self.nix["nar_sri_hash"](root), base)
            # Setting the executable bit must change the NAR hash.
            (root / "a.txt").chmod(0o755)
            self.assertNotEqual(self.nix["nar_sri_hash"](root), base)

    def test_check_sources_catches_drift(self):
        with tempfile.TemporaryDirectory(prefix="nori-nix-check-") as temporary:
            root = Path(temporary)
            lock = root / "Cargo.lock"
            lock.write_text(
                '[[package]]\n'
                'name = "uniffi"\n'
                'version = "0.32.1"\n'
                'source = "git+https://github.com/mozilla/uniffi-rs?rev=1111111111111111111111111111111111111111#1111111111111111111111111111111111111111"\n\n'
                '[[package]]\n'
                'name = "skia-bindings"\n'
                'version = "0.153.3"\n'
            )
            sources = root / "sources.json"
            sri = self.nix["hex_to_sri"]("00" * 32)
            sources.write_text(
                '{\n'
                '  "cargoGit": {\n'
                f'    "uniffi-0.32.1": {{"rev": "2222222222222222222222222222222222222222", "hash": "{sri}"}}\n'
                '  },\n'
                '  "skia": {\n'
                '    "version": "0.153.2",\n'
                '    "binaries": {}\n'
                '  }\n'
                '}\n'
            )
            errors = self.nix["check_sources"](lock, sources)
            self.assertTrue(any("not in Cargo.lock" in e for e in errors), errors)
            self.assertTrue(any("skia.version" in e for e in errors), errors)
            self.assertTrue(any("x86_64-linux" in e for e in errors), errors)

    def test_repo_nix_sources_and_files_stay_in_sync(self):
        errors = self.nix["check_sources"](
            ROOT / "Cargo.lock",
            ROOT / "packaging/nix/sources.json",
            ROOT / "packaging/flatpak/com.norifm.nori.yml",
        ) + self.nix["check_nix_files"](ROOT)
        self.assertEqual(errors, [])


if __name__ == "__main__":
    unittest.main()
