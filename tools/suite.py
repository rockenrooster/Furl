"""All tests, side by side: builds them once, then runs them at the same time, those that take long each in a process of its own, the longest first. How long
they take is known from the last time (target/suite.json). Every process has a folder of its own for temporary files.

    python tools/suite.py [--only NAME,...] [--seeds FROM-TO] [--limit SECONDS] [words of cargo...]

NAME: unit, codecs, formats, windows10, inside, archives, versions, elsewhere, server, served, images, restore, cli, app, menu, or a part of the name of a test. --seeds 2-41: all that with other contents, once for
each of these numbers. The usual contents are always the same, so they never find what one folder in thirty has. What fails says with which number, and
FURL_SEED=number shows it again, with the same build: a part of the contents comes from the test program itself.

Builds with the profile `sizes`, which is there 8 seconds after a change in the engine; `quick`, with optimisation across crates, takes two minutes. It holds the
lock of tools/benchlock.py while the tests run, not while they are built. With 16 processors or more, every program gets half of them, in turns: if all of them use all of
them, a third of the time goes into the system, where they wait for each other (105 instead of 86 seconds). How many threads a job has if a test says so does not change. What fails is run once more by itself in the end, because a busy PC can make a test
fail that only waited for too long. That helps to find the reason, but on GitHub all of it counts as failed then, because nobody reads there what a good run has to say. A program that ends before all of its tests have come to an end is wrong, whatever a second try says. Temporary files go to TEMP, which should lie on an ordinary disk, not in a pool.
"""
import concurrent.futures, ctypes, itertools, json, os, platform, re, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TIMES = os.path.join(ROOT, "target", "suite.json")
ONE_BY_ONE = ("archives", "formats", "windows10", "versions", "elsewhere", "server", "served", "images", "restore", "codecs", "cli")  # programs whose tests get a process each
AT_ONCE = 16  # and no more than there are processors: some tests need two or three gigabytes, and the PCs of GitHub have 4 processors and 16 GB
# What takes long everywhere, for the first time on a PC: if one of these came last, everybody would wait for it.
LONG = ("ultra", "highest", "big_files", "any_number_of_threads", "without_mappings", "whatever_block", "pausing", "long_streams", "bad_sectors", "graphics_card", "released_archives")
ON_GITHUB = "GITHUB_ACTIONS" in os.environ
NAMES = {"furl_engine": "unit", "furl_app": "app", "furl_cli": "furl", "FurlMenu": "menu"}
# with LLVM's linker, as `cargo sizes`
FAST = ["--profile", "sizes", *(["--config", "target.x86_64-pc-windows-msvc.linker='rust-lld'"] if os.name == "nt" else [])]
# The build for processors without AVX2. It has a folder for itself, or everything would be built anew whenever somebody turns to the other one.
NO_AVX2 = ["--config", ".cargo/no-avx2.toml", "--target-dir", "target/no-avx2"]


def build_no_avx2():
    """What the usual program hands over to on a processor without AVX2, beside it: a test of the tool tries that. For ARM64 there is only one build."""
    if platform.machine().lower() not in ("amd64", "x86_64"):
        return
    made, name, package = ("FurlNoAVX2.dll", "FurlNoAVX2.dll", "furl-no-avx2") if os.name == "nt" else ("furl", "furl-no-avx2", "furl-cli")
    p = subprocess.run(["cargo", "build", "-q", *FAST, *NO_AVX2, "-p", package, "--message-format", "short"], cwd=ROOT)
    if p.returncode:
        sys.exit(p.returncode)
    os.makedirs(os.path.join(ROOT, "target", "sizes"), exist_ok=True)
    shutil.copy2(os.path.join(ROOT, "target", "no-avx2", "sizes", made), os.path.join(ROOT, "target", "sizes", name))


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
    if NO_AVX2[-1] in extra and os.path.exists(sfx.format("sizes")):
        shutil.copyfile(sfx.format("sizes"), sfx.format("no-avx2/sizes"))
    found = {}
    for line in p.stdout.splitlines():
        m = json.loads(line)
        if m.get("reason") == "compiler-artifact" and m.get("executable") and m["profile"]["test"]:
            name = NAMES.get(m["target"]["name"], m["target"]["name"])
            found[name] = (m["executable"], os.path.dirname(m["manifest_path"]))
    return found


def processors():
    """The numbers of those that this script may use."""
    if os.name != "nt":
        return sorted(os.sched_getaffinity(0))
    k32, ours, all_of_them = ctypes.WinDLL("kernel32"), ctypes.c_size_t(), ctypes.c_size_t()
    k32.GetCurrentProcess.restype = ctypes.c_void_p
    k32.GetProcessAffinityMask(ctypes.c_void_p(k32.GetCurrentProcess()), ctypes.byref(ours), ctypes.byref(all_of_them))
    return [i for i in range(64) if ours.value >> i & 1]


def halves():
    """The same in two halves, as the bits of a number; or nothing if there are few."""
    there = processors()
    if len(there) < 16:
        return []
    middle = len(there) // 2
    return [sum(1 << i for i in half) for half in (there[:middle], there[middle:])]


TURN = itertools.count()


def run_one(job):
    name, exe, folder, tests, seed, temp = job
    os.makedirs(temp, exist_ok=True)
    start = time.perf_counter()
    p = subprocess.Popen([exe, *(["--exact", *tests] if tests else [])], cwd=folder, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8",
                         errors="replace", env=dict(os.environ, TMP=temp, TEMP=temp, TMPDIR=temp, **({"FURL_SEED": str(seed)} if seed else {})))
    if sides := halves():
        mask = sides[next(TURN) % 2]
        # before it has asked how many there are; if it was quicker than that, it only has more threads than processors
        if os.name == "nt":
            ctypes.WinDLL("kernel32").SetProcessAffinityMask(ctypes.c_void_p(int(p._handle)), ctypes.c_size_t(mask))
        else:
            os.sched_setaffinity(p.pid, {i for i in range(mask.bit_length()) if mask >> i & 1})
    out, error = p.communicate()
    shutil.rmtree(temp, ignore_errors=True)
    failed = re.findall(r"^test (\S+) \.\.\. FAILED", out, re.M)
    # The last line of all, which is only there if every test has come to an end. What tests print can look like that as well, but it comes before.
    said = re.findall(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored", out, re.M)
    passed, wrong, ignored = map(int, said[-1]) if said else (0, 0, 0)
    if wrong != len(failed):
        passed = ignored = 0
    return name, exe, folder, time.perf_counter() - start, p.returncode, passed, ignored, failed, out + error


def tests_of(name, exe, folder):
    """All of them. A program that cannot say which ones it has must not pass for one whose tests are all good."""
    p = subprocess.run([exe, "--list"], cwd=folder, capture_output=True, text=True, encoding="utf-8", errors="replace")
    tests = [t[:-6] for t in p.stdout.splitlines() if t.endswith(": test")]
    said = re.search(r"^(\d+) tests?, ", p.stdout, re.M)
    if p.returncode or not said or int(said[1]) != len(tests):
        sys.exit(f"{name} does not say which tests it has (exit code {p.returncode}, {len(tests)} found): {(p.stdout + p.stderr)[-2000:]}")
    return tests


def run_all(programs, only, seeds):
    known = {}
    if os.path.exists(TIMES):
        with open(TIMES, encoding="utf-8") as f:
            known = json.load(f)
    jobs, counts, wanted = [], {}, {o: o not in programs for o in only}
    for name, (exe, folder) in programs.items():
        tests = tests_of(name, exe, folder)
        counts[name] = len(tests)
        wanted = {o: x and not any(o in t for t in tests) for o, x in wanted.items()}
        whole = not only or name in only
        if not whole:
            tests = [t for t in tests if any(o in t for o in only)]
        if tests:
            jobs += [(name, exe, folder, [t]) for t in tests] if name in ONE_BY_ONE else [(name, exe, folder, None if whole else tests)]
    if unknown := [o for o, x in wanted.items() if x]:
        sys.exit("no test is called like this: " + ", ".join(unknown))
    if not jobs:
        sys.exit("there are no tests")
    key = lambda name, tests: name if tests is None or len(tests) > 1 else f"{name}: {tests[0]}"
    jobs.sort(key=lambda j: -known.get(key(j[0], j[3]), 60.0 if any(x in key(j[0], j[3]) for x in LONG) else 10.0))
    jobs = [(*j, seed) for j in jobs for seed in seeds or [None]]
    temp = tempfile.mkdtemp(prefix="furl-suite-")
    jobs = [(*j, os.path.join(temp, str(i))) for i, j in enumerate(jobs)]
    start, bad, all_of = time.perf_counter(), [], {}
    with concurrent.futures.ThreadPoolExecutor(min(AT_ONCE, len(processors()))) as pool:
        for job, (name, exe, folder, took, code, passed, ignored, failed, text) in zip(jobs, pool.map(run_one, jobs)):
            all_of.setdefault(name, []).append((took, passed, key(name, job[3])))
            expected = counts[name] if job[3] is None else len(job[3])
            if code == 0 and passed + ignored != expected:
                code, text = 1, f"{passed} passed and {ignored} ignored, but there are {expected}\n{text}"
            if code:
                done = passed + ignored + len(failed)
                if done != expected:  # the number says how it went: 0xc0000005 wrong memory, 0xc0000409 given up, 0xc000013a Ctrl+C, 1 mostly that somebody has ended it
                    text = f"only {done} of {expected} tests have come to an end, so nobody knows about the others. Exit code {code & 0xffffffff:#x}\n{text}"
                bad.append((name, exe, folder, failed, done == expected, job[4], text))
                print(f"FAILED: {', '.join(failed) or key(name, job[3])}" + (f" with FURL_SEED={job[4]}" if job[4] else ""), flush=True)
            elif job[3] is None or name in ONE_BY_ONE:  # some tests of a program say nothing about how long all of it takes
                known[key(name, job[3])] = round(took, 1)
    count = sum(x[1] for list_ in all_of.values() for x in list_)
    for name, list_ in all_of.items():
        longest = max(list_)
        print(f"{name:10}{sum(x[1] for x in list_):4} passed" + (f", longest {longest[0]:5.1f} s: {longest[2]}" if len(list_) > 1 else f", {longest[0]:13.1f} s"))
    os.makedirs(os.path.dirname(TIMES), exist_ok=True)  # Cargo may have been told to build somewhere else
    with open(TIMES, "w", encoding="utf-8") as f:
        json.dump(known, f, indent=1)
    really, alone = 0, []
    for name, exe, folder, failed, is_complete, seed, text in bad:
        # one that is good now says nothing about those that have never run
        again = [run_one((name, exe, folder, [t], seed, os.path.join(temp, "again"))) for t in failed if is_complete]
        count += sum(r[5] for r in again)
        if again and all(r[4] == 0 and r[5] == 1 for r in again):  # one that has not run at all is not good either
            print(f"---- {name}, the first time\n{text[-4000:]}")  # all there is to go by when somebody looks for the reason
            print(f"{name}: {', '.join(failed)} went well alone")
            if ON_GITHUB:  # stands beside the result there
                print(f"::error::{name}: {', '.join(failed)} only passed at the second try")
            alone += failed
            continue
        really += 1
        print(f"---- {name}\n{(next(r for r in again if r[4] or r[5] != 1)[-1] if again else text)[-6000:]}")
    shutil.rmtree(temp, ignore_errors=True)
    # in the last line as well, which is all that some people read: somebody has to look for the reason
    twice = f", but only at the second try: {', '.join(alone)}" if alone else ""
    fails = bool(really or alone and ON_GITHUB)
    print(f"{count} passed{twice}, {time.perf_counter() - start:.0f} s" + (", FAILED" if fails else ""))
    return 1 if fails else 0


def main():
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")  # tests print names in all languages, and a file may take fewer letters
    if sys.argv[1:2] == ["--run"]:
        programs, only, seeds = json.loads(sys.argv[2])
        sys.exit(run_all(programs, only, seeds))
    only, seeds, limit, extra, rest = [], [], 900.0, [], sys.argv[1:]
    while rest:
        word = rest.pop(0)
        if word in ("-h", "--help"):
            sys.exit(__doc__)
        elif word == "--only":
            only = rest.pop(0).split(",")
        elif word == "--seeds":
            first, _, last = rest.pop(0).partition("-")
            seeds = list(range(int(first), int(last or first) + 1))
        elif word == "--limit":
            limit = float(rest.pop(0))
        else:
            extra.append(word)
    programs = {n: x for n, x in build(extra).items()}
    if (not only or "cli" in only) and not any("no-avx2.toml" in x for x in extra):
        build_no_avx2()
    sys.exit(benchlock.run_alone([sys.executable, os.path.abspath(__file__), "--run", json.dumps([programs, only, seeds])], limit, 24.0, False))


if __name__ == "__main__":
    main()
