import runpy
from pathlib import Path
import unittest

jobs = runpy.run_path(str(Path(__file__).with_name("build-jobs.py")))["jobs"]


class Budget(unittest.TestCase):
    def test_reserve_and_unknown_memory(self):
        for free in (0, 4096, 8192, 9215):
            self.assertEqual(jobs(free, 16, True, 8), 1)

    def test_parallelism(self):
        self.assertEqual(jobs(9216, 16, True, 8), 2)
        self.assertEqual(jobs(14336, 16, True, 8), 7)
        self.assertEqual(jobs(15360, 16, True, 8), 8)
        self.assertEqual(jobs(21504, 16, False, 8), 8)

    def test_limits(self):
        self.assertEqual(jobs(64000, 4, True, 8), 4)
        self.assertEqual(jobs(64000, 16, True, 2), 2)
        self.assertEqual(jobs(64000, 16, False, 32), 8)


if __name__ == "__main__":
    unittest.main()
