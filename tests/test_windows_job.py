"""Windows only: launched add-ons are killed together with Rubber Ring (job object, KILL_ON_JOB_CLOSE)."""
from __future__ import annotations

import os
import subprocess
import sys
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rubber_ring.addons import _KillOnCloseJob  # noqa: E402


@unittest.skipUnless(os.name == "nt", "job objects exist only on Windows")
class KillOnCloseJobTests(unittest.TestCase):
    def test_closing_the_job_kills_an_adopted_process(self):
        job = _KillOnCloseJob()
        self.assertIsNotNone(job.handle, "the job object could not be created")
        child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(120)"])
        try:
            job.adopt(child)
            time.sleep(0.5)
            self.assertIsNone(child.poll(), "the child must be running while the job is open")
            job._kernel32.CloseHandle(job.handle)       # what Windows does when Rubber Ring itself ends
            job.handle = None
            deadline = time.monotonic() + 10
            while child.poll() is None and time.monotonic() < deadline:
                time.sleep(0.1)
            self.assertIsNotNone(child.poll(), "closing the job must end the adopted process")
        finally:
            if child.poll() is None:
                child.kill()
            child.wait()


if __name__ == "__main__":
    unittest.main()
