"""Makes the archives in this folder with the programs of released versions of Furl. Every later version has to open them: `released_archives`
in ../archives.rs. They only need to be made again if something is to be added.

    python make.py FOLDER [WHICH...]     FOLDER/<version>/furl.exe are the programs, as in dist/Furl-<version>, always with that of 1.4.1. WHICH: a version, or the
                                         name of a file as it is here. Only these are made then, and all others stay. Photographs need Pillow.

Some were made by hand: 1.5.0-2-linux.furl by the version for Linux, from a folder with links, rights and names that Windows does not take, and 1.5.0-2-image.furl
by `furl m` from a volume in ../images. So were 1.6.1-2-added-to.furl and 1.6.1-2-taken-over.furl, folders with two and three versions: `what_an_older_furl_has_missed` in ../versions.rs says how. 1.7.1-2-linux-marks.furl was made by the version for Linux on ext4 too: two versions of a folder with files that have usual and unusual permissions. And one is an archive that 1.5.0 itself could not open: 1.5.0-3-overlap.furl, of five made-up pictures, two of them twice.

What is in there comes from this repository or is made up, so that nobody else has rights in it. It takes every codec and transform there
was: prose, source code, UTF-16, tables, machine code, sounds and pictures of all shapes, dense and random data, streams of DEFLATE,
copies within a group and from earlier ones.
"""
import base64, gzip, io, math, os, random, shutil, struct, subprocess, sys, tempfile, zipfile, zlib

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


def chain(n):
    """Letters of no alphabet that depend on the two before: sorting is best for them, if they are alone."""
    letters, out = [0x81, 0x92, 0xa3, 0xb4, 0xc5, 0xd6, 0x07, 0x18], bytearray(b"\x81\x92")
    while len(out) < n:
        likely = (out[-1] * 5 + out[-2] * 3) % 8
        out.append(letters[(likely + R.randrange(2)) % 8 if R.random() < 0.98 else R.randrange(8)])
    return bytes(out)


def contents(program):
    docs = [read("docs/" + n) for n in ("DESIGN.md", "FORMAT.md", "RESEARCH.md")]
    code = [read("crates/furl-engine/src/" + n) for n in ("codec/lz/optimal.rs", "codec/bwt/inverse.rs", "archive/index.rs", "codec/text/words.rs", "codec/exe/code.rs")]
    # numbers in columns: LZ is best for them
    columns = b"".join(struct.pack("<IIHHf", i, 1000 + i * 7 + R.randrange(5), R.randrange(300), 7, i * 0.25) for i in range(4000))
    letters = chain(300_000)
    z = io.BytesIO()
    with zipfile.ZipFile(z, "w", zipfile.ZIP_DEFLATED) as f:
        for i, b in enumerate(docs[:2] + code[:2]):
            f.writestr(zipfile.ZipInfo(f"{i}.txt", (2026, 1, 1, 0, 0, 0)), b, zipfile.ZIP_DEFLATED, 6)
    dots = picture(120, 100, 3)
    return {
        "docs/design.md": docs[0], "docs/format.md": docs[1], "docs/research.md": docs[2],
        "docs/wide.txt": docs[1].decode().encode("utf-16"),
        **{f"source/{i}.rs": b for i, b in enumerate(code)}, "source/again.rs": code[0][:30000] + code[1] + code[0][30000:],
        "columns.dat": columns, "table/chain.dat": letters, "program.exe": program, "program 2.exe": program[:30000] + program[31000:],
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


def track(n):
    """Somebody's way as a GPS receiver writes it down: time, position, height. Rows of 28 bytes."""
    out, now = bytearray(), [1_700_000_000_000, 481_000_000, 115_000_000, 5200]
    for _ in range(n):
        now = [x + least + R.randrange(most) for x, (least, most) in zip(now, ((995, 11), (-300, 601), (-300, 601), (-3, 7)))]
        out += struct.pack("<qddf", now[0], now[1] / 1e7, now[2] / 1e7, now[3] / 10)
    return bytes(out)


def arm(n):
    """Something like a program for ARM64: hardly any instruction but those that every compiler uses, and one in fifteen calls a function."""
    functions = [R.randrange(n) for _ in range(60)]
    usual = [0xF94003E0, 0xB9400FE8, 0x910003FD, 0xA9BF7BFD, 0xD65F03C0, 0xAA0003F3, 0x52800020, 0x34000040, 0xF9000BF3, 0xEB08013F, 0x54000060, 0x8B080129]
    out = bytearray()
    for i in range(n):
        if R.randrange(15) == 0:
            word = 0x94000000 | (R.choice(functions) - i) & 0x3FFFFFF
        elif R.randrange(20) == 0:
            word = 0x90000000 | R.randrange(4) << 29 | R.randrange(64) << 5 | R.randrange(9)
        else:
            word = R.choice(usual) ^ R.randrange(8) << 5 ^ R.randrange(4) << 10
        out += struct.pack("<I", word)
    return bytes(out)


def newest(program):
    """What Furl packs in ways of its own since 1.6.0: pictures of GIF files, bytes that stand as letters, tables, programs for ARM64, and text and programs for Ultra."""
    from PIL import Image

    dots = bytes(int(100 + 60 * math.sin(x * 0.03) + 50 * math.cos(y * 0.05) + R.randrange(2)) & 0xF8 for y in range(200) for x in range(260))
    gif = io.BytesIO()
    Image.frombytes("L", (260, 200), dots).save(gif, "GIF")
    fields = "".join(f'{{"id": {i}, "user": "name{R.randrange(300)}", "score": {R.randrange(100000)}, "active": {str(R.randrange(3) == 0).lower()}}},\n' for i in range(4000))
    z = io.BytesIO()
    with zipfile.ZipFile(z, "w", zipfile.ZIP_DEFLATED) as f:
        f.writestr(zipfile.ZipInfo("notes.txt", (2026, 1, 1, 0, 0, 0)), read("docs/SAFETY.md"), zipfile.ZIP_DEFLATED, 6)
    parts = [png(160, 120, picture(160, 120, 3)), gif.getvalue(), z.getvalue()]
    mail = b"".join(b"--next\r\nContent-Transfer-Encoding: base64\r\n\r\n" + base64.encodebytes(p).replace(b"\n", b"\r\n") for p in parts)
    return {
        "a picture.gif": gif.getvalue(), "a picture.png": png(300, 200, picture(300, 200, 3)), "mail.eml": mail, "hex.txt": R.randbytes(9000).hex().encode(),
        "track.bin": track(10_000), "chain.dat": chain(70_000), "program.so": arm(40_000), "program.dll": program, "fields.json": fields.encode(), "guide.md": read("docs/HOW-IT-WORKS.md"),
        "photo.jpg": newer()["photos/usual.jpg"], "sound.wav": sound(9000, 2, 2), "random.bin": R.randbytes(9000),
    }


def drawing(w, h, channels, wide=False):
    """Smooth dots without noise, so that a large picture takes little room. wide: values of 16 bits, the upper byte first."""
    value = lambda x, y, c: 128 + 70 * math.sin(x * 0.011 + c) + 50 * math.cos(y * 0.017 + x * 0.003)
    if wide:
        return b"".join(struct.pack(">H", int(value(x, y, c) * 256)) for y in range(h) for x in range(w) for c in range(channels))
    return bytes(int(value(x, y, c)) for y in range(h) for x in range(w) for c in range(channels))


def png_with(w, h, line, step, bits, colours, dots, cut):
    """A PNG picture whose lines go through all five filters in turns. cut: bytes in each IDAT."""
    rows, above = bytearray(), bytes(line)
    for y in range(h):
        own = dots[y * line:(y + 1) * line]
        left, corner = bytes(step) + own[:line - step], bytes(step) + above[:line - step]

        def closest(a, b, c):
            p = a + b - c
            return min((abs(p - a), 0, a), (abs(p - b), 1, b), (abs(p - c), 2, c))[2]
        guess = (bytes(line), left, above, bytes((a + b) // 2 for a, b in zip(left, above)), bytes(map(closest, left, above, corner)) if y % 5 == 4 else b"")[y % 5]
        rows.append(y % 5)
        rows += bytes((x - g) & 255 for x, g in zip(own, guess))
        above = own
    chunk = lambda kind, b: struct.pack(">I", len(b)) + kind + b + struct.pack(">I", zlib.crc32(kind + b))
    packed = zlib.compress(bytes(rows), 6)
    parts = [packed[i:i + cut] for i in range(0, len(packed), cut)]
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, bits, colours, 0, 0, 0)) + b"".join(chunk(b"IDAT", p) for p in parts) + chunk(b"IEND", b"")


def gif_with(w, h, dots, depth, tables=(), block=255, clears=True, ends=True, behind=b""):
    """A GIF file whose packer has habits of its own: after how many codes it begins a new table, how large its blocks are, and what it leaves out."""
    clear, bits, there, out, tables = 1 << depth, 0, 0, bytearray(), list(tables)

    def add(code, width):
        nonlocal bits, there
        bits |= code << there
        there += width
        while there >= 8:
            out.append(bits & 255)
            bits, there = bits >> 8, there - 8
    known, following, width, count = {}, clear + 2, depth + 1, 0
    if clears:
        add(clear, width)
    string = dots[0]
    for dot in dots[1:]:
        if (string, dot) in known:
            string = known[string, dot]
            continue
        add(string, width)
        if following < 4096:
            known[string, dot] = following
            following += 1
            width += following > 1 << width and width < 12
        count += 1
        if tables and count == tables[0]:
            add(clear, width)
            known, following, width, count = {}, clear + 2, depth + 1, 0
            tables.pop(0)
        string = dot
    add(string, width)
    if ends:
        width += following == 1 << width and width < 12
        add(clear + 1, width)
    if there:
        out.append(bits)
    out += behind
    blocks = b"".join(bytes([len(out[i:i + block])]) + out[i:i + block] for i in range(0, len(out), block)) + b"\0"
    colours = b"".join(bytes([i * 255 // (clear - 1)] * 3) for i in range(clear))
    return b"GIF89a" + struct.pack("<HHBBB", w, h, 0xF0 | depth - 1, 0, 0) + colours + b"," + struct.pack("<HHHHBB", 0, 0, w, h, 0, depth) + blocks + b";"


def in_lines(text, width, between, first=None):
    first = first or width
    return between.join([text[:first]] + [text[i:i + width] for i in range(first, len(text), width)])


def relocations(pages):
    """The table that a program for Windows has at its end: which addresses in it change with the place that it is loaded to."""
    out, page = bytearray(), 0x21000
    for _ in range(pages):
        places = sorted(R.sample(range(0, 4096, 8), 2 * R.randrange(8, 30)))
        out += struct.pack("<II", page, 8 + 2 * len(places)) + b"".join(struct.pack("<H", 0xA000 | x) for x in places)
        page += 0x1000 * R.randrange(1, 4)
    return bytes(out)


def ways():
    """Rarer forms of what Furl has packed in ways of its own since 1.6.0: pictures with dots of all sizes and all filters, in one part and in several, packers of GIF files with habits of their own, letters in lines of all kinds with streams inside,
    and a program for ARM64 with a table at its end."""
    from PIL import Image

    grey = lambda w, h, most: bytes(int((1 + math.sin(x * 0.07) * math.cos(y * 0.05)) / 2 * most + R.random()) for y in range(h) for x in range(w))
    frames = [Image.frombytes("L", (120, 90), bytes(v & 0xFC for v in drawing(120, 90, 1)[i:] + bytes(i))) for i in (0, 7, 300)]
    moves = io.BytesIO()
    frames[0].save(moves, "GIF", save_all=True, append_images=frames[1:], duration=50)
    noise = R.randbytes
    b64 = base64.b64encode
    z = io.BytesIO()
    with zipfile.ZipFile(z, "w", zipfile.ZIP_DEFLATED) as f:
        for i in range(3):
            f.writestr(zipfile.ZipInfo(f"{i}.txt", (2026, 1, 1, 0, 0, 0)), b"".join(b"%d: %d of them\n" % (k, R.randrange(500)) for k in range(400 * (i + 1))), zipfile.ZIP_DEFLATED, (1, 6, 9)[i])
    rows = b"".join(b"%07d; a line like all the others; %d\n" % (i, i * i % 97) for i in range(60_000))
    small = png_with(90, 70, 90 * 4, 4, 8, 6, drawing(90, 70, 4), 1 << 20)
    return {
        "arm64.dll": arm(12_000) + relocations(60) + arm(4_000),
        "gif/four bits.gif": gif_with(200, 150, grey(200, 150, 15), 4, (900, 1700, 77), 254), "gif/two bits.gif": gif_with(90, 200, grey(90, 200, 3), 2, (), 100, False, False, b"behind"),
        "gif/moves.gif": moves.getvalue(),
        "letters/page.html": b'<p><img src="data:image/png;base64,' + b64(small) + b'"> and text</p>\n',
        "letters/key.pem": b"-----BEGIN DATA-----\n" + in_lines(b64(noise(1300)), 64, b"\n") + b"\n-----END DATA-----\n",
        "letters/drawing.svg": b'<svg>\n    <image href="data:;base64,' + in_lines(b64(noise(2000) + b"\0"), 76, b"\n    ", 44) + b'"/>\n</svg>\n',
        "letters/capital.txt": in_lines(noise(1500).hex().upper().encode(), 64, b"\r\n"), "letters/escaped.json": b'{"file": "' + in_lines(b64(noise(3001)), 76, b"\\n") + b'"}',
        "letters/parts.eml": in_lines(b64(z.getvalue()), 76, b"\r\n"), "letters/long.eml": in_lines(b64(gzip.compress(rows, 6, mtime=0)), 76, b"\r\n"),
        "letters/moves.eml": in_lines(b64(moves.getvalue()), 60, b"\n"),
        "png/grey.png": png_with(300, 90, 300, 1, 8, 0, drawing(300, 90, 1), 1 << 20), "png/two.png": png_with(150, 90, 300, 2, 8, 4, drawing(150, 90, 2), 2000),
        "png/four.png": png_with(120, 90, 480, 4, 8, 6, drawing(120, 90, 4), 1 << 20), "png/six.png": png_with(80, 60, 480, 6, 16, 2, drawing(80, 60, 3, True), 1 << 20),
        "png/eight.png": png_with(70, 60, 560, 8, 16, 6, drawing(70, 60, 4, True), 1 << 20), "png/one bit.png": png_with(400, 100, 50, 1, 1, 0, bytes(b & 0xF7 for b in drawing(50, 100, 1)), 1 << 20),
        "png/large.png": png_with(1000, 1000, 3000, 3, 8, 2, bytes(b & 0xF0 for b in drawing(1000, 1000, 3)), 5_000),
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


def long_versions(furl, archive, desk, level):
    """The same with a file that is long enough for fingerprints, by which later versions find in it what they have in common."""
    rows = lambda first, n: b"".join(b"%07d; %d; a line like all the others\n" % (i, i * i % 97) for i in range(first, first + n))
    log = [rows(100_000 * i, 9000) for i in range(3)]
    for number in range(1, 6):
        log.insert(number % 3, b"version %d\n" % number + rows(1_000_000 * number, 300))
        write(desk, {"log.txt": b"".join(log), f"{number}.txt": rows(5_000_000 * number, 200)})
        subprocess.run([furl, "s", "-" + level, "-q", archive, "."], check=True, cwd=desk)
    subprocess.run([furl, "f", "-q", archive, "3"], check=True, cwd=desk)


def notes(furl, archive, desk, level):
    """Two versions, of which nobody could take out the first one up to 1.5.2. What is packed in a file goes on in the second version, with the byte
    that the notes about its packer begin with. That was copied from there as well, so there was no room for the notes any more."""
    text = b"".join(read("docs/" + n) for n in ("DESIGN.md", "FORMAT.md", "RESEARCH.md"))[:100_003]  # with that byte a multiple of four
    assert len(text) == 100_003
    first = {"packed.gz": gzip.compress(text, 6, mtime=0), "gone.bin": R.randbytes(20_000)}
    for byte in range(256):
        if os.path.exists(archive):
            os.remove(archive)
        for files in (first, {"packed.gz": first["packed.gz"], "longer.txt": text + bytes([byte]) + b"and so on"}):
            shutil.rmtree(desk, ignore_errors=True)
            write(desk, files)
            subprocess.run([furl, "s", "-" + level, "-q", archive, "."], check=True, cwd=desk)
        shutil.copyfile(archive, archive + ".try")
        if subprocess.run([furl, "f", "-q", archive + ".try", "1"], cwd=desk, capture_output=True).returncode:
            return
    sys.exit("none of these is what the notes begin with")


def mixed_up(furl, archive, desk, level):
    """Two versions of two folders that are both called "jobs". Each had an "item", with the same size and date. When the first of them had gone, Furl up to 1.5.6 gave its contents to the other one: "jobs/item"
    of the second version is "alpha", and that file was "bravo"."""
    def keep():
        for folder, _, files in os.walk(desk, topdown=False):
            for path in [*(os.path.join(folder, x) for x in files), folder]:
                os.utime(path, (1_577_836_800, 1_577_836_800))  # 2020
        subprocess.run([furl, "s", "-" + level, "-q", archive, "A/jobs", "B/jobs", "other"], check=True, cwd=desk)

    write(desk, {"A/jobs/item": b"alpha", "B/jobs/item": b"bravo", "other": b"other"})
    keep()
    os.remove(os.path.join(desk, "A", "jobs", "item"))
    keep()


def away(furl, archive, desk, level, more):
    """Two folders, and one of them is away while a version is made. There it stays as it was, with a note that nobody has looked at it. All files have the marks that Furl writes since 1.7.1, so this needs a disk with NTFS."""
    one, two = os.path.join(desk, "one"), os.path.join(desk, "two")
    write(one, {f"{i}.txt": b"alpha %d " % i * 200 for i in range(5)})
    write(two, {f"{i}.txt": b"bravo %d " % i * 200 for i in range(5)})

    def save(code):
        p = subprocess.run([furl, "s", "-" + level, "-q", "-y", *more, archive, "one", "two"], cwd=desk)
        if p.returncode != code:
            sys.exit(f"{os.path.basename(archive)}: exit code {p.returncode}, and not {code}")

    save(0)
    os.rename(two, two + " away")
    write(one, {"0.txt": b"charlie " * 300})
    save(1)  # it says what it has not seen
    os.rename(two + " away", two)
    write(two, {"0.txt": b"delta " * 300})
    save(0)


def main():
    programs, names = sys.argv[1], sys.argv[2:]
    wanted = lambda name: not names or name in names or name.split("-")[0] in names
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
            if (old.endswith(".furl") or old.endswith(".exe")) and wanted(old) and "linux" not in old and "image" not in old:
                os.remove(os.path.join(HERE, old))
        new = os.path.join(work, "new")
        if wanted("1.5.0"):
            write(new, newer())
        latest = os.path.join(work, "newest")
        if wanted("1.6.0") or wanted("1.7.1"):
            write(latest, newest(program))
        rare, now = os.path.join(work, "ways"), R.getstate()
        R.seed(6)
        write(rare, ways())
        R.setstate(now)
        for version, levels, folder, more in (
            ("1.0.0", "13", small, []), ("1.3.1", "23", large, []), ("1.4.1", "123", small, []), ("1.4.1", "2", large, []),
            ("1.0.0", "3", os.path.join(small, "table"), []), ("1.4.1", "0", os.path.join(small, "packed"), []), ("1.4.1", "3", os.path.join(small, "source"), ["-p", "secret"]),
            ("1.5.0", "123", small, []), ("1.5.0", "123", new, []), ("1.5.0", "2", large, []), ("1.5.0", "2", "versions", []), ("1.5.0", "3", "versions", ["-p", "secret"]),
            ("1.5.2", "2", "notes", []), ("1.5.6", "2", "mixed-up", []),
            ("1.6.0", "1234", latest, []), ("1.6.0", "24", latest, ["-p", "secret"]), ("1.6.0", "2", "versions", []), ("1.6.0", "4", "versions", ["-p", "secret"]),
            ("1.6.0", "234", rare, []), ("1.6.0", "24", "long-versions", []),
            ("1.7.1", "234", latest, []), ("1.7.1", "2", "versions", []), ("1.7.1", "3", "away", ["-p", "secret"]),
        ):
            for level in levels:
                name = f"{version}-{level}{'-' + os.path.basename(folder) if folder != small else ''}{'-secret' if more else ''}.furl"
                if not wanted(name):
                    continue
                to = os.path.join(work, name)
                furl = os.path.join(programs, version, "furl.exe")
                if folder == "versions":
                    versions(furl, to, os.path.join(work, "desk"), level, more)
                elif folder == "long-versions":
                    long_versions(furl, to, os.path.join(work, "log"), level)
                elif folder == "away":
                    away(furl, to, os.path.join(work, "drives"), level, more)
                elif folder == "notes":
                    notes(furl, to, os.path.join(work, "desk"), level)
                elif folder == "mixed-up":
                    mixed_up(furl, to, os.path.join(work, "jobs"), level)
                else:
                    subprocess.run([furl, "a", "-" + level, "-q", *more, to, "."], check=True, cwd=folder)
                shutil.copyfile(to, os.path.join(HERE, name))
                print(f"{name:32}{os.path.getsize(to):>9,}")


main()
