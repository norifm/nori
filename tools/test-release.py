#!/usr/bin/env python3
"""Test notes, artifact handoff and checksums without publishing or calling the API."""
import base64
import configparser
from contextlib import chdir
import hashlib
import io
import json
import os
import plistlib
import re
import runpy
import sys
import tarfile
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
import zipfile
from unittest.mock import patch

import changelog
import flatpak
import release_highlights

ROOT = Path(__file__).resolve().parent.parent
VERSION = "1.2.3-beta.4"


class ReleaseHighlights(unittest.TestCase):
    def setUp(self):
        self.notes = "### Added\n\n- Pick a download folder\n\n### Fixed\n\n- Android starts again\n"
        self.item = {"label": "Download folder", "sentence": "Choose where to save downloads.", "sources": [1]}
        self.url = "https://github.com/norifm/nori"

    def test_request_limits_and_valid_response(self):
        response = {"status": "completed", "output": [
            {"type": "reasoning"},
            {"type": "message", "content": [{"type": "output_text", "text": json.dumps({"highlights": [self.item]})}]},
        ]}
        with patch("urllib.request.urlopen", return_value=io.BytesIO(json.dumps(response).encode())) as send:
            summary = release_highlights.summarize(self.notes, "fixture")
        self.assertEqual(summary, "- **Download folder.** Choose where to save downloads.\n\n**Plus 1 more bug fix.**\n")
        send.assert_called_once()
        request = send.call_args.args[0]
        self.assertEqual(request.full_url, "https://api.openai.com/v1/responses")
        body = json.loads(request.data)
        self.assertFalse(body["store"])
        self.assertEqual(body["max_output_tokens"], 700)
        self.assertEqual(body["input"], "1. Pick a download folder\n2. Android starts again")
        self.assertNotIn("fixture", body["input"])

    def test_grouped_sources_do_not_inflate_footer(self):
        notes = self.notes + "- Android opens playlists\n### Performance\n- Faster startup\n- Faster search\n"
        with patch.object(release_highlights, "request_highlights", return_value=[
            dict(self.item, label="Android startup", sentence="The app opens again.", sources=[2, 4]),
        ]):
            self.assertEqual(release_highlights.summarize(notes, "fixture"),
                             "- **Android startup.** The app opens again.\n\n**Plus 2 more bug fixes and performance improvements.**\n")
        changes = [("Added", ""), ("Fixed", ""), ("Performance", ""), ("Performance", "")]
        self.assertEqual(release_highlights.footer(changes, {2}), "Plus 2 more performance improvements.")
        self.assertEqual(release_highlights.footer(changes, {2, 3}), "Plus 1 more performance improvement.")
        self.assertEqual(release_highlights.footer(changes, {2, 3, 4}), "")

    def test_merged_pr_context_is_bounded_and_excludes_test_sections(self):
        notes = "### Added\n- Edit playlists (fixes #42) (#43)\n- A second change (#44)\n- No PR\n"
        pulls = {"p43": {"merged": True, "body": "## Change\nPick a [cover](https://example.com).\n"
                        "<!-- internal -->\n## Verification\nLogs and attachments"},
                 "p44": {"merged": False, "body": "Not merged"}}
        github = io.BytesIO(json.dumps({"data": {"repository": pulls}}).encode())
        with patch("urllib.request.urlopen", return_value=github) as send, \
                patch.object(release_highlights, "request_highlights", return_value=[self.item]) as generate:
            release_highlights.summarize(notes, "model-key", repository="org/repo", token="github-key")
        send.assert_called_once()
        request = send.call_args.args[0]
        self.assertEqual(request.full_url, "https://api.github.com/graphql")
        self.assertEqual(request.headers["Authorization"], "Bearer github-key")
        query = json.loads(request.data)
        self.assertEqual(query["variables"], {"owner": "org", "name": "repo"})
        self.assertIn("pullRequest(number:43)", query["query"])
        self.assertNotIn("number:42", query["query"])
        generate.assert_called_once_with("1. Edit playlists (fixes #42) (#43)\n  ## Change Pick a cover.\n"
                                         "2. A second change (#44)\n3. No PR", "model-key")

    def test_titles_take_priority_and_github_failure_is_optional(self):
        changes = [("Fixed", f"Song {i} (#{i})") for i in range(1, 101)]
        with patch.object(release_highlights, "pull_requests", return_value={i: "歌" * 800 for i in range(1, 101)}):
            numbered = release_highlights.numbered_changes(changes, "org/repo", "fixture")
        self.assertLessEqual(len(numbered.encode()), 24000)
        self.assertIn("100. Song 100 (#100)", numbered)
        self.assertIn("歌", numbered)
        with patch.object(release_highlights, "pull_requests", side_effect=TimeoutError("fixture")), \
                patch("sys.stderr", new_callable=io.StringIO) as errors:
            self.assertEqual(release_highlights.numbered_changes(changes[:1], "org/repo", "fixture"), "1. Song 1 (#1)")
            self.assertNotIn("fixture", errors.getvalue())

    def test_skip_missing_key_breaking_and_oversize(self):
        with patch("urllib.request.urlopen") as send:
            self.assertFalse(release_highlights.summarize(self.notes, ""))
            for notes in ("", "### Breaking\n\n" + self.notes, "### Security\n" + self.notes, "- " + "é" * 12001):
                self.assertFalse(release_highlights.summarize(notes, "fixture"))
            send.assert_not_called()

    def test_bad_output_keeps_full_notes(self):
        for items in ([], [self.item] * 6, [self.item, self.item], [dict(self.item, sources=[3])],
                      [dict(self.item, label="")], [dict(self.item, label="Title.")], [dict(self.item, label="**Title**")],
                      [self.item, dict(self.item, sentence="Another sentence.")], [dict(self.item, sources=[True])],
                      [dict(self.item, sources=[])], [dict(self.item, sentence="See https://example.com")],
                      [dict(self.item, sentence="Play.\n## Fake release")], [dict(self.item, sentence="word " * 21)],
                      [dict(self.item, sentence="Downloads — choose a folder.")]):
            with self.subTest(items=items), patch.object(release_highlights, "request_highlights", return_value=items):
                self.assertFalse(release_highlights.summarize(self.notes, "fixture"))

    def test_network_and_protocol_failures_leave_no_partial_notes(self):
        for error in (TimeoutError("fixture"), ValueError("fixture"), KeyError("fixture")):
            with patch.object(release_highlights, "request_highlights", side_effect=error), \
                    patch("sys.stderr", new_callable=io.StringIO) as errors:
                self.assertEqual(release_highlights.summarize(self.notes, "fixture"), "")
                self.assertNotIn("fixture", errors.getvalue())

    def test_stable_notes_and_store_listings_do_not_repeat_details(self):
        summary = "- **Download folder.** Choose where to save downloads.\n\n**Plus 1 more bug fix.**"
        log = f"### Highlights\n\n{summary}\n\n{self.notes}"
        with patch.object(changelog, "repo_url", return_value=self.url):
            self.assertEqual(changelog.published_notes("1.2.3", self.notes), self.notes)
            self.assertEqual(changelog.published_notes("1.2.3", log),
                             f"{summary}\n\n[Full changelog on GitHub]({self.url}/blob/v1.2.3/CHANGELOG.md)\n")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "CHANGELOG.md"
            path.write_text(f"## [1.2.3] - 2026-01-03\n\n{log}\n## [1.2.2] - 2026-01-02\n\n{self.notes}")
            releases = flatpak.parse_changelog(path)
            self.assertEqual(releases[0][2], ["Download folder. " + self.item["sentence"]])
            self.assertEqual(releases[1][2], ["Pick a download folder", "Android starts again"])

    def test_beta_preserves_previous_link_and_falls_back_to_full_notes(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(changelog, "repo_url", return_value=self.url), \
                patch.object(changelog, "previous_tag", return_value="v1.2.3-beta.3"), \
                patch.object(changelog, "render", return_value=self.notes):
            path = Path(tmp) / "summary"
            with patch.dict(os.environ, {"NORI_BETA_HIGHLIGHTS": str(path)}):
                self.assertIn(self.notes, changelog.beta_notes(VERSION))
                path.write_text("- Choose where to save downloads.\n")
                text = changelog.beta_notes(VERSION)
            self.assertIn("releases/tag/v1.2.3-beta.3", text)
            self.assertIn(f"compare/v1.2.3-beta.3...v{VERSION}", text)
            self.assertIn(self.item["sentence"], text)
            self.assertNotIn("### Added", text)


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

    def stage(self, hosts=False, iphone=False):
        return subprocess.run(["bash", str(self.root / "tools/release.sh"), "--build", "--from", str(self.output),
                               *([] if iphone else ["--no-iphone"]), *([] if hosts else ["--no-hosts"])],
                              env=self.environment, capture_output=True, text=True)

    @unittest.skipUnless(shutil.which("zstd"), "release cache needs zstd")
    def test_release_cache_can_refresh_after_a_nightly_and_repair_a_broken_pointer(self):
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
                        "-c", "commit.gpgsign=false", "commit", "-qm", "base", "--allow-empty"], cwd=self.root, check=True)
        sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=self.root, text=True).strip()
        key = f"cargo-dist-iphone-Linux-ARM64-rust-{sha}"
        runner = self.root / "runner"
        runner.mkdir()
        output = runner / "out"
        bundle = runner / "nori-dist"
        # A real, small archive with no dependencies.
        with tarfile.open(fileobj=(archive := io.BytesIO()), mode="w") as tar:
            target = tarfile.TarInfo("target")
            target.type = tarfile.DIRTYPE
            tar.addfile(target)
        packed = subprocess.check_output(["zstd", "-q", "-c"], input=archive.getvalue())

        def restore(matched, data=packed, ref="refs/heads/master", source=sha):
            output.write_text("")
            if data is not None:
                bundle.mkdir()
                (bundle / "state.json").write_text("{}")
                (bundle / "target.tar.zst").write_bytes(data)
            env = dict(os.environ, RUNNER_TEMP=str(runner), NORI_DIST_KEY=key, MATCHED_KEY=matched,
                       GITHUB_OUTPUT=str(output), GITHUB_REF=ref, GITHUB_SHA=source)
            env.pop("CARGO_TARGET_DIR", None)
            subprocess.run([ROOT / "tools/host-release/dist-cache.sh", "restore"], cwd=self.root,
                           env=env, capture_output=True, check=True)
            if (self.root / "target").exists():
                (self.root / "target").rmdir()
            return dict(line.split("=", 1) for line in output.read_text().splitlines())

        self.assertEqual(restore("earlier-nightly"), {"restored": "true", "save": "true"})
        same = key + ".123.1"
        self.assertEqual(restore(same), {"restored": "true"})
        for missing in (None, b"truncated"):
            self.assertEqual(restore(same, missing), {"restored": "false", "save": "true"})
        self.assertNotIn("save", restore("", ref="refs/pull/42/merge"))
        self.assertNotIn("save", restore("", source="a" * 40))

    @unittest.skipUnless(shutil.which("zstd"), "release cache needs zstd")
    def test_release_cache_restores_dependencies_without_an_old_executable(self):
        env = dict(os.environ, RUNNER_TEMP=str(self.root / "runner"))
        env.pop("CARGO_TARGET_DIR", None)
        Path(env["RUNNER_TEMP"]).mkdir()

        def cache(command):
            subprocess.run([ROOT / "tools/host-release/dist-cache.sh", command], check=True,
                           cwd=self.root, env=env, capture_output=True)

        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
                        "-c", "commit.gpgsign=false", "commit", "-qm", "base", "--allow-empty"], cwd=self.root, check=True)
        cache("restore")
        target = self.root / "target"
        unit = target / "dist/build/dep/1234"
        (unit / "fingerprint").mkdir(parents=True)
        (unit / "fingerprint/lib-dep").touch()
        os.utime(Path(env["RUNNER_TEMP"]) / "nori-dist-restored", (1, 1))
        (unit / "libdep.rlib").write_bytes(b"dependency")
        binary = target / "dist/nori-cli"
        binary.write_bytes(b"old executable")
        gtk = target / "dist/nori-gtk"
        gtk.write_bytes(b"old helper")
        gtk_unit = target / "dist/build/nori-gtk/1234"
        gtk_unit.mkdir(parents=True)
        (gtk_unit / "nori-gtk").hardlink_to(gtk)
        # A version bump changes the APK and IPA metadata, leaving these
        # libraries reusable. Cargo needs both the output and its fingerprint.
        mobile = [("aarch64-linux-android", "nori-android", "libnorimusic.so"),
                  ("aarch64-apple-ios", "nori-ios", "libnori_ios.a")]
        for arch, name, library in mobile:
            dist = target / arch / "dist"
            fingerprint = dist / "build" / name / "5678/fingerprint"
            fingerprint.mkdir(parents=True)
            (fingerprint / "lib").write_bytes(b"fresh")
            (dist / library).write_bytes(b"mobile")
        skia = target / "dist/build/skia-bindings/1234/out/skia"
        skia.mkdir(parents=True)
        (skia / "libskia.a").write_bytes(b"Skia")
        (skia / "scratch.o").write_bytes(b"object")
        cache("save")
        shutil.rmtree(target)
        cache("restore")
        self.assertEqual((unit / "libdep.rlib").read_bytes(), b"dependency")
        self.assertFalse(binary.exists())
        self.assertFalse(gtk.exists())
        self.assertFalse(gtk_unit.exists())
        for arch, name, library in mobile:
            dist = target / arch / "dist"
            self.assertEqual((dist / library).read_bytes(), b"mobile")
            self.assertEqual((dist / "build" / name / "5678/fingerprint/lib").read_bytes(), b"fresh")
        self.assertEqual((skia / "libskia.a").read_bytes(), b"Skia")
        self.assertFalse((skia / "scratch.o").exists())

        # A new desktop link alone shouldn't upload another copy of the same dependencies.
        client = target / "aarch64-unknown-linux-gnu/dist/build/nori-desktop/5678/fingerprint"
        client.mkdir(parents=True)
        (client / "bin-nori-desktop").touch()
        os.utime(client / "bin-nori-desktop", (2_000_000_000, 2_000_000_000))
        cache("save")
        self.assertFalse((Path(env["RUNNER_TEMP"]) / "nori-dist/target.tar.zst").exists())

        env["NORI_FLATPAK_CACHE"] = "1"
        binary.write_bytes(b"flatpak client")
        (unit / "fingerprint/lib-dep").touch()
        os.utime(Path(env["RUNNER_TEMP"]) / "nori-dist-restored", (1, 1))
        cache("save")
        shutil.rmtree(target)
        cache("restore")
        self.assertEqual(binary.read_bytes(), b"flatpak client")

        shutil.rmtree(target)
        bundle = Path(env["RUNNER_TEMP"]) / "nori-dist"
        bundle.mkdir()
        (bundle / "state.json").write_text("{}")
        (bundle / "target.tar.zst").write_bytes(b"truncated")
        cache("restore")
        self.assertFalse(target.exists())

    def test_stage_iphone_ipa_and_altstore_source(self):
        ipa = self.output / f"nori-iphone-{VERSION}.ipa"
        source = self.output / "altstore.json"
        ipa.write_bytes(b"the worker's iPhone IPA")
        source.write_text('{"name":"nori"}\n')
        result = self.stage(iphone=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        sums = dict(line.split("  ")[::-1] for line in (self.output / "SHA256SUMS").read_text().strip().splitlines())
        self.assertEqual(sums[ipa.name], hashlib.sha256(ipa.read_bytes()).hexdigest())
        self.assertEqual(sums["altstore.json"], hashlib.sha256(source.read_bytes()).hexdigest())
        self.assertIn(ipa.name, (self.output / "RELEASE.txt").read_text())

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


class ProtectedRelease(unittest.TestCase):
    """Use a real Git remote that refuses changes to master. Only gh is simulated."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="nori-protected-")
        self.addCleanup(temporary.cleanup)
        base = Path(temporary.name)
        self.root = base / "source"
        self.root.mkdir()
        self.remote = base / "remote.git"
        self.calls = base / "calls"
        self.calls.touch()
        self.env = dict(os.environ, PATH=f"{base}:{os.environ['PATH']}", CALLS=str(self.calls),
                        GIT_AUTHOR_NAME="Release", GIT_COMMITTER_NAME="Release",
                        GIT_AUTHOR_EMAIL="test@example.org", GIT_COMMITTER_EMAIL="test@example.org")
        for key in ("NORI_RELEASE_WORKSPACE", "GITHUB_STEP_SUMMARY", "GITHUB_ACTIONS", "GIT_DIR", "GIT_WORK_TREE"):
            self.env.pop(key, None)
        gh = base / "gh"
        gh.write_text("""#!/bin/sh
echo "$GH_REPO $*" >> "$CALLS"
case "$1 $2" in
  'auth status') ;;
  'release view') [ "$#" -gt 3 ] || exit 1 ;;
  'release create') ;;
  *) exit 99 ;;
esac
""")
        gh.chmod(0o755)
        self.git("init", "-q", "-b", "master")
        for path in ["tools/release.sh", "tools/flatpak.py", "tools/host-release/check.py",
                     "tools/host-release/dmg.py", "tools/host-release/app.py", "tools/host-release/pe.py",
                     "packaging/linux/fm.nori.nori.metainfo.xml", "packaging/flatpak/fm.nori.nori.yml"]:
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / path, self.root / path)
        self.version = self.root / "android/app/build.gradle.kts"
        self.version.parent.mkdir(parents=True)
        self.version.write_text(f'versionName = "{VERSION}"\n')
        notes = self.root / "tools/changelog.py"
        notes.write_text("#!/bin/sh\necho notes\n")
        notes.chmod(0o755)
        self.git("add", ".")
        self.git("commit", "-qm", "seed")
        self.base = self.git("rev-parse", "HEAD")
        self.git("clone", "-q", "--bare", ".", str(self.remote))
        self.git("remote", "add", "origin", str(self.remote))
        self.git("-C", str(self.remote), "config", "receive.denyNonFastForwards", "true")
        hook = self.remote / "hooks/update"
        hook.write_text('#!/bin/sh\n[ "$1" != refs/heads/master ]\n')
        hook.chmod(0o755)

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, env=self.env, text=True).strip()

    def release(self, *args):
        return subprocess.run(["bash", "tools/release.sh", *args], cwd=self.root,
                              env=self.env, capture_output=True, text=True)

    def publish(self, version=VERSION):
        out = self.root.parent / "artifacts"
        out.mkdir(exist_ok=True)
        (out / f"nori-music-{version}-arm64-v8a.apk").write_bytes(b"fixture")
        return self.release("--publish", "--from", str(out), "--no-iphone", "--no-hosts", "--abi", "arm64-v8a")

    def test_stable_release_pins_flatpak_in_the_archive_even_if_master_moves(self):
        version = "99.0.0"
        self.version.write_text(f'versionName = "{version}"\n')
        for path in ["tools/fdroid.py", "CHANGELOG.md", "Cargo.lock", "packaging/flatpak/cargo-sources.json",
                     "packaging/flatpak/flathub.json"]:
            shutil.copy2(ROOT / path, self.root / path)
        logs = "fastlane/metadata/android/en-US/changelogs"
        shutil.copytree(ROOT / logs, self.root / logs)
        (self.root / ".gitignore").write_text("__pycache__/\n")
        self.git("add", ".")
        self.git("commit", "-qm", "build: release " + version)
        merged = self.git("rev-parse", "HEAD")
        (self.root / "packaging/flatpak/cargo-sources.json").write_text("[]")
        self.git("commit", "-qam", "later change")
        tip = self.git("rev-parse", "HEAD")
        self.git("push", "-q", "origin", "HEAD:refs/heads/fixture")
        self.git("-C", str(self.remote), "update-ref", "refs/heads/master", tip)
        self.git("switch", "-q", "--detach", merged)
        out = self.root.parent / "artifacts"
        recipe = out / f"nori-flatpak-source-{version}.zip"
        heads = self.git("ls-remote", "--heads", "origin")
        result = self.publish(version)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.git("ls-remote", "--heads", "origin"), heads)
        self.assertNotIn("pr create", self.calls.read_text())
        self.assertIn(recipe.name, self.calls.read_text())
        digest = hashlib.sha256(recipe.read_bytes()).hexdigest()
        self.assertIn(f"{digest}  {recipe.name}", (out / "SHA256SUMS").read_text())
        with zipfile.ZipFile(recipe) as z:
            manifest = z.read("fm.nori.nori.yml").decode()
            self.assertIn(f"tag: v{version}\n        commit: {merged}\n", manifest)
            for name in ("cargo-sources.json", "flathub.json"):
                self.assertEqual(z.read(name), (self.root / "packaging/flatpak" / name).read_bytes())
        self.assertEqual(self.git("status", "--porcelain"), "")

    def test_unmerged_source_cannot_publish(self):
        self.git("switch", "-qc", "candidate")
        self.git("commit", "--allow-empty", "-qm", "not merged")
        result = self.publish()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("origin/master", result.stderr)
        self.assertEqual(self.git("ls-remote", "origin", "refs/heads/candidate", "refs/tags/v*"), "")
        self.assertNotIn("release create", self.calls.read_text())

    def test_beta_publishes_only_tag_from_merged_revision(self):
        self.git("switch", "-qc", "local-only")
        self.git("remote", "add", "fork", "https://github.com/example/nori.git")
        self.env["GH_REPO"] = "example/nori"
        result = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        for call in self.calls.read_text().splitlines():
            self.assertTrue(call.startswith(f"{self.remote} "), call)
        self.assertIn(f"release create v{VERSION}", self.calls.read_text())
        self.assertIn("--prerelease", self.calls.read_text())
        self.assertNotIn("nori-flatpak-source", self.calls.read_text())
        self.assertEqual(self.git("-C", str(self.remote), "rev-parse", f"v{VERSION}^{{commit}}"), self.base)
        self.assertEqual(self.git("ls-remote", "--heads", "origin"), f"{self.base}\trefs/heads/master")

    def test_wrong_tag_cannot_publish(self):
        self.git("commit", "--allow-empty", "-qm", "other revision")
        self.git("tag", "v" + VERSION)
        self.git("switch", "-q", "--detach", self.base)
        result = self.publish()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("v" + VERSION, result.stderr)
        self.assertEqual(self.git("ls-remote", "--tags", "origin"), "")

    def test_bot_sends_version_files_and_obsolete_note_deletions_only(self):
        prepare = runpy.run_path(str(ROOT / "tools/prepare-release.py"))
        logs = Path("fastlane/metadata/android/en-US/changelogs")
        (self.root / logs).mkdir(parents=True)
        old = logs / "123.txt"
        (self.root / old).write_text("previous")
        self.git("add", ".")
        self.git("commit", "-qm", "seed old notes")
        (self.root / old).unlink()
        new = logs / "456.txt"
        (self.root / new).write_text("updated")
        self.version.write_text('versionName = "1.2.3"\n')
        with chdir(self.root):
            changes = prepare["file_changes"]()
            contents = {f["path"]: base64.b64decode(f["contents"]) for f in changes["additions"]}
            self.assertEqual(contents, {str(new): b"updated", "android/app/build.gradle.kts": self.version.read_bytes()})
            self.assertEqual(changes["deletions"], [{"path": str(old)}])
            Path("tools/release.sh").write_text("unrelated change")
            with self.assertRaisesRegex(ValueError, "unexpected release change"):
                prepare["file_changes"]()

    def test_bot_rejects_repeated_or_older_versions_before_editing(self):
        prepare = runpy.run_path(str(ROOT / "tools/prepare-release.py"))
        with chdir(self.root):
            for version in (VERSION, "1.2.3-beta.3", "1.2.2", "1.3.0-beta.99", "master"):
                with self.subTest(version=version), self.assertRaises(ValueError):
                    prepare["prepare"](version, "")
        self.assertEqual(self.git("status", "--porcelain"), "")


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


class LinuxReleaseTests(unittest.TestCase):
    def test_desktop_runs_once_with_the_checks_features(self):
        test_linux = runpy.run_path(str(ROOT / "tools/host-release/build.py"))["test_linux"]
        for split in (False, True):
            with self.subTest(split=split), patch("subprocess.run") as run:
                env = {"NORI_CARGO_CONFIG": "fontconfig", "NORI_SPLIT_DESKTOP_TEST": str(int(split))}
                test_linux(ROOT, 4, env)
                commands = [call.args[0] for call in run.call_args_list]
                packages = [[cmd[i + 1] for i, arg in enumerate(cmd) if arg == "-p"] for cmd in commands]
                self.assertCountEqual(sum(packages, []), ["nori-cli", "nori-desktop", "nori-mpris", "nori-output-cpal"])
                self.assertTrue(all("fontconfig" in cmd for cmd in commands))
                if split:
                    self.assertEqual(commands[0][1:3], ["nextest", "run"])
                    self.assertEqual(packages[0], ["nori-desktop"])
                self.assertEqual(commands[-1][-1], "--test-threads=1")


class MacCrossBuild(unittest.TestCase):
    def setUp(self):
        self.builder = runpy.run_path(str(ROOT / "tools/host-release/build.py"))
        self.notice = self.enterContext(patch("sys.stdout", new_callable=io.StringIO))

    def test_noninteractive_build_requires_acknowledgment(self):
        with patch("sys.stdin.isatty", return_value=False), self.assertRaisesRegex(SystemExit, "--allow-untested-macos"):
            self.builder["confirm_cross_tests"](False)
        self.assertIn("cannot run Mac rendering tests", self.notice.getvalue())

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


class DesktopUpdates(unittest.TestCase):
    @unittest.skipUnless(shutil.which("openssl") and shutil.which("sha256sum"), "requires release signing tools")
    def test_signing_covers_every_desktop_target_and_binds_the_filename(self):
        if not subprocess.check_output(["openssl", "version"]).startswith((b"OpenSSL 3", b"OpenSSL 4")):
            self.skipTest("requires OpenSSL 3 or newer")
        key = subprocess.check_output(["openssl", "genpkey", "-algorithm", "ED25519"])
        public = subprocess.check_output(["openssl", "pkey", "-pubout", "-outform", "DER"], input=key)
        env = dict(os.environ, NORI_DESKTOP_UPDATE_PRIVATE_KEY=key.decode(), NORI_DESKTOP_UPDATE_PUBLIC_KEY=public[-32:].hex())
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            suffixes = ["windows-x86_64-setup.exe", "macos-aarch64.dmg", "macos-x86_64.dmg", "linux-aarch64.AppImage", "linux-x86_64.AppImage"]
            artifacts = {f"nori-desktop-{VERSION}-{s}": s.encode() for s in suffixes}
            for name, data in artifacts.items():
                (root / name).write_bytes(data)
            subprocess.run([ROOT / "tools/host-release/sign-update.sh", root], env=env, check=True)
            signatures = list(root.glob("*.sig"))
            self.assertCountEqual([sig.name for sig in signatures], [name + ".sig" for name in artifacts])
            (root / "public.der").write_bytes(public)
            for sig in signatures:
                name = sig.name.removesuffix(".sig")
                manifest = root / "manifest"
                self.assertEqual((root / name).read_bytes(), artifacts[name])
                digest = hashlib.sha256(artifacts[name]).hexdigest()
                manifest.write_bytes(f"{digest}  {name}\n".encode())
                subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER", "-inkey", root / "public.der",
                                "-in", manifest, "-sigfile", sig], check=True, stdout=subprocess.DEVNULL)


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

            installer_files = {}

            def compile_setup(command, *, check):
                self.assertTrue(check)
                self.assertEqual(command[-1], tools / "windows.iss")
                self.assertIn(f"/DNoriVersion={VERSION}", command)
                stage = Path(next(arg.removeprefix("/DStage=") for arg in command[1:-1] if arg.startswith("/DStage=")))
                name = next(arg[2:] for arg in command[1:-1] if arg.startswith("/F"))
                self.assertEqual(name, f"nori-desktop-{VERSION}-windows-x86_64-setup")
                self.assertIn(f"/O{root.resolve()}", command)
                installer_files.update({p.name: p.read_bytes() for p in stage.iterdir()})
                self.assertEqual((stage / "nori-desktop.exe").read_bytes(), b"desktop")
                self.assertEqual((stage / "vcruntime140.dll").read_bytes(), b"runtime")
                (root / f"{name}.exe").write_bytes(b"setup")

            (root / "vcruntime140.dll").write_bytes(b"runtime")
            with (patch.object(packager["pe"], "runtime_needed", return_value=["vcruntime140.dll"]),
                  patch.object(packager["pe"], "runtime_folder", return_value=root),
                  patch.object(subprocess, "run", side_effect=compile_setup) as compiler,
                  patch.object(Path, "write_text", windows_text)):
                packager["package"](root, root, VERSION, "windows", "x86_64")
            compiler.assert_called_once()
            with zipfile.ZipFile(root / f"nori-desktop-{VERSION}-windows-x86_64.zip") as portable:
                self.assertEqual(installer_files, {Path(n).name: portable.read(n) for n in portable.namelist()})
            artifacts = [*root.glob("*.zip"), *root.glob("*-setup.exe")]
            self.assertEqual(len(artifacts), 3)
            expected = [f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n".encode() for p in artifacts]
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
                "- Added `Flathub` support with [docs](https://nori.fm/docs/)\n"
            )
            metainfo = root / "fm.nori.nori.metainfo.xml"
            metainfo.write_text(
                '<component>\n  <screenshots><screenshot><image>https://raw.githubusercontent.com/norifm/nori/v1.0.0/docs/screenshots/desktop-now-playing.png</image></screenshot></screenshots>\n'
                '  <releases>\n    <release version="1.0.0" date="2026-01-01" />\n  </releases>\n</component>\n'
            )
            manifest = root / "fm.nori.nori.yml"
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
            self.flatpak["stamp_release"](manifest, metainfo, "v2.0.0")
            self.assertIn("tag: v2.0.0", manifest.read_text())
            self.assertNotIn("commit:", manifest.read_text())
            self.assertIn("/v2.0.0/docs/screenshots/", metainfo.read_text())
            self.flatpak["stamp_release"](manifest, metainfo, "v2.0.0", commit)
            self.assertIn(f"tag: v2.0.0\n    commit: {commit}", manifest.read_text())
            self.assertIn("/v2.0.0/docs/screenshots/desktop-now-playing.png", metainfo.read_text())

    def test_flatpak_skia_source_follows_cargo_lock(self):
        manifest = self.flatpak["MANIFEST"].read_text()
        self.flatpak["check_skia_tag"](manifest, ROOT / "Cargo.lock")
        with self.assertRaisesRegex(ValueError, "m1.2"):
            self.flatpak["check_skia_tag"](re.sub(r"tag: m\d+\.\d+", "tag: m1.2", manifest), ROOT / "Cargo.lock")

    def test_local_manifest_builds_the_checkout(self):
        for pin in (None, "a" * 40):
            manifest = self.flatpak["release_manifest"](self.flatpak["MANIFEST"].read_text(), "v2.0.0", pin)
            local = self.flatpak["local_manifest"](manifest, Path("/checkout"), Path("/checkout/sources.json"))
            self.assertNotIn("norifm/nori.git", local)
            self.assertNotIn("v2.0.0", local)
            self.assertIn("path: /checkout\n", local)
            self.assertIn("- /checkout/sources.json\n", local)

    def test_appimage_metadata_names_the_launcher_and_uses_the_bundled_icon(self):
        linux = runpy.run_path(str(ROOT / "tools/host-release/linux.py"))
        app_id = self.flatpak["APP_ID"]
        self.assertEqual(linux["APP_ID"], app_id)
        desktop = ROOT / "packaging/linux" / f"{app_id}.desktop"
        metainfo = desktop.with_suffix(".metainfo.xml")
        with tempfile.TemporaryDirectory() as temporary:
            app = Path(temporary)
            linux["install_appimage_metadata"](app, desktop, metainfo)
            launcher = configparser.ConfigParser(interpolation=None)
            launcher.read(app / desktop.name)
            self.assertEqual(launcher["Desktop Entry"]["Icon"], "nori")
            self.assertEqual((app / "usr/share/metainfo" / metainfo.name).read_bytes(), metainfo.read_bytes())
            broken = app / "broken.xml"
            broken.write_text(metainfo.read_text().replace(desktop.name, "missing.desktop"))
            other = app / "other"
            other.mkdir()
            with self.assertRaises(ValueError):
                linux["install_appimage_metadata"](other, desktop, broken)

    def test_app_id_and_generated_files_stay_in_sync(self):
        app_id = self.flatpak["APP_ID"]
        self.assertEqual(app_id, "fm.nori.nori")
        self.assertIn(f'const APP_ID: &str = "{app_id}";', (ROOT / "crates/desktop/src/main.rs").read_text())
        self.assertIn(f"Icon={app_id}", (ROOT / "packaging/linux" / f"{app_id}.desktop").read_text())
        self.assertIn(f"id: {app_id}", (ROOT / "packaging/flatpak" / f"{app_id}.yml").read_text())
        self.assertTrue(self.flatpak["sync_metainfo"](ROOT / "CHANGELOG.md", ROOT / "packaging/linux" / f"{app_id}.metainfo.xml", check=True))
        self.assertEqual((ROOT / "packaging/flatpak/cargo-sources.json").read_text(), self.flatpak["render_cargo_sources"](ROOT / "Cargo.lock"))

    @unittest.skipUnless(os.name == "posix", "Flatpak uses Unix file locks")
    def test_flatpak_migration_preserves_both_profiles_and_never_merges(self):
        import fcntl
        migrate = runpy.run_path(str(ROOT / "tools/migrate-flatpak.py"))["migrate"]
        with tempfile.TemporaryDirectory() as home:
            apps = Path(home) / ".var/app"
            old = apps / "com.norifm.nori/data"
            new = apps / self.flatpak["APP_ID"] / "data"
            new.mkdir(parents=True)
            for name in ("nori", "nori-terminal"):
                (old / name / "music").mkdir(parents=True)
                (old / name / "nori.db").write_text(name)
                (old / name / "music/song").write_bytes(b"offline")
            with (old / "nori-terminal/desktop.lock").open("wb") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                with self.assertRaisesRegex(SystemExit, "Quit nori"):
                    migrate(apps)
            def partial_copy(source, destination, **kwargs):
                destination.mkdir()
                shutil.copyfile(source / "nori.db", destination / "nori.db")
                raise OSError("disk full")

            with patch.object(shutil, "copytree", side_effect=partial_copy):
                with self.assertRaisesRegex(OSError, "disk full"):
                    migrate(apps)
            self.assertFalse(list(new.iterdir()))
            self.assertEqual(list(new.parent.iterdir()), [new])
            with patch("sys.stdout", new_callable=io.StringIO) as log:
                migrate(apps)
            self.assertIn(str(new), log.getvalue())
            for name in ("nori", "nori-terminal"):
                self.assertEqual((new / name / "nori.db").read_text(), name)
                self.assertEqual((new / name / "music/song").read_bytes(), b"offline")
            (new / "nori/nori.db").write_text("new settings")
            with self.assertRaisesRegex(SystemExit, "overwrite"):
                migrate(apps)
            self.assertEqual((new / "nori/nori.db").read_text(), "new settings")
            self.assertEqual((old / "nori/nori.db").read_text(), "nori")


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

    def test_recipe_builds_the_named_release(self):
        text = self.fdroid["recipe"](self.fdroid["RECIPE"].read_text(), "2.1.3", "a" * 40)
        self.assertEqual(re.findall(r"versionName: (\S+)\n +versionCode: (\S+)\n +commit: (\S+)", text),
                         [("2.1.3", f"2010399{place}", "a" * 40) for place in (1, 2, 3)])
        self.assertTrue(text.endswith("CurrentVersion: 2.1.3\nCurrentVersionCode: 20103993\n"))
        self.assertFalse(text.startswith("#"))
        app = self.fdroid["RECIPE"].stem
        self.assertIn(f'variant.applicationId.set("{app}")', (ROOT / "android/app/build.gradle.kts").read_text())
        self.assertEqual((ROOT / "android/app/src/fdroid/res/xml/shortcuts.xml").read_text().count(f'"{app}"'), 3)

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

    def test_skia_vendor_hash_uses_the_published_crates_lockfile(self):
        dependency = b"dependency"
        lock = (
            '[[package]]\nname = "skia-bindings"\nversion = "0.1.0"\n'
            '[[package]]\nname = "cc"\nversion = "1.0.0"\n'
            f'source = "{flatpak.CRATES_IO}"\nchecksum = "{hashlib.sha256(dependency).hexdigest()}"\n'
        ).encode()
        payload = io.BytesIO()
        with tarfile.open(fileobj=payload, mode="w:gz") as archive:
            info = tarfile.TarInfo("skia-bindings-0.1.0/Cargo.lock")
            info.size = len(lock)
            archive.addfile(info, io.BytesIO(lock))
        crate = {
            "name": "skia-bindings",
            "version": "0.1.0",
            "checksum": hashlib.sha256(payload.getvalue()).hexdigest(),
        }
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Cargo.lock").write_bytes(lock)
            (root / "tarballs").mkdir()
            (root / "tarballs/cc-1.0.0.tar.gz").write_bytes(dependency)
            expected = self.nix["nar_sri_hash"](root)
        with patch("urllib.request.urlopen", side_effect=[io.BytesIO(payload.getvalue()), io.BytesIO(dependency)]):
            self.assertEqual(self.nix["skia_cargo_hash"](crate), expected)
        with patch("urllib.request.urlopen", side_effect=[io.BytesIO(payload.getvalue()), io.BytesIO(b"corrupt")]):
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                self.nix["skia_cargo_hash"](crate)

    def test_check_sources_catches_drift(self):
        with tempfile.TemporaryDirectory(prefix="nori-nix-check-") as temporary:
            root = Path(temporary)
            lock = root / "Cargo.lock"
            checksum = "00" * 32
            lock.write_text(
                '[[package]]\n'
                'name = "uniffi"\n'
                'version = "0.32.1"\n'
                'source = "git+https://github.com/mozilla/uniffi-rs?rev=1111111111111111111111111111111111111111#1111111111111111111111111111111111111111"\n\n'
                '[[package]]\n'
                'name = "skia-bindings"\n'
                'version = "0.153.3"\n'
                f'checksum = "{checksum}"\n'
            )
            sources = root / "sources.json"
            sri = self.nix["hex_to_sri"](checksum)
            sources.write_text(
                '{\n'
                '  "cargoGit": {\n'
                f'    "uniffi-0.32.1": {{"rev": "2222222222222222222222222222222222222222", "hash": "{sri}"}}\n'
                '  },\n'
                '  "skia": {\n'
                '    "version": "0.153.2",\n'
                '    "darwinBinaries": {}\n'
                '  }\n'
                '}\n'
            )
            errors = self.nix["check_sources"](lock, sources)
            self.assertTrue(any("not in Cargo.lock" in e for e in errors), errors)
            self.assertTrue(any("skia.version" in e for e in errors), errors)
            self.assertTrue(any("aarch64-darwin" in e for e in errors), errors)

    def test_linux_skia_pins_follow_the_crate_and_flatpak_sources(self):
        data = json.loads(self.nix["SOURCES"].read_text())
        skia = data["skia"]
        skia["crateHash"] = self.nix["hex_to_sri"]("00" * 32)
        skia["cargoHash"] = "invalid"
        skia["sources"]["skia"]["rev"] = "0" * 40
        del skia["sources"]["wuffs"]
        skia["sources"]["vulkanmemoryallocator"]["hash"] = "invalid"
        skia["darwinBinaries"]["x86_64-linux"] = {}
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "sources.json"
            path.write_text(json.dumps(data))
            errors = self.nix["check_sources"](ROOT / "Cargo.lock", path)
        for field in ("crateHash", "cargoHash", "sources.skia", "wuffs", "vulkanmemoryallocator", "darwinBinaries"):
            self.assertTrue(any(field in e for e in errors), errors)

    def test_repo_nix_sources_and_files_stay_in_sync(self):
        errors = self.nix["check_sources"](
            ROOT / "Cargo.lock",
            ROOT / "packaging/nix/sources.json",
        ) + self.nix["check_nix_files"](ROOT)
        self.assertEqual(errors, [])


class MacosWidgetPackaging(unittest.TestCase):
    def test_cached_helpers_get_the_new_version_before_signing_inside_out(self):
        widgets = runpy.run_path(str(ROOT / "macos/Widgets/build.py"))
        with tempfile.TemporaryDirectory() as temporary:
            host = Path(temporary) / "NoriWidgetHost.app"
            extension = host / "Contents/PlugIns/NoriWidgets.appex"
            (extension / "Contents").mkdir(parents=True)
            signed = []

            def sign(bundle, entitlements):
                info = plistlib.loads((bundle / "Contents/Info.plist").read_bytes())
                signed.append((bundle, entitlements, info["CFBundleVersion"]))

            with patch.dict(widgets["stamp_widgets"].__globals__, sign=sign):
                for version in ("1.4.0-beta.6", "1.4.0-beta.7"):
                    signed.clear()
                    widgets["stamp_widgets"](host, version)
                    number = widgets["bundle_versions"](version)["CFBundleVersion"]
                    self.assertEqual(signed, [(extension, ROOT / "macos/Widgets/NoriWidgets.entitlements", number),
                                              (host, None, number)])

    def test_prebuilt_widget_icon_must_match_the_packaged_app(self):
        app = runpy.run_path(str(ROOT / "tools/host-release/app.py"))
        with tempfile.TemporaryDirectory() as temporary, patch("platform.system", return_value="Darwin"), \
                patch("subprocess.run"), patch.dict(os.environ, NORI_PREBUILT_WIDGETS=temporary):
            directory = Path(temporary)
            host = directory / "NoriWidgetHost.app/Contents"
            (host / "Resources").mkdir(parents=True)
            extension = host / "PlugIns/NoriWidgets.appex"
            extension.mkdir(parents=True)
            shutil.copy2(ROOT / "macos/Widgets/Host/Info.plist", host / "Info.plist")
            (directory / "libNoriWidgetBridge.dylib").touch()
            catalog = host / "Resources/Assets.car"
            catalog.write_bytes(b"old icon")
            with self.assertRaisesRegex(ValueError, "widget host icon"):
                app["bundle"](Path(sys.executable), directory, VERSION, "arm64")
            shutil.copy2(ROOT / "macos/Assets.car", catalog)
            old = 1_700_000_000
            for path in (host.parent, extension):
                os.utime(path, (old, old))
            bundle = app["bundle"](Path(sys.executable), directory, VERSION, "arm64")
            embedded = bundle / "Contents/Helpers/nori.app"
            for path in (embedded, embedded / "Contents/PlugIns/NoriWidgets.appex"):
                self.assertGreater(path.stat().st_mtime, old)

    def test_bundle_ships_the_layered_icon_and_widget_gallery_helper(self):
        app = runpy.run_path(str(ROOT / "tools/host-release/app.py"))

        # Stand in for Xcode. The gallery sees the filename after packaging.
        def build(args, **kwargs):
            if args[0] == sys.executable:
                output = Path(args[args.index("--output") + 1])
                host = output / "NoriWidgetHost.app/Contents/MacOS"
                host.mkdir(parents=True)
                (host / "NoriWidgetHost").touch()
                (output / "libNoriWidgetBridge.dylib").touch()

        with tempfile.TemporaryDirectory() as temporary, patch("platform.system", return_value="Darwin"), \
                patch("subprocess.run", side_effect=build):
            bundle = app["bundle"](Path(sys.executable), Path(temporary), VERSION, "arm64")
            info = plistlib.loads((bundle / "Contents/Info.plist").read_bytes())
            self.assertEqual(info["CFBundleIconName"], "Nori")
            self.assertEqual(info["CFBundleIconFile"], "nori")
            self.assertTrue((bundle / "Contents/Resources/Assets.car").is_file())
            self.assertTrue((bundle / "Contents/Helpers/nori.app/Contents/MacOS/NoriWidgetHost").is_file())

    # The widget builder selects its toolchain when run_path loads it.
    @patch("platform.system", return_value="Darwin")
    def test_widget_archives_have_distinct_numeric_bundle_versions(self, _system):
        app = runpy.run_path(str(ROOT / "tools/host-release/app.py"))
        widgets = runpy.run_path(str(ROOT / "macos/Widgets/build.py"))

        # Exercise the actual plist writers without compiling or registering an app.
        def build(args, **kwargs):
            if args[0] == sys.executable:
                output = Path(args[args.index("--output") + 1])
                version = args[args.index("--version") + 1]
                widgets["build_host"](output, output, "arm64", version, output)
                (output / "libNoriWidgetBridge.dylib").touch()

        with tempfile.TemporaryDirectory() as temporary, \
                patch("subprocess.run", side_effect=build), \
                patch.object(widgets["apple"], "check_intents"), \
                patch.dict(widgets["build_appex"].__globals__, verify_extension_entrypoint=lambda *_: None):
            for versions in (("1.4.0-beta.2", "1.4.0-beta.3", "1.4.0", "1.4.1-beta.1"),
                             ("1.4.0-nightly.202612280200", "1.4.0-nightly.202612290200")):
                previous = ()
                for version in versions:
                    with self.subTest(version=version):
                        bundle = app["bundle"](Path(sys.executable), Path(temporary), version, "arm64")
                        host = bundle / "Contents/Helpers/nori.app"
                        extension = host / "Contents/PlugIns/NoriWidgets.appex"
                        infos = [plistlib.loads((path / "Contents/Info.plist").read_bytes())
                                 for path in (bundle, host, extension)]
                        build_version = infos[0]["CFBundleVersion"]
                        for info in infos:
                            self.assertEqual(info["CFBundleShortVersionString"], version.split("-")[0])
                            self.assertEqual(info["CFBundleVersion"], build_version)
                        self.assertRegex(build_version, r"^[0-9]{1,4}(?:[.][0-9]{1,2}){0,2}$")
                        current = tuple(map(int, build_version.split(".")))
                        self.assertGreater(current, previous)
                        previous = current

    def test_widget_arch_maps_target_and_detects_macho_header(self):
        import struct
        app = runpy.run_path(str(ROOT / "tools/host-release/app.py"))
        with tempfile.TemporaryDirectory(prefix="nori-widget-arch-") as temporary:
            arm = Path(temporary) / "arm"
            x64 = Path(temporary) / "x64"
            arm.write_bytes(struct.pack("<2I", 0xFEEDFACF, 0x100000C))
            x64.write_bytes(struct.pack("<2I", 0xFEEDFACF, 0x1000007))
            self.assertEqual(app["widget_arch"](arm, "aarch64"), "arm64")
            self.assertEqual(app["widget_arch"](x64, "x86_64"), "x86_64")
            self.assertEqual(app["widget_arch"](arm), "arm64")
            self.assertEqual(app["widget_arch"](x64), "x86_64")

    def test_compiled_iphone_catalog_is_current(self):
        with patch.object(sys, "path", [str(ROOT / "tools/host-release"), *sys.path]):
            iphone = runpy.run_path(str(ROOT / "tools/host-release/iphone.py"))
        self.assertEqual((ROOT / "iphone/Compiled/catalog.sha256").read_text(), iphone["catalog"](ROOT),
                         "Assets.xcassets changed: run tools/iphone.sh compiled on a Mac")

    def test_swift_needs_no_macros_of_xcodes(self):
        for folder in ("iphone", "macos/Widgets/Sources"):
            for path in (ROOT / folder).rglob("*.swift"):
                self.assertNotRegex(path.read_text(), r"@Entry\b|#Preview\b", f"{path}: Linux builds this without Xcode")

    def test_widget_builder_finds_bundled_fonts_and_icons(self):
        builder = runpy.run_path(str(ROOT / "macos/Widgets/build.py"))
        self.assertTrue((builder["FONTS_DIR"] / "literata.ttf").is_file())
        self.assertTrue((builder["FONTS_DIR"] / "inter.ttf").is_file())
        self.assertTrue((builder["ROOT"] / "iphone/Shared/Iconoir.swift").is_file())
        self.assertTrue(builder["HOST_SRC"].is_file())
        self.assertTrue(builder["ICON_SRC"].is_file())
        host_plist = plistlib.loads((builder["HOST_DIR"] / "Info.plist").read_bytes())
        self.assertEqual(host_plist["CFBundleIconName"], "Nori")
        self.assertIs(host_plist.get("LSBackgroundOnly"), True)
        self.assertEqual(host_plist.get("CFBundleIdentifier"), "dev.nori.desktop.widget-host")
        schemes = [s for item in host_plist.get("CFBundleURLTypes", []) for s in item.get("CFBundleURLSchemes", [])]
        self.assertIn("nori-widget", schemes)


if __name__ == "__main__":
    unittest.main()
