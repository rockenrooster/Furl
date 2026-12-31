"""The fuzzer with all of its stages side by side, each in a folder of its own: hostile archives, codecs, whole archives, what is left of damaged ones, folders that
nobody spoils, versions, a backup server and whoever has taken over a PC, images of drives, other formats.

    python tools/fuzz.py [--seconds N] [--seed N] [--only attacks,codecs,archives,leftovers,folders,versions,server,images,formats] [--guard] [--no-avx2]

Every stage but `attacks`, which takes as long as it takes, runs for so many seconds (40). It holds the lock of tools/benchlock.py meanwhile. For long
runs, and to repeat a single case, there is `cargo fuzz`; a failure prints the command for that. --guard: every block of memory ends at a page that
nobody may touch and is gone when it is given back. That finds whoever reads or writes in the wrong place, and takes longer. --no-avx2: with the build for processors that have none.
"""
import concurrent.futures, json, os, re, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock, suite

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def stage(name, seconds, seed, more, temp):
    more = list(more)
    built = os.path.join(ROOT, *(["target", "no-avx2"] if "--no-avx2" in more else ["target"]), "sizes", "fuzz.exe" if os.name == "nt" else "fuzz")
    if "--no-avx2" in more:
        more.remove("--no-avx2")
    start = time.perf_counter()
    folder = os.path.join(temp, name)
    os.makedirs(folder)
    command = [built, "--quick", "--seconds", seconds, "--seed", seed, "--only", name, *more]
    p = subprocess.run(command, capture_output=True, text=True, encoding="utf-8", errors="replace", env=dict(os.environ, TMP=folder, TEMP=folder))
    return name, p.returncode, p.stdout + p.stderr, time.perf_counter() - start


def run_all(names, seconds, seed, more):
    temp, bad = tempfile.mkdtemp(prefix="furl-fuzz-"), 0
    with concurrent.futures.ThreadPoolExecutor(len(names)) as pool:
        for name, code, text, took in pool.map(lambda n: stage(n, seconds, seed, more, temp), names):
            lines = text.strip().splitlines()
            last = lines[-1] if lines else "nothing"
            print(f"{name:10}{took:6.1f} s  {last}", flush=True)
            if code:
                bad += 1
                print("\n".join(l[:1500] for l in lines if "FAILED" in l or l.startswith("    fuzz") or "panicked" in l)[:6000] or text[-3000:])
            elif not re.match(r"all [1-9]\d* checks passed", last):  # a stage that it does not know, or one that has ended somewhere
                bad += 1
                print(f"---- {name}: FAILED, it has not checked anything or not come to its end")
    shutil.rmtree(temp, ignore_errors=True)
    return int(bad != 0)


def main():
    if sys.argv[1:2] == ["--run"]:
        sys.exit(run_all(*json.loads(sys.argv[2])))
    names, seconds, seed, more, rest = "attacks,codecs,archives,leftovers,folders,versions,server,images,formats", "40", "1", [], sys.argv[1:]
    while rest:
        word = rest.pop(0)
        if word in ("--guard", "--no-avx2"):
            more.append(word)
            continue
        if word not in ("--seconds", "--seed", "--only") or not rest:
            sys.exit(__doc__)
        value = rest.pop(0)
        if word == "--seconds":
            seconds = value
        elif word == "--seed":
            seed = value
        else:
            names = value
    p = subprocess.run(["cargo", "build", "-q", "-p", "furl-tests", "--features", "fuzz", *suite.FAST, *(suite.NO_AVX2 if "--no-avx2" in more else []), "--bin", "fuzz", "--message-format", "short"], cwd=ROOT)
    if p.returncode:
        sys.exit(p.returncode)
    plan = json.dumps([names.split(","), seconds, seed, more])
    sys.exit(benchlock.run_alone([sys.executable, os.path.abspath(__file__), "--run", plan], float(seconds) + 300, 40.0, False))


if __name__ == "__main__":
    main()
