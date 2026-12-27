"""Choose a Cargo job ceiling. This does not replace external hard memory limits."""
import ctypes
import os
from pathlib import Path
import subprocess
import sys

MIB = 1024 * 1024


def available():
    if sys.platform == "win32":
        # MEMORYSTATUSEX starts with two DWORDs followed by seven DWORDLONGs.
        data = (ctypes.c_uint64 * 8)()
        data[0] = ctypes.sizeof(data)
        if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(data)):
            raise ctypes.WinError()
        return min(data[2], data[4]) // MIB
    if sys.platform == "darwin":
        stats = subprocess.check_output(["vm_stat"], text=True).splitlines()
        page = int(stats[0].split("page size of ")[1].split()[0])
        return sum(int(line.split(":")[1].strip().rstrip(".")) for line in stats
                   if line.startswith(("Pages free:", "Pages inactive:"))) * page // MIB
    mem = Path("/proc/meminfo").read_text()
    free = int(mem.split("MemAvailable:")[1].split()[0]) // 1024
    group = Path("/sys/fs/cgroup")
    limit = group / "memory.max"
    if limit.is_file() and limit.read_text().strip() != "max":
        remaining = int(limit.read_text()) - int((group / "memory.current").read_text())
        free = min(free, remaining // MIB)
    return free


def jobs(free, cores, ui, cap):
    # Leave room for the desktop. Release builds of the window were measured with 7 jobs:
    # the compilers took 7.1 GiB together at most, the largest one 2.8 GiB.
    free -= 5120
    fit = 1 + (free - 3072) // 1024 if ui else free // 2048
    return max(1, min(8, cores, cap, fit))


if __name__ == "__main__":
    if sys.argv[1:] not in (["ui"], ["core"]):
        sys.exit("expected ui or core")
    try:
        memory = available()
    except (OSError, ValueError, IndexError, subprocess.SubprocessError):
        memory = 0
    ceiling = os.getenv("CARGO_BUILD_JOBS", "")
    cores = len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else os.cpu_count() or 1
    print(jobs(memory, cores, sys.argv[1] == "ui", int(ceiling) if ceiling.isdecimal() else 8))
