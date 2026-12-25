"""Synthetic encoder reports for the compute scorer. No Metal device required."""
from pathlib import Path
import runpy
import unittest

measure = runpy.run_path(str(Path(__file__).resolve().parents[1] / "score-compute.py"))["measure"]
START = "winmac_metal: gpu times (5 s, 1 submits)"


def row(handle, ms, mixed, calls):
    return (f"by pipeline {handle}: {ms} ms in 1 encoders ({mixed} with other pipelines too), "
            f"{calls} dispatches, first 1x1x1 groups of 32x1x1")


class ComputeTests(unittest.TestCase):
    def test_filter_and_ranking(self):
        log = [START, row("0xa", 200, 1, 20), row("0xa", 3, 0, 100), row("0xb", 5, 0, 2)]
        self.assertEqual(list(measure(log, 1))[0].split()[:4], ["203.0", "1.6917", "120", "1"])
        self.assertTrue(list(measure(log, 1, unmixed_only=True))[0].endswith("0xb"))
        fast = list(measure(log, 1, details=True, unmixed_only=True, by_dispatches=True))[0]
        self.assertEqual(fast.split()[:4], ["3.0", "0.0300", "100", "0"])
        self.assertIn("32x1x1", fast)
        with self.assertRaisesRegex(ValueError, "frame marker"):
            list(measure(log, 1, frame_marker="0xa", unmixed_only=True))

    def test_no_single_pipeline(self):
        with self.assertRaisesRegex(ValueError, "no single-pipeline"):
            list(measure([START, row("0xa", 5, 1, 10)], 1, unmixed_only=True))

    def test_reused_handle(self):
        log = ["compute pipeline made handle=0xa shaders=[compute deadbeef]",
               "compute pipeline 0xa dxil 100 bytes fnv 0000000000000001",
               START, row("0xa", 2, 0, 4)]
        self.assertTrue(list(measure(log, 1))[0].endswith("0xa"))

    def test_compiler_figures(self):
        log = ["winmac_metal: compute pipeline 0xa dxil 100 bytes fnv 00000000000000aa",
               "winmac_metal: compute pipeline 0xb dxil 200 bytes fnv 00000000000000bb",
               "winmac_metal: compute pipeline 0xc dxil 300 bytes fnv 00000000000000cc",
               START, row("0xa", 9, 0, 4), row("0xb", 5, 0, 2), row("0xc", 1, 0, 1),
               "winmac_metal: program stats fnv 00000000000000aa: 126 registers, 1600 spilled bytes, 5400 instructions, "
               "? shared registers, 0 shared spilled bytes, 0 bytes of group memory",
               "winmac_metal: program stats fnv 00000000000000bb: none (this macOS version does not give them)"]
        rows = [r.split() for r in measure(log, 1, details=True, stats=True)]
        self.assertEqual([r[-4:-1] for r in rows], [["126", "1600", "5400"], ["-"] * 3, ["-"] * 3])
        plain = [r.split() for r in measure(log, 1, details=True)]
        self.assertEqual([r[:7] for r in plain], [r[:7] for r in rows])
        self.assertNotIn("1600", " ".join(plain[0]))


if __name__ == "__main__":
    unittest.main()
