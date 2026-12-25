"""All tests, side by side: builds them once, then runs them at the same time, those that take long each in a process of its own, the longest first. How long
they take is known from the last time (target/suite.json). Every process has a folder of its own for temporary files.

    python tools/suite.py [--only NAME,...] [--limit SECONDS] [words of cargo...]     NAME: unit, codecs, formats, inside, archives, versions, images, cli,
                                                                                      app, or a part of the name of a test

Builds with the profile `sizes`, which is there 8 seconds after a change in the engine; `quick`, with optimisation across crates, takes two minutes. It holds the
lock of tools/benchlock.py while the tests run, not while they are built. What fails is run once more by itself in the end, because a busy PC can make a test
fail that only waited for too long. Temporary files go to TEMP, which should lie on an ordinary disk, not in a pool.
"""
import concurrent.futures, json, os, re, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TIMES = os.path.join(ROOT, "target", "suite.json")
ONE_BY_ONE = ("archives", "formats", "versions", "images", "codecs", "cli")  # programs whose tests get a process each
AT_ONCE = 16
NAMES = {"furl_engine": "unit", "FurlApp": "app", "furl-app": "app"}
# with LLVM's linker, as `cargo sizes`
FAST = ["--profile", "sizes", *(["--config", "target.x86_64-pc-windows-msvc.linker='rust-lld'"] if os.name == "nt" else [])]


def build(extra):
    """The test programs by name, and the folder each has to run in."""
    p = subprocess.run(["cargo", "test", "--no-run", *FAST, "--message-format", "json-render-diagnostics", *extra],
                       cwd=ROOT, stdout=subprocess.PIPE, text=True, encoding="utf-8")
    if p.returncode:
        sys.exit(p.returncode)
    # what self-extracting archives begin with takes long to build and hardly ever changes; the test says so if it is not there
    sfx = os.path.join(ROOT, "target", "{}", "Furl.sfx")
    if os.path.exists(sfx.format("quick")) and not os.path.exists(sfx.format("sizes")):
        shutil.copyfile(sfx.format("quick"), sfx.format("sizes"))
    found = {}
    for line in p.stdout.splitlines():
        m = json.loads(line)
        if m.get("reason") == "compiler-artifact" and m.get("executable") and m["profile"]["test"]:
            name = NAMES.get(m["target"]["name"], m["target"]["name"])
            found[name] = (m["executable"], os.path.dirname(m["manifest_path"]))
    return found


def run_one(job):
    name, exe, folder, tests, temp = job
    os.makedirs(temp, exist_ok=True)
    start = time.perf_counter()
    p = subprocess.run([exe, *(["--exact", *tests] if tests else [])], cwd=folder, capture_output=True, text=True, encoding="utf-8",
                       errors="replace", env=dict(os.environ, TMP=temp, TEMP=temp))
    shutil.rmtree(temp, ignore_errors=True)
    passed = sum(int(n) for n in re.findall(r"(\d+) passed", p.stdout))
    failed = re.findall(r"^test (\S+) \.\.\. FAILED", p.stdout, re.M)
    return name, exe, folder, time.perf_counter() - start, p.returncode, passed, failed, p.stdout + p.stderr


def run_all(programs, only):
    temp = tempfile.mkdtemp(prefix="furl-suite-")
    known = {}
    if os.path.exists(TIMES):
        with open(TIMES, encoding="utf-8") as f:
            known = json.load(f)
    jobs = []
    for name, (exe, folder) in programs.items():
        listed = subprocess.run([exe, "--list"], cwd=folder, capture_output=True, text=True).stdout
        tests = [t[:-6] for t in listed.splitlines() if t.endswith(": test")]
        whole = not only or name in only
        if not whole:
            tests = [t for t in tests if any(o in t for o in only)]
        if tests:
            jobs += [(name, exe, folder, [t]) for t in tests] if name in ONE_BY_ONE else [(name, exe, folder, None if whole else tests)]
    key = lambda name, tests: name if tests is None or len(tests) > 1 else f"{name}: {tests[0]}"
    jobs.sort(key=lambda j: -known.get(key(j[0], j[3]), 10.0))
    jobs = [(*j, os.path.join(temp, str(i))) for i, j in enumerate(jobs)]
    start, bad, all_of = time.perf_counter(), [], {}
    with concurrent.futures.ThreadPoolExecutor(AT_ONCE) as pool:
        for job, (name, exe, folder, took, code, passed, failed, text) in zip(jobs, pool.map(run_one, jobs)):
            all_of.setdefault(name, []).append((took, passed, key(name, job[3])))
            if code:
                bad.append((name, exe, folder, failed, text))
                print(f"FAILED: {', '.join(failed) or key(name, job[3])}", flush=True)
            else:
                known[key(name, job[3])] = round(took, 1)
    count = sum(x[1] for list_ in all_of.values() for x in list_)
    for name, list_ in all_of.items():
        longest = max(list_)
        print(f"{name:10}{sum(x[1] for x in list_):4} passed" + (f", longest {longest[0]:5.1f} s: {longest[2]}" if len(list_) > 1 else f", {longest[0]:13.1f} s"))
    with open(TIMES, "w", encoding="utf-8") as f:
        json.dump(known, f, indent=1)
    really = 0
    for name, exe, folder, failed, text in bad:
        again = [run_one((name, exe, folder, [t], os.path.join(temp, "again"))) for t in failed]
        if failed and all(r[4] == 0 for r in again):
            print(f"{name}: {', '.join(failed)} went well alone")
            continue
        really += 1
        print(f"---- {name}\n{(again[0][-1] if again else text)[-6000:]}")
    shutil.rmtree(temp, ignore_errors=True)
    print(f"{count} passed, {time.perf_counter() - start:.0f} s" + (", FAILED" if really else ""))
    return 1 if really else 0


def main():
    if sys.argv[1:2] == ["--run"]:
        programs, only = json.loads(sys.argv[2])
        sys.exit(run_all(programs, only))
    only, limit, extra, rest = [], 900.0, [], sys.argv[1:]
    while rest:
        word = rest.pop(0)
        if word in ("-h", "--help"):
            sys.exit(__doc__)
        elif word == "--only":
            only = rest.pop(0).split(",")
        elif word == "--limit":
            limit = float(rest.pop(0))
        else:
            extra.append(word)
    programs = {n: x for n, x in build(extra).items()}
    sys.exit(benchlock.run_alone([sys.executable, os.path.abspath(__file__), "--run", json.dumps([programs, only])], limit, 24.0))


if __name__ == "__main__":
    main()
