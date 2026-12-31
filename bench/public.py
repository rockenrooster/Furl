"""Benchmarks that everybody can repeat: data that others have published, fetched from where it lies, checked, and measured.

    python bench/public.py list                                   what there is, where it comes from and how large it is
    python bench/public.py get FOLDER [NAME...]                   fetches it (1.2 GB) and unpacks it below FOLDER (4 GB), whatever is not there yet
    python bench/public.py programs FOLDER                        fetches the programs to compare with, 5 MB, from those who make them: zstd, xz, Brotli, LZ4 and ZPAQ (bench/programs.json)
    python bench/public.py check FOLDER [NAME...]                 whether what is there is what was measured, by SHA-256
    python bench/public.py measure FOLDER [NAME...] [-- OPTION...] checks it, then bench/compare.py measures Furl, 7-Zip and zstd and compares every byte that comes out again;
                                                                  options are those of compare.py, such as -n 3 --furl PATH --7z PATH --programs FOLDER. At the end: your sizes beside the published ones, and the means
    python bench/public.py note FOLDER [NAME...]                  for whoever adds a set: writes down what has been fetched and unpacked

bench/public.json is the list. Nothing in there is ours, and nothing of it is passed on with Furl; whose it is and on what terms stands beside each. Programs in it are only packed, never run. A download has to have
the size and the checksum of the list before it is opened. If a server packs its files anew, the contents still tell: `check` looks at names, sizes and contents, not at dates.
Needs Python 3.12 or newer and nothing else; `measure` needs Windows, 7-Zip and at least zstd of the programs.
"""
import bz2, concurrent.futures, contextlib, gzip, hashlib, http.client, json, lzma, math, os, shutil, subprocess, sys, tarfile, time, urllib.error, urllib.request, zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
LIST = os.path.join(HERE, "public.json")
PROGRAMS = os.path.join(HERE, "programs.json")
PUBLISHED = os.path.join(os.path.dirname(HERE), "docs", "benchmarks-public.json")
STEP = 1 << 20
DATE = 946684800  # 1 January 2000: for files that come without a date


def digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while b := f.read(STEP):
            h.update(b)
    return h.hexdigest()


def fetch(part, to):
    """A file from the network, complete and right, or none at all."""
    new = to + ".part"
    ask = urllib.request.Request(part["url"], headers={"User-Agent": "Mozilla/5.0 (benchmark data)"})
    for wait in (5, 30, 120, None):  # a server that is busy, or a connection that breaks off
        try:
            with urllib.request.urlopen(ask, timeout=120) as r, open(new, "wb") as f:
                shutil.copyfileobj(r, f, STEP)
            break
        except (OSError, http.client.HTTPException) as e:
            if wait is None or isinstance(e, urllib.error.HTTPError) and e.code < 500 and e.code != 429:
                raise
            time.sleep(wait)
    found = {"bytes": os.path.getsize(new), "sha256": digest(new)}
    if "sha256" in part and any(part[k] != v for k, v in found.items()):
        os.remove(new)
        raise ValueError(f"{part['url']} is not what it was: {found}")
    os.replace(new, to)
    return found


def opened(path, how):
    """A packed file, to read what is in it."""
    if how == "zst":
        try:
            from compression import zstd  # since Python 3.14
            return zstd.open(path)
        except ImportError:
            return contextlib.closing(subprocess.Popen(["zstd", "-q", "-d", "-c", path], stdout=subprocess.PIPE).stdout)
    return {"gz": gzip.open, "xz": lzma.open, "bz2": bz2.open, "file": open}[how](path, "rb")


def inside(folder, name):
    """Where a file of an archive goes: never out of its folder."""
    path = os.path.abspath(os.path.join(folder, name))
    if not path.startswith(os.path.abspath(folder) + os.sep):
        raise ValueError(f"{name} leads out of {folder}")
    return path


def write(source, path, time=DATE):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "xb") as f:
        shutil.copyfileobj(source, f, STEP)
    os.utime(path, (time, time))


def unpack(path, part, target):
    """`target` is the file itself if a set is only one, or else the folder. Links and empty folders are left out."""
    how = part["how"]
    place = os.path.join(target, part["to"]) if "to" in part else target
    if how == "zip":
        with zipfile.ZipFile(path) as z:
            for info in z.infolist():
                if not info.is_dir():
                    with z.open(info) as f:
                        write(f, inside(place, info.filename), DATE)
    elif how.startswith("tar."):
        with opened(path, how[4:]) as f, tarfile.open(fileobj=f, mode="r|") as t:
            for info in t:
                if info.isreg():
                    write(t.extractfile(info), inside(place, info.name), int(info.mtime))
    else:
        with opened(path, how) as f:
            write(f, place)


def files_of(target):
    if os.path.isfile(target):
        return [("", target)]
    found = [os.path.join(d, f) for d, _, names in os.walk(target) for f in names]
    return sorted((os.path.relpath(p, target).replace("\\", "/"), p) for p in found)


def describe(target):
    """Files, bytes, and one checksum of all names, sizes and contents."""
    files = files_of(target)
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        sums = list(pool.map(lambda x: digest(x[1]), files))
    all_, size = hashlib.sha256(), 0
    for (short, path), s in zip(files, sums):
        n = os.path.getsize(path)
        size += n
        all_.update(f"{short}\0{n}\0{s}\n".encode())
    return {"files": len(files), "bytes": size, "contents": all_.hexdigest()}


def right(x, now):
    return all(x.get(k) == v for k, v in now.items())


def get(name, x, folder, note=False):
    """Downloads go to a folder of their own and are deleted once they are unpacked. A set takes its name when it is complete."""
    target, work = os.path.join(folder, name), os.path.join(folder, "downloads", name)
    if os.path.exists(target):
        return "is there already"
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    new = os.path.join(work, "new")
    for i, part in enumerate(x["parts"]):
        packed = os.path.join(work, str(i))
        found = fetch(part, packed)
        if note:
            part.update(found)
        unpack(packed, part, new)
        os.remove(packed)
    for inner in x.get("then", []):  # what is packed once more inside
        path = inside(new, inner)
        with opened(path, inner.rpartition(".")[2]) as f:
            write(f, path.rpartition(".")[0])
        os.remove(path)
    if only := x.get("only"):  # a set that is one file out of an archive
        new = inside(new, only)
    now = describe(new)
    if note:
        x.update(now)
    elif not right(x, now):
        raise ValueError(f"{name}: not what was measured: {now}")
    os.replace(new, target)
    shutil.rmtree(work)
    return "good"


def programs(folder):
    """Only the programs themselves, out of the packages of those who make them."""
    with open(PROGRAMS, encoding="utf-8") as f:
        wanted = json.load(f)
    os.makedirs(folder, exist_ok=True)
    for name, x in wanted.items():
        packed, target = os.path.join(folder, name + ".zip"), os.path.join(folder, name + ".exe")
        fetch(x, packed)
        with zipfile.ZipFile(packed) as z, z.open(x["exe"]) as f, open(target, "wb") as to:
            shutil.copyfileobj(f, to, STEP)
        os.remove(packed)
        print(f"{name} {x['version']}: good", flush=True)


def save(sets):
    with open(LIST, "w", encoding="utf-8", newline="\n") as f:
        json.dump(sets, f, indent=1, ensure_ascii=False)
        f.write("\n")


def beside(mine):
    """Sizes do not depend on the PC, times do. A few bytes come from dates, though: when an archive was made, and when a folder was."""
    if not os.path.exists(PUBLISHED):
        return
    with open(PUBLISHED, encoding="utf-8") as f:
        theirs = json.load(f)["inputs"]
    with open(mine, encoding="utf-8") as f:
        mine = json.load(f)["inputs"]
    print(f"{'':50}{'your size':>15}{'published':>15}")
    for name, x in mine.items():
        for tool, t in x["tools"].items():
            if old := theirs.get(name, {}).get("tools", {}).get(tool):
                more = t["size"] / old["size"] - 1
                print(f"{name + ': ' + tool:50}{t['size']:15,}{old['size']:15,}{'' if abs(more) < .0002 else f'   not the same, {more:+.2%}'}")


def in_short(mine):
    """The means, as a table in Markdown. They are geometric ones, so each set counts the same, however large it is."""
    with open(mine, encoding="utf-8") as f:
        inputs = json.load(f)["inputs"]
    for x in inputs.values():
        # some programs need tar for a folder, which makes them no other ones
        x["tools"] = {name.removeprefix("tar + "): t for name, t in x["tools"].items()}
    mean = lambda values: math.exp(sum(map(math.log, values)) / len(inputs))
    ultra = "7-Zip -mx9"
    tools = [t for t in next(iter(inputs.values()))["tools"] if all(t in x["tools"] for x in inputs.values())]
    lines = [f"| Mean of {len(inputs)} sets | Size against 7-Zip Ultra | Pack 1 GB | Unpack 1 GB |", "|---|---:|---:|---:|"]
    for t in tools:
        size = mean(x["tools"][t]["size"] / x["tools"][ultra]["size"] for x in inputs.values()) - 1 if ultra in tools else 0
        pack, unpack = (mean(x["tools"][t][what][0] / x["bytes"] for x in inputs.values()) * 1e9 for what in ("pack", "unpack"))
        lines.append(f"| {t} | {size:+.1%} | {pack:.1f} s | {unpack:.1f} s |")
    first = next(iter(inputs.values()))
    lines += ["", f"{first['furl'].replace('furl', 'Furl')}, {first['threads']} threads"]
    return "\n".join(lines)


def main():
    words = sys.argv[1:]
    options = words[words.index("--") + 1:] if "--" in words else []
    words = words[:words.index("--")] if "--" in words else words
    with open(LIST, encoding="utf-8") as f:
        sets = json.load(f)
    if words == ["list"]:
        for name, x in sets.items():
            print(f"{name}: {x['what']}\n    from {x['by']}, {x['page']}\n    terms: {x['terms']}\n    download {sum(p['bytes'] for p in x['parts']):,} bytes; {x['files']:,} files, {x['bytes']:,} bytes")
        return
    if len(words) == 2 and words[0] == "programs":
        return programs(words[1])
    if len(words) < 2 or words[0] not in ("get", "check", "measure", "note"):
        sys.exit(__doc__)
    what, folder, *names = words
    if unknown := [n for n in names if n not in sets]:
        sys.exit(f"not in the list: {', '.join(unknown)}")
    names, bad = names or list(sets), []
    os.makedirs(folder, exist_ok=True)

    def one(name):
        target = os.path.join(folder, name)
        try:
            if what in ("get", "note"):
                return get(name, sets[name], folder, what == "note")
            return "MISSING" if not os.path.exists(target) else "good" if right(sets[name], describe(target)) else "DIFFERENT"
        except (OSError, ValueError, tarfile.TarError, zipfile.BadZipFile, lzma.LZMAError, EOFError) as e:
            return f"FAILED: {e}"

    with concurrent.futures.ThreadPoolExecutor(4 if what in ("get", "note") else 1) as pool:
        for name, said in zip(names, pool.map(one, names)):
            print(f"{name:20}{said}", flush=True)
            if not said.startswith(("good", "is there")):
                bad.append(name)
    if what == "note":
        save(sets)
    if bad:
        sys.exit(f"not right: {', '.join(bad)}")
    if what == "measure":
        out = os.path.join(folder, "results.json")
        paths = [os.path.join(folder, n) for n in names]
        code = subprocess.run([sys.executable, os.path.join(HERE, "compare.py"), "--json", out, "--others", os.path.join(folder, "others.json"), *options, *paths]).returncode
        if code:
            sys.exit(code)
        beside(out)
        short = in_short(out)
        print("\n" + short)
        # what GitHub shows on the page of a run, see .github/workflows/benchmark.yml
        if page := os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(page, "a", encoding="utf-8") as f:
                f.write(short + "\n")


if __name__ == "__main__":
    main()
