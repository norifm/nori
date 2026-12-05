#!/usr/bin/env python3
"""Exercise exclusion, nesting, pool allocation and cancellation with real processes."""
import importlib.util
import json
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import tempfile
import unittest
import uuid

WRAPPER = str(Path(__file__).with_name('with-resource.py'))
spec = importlib.util.spec_from_file_location('with_resource', WRAPPER)
with_resource = importlib.util.module_from_spec(spec)
spec.loader.exec_module(with_resource)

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

class SccacheBasedirs(unittest.TestCase):
    def test_lists_worktree_roots(self):
        porcelain = 'worktree /a/main\nHEAD 1\nbranch refs/heads/master\n\nworktree /b/wt\nHEAD 2\ndetached\n'
        self.assertEqual(with_resource.worktree_roots(porcelain), ['/a/main', '/b/wt'])

    def test_basedirs_need_sccache_0_21(self):
        versions = {'sccache 0.19.0': False, 'sccache 0.20.9': False, 'sccache 0.21.0': True,
                    'sccache 0.100.1': True, 'sccache 1.0.0': True, '': False, 'sccache dev': False}
        self.assertEqual({v: with_resource.supports_basedirs(v) for v in versions}, versions)

    def test_reads_the_servers_basedirs(self):
        stats = {'{"basedirs": ["/b/wt/", "/a/main/"]}': ['/a/main', '/b/wt'], '{"basedirs": []}': [],
                 '{"stats": {}}': None, '': None, 'not json': None}
        self.assertEqual({s: with_resource.server_basedirs(s) for s in stats}, stats)

    def run_build(self, version, server_basedirs=None):
        """The SCCACHE_BASEDIRS a queued build sees and the server commands it sent, with a fake sccache
        whose server, when `server_basedirs` is given, listens and reports them."""
        with tempfile.TemporaryDirectory() as home, tempfile.TemporaryDirectory() as bin_dir, socket.socket() as server:
            home, script = Path(home), Path(bin_dir) / 'sccache'
            stats = json.dumps({'basedirs': server_basedirs or []})
            script.write_text(f"""#!/bin/sh
case "$1" in --version) echo "sccache {version}" ;; --show-stats) echo '{stats}' ;; *) echo "$1" >> "{home}/calls" ;; esac
""")
            script.chmod(0o755)
            server.bind(('127.0.0.1', 0))
            if server_basedirs is not None:
                server.listen()
            env = dict(os.environ, TMPDIR=str(home), PATH=f'{bin_dir}:{os.environ["PATH"]}',
                       SCCACHE_SERVER_PORT=str(server.getsockname()[1]))
            env.pop('NORI_HELD_RESOURCES', None)
            env.pop('SCCACHE_BASEDIRS', None)
            done = subprocess.run([sys.executable, WRAPPER, 'build', sys.executable, '-c',
                                   'import os; print(os.environ.get("SCCACHE_BASEDIRS", ""))'],
                                  capture_output=True, text=True, env=env, timeout=10)
            calls = home / 'calls'
            return done.stdout.strip(), calls.read_text().split() if calls.exists() else []

    def test_stops_only_a_server_with_other_basedirs(self):
        roots, _ = self.run_build('0.21.0')
        self.assertIn(str(Path(WRAPPER).parent.parent), roots.split(':'))
        cases = {'no server': None, 'stale server': ['/elsewhere'], 'current server': roots.split(':')}
        calls = {name: self.run_build('0.21.0', basedirs)[1] for name, basedirs in cases.items()}
        self.assertEqual(calls, {'no server': [], 'stale server': ['--stop-server'], 'current server': []})

    def test_old_sccache_is_left_alone(self):
        self.assertEqual(self.run_build('0.19.0', ['/elsewhere']), ('', []))

if __name__ == '__main__':
    unittest.main()
