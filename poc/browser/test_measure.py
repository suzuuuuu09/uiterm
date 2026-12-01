import runpy
import unittest

from measure import ROOT, resources


class ProcessMeasurementTest(unittest.TestCase):
    def test_follows_reparented_survivors_and_rejects_reused_pids(self):
        bench = runpy.run_path(str(ROOT / "scripts" / "bench-app.py"))
        rows = {}
        bench["processes"] = lambda: rows
        bench["socket_roots"] = lambda _: set()

        def process(parent, started, binary):
            return {"ppid": parent, "started": started, "binary": binary,
                    "rss_kib": 0, "cpu_percent": 0.0}

        rows.update({
            10: process(1, "launch", "uiterm"),
            11: process(10, "launch", "old-core"),
            12: process(10, "launch", "pty"),
        })
        observed = set()
        resources(bench, 10, None, set(), observed)

        rows.update({
            10: process(1, "later", "unrelated"),
            11: process(1, "later", "old-core"),
            12: process(1, "launch", "pty"),
            13: process(12, "later", "child"),
        })
        self.assertEqual(
            set(resources(bench, 10, None, set(), observed, after_close=True)),
            {"12", "13"},
        )
