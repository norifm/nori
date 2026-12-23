#!/usr/bin/env python3
"""Check that the AltStore source says what the app asks for, and that the project asks for nothing else."""
import plistlib
import unittest

import altstore

ROOT = altstore.ROOT
APP = {"CFBundleIdentifier": "dev.nori.music.iphone", "CFBundleShortVersionString": "9.9.9", "CFBundleVersion": "12", "MinimumOSVersion": "18.0"}


class Source(unittest.TestCase):
    def test_permissions_cover_the_extensions_and_leave_out_what_every_app_has(self):
        asks = altstore.permissions(
            [{"NSCameraUsageDescription": "codes", "NSLocalNetworkUsageDescription": "devices", "CFBundleName": "nori"}, {"NSMicrophoneUsageDescription": "extension"}],
            [{"com.apple.security.application-groups": ["group.a"], "application-identifier": "T.a"}, {"get-task-allow": True}],
        )
        self.assertEqual(asks["entitlements"], ["com.apple.security.application-groups"])
        self.assertEqual(asks["privacy"], {"NSCameraUsageDescription": "codes", "NSLocalNetworkUsageDescription": "devices", "NSMicrophoneUsageDescription": "extension"})

    def test_a_new_version_goes_first_and_the_same_build_once(self):
        new = altstore.version(APP, 1000, "notes", "2026-12-23")
        old = altstore.version({**APP, "CFBundleShortVersionString": "9.9.8", "CFBundleVersion": "11"}, 900, "old", "2026-12-01")
        first = altstore.source(APP, {}, old, None)
        both = altstore.source(APP, {}, new, first)
        again = altstore.source(APP, {}, new, both)
        self.assertEqual([v["version"] for v in both["apps"][0]["versions"]], ["9.9.8", "9.9.9"][::-1])
        self.assertEqual(again, both)
        self.assertTrue(new["downloadURL"].endswith("/v9.9.9/nori-iphone-9.9.9.ipa"))

    def test_the_fields_altstore_requires_are_there(self):
        app = altstore.source(APP, altstore.permissions([], []), altstore.version(APP, 1, "n", "2026-12-23"), None)["apps"][0]
        for field in ("name", "bundleIdentifier", "developerName", "localizedDescription", "iconURL", "versions", "appPermissions"):
            self.assertTrue(app[field], field)
        for field in ("version", "buildVersion", "date", "downloadURL", "size", "minOSVersion"):
            self.assertIn(field, app["versions"][0])

    def test_highlights_become_plain_lines(self):
        said = altstore.notes("1.3.7")
        self.assertTrue(said.startswith("• Reorder long playlists."), said)
        self.assertNotIn("**", said)
        self.assertEqual(altstore.notes("0.0.0-none"), "nori 0.0.0-none")

    def test_the_icon_the_source_names_is_in_the_tree(self):
        url = altstore.source(APP, {}, altstore.version(APP, 1, "n", "d"), None)["iconURL"]
        self.assertTrue((ROOT / url.removeprefix(altstore.RAW + "/")).is_file())

    def test_a_free_account_can_sign_every_entitlement(self):
        # Push, associated domains, multicast and CarPlay need a paid account or Apple's say.
        free = {"com.apple.security.application-groups"}
        for path in ("iphone/App/nori.entitlements", "iphone/Widgets/widgets.entitlements"):
            self.assertLessEqual(set(plistlib.loads((ROOT / path).read_bytes())), free, path)


if __name__ == "__main__":
    unittest.main()
