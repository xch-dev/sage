"""Run a finite build or test in one of two slots shared by Git worktrees."""
import errno
import os
import subprocess
import sys
import time


def acquire(fd):
    import fcntl

    waiting = False
    while True:
        for slot in range(2):
            try:
                fcntl.lockf(fd, fcntl.LOCK_EX | fcntl.LOCK_NB, 1, slot)
                return
            except OSError as error:
                if error.errno not in (errno.EAGAIN, errno.EACCES):
                    raise
        if not waiting:
            print("[sage] Waiting for an agent build slot…", file=sys.stderr, flush=True)
            waiting = True
        time.sleep(0.25)


if len(sys.argv) < 2:
    sys.exit("Usage: python3 scripts/agent-run.py COMMAND [ARGS...]")

command = sys.argv[1:]
if os.name != "posix" or os.getenv("CI") or os.getenv("SAGE_AGENT_BUILD") == "0":
    os.execvp(command[0], command)

for name in (
    "CARGO_BUILD_JOBS",
    "RUST_TEST_THREADS",
    "RAYON_NUM_THREADS",
    "SYSTEM_APPS_CONCURRENCY",
):
    os.environ.setdefault(name, "2")

if os.path.basename(command[0]) == "vitest" and not os.getenv("VITEST_MAX_WORKERS"):
    end = command.index("--") if "--" in command else len(command)
    flags = {arg.partition("=")[0] for arg in command[:end]}
    if not flags.intersection({"--maxWorkers", "--max-workers"}):
        command.insert(end, "--maxWorkers=2")

# Nested scripts share their caller's slot. Otherwise two simultaneous
# builds could both block waiting for a second slot.
if os.getenv("SAGE_AGENT_SLOT_HELD"):
    os.execvp(command[0], command)

# Record locks survive exec, belong to this PID (not grandchildren) and
# disappear on exit, even after a crash. Never unlink the coordination file.
common = subprocess.check_output(
    ["git", "rev-parse", "--git-common-dir"], text=True
).rstrip("\n")
fd = os.open(os.path.join(common, "sage-agent-slots"), os.O_RDWR | os.O_CREAT, 0o600)
try:
    acquire(fd)
except KeyboardInterrupt:
    sys.exit(130)
os.set_inheritable(fd, True)
os.environ["SAGE_AGENT_SLOT_HELD"] = "1"
os.execvp(command[0], command)
