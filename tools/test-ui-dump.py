"""ui-dump.sh --session against a stand-in for adb: slow replies, dropped connections and what is left behind."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import unittest

TOOLS = Path(__file__).resolve().parent
# Speaks UiDump's side: a request is `<number> <action>`, its reply `<number>\n<body>\n<number>\0`.
ADB = '''#!/usr/bin/env python3
import os, pathlib, sys, time
here = pathlib.Path(__file__).parent
command = sys.argv[-1]
if "getprop" in sys.argv: print(36)
if command == "get-state": print("device")
if not command.endswith(" session"):
    if "app_process" in command: print("<?xml one-shot</hierarchy>")
    sys.exit()
plan = here / "plan"
last = ""
for line in sys.stdin:
    number, action = line.split(maxsplit=1)
    if number == last: continue
    last = number
    with open(here / "asked", "a") as asked: asked.write(action)
    steps = plan.read_text().split()
    step = steps.pop(0) if steps else "0"
    plan.write_text(" ".join(steps))
    body = "<?xml whole</hierarchy>" if action == "dump\\n" else "clicked"
    if step == "cut": sys.stdout.write(f"{number}\\n{body[:8]}"); sys.stdout.flush(); sys.exit(255)
    if step == "drop": sys.exit(255)
    time.sleep(float(step))
    sys.stdout.write(f"{number}\\n{'' if step == '0.0' else body}\\n{number}\\0"); sys.stdout.flush()
'''


class Session(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        for folder in ("tools", "bin", "tmp", "build/ui-dump"):
            (self.root / folder).mkdir(parents=True)
        for name in ("UiDump.java", "ui-dump.sh"):
            shutil.copy(TOOLS / name, self.root / "tools")
        (self.root / "build/ui-dump/classes.dex").touch()
        (self.root / "bin/adb").write_text(ADB)
        (self.root / "bin/adb").chmod(0o755)
        self.dump = str(self.root / "tools/ui-dump.sh")
        self.env = dict(os.environ, ANDROID_HOME="/none", TMPDIR=str(self.root / "tmp"),
                        PATH=f"{self.root / 'bin'}:{os.environ['PATH']}")
        self.env.pop("NORI_UI_SESSION", None)

    def session(self, script, plan=""):
        (self.root / "bin/plan").write_text(plan)
        done = subprocess.run([self.dump, "--session", "bash", "-c", script, self.dump],
                              env=self.env, capture_output=True, text=True, timeout=60)
        self.assert_nothing_left()
        return done

    def asked(self):
        return (self.root / "bin/asked").read_text().split("\n")[:-1]

    def test_a_slow_reply_is_waited_for(self):
        done = self.session('"$0" && "$0" --click text Play', "1.5 1.5")
        self.assertEqual((done.returncode, done.stdout), (0, "<?xml whole</hierarchy>\nclicked\n"))
        self.assertEqual(len(self.asked()), 2)

    def test_a_call_before_the_connection_is_up_is_answered(self):
        script = Path(self.dump).read_text()
        self.assertIn("  set +e\n", script)
        Path(self.dump).write_text(script.replace("  set +e\n", "  set +e; sleep 0.5\n"))
        done = self.session('"$0"')
        self.assertEqual((done.returncode, done.stdout), (0, "<?xml whole</hierarchy>\n"))

    def test_a_dropped_connection_is_asked_again(self):
        for plan in ("drop", "cut"):
            with self.subTest(plan):
                done = self.session('"$0"', plan)
                self.assertEqual((done.returncode, done.stdout), (0, "<?xml whole</hierarchy>\n"))

    def test_a_failed_action_fails_and_the_commands_status_is_kept(self):
        done = self.session('"$0" --click text Play; echo $?; exit 7', "0.0")
        self.assertEqual((done.returncode, done.stdout), (7, "1\n"))

    def test_a_connection_that_never_holds_leaves_each_call_its_own(self):
        done = self.session('"$0"', "drop drop drop drop")
        self.assertEqual((done.returncode, done.stdout), (0, "<?xml one-shot</hierarchy>\n"))

    def assert_nothing_left(self):
        left = lambda: [*(self.root / "tmp").iterdir()] or subprocess.run(
            ["pgrep", "-f", str(self.root)], capture_output=True).stdout
        end = time.monotonic() + 5
        while left() and time.monotonic() < end:
            time.sleep(0.1)
        self.assertFalse(left())

    def test_a_killed_command_leaves_nothing_behind(self):
        (self.root / "bin/plan").write_text("")
        command = subprocess.Popen([self.dump, "--session", "sleep", "60"], env=self.env)
        time.sleep(1)
        self.assertTrue([*(self.root / "tmp").iterdir()])
        command.kill()
        command.wait()
        self.assert_nothing_left()

    def test_a_reply_nobody_read_leaves_nothing_behind(self):
        # The FIFO full, the connection then drops.
        self.session("""python3 -c 'import os, sys
out = os.open(sys.argv[1] + "/out", os.O_RDWR | os.O_NONBLOCK)
try:
    while os.write(out, bytes(512)): pass
except BlockingIOError: pass' "$NORI_UI_SESSION"
printf '1 dump\\n' 1<>"$NORI_UI_SESSION/in"
sleep 1""", "drop")


if __name__ == "__main__":
    unittest.main()
