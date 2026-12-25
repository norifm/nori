#!/usr/bin/env python3
"""An idle emulator is stopped, and one that is used or leased is not. A fake adb and process stand in for it."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import threading
import unittest
from unittest import mock
import uuid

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

    def watched(self, answer, lease=False, asked=False, port=None):
        """Whether an emulator giving `answer` still runs after three times the limit."""
        serial = "test-" + uuid.uuid4().hex
        port = port or serial.rsplit("-", 1)[-1]
        emulator = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)", "-avd", "fake", "-port", port])
        self.addCleanup(emulator.wait)
        self.addCleanup(emulator.kill)
        threading.Thread(target=emulator.wait, daemon=True).start()
        if lease:
            check = subprocess.Popen([sys.executable, str(HERE / "with-resource.py"), f"device:{serial}", sys.executable,
                                      "-u", "-c", "import sys; print('leased'); sys.stdin.read()"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            self.addCleanup(check.communicate)
            check.stdout.readline()

        def adb(_serial, *args):
            if args == ("emu", "kill"):
                emulator.terminate()
            return answer

        with mock.patch.object(emulator_idle, "adb", adb):
            watcher = threading.Thread(target=emulator_idle.watch, args=(serial, emulator.pid, 0.5, 0.1), daemon=True)
            watcher.start()
            for _ in range(15):
                if asked:
                    subprocess.run([sys.executable, str(HERE / "with-resource.py"), f"device:{serial}", "true"], check=True)
                watcher.join(0.1)
            running = emulator.poll() is None
            emulator.terminate()
            watcher.join(5)
        return running

    def test_an_unused_emulator_is_stopped(self):
        self.assertFalse(self.watched(reply(5000, 100)))

    def test_an_emulator_that_stopped_answering_is_stopped(self):
        self.assertFalse(self.watched(""))

    def test_one_in_use_or_leased_by_a_check_keeps_running(self):
        self.assertTrue(self.watched(reply(5000, 5000)))
        self.assertTrue(self.watched(reply(5000, 100), lease=True))

    def test_asking_for_a_running_emulator_counts_as_use(self):
        self.assertTrue(self.watched(reply(5000, 100), asked=True))

    def test_another_emulator_with_the_same_process_number_is_left_alone(self):
        self.assertTrue(self.watched("", port="5556"))


if __name__ == "__main__":
    unittest.main()
