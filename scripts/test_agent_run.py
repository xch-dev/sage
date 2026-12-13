"""Run with python3 scripts/test_agent_run.py."""
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import unittest

RUN = [sys.executable, str(Path(__file__).with_name("agent-run.py").resolve())]


@unittest.skipUnless(os.name == "posix", "POSIX agent builds only")
class AgentRun(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.env = {"PATH": os.environ["PATH"], "CARGO_BUILD_JOBS": "1"}
        subprocess.run(["git", "init", "-q", self.root], check=True, env=self.env)

    def test_queue_and_exit(self):
        # Hold both slots until explicitly released. Re-enter the wrapper
        # before waiting, and exit without running user-space cleanup.
        child = [
            *RUN, sys.executable, "-c",
            "import os; print('in', flush=True); input(); os._exit(17)",
        ]

        def start():
            proc = subprocess.Popen(
                [*RUN, *child], cwd=self.root, env=self.env, text=True,
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            )
            self.addCleanup(proc.communicate, timeout=10)
            return proc

        def read(proc):
            self.assertTrue(select.select([proc.stdout], [], [], 15)[0])
            return proc.stdout.readline().strip()

        def release(proc):
            proc.stdin.write("\n")
            proc.stdin.flush()
            self.assertEqual(proc.wait(timeout=10), 17)

        first = start()
        self.assertEqual(read(first), "in")
        second = start()
        self.assertEqual(read(second), "in")
        third = start()
        self.assertIn("Waiting", read(third))
        release(first)
        self.assertEqual(read(third), "in")
        release(second)
        release(third)

    def test_overrides(self):
        for extra, expected in [
            ({}, "2"),
            ({"RUST_TEST_THREADS": "4"}, "4"),
            ({"CI": "1"}, "None"),
            ({"SAGE_AGENT_BUILD": "0"}, "None"),
        ]:
            output = subprocess.check_output(
                [
                    *RUN, sys.executable, "-c",
                    "import os; print(os.getenv('CARGO_BUILD_JOBS'), os.getenv('RUST_TEST_THREADS'))",
                ],
                cwd=self.root, env={**self.env, **extra}, text=True,
            )
            self.assertEqual(output.strip(), f"1 {expected}")


if __name__ == "__main__":
    unittest.main()
