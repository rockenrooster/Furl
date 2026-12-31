"""The codecs under AddressSanitizer: it notices every access to memory that nobody has asked for or that has been given back, also where nothing crashes. Some minutes; not part of the usual round.

    python tools/sanitize.py [--seconds N]

First it makes six mistakes on purpose, each of which has to be noticed. Furl looks after its large pieces of memory itself, where nobody would notice anything, so in this build they come from the ordinary heap.
Then it runs the tests of the codecs and the stages `codecs`, `archives` and `formats` of the fuzzer, which decode what is right and what is damaged, for N seconds each (30). A failure of the fuzzer says how to repeat it; add
that case to the tests. After changes to code that is `unsafe`, and before a release.

On Windows it needs the tools for C++ of Visual Studio with their part for AddressSanitizer, on Linux only gcc. The compiler that the project has does it, although this is still said to be experimental there.
"""
import glob, os, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WINDOWS = os.name == "nt"


def library():
    """The folder with the part of AddressSanitizer that programs of Windows load."""
    places = [p for base in (r"C:\Program Files", r"C:\Program Files (x86)") for p in glob.glob(base + r"\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\clang_rt.asan_dynamic-x86_64.dll")]
    return os.path.dirname(max(places)) if places else sys.exit("Visual Studio has no part for AddressSanitizer here")


def main(args):
    seconds = "30"
    if args[:1] == ["--seconds"]:
        seconds, args = args[1], args[2:]
    if args:
        sys.exit(__doc__)
    target = "x86_64-pc-windows-msvc" if WINDOWS else "x86_64-unknown-linux-gnu"
    env = dict(os.environ, RUSTC_BOOTSTRAP="1", RUSTFLAGS="-Zsanitizer=address -Ctarget-cpu=x86-64-v3 --cfg furl_sanitized", CARGO_TARGET_DIR=os.path.join(ROOT, "target", "asan"),
               ASAN_OPTIONS=os.environ.get("ASAN_OPTIONS", "detect_leaks=0:allocator_may_return_null=1"))
    if WINDOWS:
        env["PATH"] = library() + os.pathsep + env["PATH"]
    cargo = ["--profile", "sizes", "--target", target, "-p", "furl-tests"]
    built = os.path.join(env["CARGO_TARGET_DIR"], target, "sizes", "fuzz" + (".exe" if WINDOWS else ""))
    bad = False
    for name, command in [
        ("tests of the codecs", ["cargo", "test", "-q", *cargo, "--test", "codecs"]),
        ("the fuzzer", ["cargo", "build", "-q", *cargo, "--features", "fuzz", "--bin", "fuzz"]),
        *((f"mistake number {way}", [built, "--stumble", str(way)]) for way in range(6)),
        *((f"fuzzer, {stage}", [built, "--only", stage, "--seconds", seconds, "--memory", "8000"]) for stage in ("codecs", "archives", "formats")),
    ]:
        # 7-Zip's library comes later and brings C++ along, whose exceptions AddressSanitizer only knows if that was there from the beginning
        more = {"LD_PRELOAD": "libstdc++.so.6"} if command[0] == built and not WINDOWS else {}
        p = subprocess.run(command, cwd=ROOT, env=env | more, capture_output=True, text=True, encoding="utf-8", errors="replace")
        said = (p.stdout + p.stderr).strip()
        right = not p.returncode
        if name.startswith("mistake"):
            right, said = "ERROR: AddressSanitizer" in said, "" if "ERROR: AddressSanitizer" in said else "nobody has noticed it"
        print(f"{name}: {'good' if right else 'WRONG'}{'' if not right or not said else ', ' + said.splitlines()[-1]}", flush=True)
        if not right:
            bad = True
            at = said.find("ERROR: AddressSanitizer")
            print(said[max(at - 200, 0):][:6000] if at >= 0 else said[-4000:])
            if name == "the fuzzer":
                break
    return bad


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
