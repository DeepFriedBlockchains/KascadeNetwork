"""Focused process-tracking regression for the private Simnet acceptance driver.

Run with: python3 -m unittest scripts/phase6-simnet/test_mvp_lifecycle.py
No node, miner, keys or network connection is started.
"""

import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from mvp_acceptance import Acceptance


class MinerLifecycleTests(unittest.TestCase):
    def test_duplicate_start_cannot_orphan_tracked_miner(self):
        with tempfile.TemporaryDirectory() as root:
            base = Path(root)
            package = base / "package"
            package.mkdir()
            run = Acceptance(package, base / "evidence", 19400, None, 30)
            with patch("mvp_acceptance.subprocess.Popen") as popen:
                first = popen.return_value
                run.start_miner("kcadesim:test-a")
                self.assertIs(run.processes["miner"], first)
                with self.assertRaisesRegex(SystemExit, "already tracked"):
                    run.start_miner("kcadesim:test-b")
                self.assertIs(run.processes["miner"], first)
                self.assertEqual(popen.call_count, 1)
                # A stopped miner is removed from the process map by stop().
                # Simulate that state without signaling a real process.
                run.processes.pop("miner")
                run.start_miner("kcadesim:test-b")
                self.assertEqual(popen.call_count, 2)


if __name__ == "__main__":
    unittest.main()
