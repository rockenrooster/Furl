"""Makes the archives in this folder with the programs of released versions of Furl. Every later version has to open them: `released_archives`
in ../archives.rs. They only need to be made again if something is to be added.

    python make.py FOLDER [VERSION...]     FOLDER/<version>/furl.exe are the programs, as in dist/Furl-<version>, always with that of 1.4.1;
                                           with versions, only theirs are made and all others stay. Photographs need Pillow.

Two were made by hand: 1.5.0-2-linux.furl by the version for Linux, from a folder with links, rights and names that Windows does not take, and 1.5.0-2-image.furl
by `furl m` from a volume in ../images.

What is in there comes from this repository or is made up, so that nobody else has rights in it. It takes every codec and transform there
was: prose, source code, UTF-16, tables, machine code, sounds and pictures of all shapes, dense and random data, streams of DEFLATE,
copies within a group and from earlier ones.
"""
import gzip, io, math, os, random, shutil, struct, subprocess, sys, tempfile, zipfile, zlib

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", "..", "..", ".."))
R = random.Random(1)


def read(name):
    with open(os.path.join(ROOT, name), "rb") as f:
        return f.read()


def sound(n, width, channels, big=False):
    out = bytearray()
    for i in range(n):
        for c in range(channels):
            v = 0.5 * math.sin(i * (0.021 + 0.01 * c)) + 0.3 * math.sin(i * 0.0037) + R.gauss(0, 0.004)
            if width == 1:
                out.append(max(0, min(255, int(128 + 100 * v))))
            else:
                out += struct.pack(">h" if big else "<h", int(12000 * v))
    return bytes(out)


def picture(w, h, channels):
    out = bytearray()
    for y in range(h):
        for x in range(w):
            for c in range(channels):
                out.append(int(120 + 60 * math.sin(x * 0.02 + c) + 40 * math.cos(y * 0.03) + R.randrange(3)) & 255)
    return bytes(out)


def png(w, h, dots):
    rows = b"".join(bytes([1]) + bytes((dots[y * w * 3 + i] - (dots[y * w * 3 + i - 3] if i >= 3 else 0)) & 255 for i in range(w * 3)) for y in range(h))
    chunk = lambda kind, b: struct.pack(">I", len(b)) + kind + b + struct.pack(">I", zlib.crc32(kind + b))
    packed = zlib.compress(rows, 6)
    parts = [packed[i:i + 8192] for i in range(0, len(packed), 8192)]
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + b"".join(chunk(b"IDAT", p) for p in parts) + chunk(b"IEND", b"")


def contents(program):
    docs = [read("docs/" + n) for n in ("DESIGN.md", "FORMAT.md", "RESEARCH.md")]
    code = [read("crates/furl-engine/src/" + n) for n in ("codec/lz/optimal.rs", "codec/bwt/inverse.rs", "archive/index.rs", "codec/text/words.rs", "codec/exe/code.rs")]
    # numbers in columns, and letters of no alphabet that depend on the two before: LZ is best for the first, sorting for the second, if it is alone
    columns = b"".join(struct.pack("<IIHHf", i, 1000 + i * 7 + R.randrange(5), R.randrange(300), 7, i * 0.25) for i in range(4000))
    letters, chain = [0x81, 0x92, 0xa3, 0xb4, 0xc5, 0xd6, 0x07, 0x18], bytearray(b"\x81\x92")
    while len(chain) < 300_000:
        likely = (chain[-1] * 5 + chain[-2] * 3) % 8
        chain.append(letters[(likely + R.randrange(2)) % 8 if R.random() < 0.98 else R.randrange(8)])
    z = io.BytesIO()
    with zipfile.ZipFile(z, "w", zipfile.ZIP_DEFLATED) as f:
        for i, b in enumerate(docs[:2] + code[:2]):
            f.writestr(zipfile.ZipInfo(f"{i}.txt", (2026, 1, 1, 0, 0, 0)), b, zipfile.ZIP_DEFLATED, 6)
    dots = picture(120, 100, 3)
    return {
        "docs/design.md": docs[0], "docs/format.md": docs[1], "docs/research.md": docs[2],
        "docs/wide.txt": docs[1].decode().encode("utf-16"),
        **{f"source/{i}.rs": b for i, b in enumerate(code)}, "source/again.rs": code[0][:30000] + code[1] + code[0][30000:],
        "columns.dat": columns, "table/chain.dat": bytes(chain), "program.exe": program, "program 2.exe": program[:30000] + program[31000:],
        "sound/stereo.wav": sound(9000, 2, 2), "sound/mono.wav": sound(9000, 2, 1), "sound/byte.wav": sound(18000, 1, 1),
        "sound/big.aiff": sound(9000, 2, 2, True), "picture.bmp": dots, "grey.raw": picture(300, 120, 1), "deep.tif": picture(120, 80, 4),
        "dense.bin": bytes(b if R.randrange(10) else b & 0xf0 for b in R.randbytes(18000)), "random.bin": R.randbytes(9000),
        "packed/a.zip": z.getvalue(), "packed/b.gz": gzip.compress(docs[2] + code[2], 9, mtime=0), "packed/c.png": png(120, 100, dots),
        "empty.txt": b"", "small.txt": b"x",
    }


def wave(n, kind, channels):
    """Sound as programs for music write it: 24 bits, or floats that were 16 bits before, or any floats."""
    out = bytearray()
    for i in range(n):
        for c in range(channels):
            v = 0.4 * math.sin(i * (0.017 + 0.009 * c)) + 0.3 * math.sin(i * 0.0041) + R.gauss(0, 0.002)
            out += struct.pack("<i", int(v * 8_000_000))[:3] if kind == 24 else struct.pack("<f", int(v * 32000) / 32768 if kind == 16 else v)
    width = 3 if kind == 24 else 4
    fmt = struct.pack("<HHIIHH", 1 if kind == 24 else 3, channels, 44100, 44100 * channels * width, channels * width, 8 * width)
    return b"RIFF" + struct.pack("<I", 36 + len(out)) + b"WAVEfmt " + struct.pack("<I", 16) + fmt + b"data" + struct.pack("<I", len(out)) + bytes(out)


def newer():
    """What Furl packs in ways of its own since 1.5.0."""
    from PIL import Image

    def photo(w, h, channels, **how):
        b = io.BytesIO()
        Image.frombytes("L" if channels == 1 else "RGB", (w, h), picture(w, h, channels)).save(b, "JPEG", **how)
        return b.getvalue()

    ids = [R.randbytes(16) for _ in range(1200)]
    return {
        "photos/usual.jpg": photo(400, 300, 3, quality=88), "photos/fine.jpg": photo(320, 200, 3, quality=95, subsampling=0, optimize=True),
        "photos/steps.jpg": photo(320, 240, 3, quality=80, progressive=True), "photos/grey.jpg": photo(300, 200, 1, quality=90),
        "photos/parts.jpg": photo(320, 240, 3, quality=85, restart_marker_blocks=20),
        "sound/24.wav": wave(10000, 24, 2), "sound/float.wav": wave(10000, 32, 2), "sound/was 16.wav": wave(10000, 16, 1),
        "ids.bin": b"".join(ids + [R.choice(ids) for _ in range(6000)]),
    }


def write(folder, files):
    for name, b in files.items():
        path = os.path.join(folder, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(b)


def versions(furl, archive, desk, level, more):
    """A folder that changes, kept five times, and one of the versions is forgotten."""
    files = {f"{i:02}.md": read("docs/DESIGN.md")[i * 2500:i * 2500 + 9000] for i in range(12)}
    for number in range(1, 6):
        files[f"{number:02}.md"] = files[f"{number:02}.md"][:4000] + b"changed %d" % number + files[f"{number:02}.md"][4000:]
        files[f"new/{number}.wav"] = sound(3000, 2, 1)
        files.pop(f"{number + 5:02}.md")
        shutil.rmtree(desk, ignore_errors=True)
        write(desk, files)
        subprocess.run([furl, "s", "-" + level, "-q", *more, archive, "."], check=True, cwd=desk)
    subprocess.run([furl, "f", "-q", *more, archive, "3"], check=True, cwd=desk)


def main():
    programs, wanted = sys.argv[1], sys.argv[2:]
    with tempfile.TemporaryDirectory(prefix="furl-released-") as work:
        with open(os.path.join(programs, "1.4.1", "furl.exe"), "rb") as f:
            program = f.read()[400_000:480_000]
        small, large = os.path.join(work, "in"), os.path.join(work, "large")
        write(small, contents(program))
        os.makedirs(large)
        some = read("docs/DESIGN.md") + program[:100_000]
        for name, b in (("a.dat", some), ("c.dat", some[:50_000] + b"something else" + some[60_000:]), ("d.dat", some)):
            with open(os.path.join(large, name), "wb") as f:
                f.write(b)
        with open(os.path.join(large, "b.dat"), "wb") as f:
            for i in range(270):
                f.write(bytes([i % 7]) * (1 << 20))
        for old in os.listdir(HERE):
            if (old.endswith(".furl") or old.endswith(".exe")) and (not wanted or old.split("-")[0] in wanted) and "linux" not in old and "image" not in old:
                os.remove(os.path.join(HERE, old))
        new = os.path.join(work, "new")
        if not wanted or "1.5.0" in wanted:
            write(new, newer())
        for version, levels, folder, more in (
            ("1.0.0", "13", small, []), ("1.3.1", "23", large, []), ("1.4.1", "123", small, []), ("1.4.1", "2", large, []),
            ("1.0.0", "3", os.path.join(small, "table"), []), ("1.4.1", "0", os.path.join(small, "packed"), []), ("1.4.1", "3", os.path.join(small, "source"), ["-p", "secret"]),
            ("1.5.0", "123", small, []), ("1.5.0", "123", new, []), ("1.5.0", "2", large, []), ("1.5.0", "2", "versions", []), ("1.5.0", "3", "versions", ["-p", "secret"]),
        ):
            if wanted and version not in wanted:
                continue
            for level in levels:
                name = f"{version}-{level}{'-' + os.path.basename(folder) if folder != small else ''}{'-secret' if more else ''}.furl"
                to = os.path.join(work, name)
                furl = os.path.join(programs, version, "furl.exe")
                if folder == "versions":
                    versions(furl, to, os.path.join(work, "desk"), level, more)
                else:
                    subprocess.run([furl, "a", "-" + level, "-q", *more, to, "."], check=True, cwd=folder)
                shutil.copyfile(to, os.path.join(HERE, name))
                print(f"{name:32}{os.path.getsize(to):>9,}")


main()
