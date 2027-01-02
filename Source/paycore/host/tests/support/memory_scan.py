"""Look for byte strings in the memory of a process (Windows and Linux).

Arguments: the process id. Standard input: one needle per line, `name hex`.
Output: one line per needle, `name count`. Nothing that is read is printed.
"""
import ctypes
import sys

if sys.platform == "win32":
    from ctypes import wintypes


def regions_of_windows(pid):
    class Region(ctypes.Structure):
        _fields_ = [
            ("base", ctypes.c_void_p), ("allocation", ctypes.c_void_p), ("allocation_protect", wintypes.DWORD),
            ("partition", wintypes.WORD), ("size", ctypes.c_size_t), ("state", wintypes.DWORD),
            ("protect", wintypes.DWORD), ("type", wintypes.DWORD),
        ]

    committed, guard, no_access = 0x1000, 0x100, 0x01
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.VirtualQueryEx.argtypes = [wintypes.HANDLE, ctypes.c_void_p, ctypes.POINTER(Region), ctypes.c_size_t]
    kernel.VirtualQueryEx.restype = ctypes.c_size_t
    kernel.ReadProcessMemory.argtypes = [
        wintypes.HANDLE, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
    process = kernel.OpenProcess(0x0400 | 0x0010, False, pid)
    if not process:
        return
    address, region = 0, Region()
    while kernel.VirtualQueryEx(process, address, ctypes.byref(region), ctypes.sizeof(region)):
        start = region.base or 0
        if region.state == committed and not region.protect & (guard | no_access):
            data, got = ctypes.create_string_buffer(region.size), ctypes.c_size_t()
            if kernel.ReadProcessMemory(process, start, data, region.size, ctypes.byref(got)):
                yield start, f"in {region.allocation or 0:#x}", data.raw
        address = start + region.size


def regions_of_linux(pid):
    with open(f"/proc/{pid}/maps", encoding="ascii", errors="replace") as maps, open(f"/proc/{pid}/mem", "rb", 0) as memory:
        for line in maps:
            span, rights, *rest = line.split()
            if not rights.startswith("r"):
                continue
            start, end = (int(part, 16) for part in span.split("-"))
            try:
                memory.seek(start)
                yield start, rest[3] if len(rest) > 3 else "anonymous", memory.read(end - start)
            except (OSError, ValueError, OverflowError):
                continue  # pages of the kernel


def main() -> int:
    needles = [line.split() for line in sys.stdin if line.strip()]
    needles = [(name, bytes.fromhex(text)) for name, text in needles]
    found, total = {name: 0 for name, _ in needles}, 0
    regions = regions_of_windows if sys.platform == "win32" else regions_of_linux
    for start, where, raw in regions(int(sys.argv[1])):
        total += len(raw)
        for name, needle in needles:
            at = raw.find(needle)
            while at >= 0:
                found[name] += 1
                # where it lies, for whoever looks for the cause: an address is no secret
                print(f"{name} at {start + at:#x} {where}, +{at:#x} of {len(raw):#x}", file=sys.stderr)
                at = raw.find(needle, at + 1)
    if not total:
        print("nothing was read", file=sys.stderr)
        return 2
    for name, count in found.items():
        print(name, count)
    return 0


if __name__ == "__main__":
    sys.exit(main())
