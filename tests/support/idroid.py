"""Wake Tokio's child reaper for process tests in the iDroid guest only."""

import signal
import subprocess
import sys
import time


def run(command):
    # In this guest some successful commands take almost their full timeout.
    # A wait without a timer can stall indefinitely. SIGCHLD asks Tokio to try_wait
    # again. Only waitpid can supply the child's actual exit status.
    label = command[-1] if "--exact" in command else command[0]
    started = time.monotonic()
    report = 10
    with subprocess.Popen(command) as test:
        while True:
            try:
                code = test.wait(timeout=0.25)
                return code if code >= 0 else 128 - code
            except subprocess.TimeoutExpired:
                test.send_signal(signal.SIGCHLD)
                if time.monotonic() - started >= report:
                    print(f"iDroid: still waiting for {label} after {report}s",
                          file=sys.stderr, flush=True)
                    report += 60


if __name__ == "__main__":
    sys.exit(run(sys.argv[1:]))
