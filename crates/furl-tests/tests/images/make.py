#!/usr/bin/env python3
"""Makes the volumes in volumes.furl, and the drives in drives.furl. Needs Linux (WSL will do), root and ntfs-3g:

    python3 make.py FOLDER          then: furl a -3 volumes.furl FOLDER/*
    python3 make.py FOLDER drives   then: furl a -3 drives.furl FOLDER/*

NAME.img is a volume with NTFS that people have worked with: files that lie in many pieces, others that have gone, and those that Windows keeps its
memory in. Every line in a file says to which one it belongs, so that a test can tell what a cluster is about without knowing anything of NTFS. NAME.map is what
ntfscat says about which clusters are in use.

The drives have everything on them that is no ordinary file, for those who look into them. All files have lines like that as well.
"""
import os, shutil, struct, subprocess, sys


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


def run(*a):
    subprocess.run(a, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def write(top, path, size):
    os.makedirs(os.path.dirname(os.path.join(top, path)), exist_ok=True)
    with open(os.path.join(top, path), "wb") as f:
        f.write(content(path, size))


def ordinary(top):
    for path, size in [("hello.txt", 30), ("sub/deep/gr\u00f6\u00dfe.txt", 5000), ("sub/large.txt", 700_000), ("empty.txt", 0)]:
        write(top, path, size)
    os.link(top + "/hello.txt", top + "/the same.txt")


def of_linux(folder):
    """Two names that are the same for Windows, a link, a pipe, and a folder with the name that 7-Zip's library gives to what Linux keeps for itself."""
    image, top = os.path.join(folder, "ext4.img"), "/tmp/furl-drive"
    os.makedirs(top)
    ordinary(top)
    for path in ["Name.txt", "name.txt", "[SYS]/mine.txt"]:
        write(top, path, 100)
    os.symlink("hello.txt", top + "/link")
    os.mkfifo(top + "/pipe")
    with open(image, "wb") as f:
        f.truncate(8 << 20)
    run("mke2fs", "-q", "-t", "ext4", "-b", "1024", "-L", "My data", "-U", "00000000-0000-0000-0000-000000000001", "-d", top, image)
    shutil.rmtree(top)


def reparse(path, tag, data):
    os.setxattr(path, "system.ntfs_reparse_data", struct.pack("<IHH", tag, len(data), 0) + data)


def of_windows(folder):
    """A second content of a file, files that NTFS has packed or that are mostly holes, a link, and two whose content is not what one reads: Windows has packed one of them in its own way and encrypted the other."""
    image, top = os.path.join(folder, "ntfs.img"), "/tmp/furl-drive"
    with open(image, "wb") as f:
        f.truncate(8 << 20)
    run("mkntfs", "-F", "-Q", "-L", "Windows", image)
    os.makedirs(top)
    run("ntfs-3g", "-o", "streams_interface=windows,compression", image, top)
    ordinary(top)
    write(top, "[SYSTEM]/mine.txt", 100)
    with open(top + "/hello.txt:second", "wb") as f:
        f.write(b"nobody should find this in the list")
    os.mkdir(top + "/packed")
    os.setxattr(top + "/packed", "system.ntfs_attrib_be", struct.pack(">I", 0x800))
    write(top, "packed/lines.txt", 300_000)
    with open(top + "/holes.txt", "wb") as f:
        f.truncate(2_000_000)
        # Windows only leaves out whole 64 KB, and the library of 7-Zip takes no others
        f.seek(23 << 16)
        f.write(content("holes.txt", 1 << 16))
    target = "hello.txt".encode("utf-16le")
    open(top + "/link", "wb").close()
    reparse(top + "/link", 0xA000000C, struct.pack("<HHHHI", 0, len(target), 0, len(target), 1) + target)
    # as `compact /exe:lzx` leaves it: a hole with the right size, and the packed content beside it
    with open(top + "/by Windows.txt", "wb") as f:
        f.truncate(100_000)
    with open(top + "/by Windows.txt:WofCompressedData", "wb") as f:
        f.write(b"packed" * 500)
    reparse(top + "/by Windows.txt", 0x80000017, struct.pack("<IIII", 1, 2, 1, 1))
    write(top, "locked.txt", 3000)
    os.sync()
    run("umount", top)
    os.rmdir(top)
    # The mark for encrypted files cannot be set like the others. It stands in the first attribute of the file's record.
    with open(image, "r+b") as f:
        data = f.read()
        name = "locked.txt".encode("utf-16le")
        at = next(i for i in range(0, len(data), 1024) if data[i:i + 4] == b"FILE" and name in data[i:i + 1024])
        first = at + struct.unpack_from("<H", data, at + 20)[0]
        there = first + struct.unpack_from("<H", data, first + 20)[0] + 32
        f.seek(there)
        f.write(struct.pack("<I", struct.unpack_from("<I", data, there)[0] | 0x4000))


os.makedirs(sys.argv[1], exist_ok=True)
if sys.argv[2:] == ["drives"]:
    of_linux(sys.argv[1])
    of_windows(sys.argv[1])
    sys.exit()
make(sys.argv[1], "small clusters", 6, 512, 512, 700)
make(sys.argv[1], "large sectors", 12, 4096, 4096, 60)
