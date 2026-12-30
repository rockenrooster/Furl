"""The app's self-test, its parts side by side: 40 seconds instead of more than two minutes, and exactly the same checks.

    python tools/app-test.py [--no-avx2] [NAME...]

--no-avx2: as on a processor without AVX2, where the app has its library FurlNoAVX2.dll do everything.
Builds the app with its fake engine first (profile `quick`). The parts, or those given by name, get a process each; what the app itself lists is
what is run, so none can be forgotten. Those that look for other windows of Furl come last, one by one. What fails is run once more by itself,
because a busy PC can make a test fail that only waited for too long. Says only what is wrong. Nothing of it can be seen on the screen. It
holds the lock of tools/benchlock.py while the tests run.
"""
import concurrent.futures, os, re, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock, no_avx2, suite

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FOLDER = os.path.join(ROOT, "crates", "furl-app")
BUILT = os.path.join(ROOT, "target", "quick", "FurlApp.exe")
LIBRARY = os.path.join(ROOT, "target", "no-avx2", "quick", "FurlNoAVX2.dll")
ALONE = ("two-windows", "desktop")
LONG = ("idling", "pausing", "closing", "extracting", "changing", "accessibility", "labels", "small-window")  # first, so that nothing waits for them
AT_ONCE = 8


def run(exe, temp, name):
    own = os.path.join(temp, name)
    os.makedirs(own, exist_ok=True)
    p = subprocess.run([exe, "--selftest", "--only", name], cwd=FOLDER, capture_output=True, text=True, encoding="utf-8", errors="replace",
                       env=dict(os.environ, TMP=own, TEMP=own))
    found = re.search(r"(\d+) passed, (\d+) failed", p.stdout)
    passed, failed = map(int, found.groups()) if found else (0, 0)
    good = p.returncode == 0 and passed > 0 and failed == 0
    return name, good, passed, "" if good else p.stdout + p.stderr


def run_all(only, by_library=False):
    temp = tempfile.mkdtemp(prefix="furl-app-test-")
    try:
        exe = shutil.copy(BUILT, temp)  # so that the next build can write
        if by_library:
            no_avx2.pretend(BUILT, exe)
            shutil.copy(LIBRARY, temp)
        p = subprocess.run([exe, "--selftest", "--names"], cwd=FOLDER, capture_output=True, text=True, encoding="utf-8")
        if p.returncode:
            print(f"the app does not say which parts it has (exit code {p.returncode}): {(p.stdout + p.stderr)[-2000:]}")
            return 2
        listed = p.stdout.split()
        names = only or listed
        if not listed or not set(names) <= set(listed):
            print("these are the parts:", ", ".join(listed))
            return 2
        start = time.perf_counter()
        together = sorted((n for n in names if n not in ALONE), key=lambda n: LONG.index(n) if n in LONG else len(LONG))
        with concurrent.futures.ThreadPoolExecutor(AT_ONCE) as pool:
            done = list(pool.map(lambda n: run(exe, temp, n), together))
        done += [run(exe, temp, n) for n in names if n in ALONE]
        again = [run(exe, temp, n) for n, good, _, _ in done if not good]
        bad = [x for x in again if not x[1]]
        for name, _, _, text in bad:
            print(f"--- {name}\n" + "\n".join(line for line in text.splitlines() if not line.startswith("  ok")))
        said = {name: text for name, _, _, text in done}
        for name in (x[0] for x in again if x[1]):  # what it said the first time is all there is to go by when somebody looks for the reason
            print(f"--- {name}, the first time\n" + "\n".join(line for line in said[name].splitlines() if not line.startswith("  ok")))
        if len(bad) < len(again):
            print("went well alone:", ", ".join(x[0] for x in again if x[1]))
        good = sum(x[2] for x in done if x[1]) + sum(x[2] for x in again if x[1])
        twice = "".join(f", {x[0]} only at the second try" for x in again if x[1])
        print(f"{len(names) - len(bad)} of {len(names)} parts, {good} checks passed{twice}, {time.perf_counter() - start:.0f} s" + (", FAILED" if bad else ""))
        return 1 if bad else 0
    finally:
        shutil.rmtree(temp, ignore_errors=True)


def main():
    sys.stdout.reconfigure(errors="replace")  # what fails may have a name that the console cannot show
    by_library = "--no-avx2" in sys.argv
    if by_library:
        sys.argv.remove("--no-avx2")
    if sys.argv[1:2] == ["--run"]:
        sys.exit(run_all(sys.argv[2:], by_library))
    if {"-h", "--help"} & set(sys.argv):
        sys.exit(__doc__)
    build = ["cargo", "build", "-q", "--message-format", "short", "--profile", "quick", "-p", "furl-app", "--features", "mock"]
    library = [*build[:-4], *suite.NO_AVX2, "-p", "furl-no-avx2", "--features", "furl-app/mock"]
    for command in [build, library] if by_library else [build]:
        if subprocess.run(command, cwd=ROOT).returncode:
            sys.exit(1)
    more = ["--no-avx2"] if by_library else []
    sys.exit(benchlock.run_alone([sys.executable, os.path.abspath(__file__), "--run", *more, *sys.argv[1:]], 900.0, 24.0, False))


if __name__ == "__main__":
    main()
