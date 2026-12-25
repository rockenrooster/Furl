"""The fuzzer with all of its stages side by side, each in a folder of its own: hostile archives, codecs, whole archives, versions, images of drives, other
formats.

    python tools/fuzz.py [--seconds N] [--seed N] [--only attacks,codecs,archives,versions,images,formats] [--guard]

Every stage but `attacks`, which takes as long as it takes, runs for so many seconds (40). It holds the lock of tools/benchlock.py meanwhile. For long
runs, and to repeat a single case, there is `cargo fuzz`; a failure prints the command for that. --guard: every block of memory ends at a page that
nobody may touch and is gone when it is given back. That finds whoever reads or writes in the wrong place, and takes longer.
"""
import concurrent.futures, json, os, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock, suite

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def stage(name, seconds, seed, more, temp):
    start = time.perf_counter()
    folder = os.path.join(temp, name)
    os.makedirs(folder)
    command = [os.path.join(ROOT, "target", "sizes", "fuzz.exe" if os.name == "nt" else "fuzz"), "--quick", "--seconds", seconds, "--seed", seed, "--only", name, *more]
    p = subprocess.run(command, capture_output=True, text=True, encoding="utf-8", errors="replace", env=dict(os.environ, TMP=folder, TEMP=folder))
    return name, p.returncode, p.stdout + p.stderr, time.perf_counter() - start


def main():
    if sys.argv[1:2] == ["--run"]:
        names, seconds, seed, more = json.loads(sys.argv[2])
        temp, bad = tempfile.mkdtemp(prefix="furl-fuzz-"), 0
        with concurrent.futures.ThreadPoolExecutor(len(names)) as pool:
            for name, code, text, took in pool.map(lambda n: stage(n, seconds, seed, more, temp), names):
                lines = text.strip().splitlines()
                print(f"{name:10}{took:6.1f} s  {lines[-1] if lines else 'nothing'}", flush=True)
                if code:
                    bad += 1
                    print("\n".join(l[:1500] for l in lines if "FAILED" in l or l.startswith("    fuzz") or "panicked" in l)[:6000] or text[-3000:])
        shutil.rmtree(temp, ignore_errors=True)
        sys.exit(bad != 0)
    names, seconds, seed, more, rest = "attacks,codecs,archives,versions,images,formats", "40", "1", [], sys.argv[1:]
    while rest:
        word = rest.pop(0)
        if word == "--guard":
            more = [word]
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
    p = subprocess.run(["cargo", "build", "-q", "-p", "furl-tests", "--features", "fuzz", *suite.FAST, "--bin", "fuzz", "--message-format", "short"], cwd=ROOT)
    if p.returncode:
        sys.exit(p.returncode)
    plan = json.dumps([names.split(","), seconds, seed, more])
    sys.exit(benchlock.run_alone([sys.executable, os.path.abspath(__file__), "--run", plan], float(seconds) + 300, 40.0))


main()
