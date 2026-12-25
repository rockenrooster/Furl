"""Sizes of whole archives, of one build or of two that are compared, for all sets, and whether they are good. Three archives at a time, so times
mean nothing here.

    python tools/sizes.py NEW.exe [OLD.exe] [--sets NAME,...] [--levels 2,3] [--least PERCENT]

The large folders are left out unless they are named. --least: only sets that change by so much (0.01), and in the end how many got smaller or larger.
"""
import argparse, concurrent.futures, os, subprocess, sys, tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock, sets as data


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("new")
    a.add_argument("old", nargs="?")
    a.add_argument("--sets")
    a.add_argument("--levels", default="2,3")
    a.add_argument("--least", type=float, default=0.01)
    o = a.parse_args()
    benchlock.normal_io_priority()
    sets = data.load()
    names = data.chosen(o.sets, sets, lambda s: True)
    if not o.sets:
        names = [n for n in names if not n.startswith("bigfolder")]
    builds, damaged = [x for x in (o.old, o.new) if x], []

    def one(job):
        name, level, exe = job
        with tempfile.TemporaryDirectory(prefix="furl-sizes-") as work:
            archive = os.path.join(work, "a.furl")
            subprocess.run([os.path.abspath(exe), "a", f"-{level}", "-q", archive, data.path_of(name, sets)], check=True)
            if subprocess.run([os.path.abspath(exe), "t", "-q", archive]).returncode:
                damaged.append(f"{name} at -{level} by {exe}")
            return os.path.getsize(archive)

    jobs = [(n, level, exe) for level in o.levels.split(",") for n in names for exe in builds]
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        sizes = dict(zip(jobs, pool.map(one, jobs)))
    for level in o.levels.split(","):
        better = worse = 0
        for n in names:
            new, old = sizes[n, level, o.new], sizes[n, level, o.old or o.new]
            change = 100 * (new / old - 1)
            better += change < -o.least
            worse += change > o.least
            if not o.old or abs(change) >= o.least:
                print(f"-{level} {n:14}{sets[n]['role']:6}{new:>13,}" + (f"{new - old:>+12,}{change:>+9.3f} %" if o.old else ""))
        if o.old:
            print(f"-{level}: {better} smaller, {worse} larger, {len(names) - better - worse} the same (within {o.least} %)")
    if damaged:
        sys.exit("DAMAGED: " + ", ".join(damaged))


main()
