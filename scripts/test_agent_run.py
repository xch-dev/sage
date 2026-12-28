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
        def git(*args):
            subprocess.run(["git", *args], cwd=self.root, env=self.env, check=True)

        git("-c", "user.name=Fixture", "-c", "user.email=test@example.org",
            "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "Fixture")
        other = self.root / "other"
        git("worktree", "add", "-q", "--detach", other)

        # Hold both slots, then re-enter in a separate process. Record locks
        # are reentrant in a single PID, so exec alone wouldn't test this.
        child = """
import os, subprocess, sys
print("in", flush=True)
if input() == "nested":
    subprocess.run(sys.argv[1:] + [sys.executable, "-c", "print('nested')"],
                   timeout=10, check=True)
    input()
os._exit(17)
"""

        def start(cwd):
            proc = subprocess.Popen(
                [*RUN, sys.executable, "-c", child, *RUN], cwd=cwd, env=self.env, text=True,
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

        first = start(self.root)
        self.assertEqual(read(first), "in")
        second = start(self.root)
        self.assertEqual(read(second), "in")
        third = start(other)
        self.assertIn("Waiting", read(third))
        first.stdin.write("nested\n")
        first.stdin.flush()
        self.assertEqual(read(first), "nested")
        release(first)
        self.assertEqual(read(third), "in")
        release(second)
        release(third)

    def test_vitest(self):
        stub = self.root / "vitest"
        stub.write_text('#!/bin/sh\necho "$@"\n')
        stub.chmod(0o700)
        script = Path(__file__).with_name("agent-run.mjs").resolve()

        def run(*flags, **env):
            return subprocess.check_output(
                ["node", script, "vitest", "run", "src", *flags],
                cwd=self.root, text=True,
                env={"PATH": f"{self.root}:{os.environ['PATH']}", **env},
            ).strip()

        self.assertEqual(run(), "run src")
        self.assertEqual(run(CLAUDECODE="1", CI="1"), "run src")
        self.assertEqual(run(CLAUDECODE="1", SAGE_AGENT_BUILD="0"), "run src")
        for key in ("CODEX_THREAD_ID", "CLAUDECODE", "SAGE_AGENT_BUILD"):
            self.assertEqual(run(**{key: "1"}), "run src --maxWorkers=2")
        self.assertEqual(run(CLAUDECODE="1", VITEST_MAX_WORKERS="1"), "run src")
        for flags in (["--maxWorkers", "1"], ["--max-workers=1"]):
            self.assertEqual(run(*flags, CLAUDECODE="1"), "run src " + " ".join(flags))
        self.assertEqual(run("--", NIMIS_THREAD_ID="id"), "run src --maxWorkers=2 --")

    def test_local_vitest(self):
        stub = self.root / "node_modules/.bin/vitest"
        stub.parent.mkdir(parents=True)
        stub.write_text('#!/bin/sh\necho "$SAGE_AGENT_SLOT_HELD $@"\n')
        stub.chmod(0o700)

        def run(*flags, **env):
            return subprocess.check_output(
                [*RUN, "node_modules/.bin/vitest", "run", "--dir", "src", "fees.test.ts", *flags],
                cwd=self.root, text=True, env={**self.env, **env},
            ).strip()

        prefix = "1 run --dir src fees.test.ts"
        self.assertEqual(run(), prefix + " --maxWorkers=2")
        self.assertEqual(run("--maxWorkers=1"), prefix + " --maxWorkers=1")
        self.assertEqual(run(VITEST_MAX_WORKERS="1"), prefix)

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
