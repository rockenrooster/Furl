"""Whether two builds of furl.exe make the same archives. Only the time of creation may differ, which lies in the packed index: so all payloads have
to be the same byte for byte, and what `furl l` says of both archives.

    python tools/same.py A.exe B.exe [--sets NAME,...] [--levels 1,2,3] [--env NAME=VALUE]     --env: for B alone
"""
import argparse, concurrent.futures, os, struct, subprocess, sys, tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock, sets as data


def payload(path):
    with open(path, "rb") as f:
        head = f.read(64)
        return f.read(struct.unpack_from("<Q", head, 16)[0] - 64)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("a")
    a.add_argument("b")
    a.add_argument("--sets")
    a.add_argument("--levels", default="1,2,3")
    a.add_argument("--env", action="append", default=[])
    o = a.parse_args()
    benchlock.normal_io_priority()
    sets = data.load()
    more = dict(e.split("=", 1) for e in o.env)

    def one(job):
        name, level = job
        with tempfile.TemporaryDirectory(prefix="furl-same-") as work:
            made = []
            for i, exe in enumerate((o.a, o.b)):
                archive = os.path.join(work, f"{i}", "x.furl")
                os.makedirs(os.path.dirname(archive))
                env = dict(os.environ, **(more if i else {}))
                subprocess.run([os.path.abspath(exe), "a", f"-{level}", "-q", archive, data.path_of(name, sets)], check=True, env=env)
                listed = subprocess.run([os.path.abspath(o.a), "l", archive], capture_output=True, check=True).stdout.splitlines()
                made.append((payload(archive), listed[:-1], os.path.getsize(archive)))  # the last line has the size of all, with the index
            return name, level, made[0][:2] == made[1][:2], made[0][2], made[1][2]

    jobs = [(n, level) for n in data.chosen(o.sets, sets, lambda s: s.get("lab")) for level in o.levels.split(",")]
    bad = 0
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        for name, level, same, first, second in pool.map(one, jobs):
            if not same:
                bad += 1
                print(f"{name} at -{level}: DIFFERENT, {first:,} and {second:,} bytes")
    print(f"{len(jobs) - bad} of {len(jobs)} archives are the same")
    sys.exit(bad != 0)


main()
