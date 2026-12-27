import runpy
from pathlib import Path
import tempfile
import unittest

rules = runpy.run_path(str(Path(__file__).with_name("build-jobs.py")))
jobs, lanes = rules["jobs"], rules["lanes"]


class Budget(unittest.TestCase):
    def test_reserve_and_unknown_memory(self):
        for free in (0, 4096, 8192, 9215):
            self.assertEqual(jobs(free, 16, True, 8), 1)

    def test_parallelism(self):
        self.assertEqual(jobs(9216, 16, True, 8), 2)
        self.assertEqual(jobs(14336, 16, True, 8), 7)
        self.assertEqual(jobs(15360, 16, True, 8), 8)
        self.assertEqual(jobs(10240, 16, False, 8), 8)
        self.assertEqual(jobs(8192, 16, False, 8), 4)
        for free in (0, 5120, 6656):
            self.assertEqual(jobs(free, 16, False, 8), 1)

    def test_lanes(self):
        self.assertEqual(lanes(13312, 16, 8), 3)
        self.assertEqual(lanes(13311, 16, 8), 1)
        self.assertEqual(lanes(64000, 8, 8), 1)
        self.assertEqual(lanes(64000, 16, 2), 1)

    def test_limits(self):
        self.assertEqual(jobs(64000, 4, True, 8), 4)
        self.assertEqual(jobs(64000, 16, True, 2), 2)
        self.assertEqual(jobs(64000, 16, False, 32), 8)


class Limits(unittest.TestCase):
    def test_every_group_above_the_process_counts(self):
        with tempfile.TemporaryDirectory() as folder:
            root, own = Path(folder) / "fs", Path(folder) / "own"
            inner = root / "a.slice" / "b.scope"
            inner.mkdir(parents=True)
            own.write_text("0::/a.slice/b.scope\n")
            self.assertEqual(list(rules["group_limits"](root, own)), [])
            for place, limit in ((inner, "max"), (root / "a.slice", str(8 << 30))):
                (place / "memory.max").write_text(limit + "\n")
                (place / "memory.current").write_text(str(1 << 30) + "\n")
            self.assertEqual(list(rules["group_limits"](root, own)), [7168])


if __name__ == "__main__":
    unittest.main()
