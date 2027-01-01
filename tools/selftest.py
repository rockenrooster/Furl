"""Whether the tools for tests and benchmarks notice what is wrong: each gets a mistake of a kind that it once took for success. Some seconds; part of tools/check.py.

    python tools/selftest.py
"""
import contextlib, importlib.util, io, json, os, pathlib, re, shutil, stat, struct, subprocess, sys, tarfile, tempfile, zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
wrong = []


def load(path):
    sys.path.insert(0, os.path.join(ROOT, os.path.dirname(path)))
    spec = importlib.util.spec_from_file_location(os.path.basename(path)[:-3], os.path.join(ROOT, path))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def ends(run, *args):
    """How it ends: with what it returns, or with the words it gives up with."""
    with contextlib.redirect_stdout(io.StringIO()):
        try:
            return run(*args)
        except SystemExit as e:
            return str(e.code)


def check(what, good):
    if not good:
        wrong.append(what)


def suite(work):
    """A program that crashes when it is to list its tests has none that fail, and one that skips half of them neither."""
    tool = load("tools/suite.py")
    tool.TIMES = os.path.join(work, "suite.json")

    def program(name, listed, code=0, said="2 passed; 0 failed; 0 ignored"):
        script = f"import sys\nif '--list' in sys.argv: print({listed!r}); sys.exit({code})\nprint('test result: ok. {said}')\n"
        with open(os.path.join(work, name + ".py"), "w") as f:
            f.write(script)
        path = os.path.join(work, name + (".cmd" if os.name == "nt" else ""))
        with open(path, "w") as f:
            f.write(f'@"{sys.executable}" "{path[:-4]}.py" %*\n' if os.name == "nt" else f'#!/bin/sh\nexec "{sys.executable}" "{path}.py" "$@"\n')
        os.chmod(path, os.stat(path).st_mode | stat.S_IXUSR)
        return path, work

    both = "a: test\nb: test\n\n2 tests, 0 benchmarks"
    good = program("good", both)
    for what, programs, only, right in [
        ("good", {"unit": good}, [], 0),
        ("some are ignored", {"x": program("ignored", both, said="1 passed; 0 failed; 1 ignored")}, [], 0),
        ("a program without tests", {"unit": good, "x": program("none", "0 tests, 0 benchmarks", said="0 passed; 0 failed; 0 ignored")}, [], 0),
        ("one fails", {"x": program("fails", both, said="1 passed; 0 failed; 0 ignored")}, [], 1),
        ("a program, and a test of it", {"unit": good}, ["unit", "a"], 0),
        ("a crash when it lists them", {"unit": good, "x": program("crash", "", 101)}, [], "does not say which tests it has"),
        ("the list ends too early", {"x": program("short", "a: test\n\n2 tests, 0 benchmarks")}, [], "does not say which tests it has"),
        ("a name that no test has", {"unit": good}, ["a", "nobody"], "no test is called like this: nobody"),
        ("nothing at all", {}, [], "there are no tests"),
    ]:
        r = ends(tool.run_all, programs, only, [])
        check(f"suite.py, {what}: {r}", r == right if isinstance(right, int) else right in str(r))
    # what failed is run once more: a test counts as good if it has run then, and gone well, but not on GitHub, where nobody would hear of it
    for what, again, tool.ON_GITHUB, right in [
        ("goes well alone", "1 passed; 0 failed; 0 ignored", False, 0),
        ("goes well alone on GitHub", "1 passed; 0 failed; 0 ignored", True, 1),
        ("is not found again", "0 passed; 0 failed; 0 ignored", False, 1),
    ]:
        path, folder = program("again", "a: test\n\n1 test, 0 benchmarks", said=again)
        ran = os.path.join(work, "ran")
        with open(os.path.join(work, "again.py")) as f:
            script = f.read()
        with open(os.path.join(work, "again.py"), "w") as f:
            f.write(script + f"import os\nif not os.path.exists({ran!r}): open({ran!r}, 'w').close(); print('test a ... FAILED'); sys.exit(101)\n")
        r = ends(tool.run_all, {"unit": (path, folder)}, [], [])
        check(f"suite.py, a test that fails and then {what}: {r}", r == right and os.path.exists(ran))
        os.remove(ran)
    tool.ON_GITHUB = False
    # That only counts if all others have come to an end the first time. A program that crashes behind the first test that fails knows nothing about the second one.
    fails, result = "test a ... FAILED", "test result: FAILED. {}"
    for what, first, right in [
        ("the other one is good", [fails, "test b ... ok", result.format("1 passed; 1 failed; 0 ignored")], 0),
        ("the other one is ignored", [fails, "test b ... ignored", result.format("0 passed; 1 failed; 1 ignored")], 0),
        ("the other one has never run", [fails], 1),
        ("the other one has never run, and it looks as if", ["test result: ok. 1 passed; 0 failed; 0 ignored", fails], 1),
        ("nobody says which one has failed", [result.format("1 passed; 1 failed; 0 ignored")], 1),
    ]:
        for seeds in [], [7]:
            path, folder = program("ends", both)
            with open(os.path.join(work, "ends.py"), "w") as f:
                f.write(f"import os, sys\nassert '--list' in sys.argv or os.environ.get('FURL_SEED') == {'7' if seeds else None!r}\n"
                        f"print({both!r} if '--list' in sys.argv else 'test result: ok. 1 passed; 0 failed; 0 ignored' if '--exact' in sys.argv else {chr(10).join(first)!r})\n"
                        "sys.exit(0 if len(sys.argv) > 1 else 101)\n")
            r = ends(tool.run_all, {"unit": (path, folder)}, [], seeds)
            check(f"suite.py, a test fails and is good alone, {what}, seeds {seeds}: {r}", r == right)


def fuzz(work):
    """A stage that does not exist, or a program that ends too early, has no failures either."""
    tool = load("tools/fuzz.py")
    real = tool.subprocess.run
    try:
        for what, code, said, right in [
            ("good", 0, "codecs 9 cases, 1.0 s\nall 12 checks passed, 1.0 s", 0),
            ("a failure", 1, "  FAILED: something\n1 of 12 checks FAILED, 1.0 s", 1),
            ("a name that no stage has", 0, "seed 1\nall 0 checks passed, 0.0 s", 1),
            ("it ends in the middle", 0, "seed 1\ncodecs 9 cases, 1.0 s", 1),
            ("it says nothing", 0, "", 1),
        ]:
            tool.subprocess.run = lambda command, **_: tool.subprocess.CompletedProcess(command, code, said, "")
            r = ends(tool.run_all, ["one"], "1", "1", [])
            check(f"fuzz.py, {what}: {r}", r == right)
    finally:
        tool.subprocess.run = real


def behind(work):
    """Where others are ahead must not get lost: something larger that nobody has a plan for, a level that nobody has measured, new numbers that nobody has written into the page."""
    tool = load("bench/behind.py")
    program = lambda size, seconds: {"size": size, "pack": [seconds, 9], "unpack": [seconds, 9], "memory": [1, 1]}
    inputs = lambda name, ours, seconds: {"inputs": {name: {"bytes": 9, "files": 1, "furl": "furl 0", "tools": {"Furl -1": program(80, 1), "Furl -2 (default)": program(ours, seconds), "Furl -3": program(90, 9), "tar + zstd (default, -3)": program(100, 2), "7-Zip -mx9": program(100, 9)}}}}
    kind = lambda ours: {"files": 1, "bytes": 9, "Furl -1": 90, "Furl -2": ours, "Furl -3": 90, "7-Zip -mx9": 100, "zstd": 100}
    made = {"benchmarks-public.json": inputs("nobody-knows-me", 107, 3), "benchmarks.json": inputs("silesia.tar", 90, 1), "benchmarks-threads.json": {"1": inputs("enwik8", 90, 8)["inputs"]},
            "benchmarks-kinds.json": {"wide/csv": kind(103), "wide/new-kind": kind(120), "blind/json": kind(100)}, "benchmarks-kinds2.json": {"wide2/avro": kind(104), "blind2/avro": kind(90)}}
    text = tool.tables(made.get)
    row = lambda table, what: next((line for line in text[table].split("\n") if line.startswith(f"| **{what}**")), "")
    for what, good in [
        ("a set and a kind without a plan", "nobody-knows-me +7.0%<br>1 folder, +20.0% (new-kind)" in row("larger", "No plan yet")),
        ("a kind with a plan", "+3.0% (csv)" in row("larger", "Numbers written as text")),
        ("what is as large", "json" not in text["larger"] + text["larger-each"]),
        ("a kind that was collected later", "+4.0% (avro)" in row("larger", "Science and maps") and "| ... folders with the kinds that we collected later |  | 1 of 2 | 0 of 2 | not measured |" in text["behind"]),
        ("a level that nobody has measured", all("| not measured |" in text[table] for table in ("behind", "larger", "standing"))),
        ("a set that takes longer", "nobody-knows-me **1.50** / **1.50**" in row("slower", "No plan yet") and "silesia" not in text["slower"]),
        ("a few threads", "| enwik8 | 0.50 / 0.50 | **4.0** / **4.0** |" in text["few-threads"]),
    ]:
        check(f"behind.py, {what}: {text}", good)
    with open(os.path.join(ROOT, "docs", "DREAM-SHEET.md"), encoding="utf-8") as f:
        page = f.read()

    def numbers(name):
        with open(os.path.join(ROOT, "docs", name), encoding="utf-8") as f:
            return json.load(f)
    check("docs/DREAM-SHEET.md does not have the latest numbers: python bench/evidence.py", tool.fill(page, tool.tables(numbers)) == page)


def evidence(work):
    """Whoever changes a number, a graph or a page without the program that makes them leaves pages behind that say two different things."""
    tool = load("bench/evidence.py")
    made = tool.everything()

    def content(path):
        with open(path, encoding="utf-8") as f:
            return f.read()
    stale = [path for path, text in made.items() if not os.path.exists(path) or content(path) != text] + tool.left_over(made)
    check(f"{len(stale)} graphs or pages are not what the numbers say: python bench/evidence.py; {[os.path.relpath(path, ROOT) for path in stale[:4]]}", not stale)


def linux(work):
    """The programs are listed by hand there: one that is missing would never run, and nobody would hear of it."""
    with open(os.path.join(ROOT, "tools", "linux", "tests.sh"), encoding="utf-8") as f:
        listed = re.search(r"^all=\((.*)\)$", f.read(), re.M)[1].split()
    there = {"furl_engine"}
    for crate in "furl-cli", "furl-tests":
        folder = os.path.join(ROOT, "crates", crate, "tests")
        there |= {x.name.removesuffix(".rs") for x in os.scandir(folder) if x.name.endswith(".rs") or os.path.exists(os.path.join(x.path, "main.rs"))}
    for crate in "furl-cli", "furl-backup":
        if any("#[test]" in x.read_text(encoding="utf-8") for x in pathlib.Path(ROOT, "crates", crate, "src").rglob("*.rs")):
            there.add(crate.replace("-", "_"))
    check(f"tests.sh runs {sorted(listed)}, and there are {sorted(there)}", set(listed) == there and len(listed) == len(there))


def check_all(work):
    """tools/check.py only shows the last line of what is good. That one of the tests has failed at first must be seen all the same, also in its own last line."""
    for what, said, right in ("good", "5 passed, 1 s", False), ("a test that went well alone", "unit: a went well alone\n5 passed, 1 s", True):
        real, words, code, out = subprocess.run, sys.argv, None, io.StringIO()
        subprocess.run, sys.argv = lambda *_, **__: subprocess.CompletedProcess([], 0, said + "\n", ""), ["check.py", "--only", "unit"]
        try:
            with contextlib.redirect_stdout(out):
                load("tools/check.py")
        except SystemExit as e:
            code = e.code
        finally:
            subprocess.run, sys.argv = real, words
        last = out.getvalue().splitlines()[-1]
        check(f"check.py, {what}: {code}, {out.getvalue()!r}", not code and ("all good" in last) != right and ("second try: " in last) == right == ("a went well alone" in out.getvalue()))
    # the lints run in a thread of their own, and what goes wrong with that must not pass for lints that are good
    real, words, code, out = subprocess.run, sys.argv, None, io.StringIO()

    def no_clippy(command, **_):
        if "clippy" in command:
            raise FileNotFoundError("cargo")
        return subprocess.CompletedProcess([], 0, "good\n", "")

    subprocess.run, sys.argv = no_clippy, ["check.py", "--only", "unit"]
    try:
        with contextlib.redirect_stdout(out):
            load("tools/check.py")
    except SystemExit as e:
        code = e.code
    finally:
        subprocess.run, sys.argv = real, words
    check(f"check.py, lints that cannot be started: {code}, {out.getvalue()!r}", code and "WRONG: lints" in out.getvalue())


def app_test(work):
    """An app that crashes when it is to list its parts has told some of them already, and these are all good."""
    tool = load("tools/app-test.py")
    said = lambda code, out: tool.subprocess.CompletedProcess([], code, out, "")
    tool.BUILT = os.path.join(work, "app")
    open(tool.BUILT, "w").close()
    real = tool.subprocess.run
    try:
        for what, code, right in ("good", 0, 0), ("a crash when it lists them", 101, 2):
            tool.subprocess.run = lambda command, **_: said(code, "one\n") if "--names" in command else said(0, "1 passed, 0 failed")
            r = ends(tool.run_all, [])
            check(f"app-test.py, {what}: {r}", r == right)
        answers = [said(1, "  FAIL  the reason\n0 passed, 1 failed"), said(0, "1 passed, 0 failed")]
        tool.subprocess.run = lambda command, **_: said(0, "one\n") if "--names" in command else answers.pop(0)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            r = tool.run_all([])
        check(f"app-test.py, a part that went well alone: {r}, {out.getvalue()!r}", r == 0 and "the reason" in out.getvalue())
    finally:
        tool.subprocess.run = real


def corpora(work):
    """Whoever packs a set that is not there must not lose the master copy, which may be all that is left of it."""
    tool = load("tools/corpora.py")
    tool.data.DATA, tool.MASTERS = os.path.join(work, "data"), os.path.join(work, "masters")
    here = os.path.join(tool.data.DATA, "set")
    os.makedirs(os.path.join(here, "deep"))
    for name in ("one", "deep/two"):
        with open(os.path.join(here, name), "w") as f:
            f.write(name)
    known = tool.pack("set")
    check("corpora.py, a master copy", known["files"] == 2 and tool.digest(tool.master_of("set")) == known["master"])
    copy = tool.copy

    def bad_disk(source, target):
        h = copy(source, target)
        with open(target, "r+b") as f:
            f.write(b"?")
        return h

    def refuses(what):
        r = ends(tool.pack, "set")
        check(f"corpora.py, {what}: {r}", isinstance(r, str) and tool.digest(tool.master_of("set")) == known["master"])

    tool.copy = bad_disk
    refuses("a disk that writes something else")
    tool.copy = copy
    os.rename(here, here + " is away")
    refuses("the files are gone")
    os.mkdir(here)
    refuses("the folder is empty")
    os.rmdir(here)
    tool.restore("set", known)
    check("corpora.py, what comes back", all(known[k] == v for k, v in tool.describe("set").items()))


def disks(work):
    """A program that says that all is well, and does nothing."""
    tool = load("tools/disks.py")
    wrong = tool.attempt(lambda *words: (0, ""), work)
    check(f"disks.py: {wrong}", any("versions" in x or "version" in x for x in wrong) and all(any(x.startswith(f"x.{k}, extracted") for x in wrong) for k in tool.KINDS))


def readers(work):
    """A program that says that all is well, and does nothing or puts something else into its archives."""
    tool = load("tools/readers.py")

    def something_else(at):
        def run(word, archive, *_):
            if word == "a" and archive.endswith(".zip"):
                tool.made_by_python(os.path.join(at, archive), {"in/notes.txt": b"something else"})
            return 0, ""
        return run

    for name, run in ("nothing", lambda at: lambda *words: (0, "")), ("something else", something_else):
        at = os.path.join(work, name)
        os.mkdir(at)
        tool.wrong.clear()
        tool.attempt(run(at), at, None)
        what = "Python cannot read it" if name == "nothing" else "zip, made by Furl: missing"
        check(f"readers.py, {name}: {tool.wrong}", any(what in x for x in tool.wrong))
    # an archive in which half a second before 1970 is one and a half, as Furl up to 1.5.6 made it, and what comes out has the time of now
    at = os.path.join(work, "old times")
    os.makedirs(at)

    def late(*words):
        if words[0] == "a" and words[1].endswith(".tar"):
            with tarfile.open(os.path.join(at, words[1]), "w", format=tarfile.PAX_FORMAT) as t:
                def moved(i):
                    i.mtime -= i.mtime < 0
                    return i
                t.add(os.path.join(at, "old"), "old", filter=moved)
        elif words[0] == "x":
            shutil.copytree(os.path.join(at, "old"), os.path.join(at, words[3], "old"), copy_function=shutil.copyfile)
        return 0, ""
    tool.wrong.clear()
    tool.before_1970(late, at)
    check(f"readers.py, times: {tool.wrong}", all(any(x.startswith(what) for x in tool.wrong) for what in ("old.tar: old/3", "old.tar, read", "old.zip, read", "old.7z, read")))


def public(work):
    """Data from the network is what it was, or it does not take its place. Here the network is a folder."""
    tool = load("bench/public.py")
    tool.LIST, folder, argv = os.path.join(work, "list.json"), os.path.join(work, "data"), sys.argv

    def packed(name, files):
        path = os.path.join(work, name)
        with zipfile.ZipFile(path, "w") as z:
            for n, text in files.items():
                z.writestr(n, text)
        return dict(url=pathlib.Path(path).as_uri(), how="zip")

    def run(what, name):
        said, end = io.StringIO(), None
        sys.argv = ["public.py", what, folder, name]
        try:
            with contextlib.redirect_stdout(said):
                tool.main()
        except SystemExit as e:
            end = e.code
        finally:
            sys.argv = argv
        return end, said.getvalue()

    def is_good(what, name, good, word):
        end, said = run(what, name)
        check(f"public.py {what}, {name}: {end!r}, {said!r}", (not end) == good and word in said)

    sets = {"set": {"parts": [packed("set.zip", {"one.txt": "one", "deep/two.txt": "two"})]}}
    tool.save(sets)
    is_good("note", "set", True, "good")
    with open(tool.LIST, encoding="utf-8") as f:
        sets = json.load(f)
    part, facts = sets["set"]["parts"][0], {k: v for k, v in sets["set"].items() if k != "parts"}
    sets["another download"] = {**facts, "parts": [{**part, "sha256": "0" * 64}]}
    sets["other contents"] = {**facts, "contents": "0" * 64, "parts": [part]}
    sets["leads out"] = {**facts, "parts": [packed("bad.zip", {"../../../out.txt": "out"})]}
    tool.save(sets)
    is_good("check", "set", True, "good")
    for name, word in ("another download", "not what it was"), ("other contents", "not what was measured"), ("leads out", "leads out of"):
        is_good("get", name, False, word)
        is_good("check", name, False, "MISSING")
    check("public.py, a name that leads out", not any("out.txt" in names for _, _, names in os.walk(work)))
    two = os.path.join(folder, "set", "deep", "two.txt")
    with open(two, "w") as f:
        f.write("twa")
    is_good("check", "set", False, "DIFFERENT")
    os.remove(two)
    is_good("check", "set", False, "DIFFERENT")


def compare(work):
    """Numbers that are stored and used again without being measured stay what they are."""
    tool = load("bench/compare.py")
    tool.scanner = lambda: "off"
    options = type("Options", (), {"furl": sys.executable, "tools": None, "threads": 0})
    path = os.path.join(work, "others.json")
    tool.write_down(path, "x", 100, 1, {"7-Zip": dict(pack=[1.0, 3.0, 5.0], unpack=[0.5, 0.7, 0.6], size=10, memory=5e6, memory_x=6e6, version="1", command="x")}, options)
    with open(path) as f:
        first = f.read()
    for _ in range(3):
        tool.write_down(path, "x", 100, 1, tool.stored(path, "x", 100, 1), options)
    with open(path) as f:
        check("compare.py, stored numbers", f.read() == first and json.loads(first)["inputs"]["x"]["tools"]["7-Zip"]["pack"] == [1.0, 3.0])
    # those that were measured in another way are none
    path, one = os.path.join(work, "limits.json"), lambda **more: dict(pack=[1.0], unpack=[1.0], size=10, memory=5e6, memory_x=6e6, **more)
    options.threads = 2
    tool.write_down(path, "x", 100, 1, {"7-Zip -mx9": one(mmt=8), "zstd": one()}, options)
    for what, words, want in [
        ("the same", dict(limit=2, mmt=8), ["7-Zip -mx9", "zstd"]), ("no limit", dict(mmt=8), []), ("another limit", dict(limit=1, mmt=8), []),
        ("another one for 7-Zip", dict(limit=2), ["zstd"]), ("the scanner is on", dict(limit=2, mmt=8, scan="on"), []),
    ]:
        known = tool.stored(path, "x", 100, 1, **words)
        check(f"compare.py, stored numbers, {what}: {list(known)}", list(known) == want)
    check("compare.py, whose numbers may be replaced", [tool.is_limited_otherwise(path, name, n) for name, n in (("x", 2), ("x", 0), ("y", 0))] == [False, True, False])
    options.threads = 0
    # numbers of one version never pass for those of another
    path, says = os.path.join(work, "numbers.json"), [""]
    real, one = tool.subprocess.run, dict(pack=[1.0], unpack=[1.0], size=10, memory=5e6, memory_x=6e6)
    tool.subprocess.run = lambda *_, **__: tool.subprocess.CompletedProcess([], 0, says[0] + "\n", "")
    try:
        for version, only, results, want in [
            ("furl 1", None, ["Furl -1", "Furl -3", "7-Zip"], ("furl 1", ["Furl -1", "Furl -3", "7-Zip"])),
            ("furl 1", "Furl -2", ["Furl -2"], ("furl 1", ["Furl -1", "Furl -3", "7-Zip", "Furl -2"])),
            ("furl 2", "zstd", ["zstd"], ("furl 1", ["Furl -1", "Furl -3", "7-Zip", "Furl -2", "zstd"])),
            ("furl 2", "Furl -2", ["Furl -2"], ("furl 2", ["7-Zip", "zstd", "Furl -2"])),
        ]:
            says[0], options.tools = version, only
            ends(tool.write_down, path, "x", 100, 1, {t: one for t in results}, options)
            with open(path) as f:
                x = json.load(f)["inputs"]["x"]
            check(f"compare.py, {results} of {version}: {x['furl']}, {list(x['tools'])}", (x["furl"], list(x["tools"])) == want)
    finally:
        tool.subprocess.run = real
    # a program that unpacks something else in the second run, or something more
    source = os.path.join(work, "data")
    with open(source, "w") as f:
        f.write("good")
    for what, first, second in ("good", ["data"], ["data"]), ("other contents", ["data"], ["data", "?"]), ("one more file", ["data"], ["data", "more"]):
        turns, told = [], []

        def program(commands):
            command = commands[0]
            told.append(command[command.index("-t"):][:2] if "-t" in command else command)
            if command[1] == "a":
                open(command[-2], "w").close()
            else:
                turns.append(0)
                for name in first if len(turns) == 1 else second:
                    with open(os.path.join(command[-1], "data" if name == "?" else name), "w") as f:
                        f.write("bad!" if name == "?" else "good")
            return 1.0, 1.0, 1.0

        tool.run, tool.benchlock.normal_io_priority = program, lambda: None
        words = ["compare.py", source, "-n", "2", "--tools", "Furl", "--levels", "1", "--threads", "3", "--others", os.path.join(work, "none.json"), "--work", work]
        before, sys.argv = sys.argv, words
        r = ends(tool.main)
        sys.argv = before
        check(f"compare.py, {what}: {r}", len(turns) == 2 and (r is None if what == "good" else "in run 2" in str(r)))
        check(f"compare.py, how Furl hears of --threads: {told}", told == [["-t", "3"]] * 4)


def scale(work):
    """It only deletes what it has made, and looks at what comes out each time."""
    tool = load("bench/scale.py")
    tool.scanner, tool.processors, tool.benchlock.normal_io_priority = lambda: "off", lambda: 4, lambda: None
    tool.SETS, tool.one_file = [("tiny", 4, 0)], lambda _, path, size: pathlib.Path(path).write_text("good")
    mine, numbers = os.path.join(work, "scale", "mine.txt"), os.path.join(work, "scale.json")
    os.mkdir(os.path.dirname(mine))
    pathlib.Path(mine).write_text("mine")
    here = set(os.listdir(work)) | {"scale.json"}
    for what, second in ("good", {"in": "good"}), ("other contents", {"in": "bad!"}), ("one more file", {"in": "good", "more": "good"}):
        turns = []

        def program(commands):
            command = commands[0]
            if command[1] == "a":
                pathlib.Path(next(x for x in command if "archive." in x)).write_text("packed")
            elif "-d" not in command and "x" not in command:
                pathlib.Path(command[-1]).write_text("packed")
            else:
                turns.append(0)
                folder = os.path.join(os.path.dirname(next(x for x in command if "archive." in x)), "out")
                for name, text in (second if len(turns) > 3 else {"in": "good"}).items():
                    pathlib.Path(folder, name).write_text(text)
            return 1.0, 1.0, 1e6

        tool.run = program
        if os.path.exists(numbers):
            os.remove(numbers)
        before, sys.argv = sys.argv, ["scale.py", work, work, "-n", "2", "--furl", sys.executable, "--json", numbers]
        r = ends(tool.main)
        sys.argv = before
        good = r is None and len(turns) == 6 if what == "good" else "in run 2" in str(r) and len(turns) == 4
        check(f"scale.py, {what}: {r}, {len(turns)} turns", good and os.path.exists(numbers) == (what == "good"))
        check(f"scale.py, {what}, what was there before: {os.listdir(work)}", os.path.exists(mine) and set(os.listdir(work)) <= here)


def benchlock(work):
    """What takes the lock and is started below somebody who has it goes on at once. With names of its own, as others may hold the real ones."""
    lock = os.path.join(ROOT, "tools", "benchlock.py")
    names = [f"Local\\FurlSelfTest{os.getpid()}.{half}" for half in ("upper", "lower")]
    inner = f"import sys; sys.path.insert(0, {os.path.dirname(lock)!r}); import benchlock as b; b.locks = lambda measures: {names!r} if measures else {names[:1]!r}; b.normal_io_priority = lambda: None; "
    run = lambda first, second: subprocess.run([sys.executable, "-c", inner + f"import sys; sys.exit(b.run_alone([sys.executable, '-c', {inner + f'sys.exit(b.run_alone([sys.executable, {chr(34)}-c{chr(34)}, {chr(34)}print(7){chr(34)}], 20, 1, {second}))'!r}], 30, 1, {first}))"], capture_output=True, text=True, timeout=60)
    for first, second, good in [(True, True, True), (True, False, True), (False, False, True), (False, True, False)]:
        r = run(first, second)
        check(f"benchlock.py, {second} below {first}: {r.returncode}, {r.stdout!r}, {r.stderr[-300:]}", (r.returncode == 0 and "7" in r.stdout) == good and ("one half" in r.stderr) != good)


def trial(work):
    """If a build restores something else, that is no success, however quick it was."""
    tool = load("bench/trial.py")
    tool.bring, tool.data.chosen = lambda *_: work, lambda *_: ["one"]
    for good in (True, False):
        build = lambda name, good: dict(name=name, pack=[(1, 1, 1, 1)], unpack=[(1, 1, 1, 1)], size=5, digest="d", good=good)
        tool.one_set = lambda o, name, source, level, threads: dict(set=name, level=int(level), threads=threads, builds=[build("old", True), build("new", good)])
        options = type("Options", (), {"sets": None, "levels": "2", "threads": None, "json": None, "data": None})
        check(f"trial.py, {'the same' if good else 'something else'}", ends(tool.measure, options) == int(not good))


def no_avx2(work):
    """One instruction that a processor without AVX2 lacks, anywhere in a program, has to be found, unless it is in a function that asks before. And not what only looks like one."""
    tool = load("tools/no_avx2.py")
    path = os.path.join(work, "program")

    def program(*functions):
        """For Linux, with nothing in it but these functions, and the map that LLD writes."""
        code, where = b"", []
        for name, instructions in functions:
            where.append((0x1000 + len(code), name))
            code += bytes.fromhex(instructions) + b"\xc3" + b"\xcc" * 3
        names = b"\0.text\0.names\0"
        part = lambda name, kind, flags, at, begin, size: struct.pack("<IIQQQQIIQQ", name, kind, flags, at, begin, size, 0, 0, 1, 0)
        head = b"\x7fELF\x02\x01\x01" + bytes(9) + struct.pack("<HHIQQQIHHHHHH", 3, 62, 1, 0x1000, 0, 64 + len(code) + len(names), 0, 64, 0, 0, 64, 3, 2)
        parts = part(0, 0, 0, 0, 0, 0) + part(1, 1, 6, 0x1000, 64, len(code)) + part(7, 3, 0, 0, 64 + len(code), len(names))
        with open(path, "wb") as f:
            f.write(head + code + names + parts)
        with open(path + ".map", "w") as f:
            f.write("".join(f"{at:16x} {at:16x} {5:8x}     1                 {name}\n" for at, name in where))

    fine = "660f3800c1 f30fb8c0 f20f38f0c0 f30fbcc0 0fbdc0 48b8c5f1fec0c5f1fec0 660f3a0fc108 0f1f440000"  # pshufb, popcnt, crc32, "rep bsf", bsr, a number that looks like vpaddd, palignr, a gap
    sha = "0f38cbc1"
    addresses = "8f100000 c4100000 c5100000 62100000"  # places nearby, as in a table for `switch`
    for what, functions, good in [
        ("nothing newer", [("a", fine), ("b", fine)], True),
        *((f"{name} in the middle", [("a", fine), ("b", fine + code + fine), ("c", fine)], False) for name, code in [
            ("AVX", "c5f1fec0"), ("AVX2 at the end of a table", "c4e27d58c0"), ("AVX-512", "62f17c4858c1"), ("LZCNT", "f30fbdc0"), ("BMI", "c4e271f7c0"), ("ANDN", "c4e278f2c1"), ("MOVBE", "0f38f000"),
            ("FMA", "c4e2f1b8c2"), ("AES", "660f38dcc1"), ("PCLMUL", "660f3a44c100"), ("SHA", sha)]),
        ("SHA where the processor is asked", [("_ZN11furl_engine4base6sha25618add_blocks_quickly17hE", fine + sha), ("b", fine)], True),
        ("SHA in the function behind that one", [("_ZN11furl_engine4base6sha25618add_blocks_quickly17hE", fine), ("b", sha)], False),
        ("AVX where only SHA is asked for", [("_ZN11furl_engine4base6sha25618add_blocks_quickly17hE", "c5f1fec0")], False),
        ("a table of addresses that look like newer instructions", [("a", fine), ("$LN76", addresses), ("b", fine)], True),
        ("the same in a function", [("a", fine), ("b", addresses)], False),
        ("AVX where the name is that of a table", [("a", fine), ("$LN76", "c5f1fec0")], False),
        ("no code", [], False),
    ]:
        program(*functions)
        r = ends(tool.look, path, "all_that_need_more")
        check(f"no_avx2.py, {what}: {r}", r == (not good))
    for what, code, needs in [("AVX-512, a short distance", "62f17c48104001", "AVX-512"), ("AVX-512, a long one", "62f17c48108000010000", "AVX-512"), ("AVX-512, on the stack", "62f17c48104c2401", "AVX-512"),
                              ("AVX-512 with a number", "62f3fd4800400103", "AVX-512"), ("AVX, a short distance", "c5fc104001", "AVX"), ("XOP with a number of four bytes", "8fea7810c001000000", "XOP")]:
        r = tool.decode(bytes.fromhex(code) + bytes(16), 0)
        check(f"no_avx2.py, how long an instruction is, {what}: {r}", r == (len(code) // 2, needs))

    def beginning(windows, functions, order, early=0):
        """A program with these functions, the first of which is where it begins, and a table with those that are called before main()."""
        code, where = b"", {}
        for name, instructions, calls in functions:
            where[name] = 0x1000 + len(code)
            code += bytes.fromhex(instructions) + b"".join(b"\xe8" + calls_to.to_bytes(4, "little") for calls_to in [0] * len(calls)) + b"\xc3" + b"\xcc" * 3
        code = bytearray(code)
        for name, instructions, calls in functions:
            at = where[name] - 0x1000 + len(instructions.replace(" ", "")) // 2
            for i, to in enumerate(calls):
                struct.pack_into("<i", code, at + 5 * i + 1, where[to] - 0x1000 - (at + 5 * i + 5))
        library = lambda name: "libcmt:x.obj" if name.startswith("crt") else "furl:y.obj"
        if windows:
            base, table = 0x140000000, struct.pack(f"<{len(order) + 2}Q", 0, *(0x140000000 + where[n] for n in order), 0)
            head = bytearray(b"MZ".ljust(60, b"\0") + struct.pack("<I", 64) + struct.pack("<4sHHIIIHH", b"PE", 0x8664, 2, 0, 0, 0, 240, 0) + bytes(240))
            struct.pack_into("<I", head, 64 + 40, 0x1000)
            struct.pack_into("<Q", head, 64 + 48, base)
            for part, at, begin, size, how in ((b".text", 0x1000, 1024, len(code), 0x60000020), (b".rdata", 0x9000, 1024 + len(code), len(table), 0x40000040)):
                head += struct.pack("<8sIIIIIIHHI", part, size, at, size, begin, 0, 0, 0, 0, how)
            whole = bytes(head).ljust(1024, b"\0") + code + table
            lines = [f" 0001:{at - 0x1000:08x}       {n}   {base + at:016x} f   {library(n)}" for n, at in where.items()]
            lines += [f" 0002:{at - 0x9000:08x}       {n}   {base + at:016x}     libcmt:x.obj" for n, at in (("__xi_a", 0x9000), ("__xi_z", 0x9000 + len(table)))]
        else:
            put = b"".join(struct.pack("<QQq", 0x9000 + 8 * i, 8, where[n]) for i, n in enumerate(order)) + struct.pack("<QQq", 0x9900, early or 8, 0x1000)
            names, head = b"\0.text\0.names\0.x\0", b"\x7fELF\x02\x01\x01" + bytes(9)
            pieces = [bytes(code), put, names]
            at = [64 + sum(map(len, pieces[:i])) for i in range(4)]
            part = lambda name, kind, flags, place, begin, size: struct.pack("<IIQQQQIIQQ", name, kind, flags, place, begin, size, 0, 0, 1, 0)
            parts = [part(0, 0, 0, 0, 0, 0), part(1, 1, 6, 0x1000, at[0], len(code)), part(7, 3, 0, 0, at[2], len(names)), part(14, 4, 2, 0x8000, at[1], len(put)), part(14, 14, 3, 0x9000, at[0], 8 * len(order))]
            whole = head + struct.pack("<HHIQQQIHHHHHH", 3, 62, 1, 0x1000, 0, at[3], 0, 64, 0, 0, 64, len(parts), 2) + b"".join(pieces) + b"".join(parts)
            lines = [f"{at:16x} {at:16x} {5:8x}     1                 {n}" for n, at in where.items()]
        with open(path, "wb") as f:
            f.write(whole)
        with open(path + ".map", "w") as f:
            f.write("\n".join(lines) + "\n")

    new = "f30fbdc0"  # lzcnt, which nobody may use there
    for windows in (True, False):
        start, first = ("crt_start", "crt_first") if windows else ("_start", "furl_prepare")
        usual = {start: (fine, [first, "main"]), first: (fine, []), "main": (new, []), "xlook_at_processorx": (fine, ["helper"]), "helper": (fine, []), "later": (new, [])}
        table = [first, "xlook_at_processorx", "later"] if windows else ["xlook_at_processorx", "later"]
        for what, changed, order, early, good in [
            ("newer instructions only after it", {}, table, 0, True),
            ("in the check itself", {"xlook_at_processorx": (new, ["helper"])}, table, 0, False),
            ("in what the check calls", {"helper": (new, [])}, table, 0, False),
            ("where the program begins", {start: (new, [first, "main"])}, table, 0, False),
            ("in what the start calls", {first: (new, [])}, table, 0, False),
            ("another function before the check", {}, ["helper", *table], 0, None),
            ("no check", {}, table[:-2] + ["later"], 0, None),
            *([] if windows else [("something for the loader before everything", {}, table, 37, None)]),
        ]:
            beginning(windows, [(n, *x) for n, x in {**usual, **changed}.items()], order, early)
            r = ends(tool.look, path, "that_begin_first")
            check(f"no_avx2.py begins, {'Windows' if windows else 'Linux'}, {what}: {r}", isinstance(r, str) if good is None else r == (not good))
    usual = b"some code \xf7\xc3\x28\x01\0\0 more code"
    for what, code, good in [("a usual program", usual, True), ("one that does not look", b"some code", False), ("one that looks twice", usual * 2, False)]:
        with open(path, "wb") as f:
            f.write(code)
        r = ends(tool.pretend, path, path + "2")
        with open(path + "2" if good else path, "rb") as f:
            changed = f.read() == usual.replace(b"\x28\x01\0", b"\x28\x01\x40")
        check(f"no_avx2.py, a program that is to believe that there is no AVX2, {what}: {r}", changed if good else "does not look at the processor" in str(r))


def main():
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")  # it prints signs that a file may not take
    for tool in [suite, fuzz, linux, check_all, app_test, corpora, disks, readers, public, behind, evidence, no_avx2, *([compare, trial, scale, benchlock] if os.name == "nt" else [])]:  # benchmarks run on Windows only
        with tempfile.TemporaryDirectory(prefix="furl-selftest-") as work:
            tool(work)
    print("\n".join("WRONG: " + x for x in wrong) or "all of them notice what is wrong")
    sys.exit(bool(wrong))


if __name__ == "__main__":
    main()
