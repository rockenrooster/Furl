#!/usr/bin/env python3
"""Makes the volumes in volumes.furl. Needs Linux (WSL will do), root and ntfs-3g:

    python3 make.py FOLDER          then: furl a -3 volumes.furl FOLDER/*

NAME.img is a volume with NTFS that people have worked with: files that lie in many pieces, others that have gone, and those that Windows keeps its
memory in. Every line in a file says to which one it belongs, so that a test can tell what a cluster is about without knowing anything of NTFS. NAME.map is what
ntfscat says about which clusters are in use.
"""
import os, shutil, subprocess, sys


def content(name, size):
    lines, n, k = [], 0, 0
    while n < size:
        lines.append(f"{name}:{k:07}\n")
        n += len(lines[-1])
        k += 1
    return "".join(lines).encode()[:size]


def make(folder, name, megabytes, sector, cluster, pieces):
    image, at = os.path.join("/tmp", name + ".img"), "/tmp/furl-" + name
    with open(image, "wb") as f:
        f.truncate(megabytes << 20)
    run = lambda *a: subprocess.run(a, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    run("mkntfs", "-F", "-Q", "-s", str(sector), "-c", str(cluster), "-L", "Furl test", image)
    os.makedirs(at, exist_ok=True)
    run("ntfs-3g", image, at)

    def write(path, size):
        os.makedirs(os.path.dirname(os.path.join(at, path)), exist_ok=True)
        with open(os.path.join(at, path), "wb") as f:
            f.write(content(path, size))

    for i in range(60):
        write(f"Docs/one of many files with longer names, number {i}.txt", 10 + 15 * i)
    # three that grow at the same time, so that each of them lies in many pieces
    os.sync()
    names = ["pagefile.sys", "Docs/letter.txt", "gone.txt"]
    data = [content(n, pieces * cluster) for n in names]
    files = [open(os.path.join(at, n), "wb", buffering=0) for n in names]
    for k in range(pieces):
        for f, d in zip(files, data):
            f.write(d[k * cluster:(k + 1) * cluster])
    for f in files:
        f.close()
    write("hiberfil.sys", 100_000)
    write("filler.txt", (megabytes << 20) // 4)
    write("SwapFile.sys", 40_000)
    write("Docs/pagefile.sys", 30_000)
    write("Docs/tiny.txt", 60)
    os.sync()
    os.remove(f"{at}/filler.txt")
    os.remove(f"{at}/gone.txt")
    os.sync()
    run("umount", at)
    os.rmdir(at)
    with open(os.path.join(folder, name + ".map"), "wb") as f:
        subprocess.run(["ntfscat", "-i", "6", image], check=True, stdout=f)
    shutil.move(image, os.path.join(folder, name + ".img"))
    image = os.path.join(folder, name + ".img")
    info = subprocess.run(["ntfsinfo", "-v", "-F", "pagefile.sys", image], capture_output=True, text=True).stdout
    print(name, "attributes of the page file:", info.count("Dumping attribute"), "list" if "ATTRIBUTE_LIST" in info else "no list")


os.makedirs(sys.argv[1], exist_ok=True)
make(sys.argv[1], "small clusters", 6, 512, 512, 700)
make(sys.argv[1], "large sectors", 12, 4096, 4096, 60)
