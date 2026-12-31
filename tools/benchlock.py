"""Runs a command while holding a machine-wide lock, a little above normal priority, with a time and a memory limit.

Whoever starts this may be running in the background, with the lowest priority for the disk and for memory, and programs
inherit that. Such a program may wait minutes for a busy disk. So the command gets normal priority there as well.

Several people and agents benchmark on this PC. Wrap every timing run in this so runs never overlap:
    python tools/benchlock.py [--limit SECONDS] [--memory GB] -- target/release/bench.exe corpus.bin
Keep each locked run short. After the limit (90 seconds unless given) the command and everything it started is ended. The
priority is only slightly raised; never use the high or realtime class for something that keeps all processors busy, or
nothing else on the machine will respond.

Tests that may only use one half of the processors do not wait for those on the other half. Whatever measures times always
waits for everybody, and everybody waits for that. --tests says that a command is about no times. What is started below a
command that holds the lock does not wait for it once more: suite.py, app-test.py and others take it themselves.

On Linux there is one lock for all, and the limit for the time. Nobody measures anything there.
"""
import ctypes, os, subprocess, sys, tempfile
from ctypes import wintypes

ABOVE_NORMAL, BELOW_NORMAL = 0x8000, 0x4000
HELD = "FURL_BENCHLOCK"  # tells the commands which locks somebody above them holds

if os.name == "nt":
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


def run(cmd, limit, memory_gb, measures):
    job = limited_job(memory_gb)
    p = subprocess.Popen(cmd, creationflags=ABOVE_NORMAL if measures else BELOW_NORMAL)
    k32.AssignProcessToJobObject(job, int(p._handle))
    try:
        return p.wait(limit)
    except subprocess.TimeoutExpired:
        k32.TerminateJobObject(job, 1)
        print(f"benchlock: ended after {limit} seconds: {' '.join(cmd)[:200]}", file=sys.stderr)
        return 124


def locks(measures):
    """One for each half of the processors, always in the same order."""
    ours, all_of_them = ctypes.c_size_t(), ctypes.c_size_t()
    k32.GetProcessAffinityMask(ctypes.c_void_p(-1), ctypes.byref(ours), ctypes.byref(all_of_them))
    lower = (1 << all_of_them.value.bit_length() // 2) - 1
    return [name for name, half in (("Local\\FurlBenchLock", ~lower), ("Local\\FurlBenchLock.lower", lower)) if measures or ours.value & half]


def run_alone(cmd, limit, memory_gb, measures=True):
    """`measures`: it is about times. Everything else, such as tests, lets those go first who work on this PC."""
    if os.name != "nt":
        return run_alone_on_linux(cmd, limit)
    if os.path.exists(cmd[0]):
        cmd[0] = os.path.abspath(cmd[0])  # Windows may be told not to search the current folder
    before = os.environ.get(HELD, "")
    above = [name for name in before.split(",") if name]
    names = [name for name in locks(measures) if name not in above]
    if above and names:
        # to wait for the other half while holding one could mean that two wait for each other for ever
        raise SystemExit("benchlock: this needs all processors, but was started below something that holds the lock for one half of them")
    held = [k32.CreateMutexW(None, False, name) for name in names]
    for mutex in held:
        k32.WaitForSingleObject(mutex, 0xFFFFFFFF)
    normal_io_priority()
    os.environ[HELD] = ",".join(above + names)
    try:
        return run(cmd, limit, memory_gb, measures)
    finally:
        os.environ[HELD] = before
        for mutex in held:
            k32.ReleaseMutex(mutex)


def run_alone_on_linux(cmd, limit):
    """One lock for all, and only the limit for the time: nobody measures anything there."""
    import fcntl, signal
    with open(os.path.join(tempfile.gettempdir(), "furl-bench.lock"), "w") as lock:
        if not os.environ.get(HELD):
            fcntl.flock(lock, fcntl.LOCK_EX)
        p = subprocess.Popen(cmd, env=dict(os.environ, **{HELD: "all"}), start_new_session=True)
        try:
            return p.wait(limit)
        except subprocess.TimeoutExpired:
            os.killpg(p.pid, signal.SIGKILL)
            print(f"benchlock: ended after {limit} seconds: {' '.join(cmd)[:200]}", file=sys.stderr)
            return 124


def main():
    cmd, limit, memory_gb, measures = sys.argv[1:], 90.0, 24.0, True
    while cmd and cmd[0] in ("--limit", "--memory", "--tests"):
        if cmd[0] == "--tests":
            measures, cmd = False, cmd[1:]
            continue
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
    raise SystemExit(run_alone(cmd, limit, memory_gb, measures))


if __name__ == "__main__":
    main()
