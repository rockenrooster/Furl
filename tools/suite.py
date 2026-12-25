"""All tests, side by side: builds them once, then runs every test program at the same time as the others, each with a folder of its own for
temporary files. Tests within `archives` and `formats` take turns, so several copies of these programs share them.

    python tools/suite.py [--only NAME,...] [--limit SECONDS] [words of cargo...]     NAME: unit, codecs, formats, inside, archives, cli, app
                                                                                      or a part of the name of a test

It holds the lock of tools/benchlock.py while the tests run, not while they are built. What fails is run once more by itself in the
end, because a busy PC can make a test fail that only waited for too long. Temporary files go to TEMP, which should lie on an ordinary
disk, not in a pool.
"""
import concurrent.futures, json, os, re, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SHARES = {"archives": 5, "formats": 3, "versions": 5}
NAMES = {"furl_engine": "unit", "FurlApp": "app", "furl-app": "app"}


def build(extra):
    """The test programs by name, and the folder each has to run in."""
    p = subprocess.run(["cargo", "test", "--no-run", "--profile", "quick", "--message-format", "json-render-diagnostics", *extra],
                       cwd=ROOT, stdout=subprocess.PIPE, text=True, encoding="utf-8")
    if p.returncode:
        sys.exit(p.returncode)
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
    jobs = []
    for name, (exe, folder) in programs.items():
        listed = subprocess.run([exe, "--list"], cwd=folder, capture_output=True, text=True).stdout
        tests = [t[:-6] for t in listed.splitlines() if t.endswith(": test")]
        whole = not only or name in only
        if not whole:
            tests = [t for t in tests if any(o in t for o in only)]
        shares = min(SHARES.get(name, 1), len(tests))
        for k in range(shares):
            mine = tests[k::shares] if shares > 1 or not whole else None
            jobs.append((f"{name} {k + 1}" if shares > 1 else name, exe, folder, mine, os.path.join(temp, f"{name}{k}")))
    start, bad, count = time.perf_counter(), [], 0
    with concurrent.futures.ThreadPoolExecutor(max(1, len(jobs))) as pool:
        for name, exe, folder, took, code, passed, failed, text in pool.map(run_one, jobs):
            count += passed
            print(f"{name:12}{took:7.1f} s {passed:4} passed" + (f", FAILED: {', '.join(failed) or code}" if code else ""), flush=True)
            if code:
                bad.append((name, exe, folder, failed, text))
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
