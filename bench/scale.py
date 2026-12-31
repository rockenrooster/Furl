"""From a kilobyte to a hundred gigabytes, and from one file to a million: whether time and memory grow no faster than the data.

    python bench/scale.py PUBLIC WORK [--furl PATH] [--7z PATH] [--zstd PATH] [--json FILE] [--only "NAME;..."] [-n RUNS]

PUBLIC is the folder of bench/public.py: all contents come from the Linux kernel and VLC in there. To get more than there is, copies are made in which all letters have changed places with each other, and all digits: then nothing
repeats that did not repeat before, and it is as easy or as hard to pack. Everything is the same on every PC. WORK needs up to 250 GB for the largest one, in a new folder that is gone afterwards. What comes out is compared with what went in, every time; of the
largest sets, which would write hundreds of gigabytes, only Furl makes an archive, and `furl t` reads it.
"""
import argparse, json, os, random, shutil, string, subprocess, sys, tarfile, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import compare
from compare import benchlock, processors, run, same, scanner, size_of

MB, GB = 10**6, 10**9
# name, bytes, files; 0 files: a single one
SETS = [("1 KB", 1000, 0), ("100 KB", 100_000, 0), ("10 MB", 10 * MB, 0), ("1 GB", GB, 0), ("10 GB", 10 * GB, 0), ("100 GB", 100 * GB, 0),
        ("1,000 files", 0, 1000), ("10,000 files", 0, 10_000), ("100,000 files", 0, 100_000), ("1,000,000 files", 0, 1_000_000)]
FURL_ONLY = ("100 GB", "1,000,000 files")


def disguise(copy):
    """A table for bytes.translate. The first copy is the original."""
    table = bytearray(range(256))
    if copy:
        dice = random.Random(copy)
        for letters in string.ascii_lowercase, string.ascii_uppercase, string.digits:
            for a, b in zip(letters, dice.sample(letters, len(letters))):
                table[ord(a)] = ord(b)
    return bytes(table)


def one_file(public, path, size):
    """The kernel's source code and the programs of VLC in turns, a few megabytes of each."""
    programs = sorted((os.path.join(d, f) for d, _, names in os.walk(os.path.join(public, "vlc-3.0.21")) for f in names if f.endswith((".dll", ".exe"))), key=lambda p: (os.path.getsize(p), p))
    left, copy = size, 0
    with open(path, "wb") as out:
        while left > 0:
            table = disguise(copy)
            with open(os.path.join(public, "linux-6.12.tar"), "rb") as text:
                for program in [None, *reversed(programs)] * 4:
                    source = text if program is None else open(program, "rb")
                    part = source.read(12 * MB)[:left].translate(table)
                    if source is not text:
                        source.close()
                        part += text.read(8 * MB)[:left - len(part)].translate(table)
                    out.write(part)
                    left -= len(part)
                    if left <= 0:
                        break
            copy += 1


def many_files(public, folder, count):
    done, copy = 0, 0
    while done < count:
        table = disguise(copy)
        with tarfile.open(os.path.join(public, "linux-6.12.tar")) as t:
            for info in t:
                # 7-Zip gives another name to "aux.c", because Windows 10 takes that for a device, and then nothing could be compared
                if not info.isreg() or "/aux." in info.name:
                    continue
                path = os.path.join(folder, f"copy {copy}", *info.name.split("/")[1:])
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, "wb") as f:
                    f.write(t.extractfile(info).read().translate(table))
                done += 1
                if done == count:
                    return
        copy += 1


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    a.add_argument("public")
    a.add_argument("work")
    a.add_argument("-n", type=int, default=3, help="how often, up to a gigabyte; what is larger runs once")
    a.add_argument("--only")
    a.add_argument("--json")
    a.add_argument("--furl", default=os.path.join(root, "target", "release", "furl.exe"))
    a.add_argument("--7z", dest="seven", default=r"C:\Program Files\7-Zip\7z.exe")
    a.add_argument("--zstd", default=shutil.which("zstd") or "")
    o = a.parse_args()
    benchlock.normal_io_priority()
    tar = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32", "tar.exe")
    results = {"inputs": {}}
    if o.json and os.path.exists(o.json):
        with open(o.json, encoding="utf-8") as f:
            results = json.load(f)
    for name, size, files in SETS:
        if o.only and name not in o.only.split(";"):
            continue
        os.makedirs(o.work, exist_ok=True)
        work = tempfile.mkdtemp(prefix="furl-scale-", dir=o.work)  # nobody else's: it is deleted in the end
        source, archive, folder = (os.path.join(work, x) for x in ("in", "archive", "out"))
        try:
            many_files(o.public, source, files) if files else one_file(o.public, source, size)
            raw, count = size_of(source)
            commands = {"Furl -2": ([[o.furl, "a", "-q", "-2", archive + ".furl", source]], [[o.furl, "x", "-q", "-y", archive + ".furl", "-o", folder]], ".furl")}
            if name not in FURL_ONLY:
                if files:
                    commands["tar + zstd"] = ([[tar, "-cf", "-", "-C", work, "in"], [o.zstd, "-q", "-f", "-", "-o", archive + ".zst"]], [[o.zstd, "-q", "-d", "-c", archive + ".zst"], [tar, "-xf", "-", "-C", folder]], ".zst")
                else:
                    commands["zstd"] = ([[o.zstd, "-q", "-f", source, "-o", archive + ".zst"]], [[o.zstd, "-q", "-f", "-d", archive + ".zst", "-o", os.path.join(folder, "in")]], ".zst")
                commands["7-Zip"] = ([[o.seven, "a", "-bso0", "-bsp0", "-y", archive + ".7z", source]], [[o.seven, "x", "-bso0", "-bsp0", "-y", archive + ".7z", "-o" + folder]], ".7z")
            tools = {}
            for turn in range(o.n if raw <= GB and count < 50_000 else 1):
                for tool, (pack, unpack, end) in commands.items():
                    r = tools.setdefault(tool, dict(size=0, pack=[], unpack=[], memory=[0, 0]))
                    os.mkdir(folder)
                    wall, _, memory = run(pack)
                    r["pack"].append(wall)
                    r["size"], r["memory"][0] = os.path.getsize(archive + end), round(memory / 1e6)
                    tested = name in FURL_ONLY
                    wall, _, memory = run([[o.furl, "t", "-q", archive + end]] if tested else unpack)
                    r["unpack"].append(wall)
                    r["memory"][1] = round(memory / 1e6)
                    if tested:
                        r["tested"] = True
                    elif os.listdir(folder) != ["in"] or not same(source, os.path.join(folder, "in")):
                        sys.exit(f"{name}, {tool}: what was unpacked differs from the original in run {turn + 1}")
                    os.remove(archive + end)
                    shutil.rmtree(folder)
            for r in tools.values():
                r["pack"], r["unpack"] = round(min(r["pack"]), 3), round(min(r["unpack"]), 3)
            version = subprocess.run([o.furl, "--version"], capture_output=True, text=True).stdout.strip()
            results["inputs"][name] = dict(bytes=raw, files=count, furl=version, day=time.strftime("%Y-%m-%d"), threads=processors(), scanner=scanner(), tools=tools)
            for tool, r in tools.items():
                print(f"{name:16}{raw:16,} bytes {count:9,} files  {tool:11}{r['size']:16,}  {r['pack']:9.3f} s {raw / r['pack'] / 1e6:7,.0f} MB/s  {r['unpack']:9.3f} s {raw / r['unpack'] / 1e6:7,.0f} MB/s"
                      f"{' (tested)' if r.get('tested') else ''}  {r['memory'][0]:,} / {r['memory'][1]:,} MB", flush=True)
            if o.json:
                with open(o.json, "w", encoding="utf-8", newline="\n") as f:
                    json.dump(results, f, indent=1)
                    f.write("\n")
        finally:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
