"""The final measurement on a PC that others use, too: bench/compare.py for one set after the other, each as soon as the PC has little else to do. Says how busy it was.

    python bench/when_quiet.py UNTIL FURL.exe [SET...]        UNTIL: 18:30, after that it no longer waits; without sets: those of the chart and docs/BENCHMARKS.md

Numbers go to docs/benchmarks.json; python bench/chart.py makes the chart and the tables of them. Every set holds the lock of tools/benchlock.py for itself, so that others get
their turn in between.
"""
import ctypes, datetime, os, subprocess, sys, time
from ctypes import wintypes

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SETS = ["silesia.tar", "py", "packages", "x64", "media", "py.tar", "x64.tar", "media.tar", "bigfolder"]
LEAST = 20  # percent of all processors that others may need


def times():
    idle, kernel, user = wintypes.FILETIME(), wintypes.FILETIME(), wintypes.FILETIME()
    ctypes.windll.kernel32.GetSystemTimes(ctypes.byref(idle), ctypes.byref(kernel), ctypes.byref(user))
    number = lambda x: x.dwHighDateTime << 32 | x.dwLowDateTime
    return number(idle), number(kernel) + number(user)


def load(seconds):
    (i, t), _, (j, u) = times(), time.sleep(seconds), times()
    return 100 * (1 - (j - i) / max(1, u - t))


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    hour, minute = map(int, sys.argv[1].split(":"))
    until = datetime.datetime.now().replace(hour=hour, minute=minute, second=0)
    for name in sys.argv[3:] or SETS:
        seen = [load(4)]
        while (len(seen) < 8 or sum(seen[-8:]) / 8 > LEAST) and datetime.datetime.now() < until:
            seen.append(load(4))
        busy = sum(seen[-8:]) / len(seen[-8:])
        print(f"{datetime.datetime.now():%H:%M} {name}: others need {busy:.0f} %" + ("" if busy <= LEAST else ", NOT QUIET"), flush=True)
        large = name.startswith("bigfolder")
        subprocess.run([sys.executable, "tools/benchlock.py", "--limit", "5400" if large else "900", "--", sys.executable, "bench/compare.py", "-n", "2" if large else "9",
                        "--furl", os.path.abspath(sys.argv[2]), "--json", "docs/benchmarks.json", name], cwd=ROOT)


main()
