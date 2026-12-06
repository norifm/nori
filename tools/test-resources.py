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
RUSTC_WRAPPER = str(Path(__file__).with_name('sccache.sh'))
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

class BuildSlots(unittest.TestCase):
    """Two builds at once, isolated from the machine's real build locks and sccache."""
    start, read = Resources.start, Resources.read

    def setUp(self):
        self.children = []
        self.dirs = [tempfile.TemporaryDirectory() for _ in range(2)]
        home, bin_dir = (Path(d.name) for d in self.dirs)
        (bin_dir / 'sccache').write_text('#!/bin/sh\necho "sccache 0.19.0"\n')
        (bin_dir / 'sccache').chmod(0o755)
        self.isolated = {'TMPDIR': str(home), 'PATH': f'{bin_dir}:{os.environ["PATH"]}'}

    def tearDown(self):
        Resources.tearDown(self)
        for d in self.dirs:
            d.cleanup()

    def test_a_second_build_runs_beside_the_first_when_memory_allows(self):
        first = self.start('build', NORI_BUILD_SECOND_SLOT_GIB='0', **self.isolated)
        self.assertEqual(self.read(first), 'ready')
        second = self.start('build', NORI_BUILD_SECOND_SLOT_GIB='0', **self.isolated)
        self.assertEqual(self.read(second), 'ready')
        third = self.start('build', NORI_BUILD_SECOND_SLOT_GIB='0', **self.isolated)
        self.assertFalse(select.select([third.stdout], [], [], 0.5)[0], 'a third build ran beside two')

    def test_a_second_build_waits_without_memory(self):
        first = self.start('build', NORI_BUILD_SECOND_SLOT_GIB='1000000', **self.isolated)
        self.assertEqual(self.read(first), 'ready')
        second = self.start('build', NORI_BUILD_SECOND_SLOT_GIB='1000000', **self.isolated)
        self.assertFalse(select.select([second.stdout], [], [], 0.5)[0], 'the second build did not wait')
        first.stdin.write('\n')
        first.stdin.flush()
        self.assertEqual(self.read(second), 'ready')

    def test_reads_available_memory(self):
        meminfo = lambda kib: f'MemTotal: 33000000 kB\nMemAvailable: {kib} kB\n'
        cases = {meminfo(13 * 1024 * 1024): True, meminfo(11 * 1024 * 1024): False, 'MemTotal: 1 kB\n': False, '': False}
        self.assertEqual({text: with_resource.room_for_another_build(text) for text in cases}, cases)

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

    def run_build(self, version, server_basedirs=None, stale_list=None):
        """The SCCACHE_BASEDIRS a queued build sees, the server commands it sent and the list it left for
        the rustc wrapper, with a fake sccache whose server, when `server_basedirs` is given, listens and
        reports them."""
        with tempfile.TemporaryDirectory() as home, tempfile.TemporaryDirectory() as bin_dir, socket.socket() as server:
            home, script = Path(home), Path(bin_dir) / 'sccache'
            if stale_list is not None:
                (home / f'nori-resources-{os.getuid()}').mkdir()
                (home / f'nori-resources-{os.getuid()}' / 'sccache-basedirs').write_text(stale_list)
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
            calls, listed = home / 'calls', home / f'nori-resources-{os.getuid()}' / 'sccache-basedirs'
            return (done.stdout.strip(), calls.read_text().split() if calls.exists() else [],
                    listed.read_text() if listed.exists() else None)

    def test_stops_only_a_server_with_other_basedirs(self):
        roots = self.run_build('0.21.0')[0]
        self.assertIn(str(Path(WRAPPER).parent.parent), roots.split(':'))
        cases = {'no server': None, 'stale server': ['/elsewhere'], 'current server': roots.split(':')}
        calls = {name: self.run_build('0.21.0', basedirs)[1] for name, basedirs in cases.items()}
        self.assertEqual(calls, {'no server': [], 'stale server': ['--stop-server'], 'current server': []})

    def test_leaves_the_list_for_the_rustc_wrapper(self):
        roots, _, listed = self.run_build('0.21.0', stale_list='/removed\n')
        self.assertEqual(listed, roots + '\n')

    def test_old_sccache_is_left_alone(self):
        self.assertEqual(self.run_build('0.19.0', ['/elsewhere']), ('', [], None))

class RustcWrapper(unittest.TestCase):
    """tools/sccache.sh with a fake sccache and git, isolated from the machine's list."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        home = Path(self.temporary.name)
        self.bin = home / 'bin'
        self.bin.mkdir()
        self.list = home / f'nori-resources-{os.getuid()}' / 'sccache-basedirs'
        self.git_calls = home / 'git-calls'
        self.env = dict(os.environ, TMPDIR=str(home), PATH=f'{self.bin}:{os.environ["PATH"]}')
        self.env.pop('SCCACHE_BASEDIRS', None)
        self.fake('sccache', 'printf \'%s\\n\' "$SCCACHE_BASEDIRS" "$@"; echo warning >&2; exit 3')
        porcelain = 'worktree /a/main\\nHEAD 1\\nbranch refs/heads/master\\n\\nworktree /b/work tree\\nHEAD 2\\n'
        self.fake('git', f'echo run >> "{self.git_calls}"; printf \'{porcelain}\'')

    def tearDown(self):
        self.temporary.cleanup()

    def fake(self, name, body):
        script = self.bin / name
        script.write_text(f'#!/bin/sh\n{body}\n')
        script.chmod(0o755)

    def compile(self, *command, **environment):
        return subprocess.run([RUSTC_WRAPPER, *command], capture_output=True, text=True,
                              env=dict(self.env, **environment), timeout=10)

    def test_passes_arguments_output_and_status_through(self):
        done = self.compile('rustc', '--cfg', 'feature="a b"', '', '*')
        self.assertEqual((done.stdout.split('\n')[1:], done.stderr, done.returncode),
                         (['rustc', '--cfg', 'feature="a b"', '', '*', ''], 'warning\n', 3))

    def test_takes_basedirs_from_the_list_without_git(self):
        self.list.parent.mkdir()
        self.list.write_text('/c/one:/d/two words\n')
        self.assertEqual(self.compile('rustc').stdout, '/c/one:/d/two words\nrustc\n')
        self.assertFalse(self.git_calls.exists(), 'git ran although the list was there')

    def test_writes_a_missing_list_once(self):
        outputs = [self.compile('rustc').stdout for _ in range(2)]
        self.assertEqual(outputs, ['/a/main:/b/work tree\nrustc\n'] * 2)
        self.assertEqual(self.list.read_text(), '/a/main:/b/work tree\n')
        self.assertEqual(self.git_calls.read_text(), 'run\n')

    def test_compiles_when_the_list_cannot_be_written(self):
        done = self.compile('rustc', TMPDIR=str(self.bin / 'absent' / 'deeper'))
        self.assertEqual((done.stdout, done.stderr), ('/a/main:/b/work tree\nrustc\n', 'warning\n'))

    def test_runs_the_compiler_itself_without_sccache(self):
        (self.bin / 'sccache').unlink()
        done = self.compile(sys.executable, '-c', 'import sys; print("compiled"); sys.exit(4)', PATH=str(self.bin))
        self.assertEqual((done.stdout, done.returncode), ('compiled\n', 4))

if __name__ == '__main__':
    unittest.main()
