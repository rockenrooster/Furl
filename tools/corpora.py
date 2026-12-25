"""The test data: whether it is what it was, and the master copies of it.

    python tools/corpora.py check [NAME...]       compares files and checksums on the working disk (FURL_DATA) with bench/corpora.json
    python tools/corpora.py pack NAME...          writes down what a new one consists of, and makes its master copy
    python tools/corpora.py restore [NAME...]     brings back from the master copies what is missing on the working disk
    python tools/corpora.py masters [NAME...]     reads the master copies and compares them, too

Master copies are TAR files in corpora\\ of the main folder of the project, which git ignores, one for each name. That folder may lie in a pool of
StableBit DrivePool: it is only read and written there front to back, by one thread, and nothing is mapped. Times are kept to 100 ns, because they
are a part of every archive. NAME is a path below FURL_DATA, such as corpora/py; bench/sets.json has the sets that measurements are made with.
"""
import concurrent.futures, hashlib, json, os, sys, tarfile, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock, sets as data

LIST = os.path.join(data.ROOT, "bench", "corpora.json")
MASTERS = os.environ.get("FURL_MASTERS", r"D:\Stuff\DevFolder\Compression\corpora")
STEP = 4 << 20


def files_of(name):
    """Names below the folder (or the file itself), in an order that is the same everywhere."""
    root = os.path.join(data.DATA, name)
    if os.path.isfile(root):
        return [("", root)]
    found = [os.path.join(d, f) for d, _, names in os.walk(root) for f in names]
    return sorted((os.path.relpath(p, root).replace("\\", "/"), p) for p in found)


def digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while b := f.read(STEP):
            h.update(b)
    return h.hexdigest()


def describe(name):
    """Files, bytes and one checksum of all names, sizes, times and contents."""
    files = files_of(name)
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        sums = list(pool.map(lambda x: digest(x[1]), files))
    all_, size = hashlib.sha256(), 0
    for (short, path), s in zip(files, sums):
        st = os.stat(path)
        size += st.st_size
        all_.update(f"{short}\0{st.st_size}\0{st.st_mtime_ns // 100}\0{s}\n".encode())
    return dict(files=len(files), bytes=size, sha256=all_.hexdigest())


def master_of(name):
    return os.path.join(MASTERS, name.replace("/", "~") + ".tar")


def copy(source, target):
    """With ordinary reads and writes of one thread, and a checksum on the way."""
    h = hashlib.sha256()
    with open(source, "rb") as f, open(target, "wb") as g:
        while b := f.read(STEP):
            h.update(b)
            g.write(b)
    return h.hexdigest()


def pack(name):
    os.makedirs(MASTERS, exist_ok=True)
    known = describe(name)
    with tempfile.TemporaryDirectory(prefix="furl-master-", dir=os.path.join(data.DATA)) as work:
        made = os.path.join(work, "x.tar")
        with tarfile.open(made, "w", format=tarfile.PAX_FORMAT) as t:
            for short, path in files_of(name):
                info = t.gettarinfo(path, short or os.path.basename(path))
                info.uid = info.gid = 0
                info.uname = info.gname = ""
                ns = os.stat(path).st_mtime_ns
                info.pax_headers = {"mtime": f"{ns // 10**9}.{ns % 10**9 // 100:07}"}
                with open(path, "rb") as f:
                    t.addfile(info, f)
        known["master"] = copy(made, master_of(name))
        known["master_bytes"] = os.path.getsize(made)
    return known


def restore(name, known):
    root, single = os.path.join(data.DATA, name), None
    with tarfile.open(master_of(name), "r|") as t:
        for info in t:
            single = known["files"] == 1 and "/" not in info.name and info.name == os.path.basename(name)
            path = root if single else os.path.join(root, info.name)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with t.extractfile(info) as f, open(path, "wb") as g:
                while b := f.read(STEP):
                    g.write(b)
            seconds, part = info.pax_headers["mtime"].split(".")
            ns = int(seconds) * 10**9 + int(part) * 100
            os.utime(path, ns=(ns, ns))


def main():
    if len(sys.argv) < 2 or sys.argv[1] not in ("check", "pack", "restore", "masters"):
        sys.exit(__doc__)
    benchlock.normal_io_priority()
    what, names = sys.argv[1], sys.argv[2:]
    listed = json.load(open(LIST, encoding="utf-8")) if os.path.exists(LIST) else {}
    bad = 0
    for name in names or list(listed):
        start = time.perf_counter()
        if what == "pack":
            listed[name] = pack(name)
            with open(LIST, "w", encoding="utf-8", newline="\n") as f:
                f.write("{\n" + ",\n".join(f" {json.dumps(n)}: {json.dumps(x)}" for n, x in sorted(listed.items())) + "\n}\n")
            verdict = f"{listed[name]['files']:,} files, {listed[name]['bytes']:,} bytes"
        elif what == "masters":
            verdict = "good" if digest(master_of(name)) == listed[name]["master"] else "DIFFERENT"
        else:
            there = os.path.exists(os.path.join(data.DATA, name))
            if what == "restore" and not there:
                restore(name, listed[name])
                there = True
            now = describe(name) if there else {}
            verdict = "good" if there and all(listed[name][k] == v for k, v in now.items()) else "MISSING" if not there else "DIFFERENT"
        bad += verdict in ("DIFFERENT", "MISSING")
        print(f"{name:28}{verdict}   {time.perf_counter() - start:.1f} s", flush=True)
    sys.exit(bad != 0)


if __name__ == "__main__":
    main()
