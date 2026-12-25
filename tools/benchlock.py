"""Runs a command while holding a machine-wide lock, a little above normal priority, with a time and a memory limit.

Whoever starts this may be running in the background, with the lowest priority for the disk and for memory, and programs
inherit that. Such a program may wait minutes for a busy disk. So the command gets normal priority there as well.

Several people and agents benchmark on this PC. Wrap every timing run in this so runs never overlap:
    python tools/benchlock.py [--limit SECONDS] [--memory GB] -- target/release/bench.exe corpus.bin
Keep each locked run short. After the limit (90 seconds unless given) the command and everything it started is ended. The
priority is only slightly raised; never use the high or realtime class for something that keeps all processors busy, or
nothing else on the machine will respond.
"""
import ctypes, os, subprocess, sys
from ctypes import wintypes

ABOVE_NORMAL = 0x8000

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.CreateMutexW.restype = k32.CreateJobObjectW.restype = wintypes.HANDLE
k32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
k32.ReleaseMutex.argtypes = [wintypes.HANDLE]
k32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
k32.TerminateJobObject.argtypes = [wintypes.HANDLE, wintypes.UINT]
k32.SetInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]


class BasicLimits(ctypes.Structure):
    _fields_ = [("process_time", ctypes.c_int64), ("job_time", ctypes.c_int64), ("flags", wintypes.DWORD),
                ("min_ws", ctypes.c_size_t), ("max_ws", ctypes.c_size_t), ("processes", wintypes.DWORD),
                ("affinity", ctypes.c_size_t), ("priority", wintypes.DWORD), ("scheduling", wintypes.DWORD)]


class ExtendedLimits(ctypes.Structure):
    _fields_ = [("basic", BasicLimits), ("io", ctypes.c_uint64 * 6), ("process_memory", ctypes.c_size_t),
                ("job_memory", ctypes.c_size_t), ("peak_process", ctypes.c_size_t), ("peak_job", ctypes.c_size_t)]


def limited_job(memory_gb):
    """A job that ends with this script, whatever happens to it, and that cannot use up the memory of the machine."""
    job = k32.CreateJobObjectW(None, None)
    limits = ExtendedLimits()
    limits.basic.flags = 0x2000 | 0x200  # kill on close, limit for the memory of all processes together
    limits.job_memory = int(memory_gb * 2**30)
    if not k32.SetInformationJobObject(job, 9, ctypes.byref(limits), ctypes.sizeof(limits)):
        raise ctypes.WinError(ctypes.get_last_error())
    return job


def normal_io_priority():
    """For this process and everything it starts from now on."""
    ntdll = ctypes.WinDLL("ntdll")
    ntdll.NtSetInformationProcess.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.ULONG]
    k32.GetCurrentProcess.restype = wintypes.HANDLE
    for what, value in ((33, 2), (39, 5)):  # ProcessIoPriority, ProcessPagePriority
        number = wintypes.ULONG(value)
        ntdll.NtSetInformationProcess(k32.GetCurrentProcess(), what, ctypes.byref(number), 4)


def run(cmd, limit, memory_gb):
    job = limited_job(memory_gb)
    p = subprocess.Popen(cmd, creationflags=ABOVE_NORMAL)
    k32.AssignProcessToJobObject(job, int(p._handle))
    try:
        return p.wait(limit)
    except subprocess.TimeoutExpired:
        k32.TerminateJobObject(job, 1)
        print(f"benchlock: ended after {limit} seconds: {' '.join(cmd)[:200]}", file=sys.stderr)
        return 124


def run_alone(cmd, limit, memory_gb):
    if os.path.exists(cmd[0]):
        cmd[0] = os.path.abspath(cmd[0])  # Windows may be told not to search the current folder
    mutex = k32.CreateMutexW(None, False, "Local\\FurlBenchLock")
    k32.WaitForSingleObject(mutex, 0xFFFFFFFF)
    normal_io_priority()
    try:
        return run(cmd, limit, memory_gb)
    finally:
        k32.ReleaseMutex(mutex)


def main():
    cmd, limit, memory_gb = sys.argv[1:], 90.0, 24.0
    while cmd and cmd[0] != "--" and cmd[0] in ("--limit", "--memory"):
        if cmd[0] == "--limit":
            limit = float(cmd[1])
        else:
            memory_gb = float(cmd[1])
        cmd = cmd[2:]
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        raise SystemExit(__doc__)
    if not os.path.exists(cmd[0]) and any(c in cmd[0] for c in "/\\."):
        raise SystemExit(f"benchlock: {cmd[0]} not found")
    raise SystemExit(run_alone(cmd, limit, memory_gb))


if __name__ == "__main__":
    main()
