#!/usr/bin/env python3
"""An idle emulator is stopped, and one that is used or leased is not. A fake adb and process stand in for it."""
import importlib.util
import io
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).parent
spec = importlib.util.spec_from_file_location("emulator_idle", HERE / "emulator-idle.py")
emulator_idle = importlib.util.module_from_spec(spec)
spec.loader.exec_module(emulator_idle)


def reply(uptime, tapped, opened_ago=None):
    lines = [f"{uptime} 10.0", "1000000", f"  lastUserActivityTime={int(tapped * 1000)} (5 ms ago)"]
    if opened_ago is not None:
        lines.append(f"      {1000000 - opened_ago:.3f}   610   700 I wm_on_resume_called: [0,Main]")
    return "\n".join(lines)


class Idle(unittest.TestCase):
    def test_the_latest_use_counts(self):
        self.assertEqual(emulator_idle.idle_seconds(reply(500, 100)), 400)
        self.assertEqual(emulator_idle.idle_seconds(reply(500, 100, 30)), 30)
        self.assertEqual(emulator_idle.idle_seconds(reply(500, 490, 30)), 10)
        self.assertEqual(emulator_idle.idle_seconds("500.0 10.0\n1000000\n--------- beginning of events"), 500)
        for silent in ("", "error: device offline"):
            self.assertIsNone(emulator_idle.idle_seconds(silent))

    def stopped_at(self, answer, *, lease=False, asked=False, port="5554"):
        """Watch for five idle minutes, with any use or lease ending at minute five."""
        serial = "test-5554"
        tmp = self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(mock.patch.object(emulator_idle, "tempfile")).gettempdir.return_value = tmp
        emulator = subprocess.Popen([sys.executable, "-c", "import sys; sys.stdin.read()", "-avd", "fake", "-port", port],
                                    stdin=subprocess.PIPE)
        self.addCleanup(emulator.communicate, timeout=5)
        wrapper = [sys.executable, HERE / "with-resource.py", f"device:{serial}"]
        env = dict(os.environ, TMPDIR=tmp, NORI_HELD_RESOURCES="")
        if lease:
            check = subprocess.Popen([*wrapper, sys.executable, "-u", "-c", "import sys; print('leased'); sys.stdin.read()"],
                                     env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            self.addCleanup(check.communicate, timeout=5)
            self.assertTrue(select.select([check.stdout], [], [], 10)[0], "no lease")
            self.assertEqual(check.stdout.readline(), b"leased\n")

        limit, interval = 300, 60
        elapsed, epoch = 0, 1
        with emulator_idle.open_lease(serial) as lock:
            # Even an old lease protects the emulator as long as a check still holds it.
            os.utime(lock.name, (epoch, epoch))

        def advance(seconds):
            nonlocal elapsed, epoch
            elapsed += seconds
            self.assertLessEqual(elapsed, 2 * limit, "watcher failed to stop an idle emulator")
            if elapsed == limit and asked:
                subprocess.run([*wrapper, "true"], check=True, env=env, timeout=10)
                touched = os.stat(lock.name).st_mtime
                self.assertGreater(touched, epoch)
                # Align the simulated wall clock with the request's actual timestamp.
                epoch = touched - elapsed
            if elapsed == limit + interval and lease:
                check.communicate(timeout=5)
                self.assertEqual(check.returncode, 0)

        def adb(device, *args):
            self.assertEqual(device, serial)
            self.assertFalse(lease and elapsed <= limit, "queried a leased emulator")
            if args == ("emu", "kill"):
                emulator.terminate()
                emulator.wait(timeout=5)
            else:
                self.assertEqual(args, ("shell", emulator_idle.LAST_USED))
                return answer if elapsed <= limit else ""

        with (mock.patch.object(emulator_idle, "adb", adb), mock.patch.object(emulator_idle, "time") as clock,
              mock.patch("sys.stdout", new_callable=io.StringIO) as log):
            clock.sleep.side_effect = advance
            clock.monotonic.side_effect = lambda: elapsed
            clock.time.side_effect = lambda: epoch + elapsed
            emulator_idle.watch(serial, emulator.pid, limit=limit, every=interval)
        stopped = emulator.poll() is not None
        self.assertEqual(serial in log.getvalue(), stopped)
        return elapsed if stopped else None

    def test_an_unused_emulator_is_stopped(self):
        self.assertEqual(self.stopped_at(reply(5000, 100)), 300)

    def test_an_emulator_that_stopped_answering_is_stopped(self):
        self.assertEqual(self.stopped_at(""), 300)

    def test_one_in_use_or_leased_by_a_check_keeps_running(self):
        self.assertEqual(self.stopped_at(reply(5000, 5000)), 600)
        self.assertEqual(self.stopped_at(reply(5000, 100), lease=True), 600)

    def test_asking_for_a_running_emulator_counts_as_use(self):
        self.assertEqual(self.stopped_at(reply(5000, 100), asked=True), 600)

    def test_another_emulator_with_the_same_process_number_is_left_alone(self):
        self.assertIsNone(self.stopped_at("", port="5556"))


if __name__ == "__main__":
    unittest.main()
