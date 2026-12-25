"""Exact sizes of what the codecs make of real data, seconds after a change to one of them. A recording has what the archiver hands to each
codec; `lab` (crates/furl-tests/src/bin/lab.rs) gives that to the codec once more.

    python tools/lab.py record [--sets NAME,...] [--levels 2,3]     makes the recordings, and checks that the replay gives the sizes in the archives
    python tools/lab.py sizes [--tests runs,lz3,...] [--sets ...] [--levels ...] [--against NAME] [--save NAME] [--all]
                              builds lab as it is now and shows by how much every set changes, against the archives or against sizes that
                              have been saved. --all: every line, not only those that change by 0.01 % and more
    python tools/lab.py keep NAME     builds lab for timing and keeps it under that name for tools/pairs.py

A recording is good until something changes that comes before the codec: words, filters, the choice between ways, how data is cut. What is not
replayed (index, words, operands of programs) stays out of the numbers. Recordings lie in FURL_LAB, sets in FURL_DATA (tools/sets.py).
"""
import argparse, concurrent.futures, json, os, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock, sets as data

LAB = data.LAB


def cargo(*args):
    p = subprocess.run(["cargo", *args, "--message-format", "short"], cwd=data.ROOT, stderr=subprocess.PIPE, text=True, encoding="utf-8")
    if p.returncode:
        sys.exit(p.stderr[-4000:])


def lab_sizes(folders, tests):
    """{(folder, test): (blocks, bytes, size, size that the archiver got, blocks that differ, cycles)}"""
    exe = os.path.join(data.ROOT, "target", "sizes", "lab.exe")
    command = [exe, "sizes", *folders, *(["--tests", tests] if tests else [])]
    p = subprocess.run(command, capture_output=True, text=True, creationflags=subprocess.BELOW_NORMAL_PRIORITY_CLASS)
    if p.returncode:
        sys.exit(p.stderr)
    rows = [line.split("\t") for line in p.stdout.splitlines()]
    return {(r[0], r[1]): tuple(map(int, r[2:])) for r in rows}


def record(o, sets):
    cargo("sizes", "-p", "furl-cli", "--features", "capture")
    cargo("sizes", "-p", "furl-tests", "--bin", "lab")
    furl = os.path.join(data.ROOT, "target", "sizes", "furl.exe")
    names = data.chosen(o.sets, sets, lambda s: s.get("lab"))
    os.makedirs(LAB, exist_ok=True)
    known = os.path.join(LAB, "archives.json")
    archives = json.load(open(known)) if os.path.exists(known) else {}

    def one(job):
        name, level = job
        to = os.path.join(LAB, f"{name}-{level}")
        shutil.rmtree(to, ignore_errors=True)
        os.makedirs(to)
        with tempfile.TemporaryDirectory(prefix="furl-lab-") as work:
            archive = os.path.join(work, "a.furl")
            subprocess.run([furl, "a", f"-{level}", "-q", archive, data.path_of(name, sets)], check=True, env=dict(os.environ, FURL_CAPTURE=to))
            return f"{name}-{level}", os.path.getsize(archive)

    jobs = [(n, level) for n in names for level in o.levels.split(",")]
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        for folder, size in pool.map(one, jobs):
            archives[folder] = size
    with open(known, "w") as f:
        json.dump(archives, f, indent=1)
    folders = [os.path.join(LAB, f"{n}-{level}") for n, level in jobs]
    rows = lab_sizes(folders, "")
    total = sum(os.path.getsize(os.path.join(f, x)) for f in folders for x in os.listdir(f))
    wrong = {k: r for k, r in rows.items() if r[4]}
    replayed = sum(r[2] for (_, test), r in rows.items() if not test.startswith("runs"))
    print(f"{len(jobs)} archives, {sum(archives[os.path.basename(f)] for f in folders):,} bytes, of which {replayed:,} are replayed; "
          f"{sum(r[0] for r in rows.values()):,} blocks, {total / 1e9:.1f} GB recorded")
    for (folder, test), r in wrong.items():
        print(f"{folder} {test}: {r[4]} of {r[0]} blocks have another size than in the archive")
    print("every block has the size that it has in the archive" if not wrong else "THE REPLAY IS WRONG")
    return 1 if wrong else 0


def percent(new, old):
    return 100 * (new - old) / old if old else 0.0


def compare(o, sets):
    start = time.perf_counter()
    cargo("sizes", "-p", "furl-tests", "--bin", "lab")
    built = time.perf_counter() - start
    archives = json.load(open(os.path.join(LAB, "archives.json")))
    names = data.chosen(o.sets, sets, lambda s: s.get("lab"))
    folders = [f"{n}-{level}" for n in names for level in o.levels.split(",") if f"{n}-{level}" in archives]
    rows = lab_sizes([os.path.join(LAB, f) for f in folders], o.tests)
    results = os.path.join(LAB, "results")
    before = {k: r[3] for k, r in rows.items()}
    if o.against:
        with open(os.path.join(results, o.against + ".json")) as f:
            before = {tuple(k.split("|")): v for k, v in json.load(f).items()}
    if o.save:
        os.makedirs(results, exist_ok=True)
        with open(os.path.join(results, o.save + ".json"), "w") as f:
            json.dump({"|".join(k): r[2] for k, r in rows.items()}, f, indent=1)
    role = lambda folder: sets[folder[:-2]]["role"]
    for test in sorted({t for _, t in rows}):
        mine = {f: (r[2], before.get((f, t), r[2])) for (f, t), r in rows.items() if t == test}
        line = []
        for which in ("tune", "check"):
            these = [(new, old) for f, (new, old) in mine.items() if role(f) == which]
            if not these:
                continue
            new, old = (sum(x[i] for x in these) for i in (0, 1))
            better, worse = sum(n < b for n, b in these), sum(n > b for n, b in these)
            line.append(f"{which} {new:,} ({new - old:+,}, {percent(new, old):+.3f} %; {better} better, {worse} worse)")
        print(f"{test:14}" + "   ".join(line))
        for f, (new, old) in sorted(mine.items(), key=lambda x: percent(*x[1])):
            if o.all or abs(percent(new, old)) >= 0.01:
                print(f"    {f:24}{role(f):6}{new:>13,} {new - old:>+10,} {percent(new, old):>+8.3f} %   of the archive {100 * (new - old) / archives[f]:+.3f} %")
    print(f"built in {built:.1f} s, all {time.perf_counter() - start:.1f} s")
    return 0


def keep(name):
    cargo("build", "-q", "--profile", "quick", "-p", "furl-tests", "--bin", "lab")
    to = os.path.join(LAB, "builds", name + ".exe")
    os.makedirs(os.path.dirname(to), exist_ok=True)
    shutil.copyfile(os.path.join(data.ROOT, "target", "quick", "lab.exe"), to)
    print(to)
    return 0


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("what", choices=["record", "sizes", "keep"])
    a.add_argument("name", nargs="?")
    a.add_argument("--sets")
    a.add_argument("--levels", default="2,3")
    a.add_argument("--tests", default="")
    a.add_argument("--against")
    a.add_argument("--save")
    a.add_argument("--all", action="store_true")
    o = a.parse_args()
    benchlock.normal_io_priority()
    if o.what == "keep":
        sys.exit(keep(o.name or a.error("keep needs a name")))
    sys.exit((record if o.what == "record" else compare)(o, data.load()))


if __name__ == "__main__":
    main()
