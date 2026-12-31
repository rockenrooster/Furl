"""Makes the ZPAQ archives in this folder: python zpaq.py ZPAQ ZPAQD ZPAQFRANZ

The programs are zpaq 7.15 and zpaqd 7.15 by Matt Mahoney and zpaqfranz 66.8 by Franco Corbelli. What is in the files is calculated, here and in `tests/formats/zpaq.rs`, so nothing of anybody is in there, but for the
programs that unpack it. Those of zpaq are in the public domain. The one for Zstandard in zpaqfranz.zpaq is Copyright (c) 2022-2025 Franco Corbelli, under the MIT License:
https://github.com/fcorbelli/zpaqfranz"""
import os, shutil, struct, subprocess, sys, tempfile, time

ZPAQ, ZPAQD, FRANZ = map(os.path.abspath, sys.argv[1:4])
HERE = os.path.dirname(os.path.abspath(__file__))


def text(first, count):
    return "".join(f"{i} times {i * i % 97} is {i * i * i % 1009}\n" for i in range(first, first + count)).encode()


def code(count):
    """Calls of three functions from many places, as programs for x86 have them."""
    out = b""
    for i in range(count):
        out += b"\x55\x8b\xec" + bytes([i % 7]) + b"\xe8" + struct.pack("<i", 40 * (i % 3) - len(out) - 9)
    return out


def run(*args):
    done = subprocess.run(args, capture_output=True, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    assert done.returncode == 0, (args, done.stdout[-500:], done.stderr[-500:])


def put(name, data, when=1735732800):  # 2025-01-01 12:00
    os.makedirs(os.path.dirname(name) or ".", exist_ok=True)
    with open(name, "wb") as f:
        f.write(data)
    os.utime(name, (when, when))


os.chdir(tempfile.mkdtemp())
# Every program that zpaq has for its transforms: LZ77 in bits for blocks up to 16 MB and for each larger size, in bytes, the block sort, and calls in programs, with all others and alone.
put("both", text(1, 12) + code(12))
for n, method in enumerate(
    [f"s{size},{kind},4,0,1,15" for size in range(4, 12) for kind in (1, 5)]
    + [f"s4,{kind},{least},0,1,15" for kind, least in ((2, 3), (6, 5))]
    + [f"s{size},{kind}" for size in (4, 5) for kind in (3, 7)]
    + ["s4,4"]
):
    os.replace("both", f"{n:02}")
    run(ZPAQ, "a", "programs.zpaq", f"{n:02}", "-method", method)
    os.replace(f"{n:02}", "both")

# All nine parts that models can have, in a model of our own, and two that zpaq makes. The second one has files that follow each other in a block.
put(
    "all.cfg",
    b"""comp 4 9 0 0 12
  0 const 140  1 cm 9 200  2 icm 3  3 match 8 11  4 isse 5 2  5 isse 6 4  6 avg 1 3 90  7 mix2 4 5 6 20 240
  8 mix 9 0 8 24 255  9 sse 9 8 16 200  10 mix 0 0 10 16 0  11 mix2 8 10 9 24 255
hcomp
  c-- *c=a b=c a=*c d= 1 *d=a a=0 d= 2 hash *d=a b++ d= 4 hash *d=a b++ d= 5 hash *d=a d= 3 *d=a
  a=*c a>>= 5 a<<= 4 d= 7 *d=a a=*c d= 8 *d=a d= 9 a&= 1 a<<= 8 *d=a
  halt
end
""",
)
put("a", text(100, 40)), put("b", code(40)), put("c", text(120, 40))
run(ZPAQD, "c", "all.cfg", "models.zpaq", "a", "b", "c")
run(ZPAQ, "a", "models.zpaq", "a", "-method", "s0,0w2c0,1010,255i1c256ci1,1,1,1,2ac0,0,1003,255i1c0,3i1mm16ts19t0")
run(ZPAQ, "a", "models.zpaq", "c", "-method", "s0,2,5,0,3,18c0,0,511i2")

# An archive that keeps versions, one that is encrypted and lies in two parts, and one of zpaqfranz, whose usual method is Zstandard.
steps = [
    {"f/a.txt": text(1, 60), "f/b.bin": code(60), "f/goes": b"goes", "f/ä 日本 😀.txt": b"names", "f/empty": b"", "f/sub/same": text(500, 30)},
    {"f/a.txt": text(1, 60) + text(200, 30), "f/goes": None, "f/moved/b.bin": code(60), "f/b.bin": None},
    {"f/goes": b"is back", "f/sub/same": None, "f/empty": b"no more"},
]
for name, more in (("versions.zpaq", []), ("secret_?.zpaq", ["-key", "secret"]), ("zpaqfranz.zpaq", ["-comment"])):
    shutil.rmtree("f", ignore_errors=True)
    for n, step in enumerate(steps):
        for path, data in step.items():
            if data is None:
                os.remove(path)
            else:
                put(path, data, 1735732800 + n)
        for folder, _, _ in os.walk("f", topdown=False):
            if not os.listdir(folder):
                os.rmdir(folder)
        how = [f"-m{(1, 3, 5)[n]}"] if name != "zpaqfranz.zpaq" else ["-sha256", "-nolfast"]
        run(FRANZ if "franz" in name else ZPAQ, "a", name, "f", *how, *(more + [f"step {n}"] if more == ["-comment"] else more))
        if name.startswith("secret") and n == 1:
            break
        time.sleep(1.1)
    if "franz" in name:
        # what is smaller than the program for Zstandard is only stored
        put("f/long.txt", 9 * text(1000, 90))
        run(FRANZ, "a", name, "f", *how, "-comment", "a long one")
for name in sorted(os.listdir(".")):
    if name.endswith(".zpaq"):
        shutil.copyfile(name, os.path.join(HERE, name))
        print(name, os.path.getsize(name))
