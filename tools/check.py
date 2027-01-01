"""The usual round before a commit, in one go: format, all lints and all tests, at the same time. Shows only what is wrong, and how long it took.

    python tools/check.py [--fuzz [SECONDS]] [--sizes OLD.exe] [--only NAME,...]

--fuzz: also all stages of the fuzzer, 40 seconds each. --sizes: also whether whole archives of all sets have changed against another furl.exe. --only: only some
tests, as for tools/suite.py. The lints have a folder for themselves (target/lint), so that nobody waits for the lock of cargo.
"""
import argparse, os, subprocess, sys, threading, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WINDOWS = os.name == "nt"
# the last one is the build for processors without AVX2: what a kernel wants that these do not have does not compile there
LINTS = [["--workspace", "--features", "furl-app/mock,furl-backup-app/dev,furl-tests/fuzz"], ["-p", "furl-app", "--features", "extractor"], ["--config", ".cargo/no-avx2.toml", "-p", "furl-no-avx2", "-p", "furl-engine"]] if WINDOWS else [
    ["-p", "furl-engine", "-p", "furl-cli", "-p", "furl-backup", "-p", "furl-tests", "--features", "furl-tests/fuzz"], ["--config", ".cargo/no-avx2.toml", "-p", "furl-engine", "-p", "furl-cli"]]


def run(command, **env):
    return subprocess.run(command, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace", env=dict(os.environ, **env))


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--fuzz", nargs="?", const="40")
    a.add_argument("--sizes")
    a.add_argument("--only")
    o = a.parse_args()
    bad, twice, start = [], [], time.perf_counter()

    def step(name, *commands, **env):
        begin = time.perf_counter()
        for command in commands:
            p = run(command, **env)
            if p.returncode:
                bad.append(name)
                print(f"---- {name}: {' '.join(command)}\n{p.stdout[-6000:]}", flush=True)
                break
            # a test that failed at first is a finding, also if it was good the second time
        else:
            last = p.stdout.strip().splitlines()[-1] if p.stdout.strip() else "good"
            print(f"{name:8}{time.perf_counter() - begin:6.0f} s   {last}", flush=True)
            if "went well alone" in p.stdout:  # good in the end, but somebody has to look for the reason
                print(p.stdout[-6000:], flush=True)
                twice.append(name)

    python = lambda tool, *more: [sys.executable, os.path.join(ROOT, "tools", tool), *more]
    step("format", ["cargo", "fmt", "--all", "--", "--check"])
    step("scripts", python("alike.py"), python("selftest.py"))
    lints = [["cargo", "clippy", "-q", "-j", "8", *x, "--all-targets", "--message-format", "short", "--", "-D", "warnings"] for x in LINTS]

    def beside_the_tests():
        try:
            step("lints", *lints, CARGO_TARGET_DIR=os.path.join(ROOT, "target", "lint"))
        except BaseException as e:  # it would only end this thread, and nobody would miss the lints
            bad.append("lints")
            print(f"---- lints: {e!r}", flush=True)

    aside = threading.Thread(target=beside_the_tests)
    aside.start()
    step("tests", python("suite.py", *(["--only", o.only] if o.only else [])))
    aside.join()
    if not o.only:
        step("readers", python("readers.py"))
        if WINDOWS:  # tools/suite.py has built it
            step("no AVX2", python("no_avx2.py", "check", os.path.join("target", "no-avx2", "sizes", "deps", "FurlNoAVX2.dll")))
    if o.fuzz:
        step("fuzzer", python("fuzz.py", "--seconds", o.fuzz))
    if o.sizes:
        import suite
        new = os.path.join(ROOT, "target", "sizes", "furl.exe" if WINDOWS else "furl")
        step("sizes", ["cargo", "build", "-q", *suite.FAST, "-p", "furl-cli"], python("benchlock.py", "--limit", "300", "--", sys.executable, "tools/sizes.py", new, o.sizes, "--levels", "1,2,3"))
    good = "good, but something needed a second try: " + ", ".join(twice) if twice else "all good"
    print(("WRONG: " + ", ".join(bad) if bad else good) + f", {time.perf_counter() - start:.0f} s")
    sys.exit(bool(bad))


main()
