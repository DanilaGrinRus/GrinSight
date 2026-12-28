"""Choose a Cargo job ceiling. This does not replace external hard memory limits."""
import ctypes
import os
from pathlib import Path
import subprocess
import sys

MIB = 1024 * 1024
DESKTOP = 5120  # MiB left to everything else on the computer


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
    return min([free] + [left + DESKTOP for left in group_limits(Path("/sys/fs/cgroup"), Path("/proc/self/cgroup"))])


def group_limits(root, own):
    # What the memory limits of this process still allow. The desktop has no share in them.
    names = [line[3:].strip("/") for line in own.read_text().splitlines() if line.startswith("0::")] if own.is_file() else []
    group = root / names[0] if names else root
    for place in [group, *group.parents]:
        limit = place / "memory.max"
        if limit.is_file() and limit.read_text().strip() != "max":
            yield (int(limit.read_text()) - int((place / "memory.current").read_text())) // MIB
        if place == root:
            return


def jobs(free, cores, ui, cap):
    # Leave room for the desktop. Release builds of the window were measured with 7 jobs:
    # the compilers took 7.1 GiB together at most, the largest one 2.8 GiB.
    free -= DESKTOP
    # The other programs: 4 GiB together at most, the largest compiler 1.6 GiB.
    fit = 1 + (free - 3072) // 1024 if ui else 1 + (free - 1536) // 512
    return max(1, min(8, cores, cap, fit))


def lanes(free, cores, cap):
    # Three programs at a time with 4 jobs each: the compilers took 6.3 GiB together at most.
    return 3 if free - DESKTOP >= 8192 and cores >= 12 and cap >= 4 else 1


if __name__ == "__main__":
    if sys.argv[1:] not in (["ui"], ["core"], ["lanes"]):
        sys.exit("expected ui, core or lanes")
    try:
        memory = available()
    except (OSError, ValueError, IndexError, subprocess.SubprocessError):
        memory = 0
    ceiling = os.getenv("CARGO_BUILD_JOBS", "")
    cores = len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else os.cpu_count() or 1
    cap = int(ceiling) if ceiling.isdecimal() else 8
    kind = sys.argv[1]
    print(lanes(memory, cores, cap) if kind == "lanes" else jobs(memory, cores, kind == "ui", cap))
