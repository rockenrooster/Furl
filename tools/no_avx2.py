"""The build for processors without AVX2 (.cargo/no-avx2.toml). Hardly anybody who works on Furl has such a processor, and there a single instruction that somebody has forgotten ends the program, or
makes it count wrongly.

    python tools/no_avx2.py test [NAME,...]           all tests with that build, or some as for tools/suite.py, and those of the tool with a program that hands over to it
    python tools/no_avx2.py check FILE...             programs and libraries that run there from end to end: whether any instruction in them is one that such a processor lacks
    python tools/no_avx2.py begins FILE...            the same for the regular programs, which hand over to that build: only for the code that runs until then, and on Windows also what it calls for every thread.
                                                      Nothing but the C library may run before the CPU has been checked
    python tools/no_avx2.py pretend PROGRAM COPY      a copy of a usual program that takes every processor for one without AVX2, for tests

It has SSE4.2 and POPCNT, and nothing that came later. Functions that ask the processor before they use more are known by their names and where they come from (ASKS). Both stand in the map
that the linker writes beside a program (NAME.map): without one there are only numbers, and nothing is excused. For programs of Windows and Linux. build.ps1 and build-linux.sh call this for all that people get.
"""
import bisect, collections, os, re, shutil, struct, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# What asks first, and what it may use then.
ASKS = {
    r".* lib(cmt|ucrt|vcruntime):.*": "AVX AVX-512 FMA BMI XSAVE",  # Microsoft's C library, which is made for all processors
    r"\S*core_arch\S*_xgetbv.*": "XSAVE",  # with this, Rust's own library asks
    r"\S*look_at_processor.*": "XSAVE",  # only asks a processor that says it can tell
    r"\S*furl_engine\S*sha(1|256)\S*add_blocks_quickly.*": "SHA",
    r"\S*6memchr4arch.*|.* libmemchr-.*": "AVX BMI",
    r"(aes::backends|sha2::sha(256|512)|polyval::backend)::.*": "AES PCLMUL SHA AVX AVX-512 BMI",  # libraries that only the build for Linux has; `cpufeatures` asks for them
}

C_LIBRARY = r".* lib(cmt|ucrt|vcruntime):.*|_start|furl_prepare"  # Microsoft's, and for Linux tools/linux/start.rs

# ---- one instruction

PREFIXES = {0x66, 0x67, 0xF0, 0xF2, 0xF3, 0x2E, 0x36, 0x3E, 0x26, 0x64, 0x65}
ARITHMETIC = range(0, 0x40, 8)
WITH_PLACE = {x + y for x in ARITHMETIC for y in range(4)} | {0x63, 0x69, 0x6B, 0x80, 0x81, 0x83, *range(0x84, 0x90), 0xC0, 0xC1, 0xC6, 0xC7, *range(0xD0, 0xD4), *range(0xD8, 0xE0), 0xF6, 0xF7, 0xFE, 0xFF}
ONE_MORE = {x + 4 for x in ARITHMETIC} | {0x6A, 0x6B, 0x80, 0x83, 0xA8, 0xC0, 0xC1, 0xC6, 0xCD, 0xEB, *range(0x70, 0x80), *range(0xB0, 0xB8), *range(0xE0, 0xE8)}
FOUR_MORE = {x + 5 for x in ARITHMETIC} | {0x68, 0x69, 0x81, 0xA9, 0xC7}  # two behind 66
NONE_SUCH = {0x06, 0x07, 0x0E, 0x16, 0x17, 0x1E, 0x1F, 0x27, 0x2F, 0x37, 0x3F, 0x60, 0x61, 0x82, 0x9A, 0xCE, 0xD4, 0xD5, 0xD6, 0xEA}
ALONE_0F = {5, 6, 7, 8, 9, 0x0B, 0x0E, 0x77, 0xA0, 0xA1, 0xA2, 0xA8, 0xA9, 0xAA, *range(0x30, 0x38), *range(0xC8, 0xD0)}
ONE_MORE_0F = {0x0F, 0x70, 0x71, 0x72, 0x73, 0xA4, 0xAC, 0xBA, 0xC2, 0xC4, 0xC5, 0xC6}


def behind_place(b, i):
    """A byte says which registers, or which place in memory, and that can take up to five bytes more. AVX-512 multiplies a short distance by the size of the data, but it still takes one byte."""
    mode, register = b[i] >> 6, b[i] & 7
    i += 1
    if mode == 3:
        return i
    if register == 4:
        i += 5 if mode == 0 and b[i] & 7 == 5 else 1
    elif mode == 0 and register == 5:
        i += 4
    return i + (0, 1, 4)[mode]


def decode(b, at):
    """Where the next instruction begins, and what this one needs beyond SSE4.2 and POPCNT, or None. -1 if there is no such instruction."""
    i, before = at, set()
    while b[i] in PREFIXES:
        before.add(b[i])
        i += 1
        if i - at > 14:
            return -1, None
    wide = b[i] & 0xF8 == 0x48
    if b[i] & 0xF0 == 0x40:
        i += 1
    o = b[i]
    i += 1
    if o in (0xC4, 0xC5, 0x62) or o == 0x8F and b[i] >> 3 & 7:  # the new ways to write one
        kind, space, more = {0xC4: ("AVX", b[i] & 31, 2), 0xC5: ("AVX", 1, 1), 0x62: ("AVX-512", b[i] & 7, 3), 0x8F: ("XOP", b[i] & 31, 2)}[o]
        o = b[i + more]
        i += more + 1
        if (space, o) == (1, 0x77):
            return i, kind
        i = behind_place(b, i) + (space in (3, 8) or space == 1 and o in ONE_MORE_0F) + 4 * (space == 10)  # only XOP has a space 10, with a number of four bytes
        if kind == "AVX" and (space == 2 and o in (0xF2, 0xF3, 0xF5, 0xF6, 0xF7) or (space, o) == (3, 0xF0)):
            kind = "BMI"
        elif kind == "AVX" and space == 2 and o & 0x0F >= 6 and o >> 4 in (9, 10, 11):
            kind = "FMA"
        return i, kind
    if o != 0x0F:
        if o in NONE_SUCH:
            return -1, None
        tests = o in (0xF6, 0xF7) and b[i] & 0x30 == 0
        if o in WITH_PLACE:
            i = behind_place(b, i)
        if o in ONE_MORE or o == 0xF6 and tests:
            i += 1
        elif o in FOUR_MORE or o == 0xF7 and tests:
            i += 2 if 0x66 in before and not wide else 4
        elif o in (0xE8, 0xE9):
            i += 4
        elif 0xB8 <= o < 0xC0:
            i += 8 if wide else 2 if 0x66 in before else 4
        elif 0xA0 <= o < 0xA4:
            i += 4 if 0x67 in before else 8
        elif o in (0xC2, 0xCA, 0xC8):
            i += 3 if o == 0xC8 else 2
        return i, None
    o = b[i]
    i += 1
    if o in (0x38, 0x3A):
        space, o = o, b[i]
        i = behind_place(b, i + 1) + (space == 0x3A)
        if space == 0x38 and o in (0xF0, 0xF1):
            return i, None if 0xF2 in before else "MOVBE"  # the other one is CRC-32
        aes, sha = (space, o) == (0x3A, 0xDF) or space == 0x38 and 0xDB <= o <= 0xDF, (space, o) == (0x3A, 0xCC) or space == 0x38 and 0xC8 <= o <= 0xCD
        return i, "AES" if aes else "SHA" if sha else "PCLMUL" if (space, o) == (0x3A, 0x44) else f"0F {space:X} {o:X}" if o >= 0x80 else None
    if o in ALONE_0F:
        return i, None
    if 0x80 <= o < 0x90:
        return i + 4, None
    place = b[i]
    register, in_memory = place >> 3 & 7, place < 0xC0
    i = behind_place(b, i) + (o in ONE_MORE_0F) + 2 * (o == 0x78)
    # F3 0F BC is TZCNT, but compilers also write it for processors that read BSF there, where both do the same. LZCNT is another matter: these read BSR, which counts from the other end.
    if o == 0xBD and 0xF3 in before:
        return i, "LZCNT"
    if (o, place) == (0x01, 0xD0) or o == 0xAE and (in_memory and register in (4, 5, 6) or not in_memory and 0xF3 in before) or o == 0xC7 and in_memory and register in (3, 4, 5):
        return i, "XSAVE"
    if o == 0xC7 and register in (6, 7):
        return i, "RDRAND"
    return i, "SSE4a" if o in (0x78, 0x79) or o == 0x2B and before & {0xF2, 0xF3} else None


# ---- a program


class Program:
    def __init__(self, path):
        with open(path, "rb") as f:
            self.bytes = b = f.read()
        self.path, self.callbacks, self.is_windows = path, [], b[:2] == b"MZ"
        if b[:2] == b"MZ":
            self.of_windows(b)
        elif b[:4] == b"\x7fELF":
            self.of_linux(b)
        else:
            raise SystemExit(f"{path} is no program")
        self.code = [(start, part + bytes(16)) for start, part in self.code]
        everything = self.from_map(os.path.splitext(path)[0] + ".map")
        self.places = {name.split()[0]: at for at, name in everything.items()}
        self.names = {at: name for at, name in everything.items() if any(s <= at < s + len(c) for s, c in self.code)}
        self.sorted_names = sorted(self.names)
        self.begins = sorted({*self.begins, *self.names})

    def of_windows(self, b):
        header = struct.unpack_from("<I", b, 60)[0]
        count, size = struct.unpack_from("<H", b, header + 6)[0], struct.unpack_from("<H", b, header + 20)[0]
        self.entry, self.base = struct.unpack_from("<I", b, header + 40)[0], struct.unpack_from("<Q", b, header + 48)[0]
        parts = [struct.unpack_from("<8sIIIIIIHHI", b, header + 24 + size + 40 * i) for i in range(count)]
        place = lambda rva: next(p[4] + rva - p[2] for p in parts if p[2] <= rva < p[2] + p[3])
        table = lambda i: struct.unpack_from("<II", b, header + 136 + 8 * i)
        self.code = [(p[2], b[p[4]:p[4] + min(p[1], p[3])]) for p in parts if p[9] & 0x20000000]
        self.pointers = lambda start, end: [x - self.base for x, in struct.iter_unpack("<Q", b[place(start):place(start) + end - start]) if x]
        where, size = table(3)  # how to unwind: all functions that call others
        self.begins = [struct.unpack_from("<I", b, place(where) + i)[0] for i in range(0, size, 12)] if size else []
        where, size = table(9)  # memory of threads, and what Windows calls whenever one begins or ends
        if size:
            at = place(struct.unpack_from("<Q", b, place(where) + 24)[0] - self.base)
            while f := struct.unpack_from("<Q", b, at)[0]:
                self.callbacks.append(f - self.base)
                at += 8

    def of_linux(self, b):
        self.base = 0
        where, count, names = struct.unpack_from("<Q", b, 40)[0], *struct.unpack_from("<HH", b, 60)
        parts = [struct.unpack_from("<IIQQQQIIQQ", b, where + 64 * i) for i in range(count)]
        name = lambda p: b[parts[names][4] + p[0]:].split(b"\0", 1)[0]
        self.code = [(p[3], b[p[4]:p[4] + p[5]]) for p in parts if p[2] & 4 and p[1] == 1]
        self.begins, self.entry = [], struct.unpack_from("<Q", b, 24)[0]
        # what the loader calls: the table has the addresses only after they have been put there, so they stand in a list of their own (kind 8). Functions of kind 37 run even before.
        put = [x for p in parts if p[1] == 4 for x in struct.iter_unpack("<QQq", b[p[4]:p[4] + p[5]])]
        self.initializers = [to for p in parts if p[1] == 14 for at, kind, to in sorted(put) if p[3] <= at < p[3] + p[5] and kind & 0xFFFFFFFF == 8]
        self.too_early = [p[3] for p in parts if p[1] == 16 and p[5]] + [to for _, kind, to in put if kind & 0xFFFFFFFF == 37]
        for p in parts:
            if name(p) == b".eh_frame_hdr":
                count = struct.unpack_from("<I", b, p[4] + 8)[0]
                self.begins = [p[3] + struct.unpack_from("<i", b, p[4] + 12 + 8 * i)[0] for i in range(count)]

    def from_map(self, path):
        """{where: name}, as LINK or LLD have written it."""
        if not os.path.exists(path):
            return {}
        with open(path, encoding="utf-8", errors="replace") as f:
            text = f.read()
        found = {int(at, 16) - self.base: f"{name} {of}" for name, at, of in re.findall(r"^ [0-9a-f]{4}:[0-9a-f]{8} +(\S+) +([0-9a-f]{16}) +(?:f +)?(?:i +)?(\S+)$", text, re.M)}
        return found or {int(at, 16): name for at, name in re.findall(r"^ *([0-9a-f]+) +[0-9a-f]+ +[0-9a-f]+ +\d+ {17}(\S.*)$", text, re.M)}

    def name_of(self, at):
        known = self.sorted_names or self.begins or [at]
        begin = known[max(bisect.bisect_right(known, at) - 1, 0)]
        return begin, self.names.get(begin, "")

    def excused(self, at, needs):
        name = self.name_of(at)[1]
        return any(needs in more.split() for asks, more in ASKS.items() if name and re.fullmatch(asks, name))

    def is_table(self, at, code):
        """Microsoft's C library has tables of addresses between its functions, for `switch`. Depending on where the linker puts things, any of their bytes can look like the beginning of a newer instruction."""
        return self.names.get(at, "").startswith("$LN") and abs(struct.unpack("<I", code)[0] - at) < 1 << 16

    def all_that_need_more(self):
        """[(where, what it needs)] in all code, function by function, so that tables in between do not matter."""
        found, self.count = [], 0
        for start, code in self.code:
            size, i = len(code) - 16, 0
            begins = [x - start for x in self.begins if start < x < start + size] + [size]
            for end in begins:
                if self.is_table(start + i, code[i:i + 4]):
                    i = end
                while i < end:
                    after, needs = decode(code, i)
                    if after < 0 or after > end:
                        break
                    self.count += 1
                    if needs:
                        found.append((start + i, needs))
                    i = after
                i = end
        return found

    def until_it_looks(self):
        """Where the code begins that runs before the CPU has been checked: [(where, whether to follow every call)]. From the entry only calls within the C library count, because it calls main() later."""
        if self.is_windows:
            if not {"__xi_a", "__xi_z"} <= self.places.keys():
                raise SystemExit(f"{self.path}: this needs the map that the linker writes")
            order = self.pointers(self.places["__xi_a"], self.places["__xi_z"])
        else:
            order = self.initializers
            if self.too_early:
                raise SystemExit(f"{self.path}: the loader runs something before the CPU has been checked, at {self.too_early[0]:x}")
        names = [self.name_of(at)[1] for at in order]
        looks = next((i for i, name in enumerate(names) if "look_at_processor" in name), None)
        if looks is None:
            raise SystemExit(f"{self.path}: nothing checks the CPU before main()")
        if strangers := [name for name in names[:looks] if not re.fullmatch(C_LIBRARY, name)]:
            raise SystemExit(f"{self.path}: {strangers[0]} runs before the CPU has been checked")
        more = [at for at in (self.places.get("furl_prepare"),) if at is not None]
        return [(at, True) for at in order[: looks + 1]] + [(at, False) for at in [self.entry, *more]]

    def that_begin_first(self):
        """The same for what runs until the CPU has been checked, and for what Windows calls for every thread, whoever has started that one, with all that can come of it."""
        # the last one is the next: those that count with everything they call come first
        found, seen, todo = [], set(), sorted([(at, True) for at in self.callbacks] + self.until_it_looks(), key=lambda x: x[1])
        while todo:
            at, everything = todo.pop()
            start, code = next((s, c) for s, c in self.code if s <= at < s + len(c))
            while at not in seen:
                seen.add(at)
                i = at - start
                after, needs = decode(code, i)
                if after < 0:
                    raise SystemExit(f"{self.path}: there is no code at {self.base + at:x}")
                if needs:
                    found.append((at, needs))
                begin = i
                while code[begin] in PREFIXES or code[begin] & 0xF0 == 0x40:  # hints in front of a jump, and others that change nothing about it
                    begin += 1
                o = code[begin:begin + 2]
                far, near = o[0] in (0xE8, 0xE9) or o[0] == 0x0F and o[1] & 0xF0 == 0x80, o[0] == 0xEB or o[0] & 0xF0 == 0x70 or o[0] & 0xFC == 0xE0
                if far or near:
                    to = start + after + struct.unpack_from("<i" if far else "<b", code, after - (4 if far else 1))[0]
                    if everything or near or re.fullmatch(C_LIBRARY, self.name_of(to)[1]):
                        todo.append((to, everything))
                if o[0] in (0xE9, 0xEB, 0xC3, 0xCC) or o[0] == 0xFF and o[1] >> 3 & 7 == 4 or o == b"\x0f\x0b":
                    break
                at = start + after
        self.count = len(seen)
        return found


def look(path, which):
    """Says what is wrong. Returns whether anything is."""
    p = Program(path)
    found = getattr(p, which)()
    if not p.count:
        print(f"{path}: there is no code to look at")
        return True
    bad, asked = collections.defaultdict(collections.Counter), collections.Counter()
    for at, needs in found:
        if p.excused(at, needs):
            asked[p.name_of(at)] += 1
        else:
            bad[p.name_of(at)][needs] += 1
    for (begin, name), all_of in sorted(bad.items())[:40]:
        print(f"{path}: {p.base + begin:x} {name or '(no map, no name)'} needs {', '.join(f'{k} ({n})' for k, n in all_of.items())}")
    if len(bad) > 40:
        print(f"and {len(bad) - 40} functions more")
    if not bad:
        print(f"{os.path.basename(path)}: {p.count:,} instructions, all of them good" + (f"; {len(asked)} functions ask the processor first" if asked else ""))
    return bool(bad)


def pretend(program, copy):
    """Whether there is AVX2 is one bit of a register that `look_at_processor` tests together with two others. This has it test for one more, which no processor has ever had."""
    with open(program, "rb") as f:
        b = f.read()
    usual = struct.pack("<BBI", 0xF7, 0xC3, 1 << 3 | 1 << 5 | 1 << 8)  # test ebx, BMI1 | AVX2 | BMI2
    if b.count(usual) != 1:
        raise SystemExit(f"{program} does not look at the processor as expected")
    with open(copy, "wb") as f:
        f.write(b.replace(usual, usual[:2] + struct.pack("<I", struct.unpack("<I", usual[2:])[0] | 1 << 22)))


def test(names):
    """The whole suite with that build, and then the tests of the tool with the usual program: it believes that there is no AVX2, and all that comes out has to be the same."""
    import suite

    run = lambda *words, **env: subprocess.run([sys.executable, os.path.join(ROOT, "tools", "suite.py"), *words], cwd=ROOT, env=dict(os.environ, **env)).returncode
    bad = run(*suite.NO_AVX2, *(["--only", names] if names else []))
    if names and "cli" not in names.split(","):
        return bad
    suite.build_no_avx2()
    built, name = os.path.join(ROOT, "target", "sizes"), "furl.exe" if os.name == "nt" else "furl"
    subprocess.run(["cargo", "build", "-q", *suite.FAST, "-p", "furl-cli"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory(prefix="furl-no-avx2-") as work:
        for beside in os.listdir(built):
            if beside in ("FurlNoAVX2.dll", "furl-no-avx2", "Furl.sfx", "7z.dll"):
                shutil.copy2(os.path.join(built, beside), work)
        shutil.copy2(os.path.join(built, name), work)  # with its rights
        pretend(os.path.join(built, name), os.path.join(work, name))
        print("the tool, by way of the usual program:", flush=True)
        return run("--only", "cli", FURL_PROGRAM=os.path.join(work, name)) or bad


def main():
    what, files = (sys.argv + [""])[1], sys.argv[2:]
    if what == "pretend" and len(files) == 2:
        return pretend(*files)
    if what == "test" and len(files) < 2:
        sys.exit(test("".join(files)))
    if what not in ("check", "begins") or not files:
        sys.exit(__doc__)
    sys.exit(max([look(path, {"check": "all_that_need_more", "begins": "that_begin_first"}[what]) for path in files]))


if __name__ == "__main__":
    main()
