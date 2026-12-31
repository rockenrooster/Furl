"""Makes test data of as many kinds as possible out of what lies in installed programs and development kits: folders `wide` and `blind` with the same kinds, a few files of
each, and `micro`, the smallest of `wide`. Some kinds are made from these files: sounds as FLAC, pictures as TIFF, text in other encodings (numpy, Pillow, soundfile, and ffmpeg
if it is there). For the sets of that name in bench/sets.json; tools/corpora.py then writes down what they consist of.

    python tools/wide.py make FOLDER... [--not PART,...] [--name WORD,...]      --not: leaves out paths with such a part; --name: and files that contain one of these words
    python tools/wide.py fetch                                                  adds small public files, listed in bench/downloads.json: kinds that are rarely installed,
                                                                                and all of `wide2` and `blind2`, which have 56 more kinds
    python tools/wide.py show                                                   what is there of each kind

`wide` is for looking at and for choosing. `blind` has other files, from other programs wherever there are several, none that is called the same and none that has much in common
with one of `wide`: nobody looks at it while choosing (see tools/sets.py).
Which files are taken depends on their names alone, so the same folders give the same data. Nothing of it belongs into the repository: these are files of other people. Never
give it a folder with documents, projects, logs, saved games or settings of anybody.

`fetch` leaves all kinds alone that are there already. What it has downloaded stays in the folder `downloads`, and is only used if its checksum is the one in the list. If the list has none yet, it is
written down.
"""
import base64, bz2, collections, concurrent.futures, csv, hashlib, io, json, os, re, shutil, sqlite3, struct, subprocess, sys, tarfile, urllib.request, zipfile, zlib

import numpy

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock, sets as data

K, M = 1 << 10, 1 << 20
LIST = os.path.join(data.DATA, "wide.json")
DOWNLOADS = os.path.join(data.ROOT, "bench", "downloads.json")
# the kinds in there, and their families
FETCHED = {"camera-raw": "pictures", "maps-osm": "maps", "maps-shapes": "maps", "elevation": "maps", "spreadsheets": "documents", "hdf5": "science", "parquet": "science",
           "genomes": "science", "sequencing": "science", "mail": "text", "server-logs": "text"}
# More kinds, collected later: `wide2` and `blind2`, so that the numbers for `wide` and `blind` stay comparable.
FETCHED |= {kind: family for family, kinds in {
    "pictures": "avif dicom heic jpeg-xl ktx2 psd",
    "science": "arrow avro fits grib matlab molecules netcdf neural-tflite nifti orc r-data sas spss stata",
    "maps": "geojson gpx-kml point-clouds point-clouds-packed",
    "models": "cad-dxf cad-step gcode gerber models-3mf models-glb models-off-ply models-stl",
    "text": "calendars-contacts music-xml-krn notebooks subtitles",
    "documents": "excel-old music-scores opendocument outlook-letters powerpoint-old visio-publisher",
    "system": "crash-dumps event-logs firmware-hex registry-hives",
    "packed": "git-packs",
    "programs": "programs-linux-arm64 programs-linux-x64 spir-v",
    "code": "verilog-vhdl",
    "3d-games": "minecraft swf",
    "databases": "access outlook-pst windows-databases",
}.items() for kind in kinds.split()}
# And 2 more sets of the same sort: `wide3` and `blind3`.
FETCHED |= {kind: family for family, kinds in {
    "3d-games": "console-roms game-replays source2-games",
    "code": "minified-js",
    "data": "business-records health-records xbrl",
    "databases": "bson dbase duckdb leveldb mysql-ibd postgres-dumps redis search-indexes",
    "documents": "djvu embroidery epub iwork mobi-azw3 ms-project music-projects old-word-processors",
    "maps": "geotiff map-tiles osm-pbf",
    "models": "alembic chip-layouts chip-libraries collada dwg gaussian-splats ifc iges inventor kicad maya models-3ds openvdb revit rhino sketchup",
    "packed": "android-apk appimage deb-rpm gems-apk",
    "pictures": "gimp illustrator krita paint-net",
    "programs": "fpga",
    "science": "bigwig brain-waves bufr car-logs cdf-space flight-logs flow-cytometry genetic-variants mass-spectra neural-gguf neural-pytorch neural-safetensors robots root seismic tdms vtk waveforms",
    "sound": "aiff caf sound-cinema sound-lossless wma",
    "system": "squashfs virtual-disks",
    "text": "chess",
    "video": "flv-wmv mpeg-ts video-studio",
}.items() for kind in kinds.split()}
# never of use, or about somebody
NOT = ("$recycle", "/logs/", "/log/", "crash", "dump", "userdata", "/cache", "cookies", "history", "/temp/", "/saved/", "serviceprofiles", "system32/config", "logfiles", "winevt",
       "/sru/", "system32/tasks", "/spool/", "catroot2", "/wdi/", "steam/config", "steam/appcache", "steam/depotcache", "installshield installation information", "/panther/")


def starts(*marks):
    return lambda b: b.startswith(marks)


def pe(machine, managed=False):
    """A program for Windows, for this processor, and whether .NET runs it."""
    def one(b):
        if b[:2] != b"MZ" or len(b) < 1024:
            return False
        at = struct.unpack_from("<I", b, 60)[0]
        if at + 264 > len(b) or b[at:at + 4] != b"PE\0\0":
            return False
        kind, wide = struct.unpack_from("<H", b, at + 4)[0], struct.unpack_from("<H", b, at + 24)[0] == 0x20b
        runs_dotnet = struct.unpack_from("<I", b, at + 24 + (112 if wide else 96) + 14 * 8)[0] != 0
        return runs_dotnet == managed and (managed or kind == machine)
    return one


def elf(machine):
    return lambda b: b[:4] == b"\x7fELF" and struct.unpack_from("<H", b, 18)[0] == machine


def is_text(b):
    return b"\0" not in b


# name: family, endings, and what differs from the usual: quota (bytes for each half), count (files), most (larger files are left out), cut (or so much of their middle is taken), least,
# only (what the first 4 KB have to be like), windows=False (not from C:/Windows, where files with such endings are about this PC)
KINDS = {
    "plain-text": ("text", ".txt", dict(least=4 * K, only=is_text)),
    "markdown": ("text", ".md", {}),
    "rst-adoc": ("text", ".rst .adoc .asciidoc", {}),
    "latex": ("text", ".tex .bib .sty .cls", {}),
    "rtf": ("text", ".rtf", {}),
    "html": ("text", ".html .htm", {}),
    "translations-po": ("text", ".po .pot", {}),
    "translations-mo": ("text", ".mo", {}),
    "translations-qm": ("text", ".qm", {}),
    "translations-mui": ("text", ".mui", {}),
    "manuals": ("text", ".man .1 .3 .5 .7 .8", dict(only=is_text)),
    "dictionaries": ("text", ".dic .dict .aff .txt-dict", dict(cut=M)),
    "postscript": ("text", ".ps .eps .ai", {}),
    "editor-scripts": ("text", ".vim .el .elc", {}),
    "csv": ("data", ".csv .tsv", dict(windows=False)),
    "json": ("data", ".json", dict(windows=False)),
    "xml": ("data", ".xml", dict(windows=False)),
    "yaml": ("data", ".yaml .yml", {}),
    "toml-lock": ("data", ".toml .lock", dict(windows=False)),
    "ini-inf": ("data", ".ini .inf .conf .cfg .properties", dict(windows=False)),
    "sql": ("data", ".sql", {}),
    "svg": ("data", ".svg", {}),
    "schemas": ("data", ".xsd .xsl .xslt .dtd", {}),
    "resx-xaml": ("data", ".resx .xaml .resw", {}),
    "build-files": ("data", ".props .targets .manifest .pkgdef .vcxproj .csproj .nuspec", dict(windows=False)),
    "policies": ("data", ".admx .adml .mof .mfl", {}),
    "source-maps": ("data", ".map", {}),
    "protobuf-text": ("data", ".proto .pbtxt .textproto", {}),
    "interface-lists": ("data", ".gir .cdxml .idl .odl", {}),
    "css": ("code", ".css .scss .less", {}),
    "c": ("code", ".c", {}),
    "c-headers": ("code", ".h", {}),
    "cpp": ("code", ".cpp .cc .cxx", {}),
    "cpp-headers": ("code", ".hpp .hxx .inl .ipp", {}),
    "csharp": ("code", ".cs", {}),
    "basic": ("code", ".vb .bas .vbs", {}),
    "java": ("code", ".java", {}),
    "kotlin-swift": ("code", ".kt .swift .groovy .gradle", {}),
    "go": ("code", ".go", {}),
    "rust": ("code", ".rs", {}),
    "python": ("code", ".py .pyi .pyx", {}),
    "perl": ("code", ".pl .pm", {}),
    "javascript": ("code", ".js .mjs .cjs", {}),
    "typescript": ("code", ".ts .tsx .mts .cts", dict(only=is_text)),
    "tcl-lua": ("code", ".tcl .lua .tm", {}),
    "shell": ("code", ".sh .ps1 .psm1 .bat .cmd .bash .fish", {}),
    "assembler": ("code", ".s .asm", {}),
    "shaders": ("code", ".usf .ush .hlsl .glsl .glslfx .metal .fx", {}),
    "gpu-code": ("code", ".cu .cuh .ispc .isph .cl", {}),
    "fortran": ("code", ".f90 .f .for", {}),
    "qml": ("code", ".qml .slint", {}),
    "cmake-make": ("code", ".cmake .mk .m4 .am .in", {}),
    "templates": ("code", ".tt .t4 .ejs .tpl .snippet .vstemplate", {}),
    "dll-x64": ("programs", ".dll", dict(only=pe(0x8664), quota=3 * M)),
    "dll-x86": ("programs", ".dll .ocx", dict(only=pe(0x14c), quota=2 * M)),
    "dll-arm64": ("programs", ".dll .exe", dict(only=pe(0xaa64), quota=2 * M)),
    "dll-dotnet": ("programs", ".dll", dict(only=pe(0, True), quota=2 * M)),
    "exe": ("programs", ".exe", dict(only=pe(0x8664), quota=2 * M)),
    "drivers": ("programs", ".sys", {}),
    "firmware-efi": ("programs", ".efi", dict(most=4 * M, quota=2 * M)),
    "python-extensions": ("programs", ".pyd", {}),
    "node-extensions": ("programs", ".node", dict(cut=M)),
    "type-libraries": ("programs", ".winmd .tlb .olb", {}),
    "so-arm64": ("programs", ".so", dict(only=elf(183), quota=2 * M)),
    "so-arm32": ("programs", ".so", dict(only=elf(40))),
    "so-x64": ("programs", ".so", dict(only=elf(62), cut=M)),
    "so-x86": ("programs", ".so", dict(only=elf(3))),
    "so-riscv": ("programs", ".so .o .a", dict(only=elf(243))),
    "dylib": ("programs", ".dylib", dict(cut=M, quota=2 * M)),
    "webassembly": ("programs", ".wasm", dict(only=starts(b"\0asm"), quota=2 * M)),
    "llvm-bitcode": ("programs", ".bc", dict(cut=M)),
    "python-bytecode": ("programs", ".pyc", {}),
    "android-dex": ("programs", ".dex", {}),
    "java-modules": ("programs", ".jmod .jsa", dict(cut=M)),
    "coff-objects": ("programs", ".obj", dict(only=lambda b: b[:2] in (b"\x64\x86", b"\x4c\x01", b"\0\0"), cut=M, windows=False)),
    "elf-objects": ("programs", ".o", dict(only=starts(b"\x7fELF", b"BC", b"\xcf\xfa"))),
    "static-libraries": ("programs", ".a .lib", dict(only=starts(b"!<arch>"), cut=M)),
    "rust-libraries": ("programs", ".rlib .rmeta", dict(cut=M)),
    "debug-symbols": ("programs", ".pdb", dict(cut=M, quota=2 * M)),
    "resources": ("programs", ".res .resources .pri .rcc", dict(windows=False)),
    "pdf": ("documents", ".pdf", dict(quota=2 * M)),
    "word-old": ("documents", ".doc .dot .xls .ppt .xlt .pot .mpp .vss", {}),
    "office-xml": ("documents", ".docx .dotx .xlsx .pptx .thmx .potx .xltx .xlam .glox", dict(quota=2 * M)),
    "metafiles": ("documents", ".wmf .emf", {}),
    "help-files": ("documents", ".chm .hlp", {}),
    "onenote": ("documents", ".one .onepkg", dict(most=4 * M)),
    "ttf": ("fonts", ".ttf", {}),
    "otf": ("fonts", ".otf", {}),
    "ttc": ("fonts", ".ttc", dict(cut=M)),
    "woff": ("fonts", ".woff .woff2", {}),
    "bitmap-fonts": ("fonts", ".fon .pfb .pcf .bdf .psf", {}),
    "font-metrics": ("fonts", ".afm", {}),
    "bmp": ("pictures", ".bmp .dib", dict(quota=2 * M, most=4 * M)),
    "tga": ("pictures", ".tga", dict(quota=2 * M, most=4 * M)),
    "ppm": ("pictures", ".ppm .pgm .pnm", dict(quota=3 * M, most=4 * M)),
    "hdr-exr": ("pictures", ".hdr .exr", dict(only=starts(b"#?", b"\x76\x2f\x31\x01"))),
    "dds": ("pictures", ".dds", dict(quota=3 * M, most=3 * M)),
    "icons": ("pictures", ".ico .cur .ani .icns", {}),
    "png": ("pictures", ".png", dict(quota=2 * M)),
    "gif": ("pictures", ".gif", {}),
    "webp": ("pictures", ".webp", {}),
    "jpeg": ("pictures", ".jpg .jpeg", dict(quota=2 * M)),
    "colour-tables": ("pictures", ".cube .cub .spi1d .spi3d .icc .icm", dict(cut=M)),
    "wav": ("sound", ".wav", dict(quota=3 * M, most=3 * M)),
    "ogg": ("sound", ".ogg .opus", {}),
    "mp3-m4a": ("sound", ".mp3 .m4a .aac .wma", {}),
    "midi-tracker": ("sound", ".mid .midi .it .xm .mod .s3m .rmi", {}),
    "sound-banks": ("sound", ".bnk .wem .bank .sf2", dict(cut=M)),
    "mp4": ("video", ".mp4 .mov", dict(cut=M)),
    "webm-mkv": ("video", ".webm .mkv", dict(cut=M)),
    "avi": ("video", ".avi", dict(cut=M)),
    "bik": ("video", ".bik .usm", dict(cut=M)),
    "fbx": ("3d-games", ".fbx", {}),
    "blender": ("3d-games", ".blend", {}),
    "usd": ("3d-games", ".usda .usd .usdc .usdz", {}),
    "meshes": ("3d-games", ".stl .ply .gltf .glb .abc .mtl", {}),
    "old-models-maps": ("3d-games", ".mdl .bsp .3ds", {}),
    "materials": ("3d-games", ".mtlx .osl", {}),
    "unreal-assets": ("3d-games", ".uasset", dict(cut=M, quota=3 * M)),
    "unreal-maps": ("3d-games", ".umap .uexp", dict(cut=M)),
    "game-paks": ("3d-games", ".pak", dict(cut=M, quota=2 * M)),
    "trackmania": ("3d-games", ".gbx", {}),
    "game-levels": ("3d-games", ".lvl .ff", dict(cut=M, quota=2 * M)),
    "unity-assets": ("3d-games", ".assets .ress .bundle .unity3d", dict(cut=M)),
    "effects": ("3d-games", ".fxt .effect", {}),
    "neural-onnx": ("science", ".onnx", dict(cut=2 * M, quota=4 * M)),
    "neural-others": ("science", ".tflite .pt .pth .safetensors .gguf .caffemodel", dict(cut=2 * M, quota=2 * M)),
    "numpy": ("science", ".npz .npy", {}),
    "float-fields": ("science", ".f32 .fits .mat .sav", dict(windows=False, quota=2 * M)),
    "zip": ("packed", ".zip", dict(cut=M)),
    "jar": ("packed", ".jar .war", {}),
    "gzip": ("packed", ".gz .tgz .svgz", dict(cut=M)),
    "zstd-7z-bz2": ("packed", ".zst .7z .bz2 .xz .lzma .br", dict(cut=M)),
    "cab": ("packed", ".cab", dict(cut=M)),
    "msi": ("packed", ".msi .msp", dict(cut=M)),
    "msix": ("packed", ".msix .appx .msixbundle .appxbundle .apk", dict(cut=M)),
    "nupkg-whl": ("packed", ".nupkg .whl .vsix", {}),
    "signatures": ("system", ".cat .p7s .p7x", {}),
    "certificates": ("system", ".crt .pem .cer .gpg .sig", {}),
    "disk-images": ("system", ".img .vhd .iso .wim .sdi .vfd", dict(cut=2 * M, quota=4 * M)),
    "roms": ("system", ".rom .hex .fw .bios", dict(cut=M)),
    "network-captures": ("system", ".pcap .pcapng .cap", dict(cut=M)),
    "sqlite": ("system", ".db .sqlite .db3 .dat", dict(only=starts(b"SQLite format 3"), cut=2 * M, quota=2 * M, windows=False)),
    "locale-tables": ("system", ".icu .nls .brk .cfu .nrm .spp", {}),
    "language-models": ("system", ".lex .nlp .lm", dict(cut=M)),
    "time-zones": ("system", ".zi .tz .tab", {}),
    "bin-of-any-kind": ("system", ".bin", dict(cut=512 * K, quota=4 * M, windows=False)),
    "dat-of-any-kind": ("system", ".dat .data", dict(cut=512 * K, quota=4 * M, windows=False)),
}


def number(*what):
    return hashlib.sha256("\0".join(what).encode("utf-8", "surrogatepass")).digest()


def scan(roots, without):
    """All files by ending: the program that each belongs to, its place in there, and its size."""
    wanted = {e for _, endings, _ in KINDS.values() for e in endings.split()}
    tops = []
    for root in roots:
        tops += [e.path for e in os.scandir(root) if e.is_dir(follow_symlinks=False)]

    def one(top):
        found, left = [], [top]
        while left:
            try:
                for e in os.scandir(left.pop()):
                    path = e.path.replace("\\", "/")
                    if e.is_symlink() or e.is_junction() or any(n in path.lower() + "/" for n in without):
                        continue
                    if e.is_dir():
                        left.append(e.path)
                    elif (ending := os.path.splitext(e.name)[1].lower()) in wanted:
                        found.append((ending, top.replace("\\", "/"), path, e.stat().st_size))
            except OSError:
                pass
        return found

    by = collections.defaultdict(list)
    with concurrent.futures.ThreadPoolExecutor(16) as pool:
        for found in pool.map(one, [t for t in tops if not any(n in t.replace("\\", "/").lower() + "/" for n in without)]):
            for ending, *rest in found:
                by[ending].append(rest)
    return by


def plain(path):
    """What a file is called, without what differs from version to version."""
    return re.sub(r"[\d._-]+", "", os.path.basename(path).lower())


def of_use(kind, path, size):
    _, _, o = KINDS[kind]
    return size >= o.get("least", 2 * K) and (size <= o.get("most", 2 * M) or "cut" in o) and (o.get("windows", True) or "/windows/" not in path.lower())


def halves(kind, files):
    """Whole programs go to one side or the other. If one side would have next to nothing then, folders do, or files. What is called the same in several of them stays together."""
    files = [f for f in files if of_use(kind, f[1], f[2])]
    enough = KINDS[kind][2].get("quota", 1200 * K) // 2
    for of in (lambda f: f[0], lambda f: os.path.dirname(f[1]), lambda f: f[1]):
        groups, side_of = collections.defaultdict(list), {}
        for f in files:
            groups[of(f)].append(f)
        order = sorted(groups, key=lambda g: number(kind, g))
        sides = [{}, {}]
        for i, g in enumerate(order):
            for f in groups[g]:
                side = side_of.setdefault(plain(f[1]), i % 2)
                if side == i % 2:
                    sides[side].setdefault(g, []).append(f)
        if min(sum(min(f[2], enough) for g in side.values() for f in g) for side in sides) >= enough:
            break
    return [{g: sorted(l, key=lambda f: number(kind, f[1])) for g, l in side.items()} for side in sides]


def marks(b):
    """Some places in it, chosen by what stands there: where two files have the same, they have the same marks."""
    found = []
    for i in range(8):
        words = numpy.frombuffer(b, dtype="<u8", offset=i, count=max(0, len(b) - i) // 8) * numpy.uint64(0x9E3779B97F4A7C15)
        found.append(words[words >> numpy.uint64(54) == 5])
    return set(numpy.concatenate(found).tolist()) - {0}


class Chooser:
    def __init__(self, words):
        self.words, self.contents, self.known = words, set(), set()

    def is_new(self, b, side):
        """Nothing twice, nothing with a word in it that somebody does not want there, and nothing in `blind` that is related to something in `wide`."""
        what, low = hashlib.sha256(b).digest(), b.lower()
        if what in self.contents or not b.strip(b"\0") or any(w.encode() in low or w.encode("utf-16-le") in low for w in self.words):
            return False
        own = marks(b)
        if side.startswith("wide"):
            self.known |= own
        elif len(own & self.known) * 4 > len(own):
            return False
        self.contents.add(what)
        return True

    def choose(self, kind, side, groups):
        """Takes turns among the programs, until there is enough. No more than half of it are large files, so that there are several, and none is there under the same name often."""
        o = KINDS[kind][2]
        quota, count, most, cut = o.get("quota", 1200 * K), o.get("count", 40), o.get("most", 2 * M), o.get("cut", 0)
        taken, total, looked = [], 0, 0
        for large in (quota // 4, 1 << 60):
            lists, room = [list(g) for g in groups.values()], quota // 2 if large < 1 << 60 else quota
            names, before = collections.Counter(plain(t[1]) for t in taken), {t[1] for t in taken}
            while any(lists) and total < quota and len(taken) < count and looked < 6000:
                for g in lists:
                    while g and total < quota and len(taken) < count and looked < 6000:
                        _, path, size = g.pop(0)
                        n = min(size, cut) if size > most else size
                        if path in before or names[plain(path)] >= 2 or n > large and sum(t[2] for t in taken if t[2] > quota // 4) + n > room:
                            continue
                        looked += 1
                        try:
                            with open(path, "rb") as f:
                                if "only" in o and not o["only"](f.read(4 * K)):
                                    continue
                                # the middle of what is too large, from a round place on
                                f.seek((size - cut) // 2 // (4 * K) * (4 * K) if size > most else 0)
                                b = f.read(n)
                        except (OSError, struct.error):
                            continue
                        if not self.is_new(b, side):
                            continue
                        stem, ending = os.path.splitext(os.path.basename(path))
                        put(side, kind, f"{len(taken):02}-{stem[:40]}{'.part' if size > most else ''}{ending}", b, path)
                        names[plain(path)] += 1
                        taken.append((os.path.basename(path), path, len(b)))
                        total += len(b)
                        break
        return taken


def put(side, kind, name, b, like=None):
    to = os.path.join(data.DATA, side, kind, name)
    os.makedirs(os.path.dirname(to), exist_ok=True)
    with open(to, "wb") as f:
        f.write(b)
    if like:
        shutil.copystat(like, to)
    else:
        os.utime(to, (1_700_000_000, 1_700_000_000))


def make_more(side, listed):
    """Kinds that installed programs do not have, made of what is there on the same side."""
    import soundfile
    from PIL import Image

    def there(*kinds):
        for kind in kinds:
            root = os.path.join(data.DATA, side, kind)
            for name in sorted(os.listdir(root)) if os.path.isdir(root) else []:
                with open(os.path.join(root, name), "rb") as f:
                    yield os.path.splitext(name)[0], f.read()

    def fill(kind, made, quota=1200 * K, count=40):
        """Takes (name, bytes) until there is enough; what cannot be made is left out."""
        total = n = 0
        while total < quota and n < count:
            try:
                name, b = next(made)
            except StopIteration:
                break
            if b:
                put(side, kind, f"{n:02}-{name}", b)
                total, n = total + len(b), n + 1

    def pictures(least=64):
        for name, b in there("png", "bmp", "tga", "ppm", "webp"):
            try:
                x = Image.open(io.BytesIO(b))
                x.load()
            except Exception:
                continue
            if min(x.size) >= least and x.size[0] * x.size[1] < 900_000:
                yield name, x if x.mode in ("RGB", "RGBA", "L") else x.convert("RGB")

    def saved(x, form, **more):
        out = io.BytesIO()
        try:
            x.save(out, form, **more)
        except (OSError, ValueError, KeyError):
            return b""
        return out.getvalue()

    fill("tiff", ((n + ".tif", saved(x, "TIFF", compression=(None, "tiff_lzw", "packbits")[i % 3])) for i, (n, x) in enumerate(pictures())), 2 * M)
    fill("jpeg-2000", ((n + ".jp2", saved(x.convert("RGB"), "JPEG2000", quality_mode="rates", quality_layers=[20])) for n, x in pictures(200)))
    fill("pcx-sgi", ((n + (".pcx", ".sgi")[i % 2], saved(x.convert("RGB"), ("PCX", "SGI")[i % 2])) for i, (n, x) in enumerate(pictures(200))))

    def sounds():
        for name, b in there("wav"):
            try:
                x, rate = soundfile.read(io.BytesIO(b), dtype="float64", always_2d=True)
            except Exception:
                continue
            if len(x) > 8000:
                yield name, x, rate

    def as_sound(x, rate, form, kind):
        out = io.BytesIO()
        try:
            soundfile.write(out, x, rate, format=form, subtype=kind)
        except Exception:
            return b""
        return out.getvalue()

    fill("flac", ((n + ".flac", as_sound(x, r, "FLAC", "PCM_16")) for n, x, r in sounds()))
    fill("sound-other-numbers", ((n + e, as_sound(x * 0.93, r, f, k)) for i, (n, x, r) in enumerate(sounds())
                                 for e, f, k in [((".wav", "WAV", "PCM_24"), (".aiff", "AIFF", "PCM_16"), (".wav", "WAV", "FLOAT"), (".au", "AU", "PCM_16"))[i % 4]]), 3 * M)

    def ffmpeg(*words, given=None):
        try:
            return subprocess.run(["ffmpeg", "-hide_banner", *words], input=given, capture_output=True, timeout=60)
        except (OSError, subprocess.TimeoutExpired):
            return None

    def coded(name, b, ending, *words):
        r = ffmpeg("-v", "error", "-i", "pipe:0", *words, "pipe:1", given=b)
        return name + ending, r.stdout if r and r.returncode == 0 else b""

    fill("opus-aac", (coded(n, b, *w) for i, (n, b) in enumerate(there("wav")) for w in [((".opus", "-c:a", "libopus", "-b:a", "96k", "-f", "opus"), (".aac", "-c:a", "aac", "-f", "adts"))[i % 2]]))
    films = [f[1] for kind in ("mp4", "webm-mkv", "avi") for f in listed.get(f"{side}/{kind}", [])]
    frames = lambda path, *w: (lambda r: r.stdout if r and r.returncode == 0 else b"")(ffmpeg("-v", "error", "-ss", "0.5", "-i", path, "-an", "-frames:v", "24", *w, "pipe:1"))
    name = lambda path: os.path.splitext(os.path.basename(path))[0][:40]
    fill("raw-video", ((name(p) + ".y4m", frames(p, "-vf", "scale=352:-2", "-pix_fmt", "yuv420p", "-f", "yuv4mpegpipe")) for p in films), 8 * M, 4)
    fill("edited-video", ((name(p) + e, frames(p, "-vf", "scale=640:-2", *w)) for p in films for e, *w in ((".mov.mjpeg", "-c:v", "mjpeg", "-q:v", "3", "-f", "mjpeg"), (".m2v", "-c:v", "mpeg2video", "-q:v", "4", "-f", "mpeg2video"))), 2 * M, 6)

    texts = [(n, b.decode("utf-8")) for n, b in there("plain-text", "markdown", "translations-po", "html", "csv", "yaml") if is_utf8(b)]
    fill("text-utf-16", ((n + ".txt", t.encode("utf-16")) for n, t in texts))
    foreign = [(n, t) for n, t in texts if sum(ord(x) > 0x370 for x in t[:20000]) > len(t[:20000]) // 20]
    tables = ("cp1251", "shift_jis", "gb18030", "euc_kr", "big5", "cp1253", "cp1256", "cp1255")
    fits = lambda t: next((c for c in tables if len(t.encode(c, "ignore").decode(c)) > 0.98 * len(t)), None)
    fill("text-foreign-utf-8", ((n + ".txt", t.encode()) for n, t in foreign))
    fill("text-old-encodings", ((f"{n}.{c}.txt", t.encode(c, "replace")) for n, t in foreign if (c := fits(t))))
    fill("base64-hex", ((n + (".b64", ".hex")[i % 2], base64.encodebytes(b[:300 * K]) if i % 2 == 0 else b[:100 * K].hex(" ", 2).encode()) for i, (n, b) in enumerate(there("dll-x64", "jpeg", "ttf", "woff"))))

    def classes():
        for n, b in there("jar", "msix"):
            try:
                z = zipfile.ZipFile(io.BytesIO(b))
                yield from ((x.filename.replace("/", ".")[-50:], z.read(x)) for x in z.infolist() if x.filename.endswith((".class", ".dex", ".arsc")) and x.file_size > 2 * K)
            except Exception:
                continue

    fill("java-classes", classes(), count=200)

    def database():
        path = os.path.join(data.DATA, side, "made.db")
        base = sqlite3.connect(path)
        for i, (_, b) in enumerate(there("csv")):
            if is_utf8(b):
                rows = [r for r in csv.reader(io.StringIO(b.decode("utf-8"))) if r]
                wide = max(map(len, rows), default=0)
                if len(rows) > 20 and 1 < wide < 60:
                    base.execute(f"create table t{i} ({', '.join(f'c{k}' for k in range(wide))})")
                    base.executemany(f"insert into t{i} values ({', '.join('?' * wide)})", ([number_or_text(x) for x in r] + [None] * (wide - len(r)) for r in rows))
                    base.execute(f"create index i{i} on t{i} (c1)")
        base.commit()
        base.close()
        with open(path, "rb") as f:
            b = f.read()
        os.remove(path)
        yield "tables.db", b

    fill("sqlite-made", database(), 1)

    def archive():
        out = io.BytesIO()
        with tarfile.open(fileobj=out, mode="w", format=tarfile.USTAR_FORMAT) as t:
            for i, (n, b) in enumerate(there("c", "python", "java", "markdown", "png", "json", "dll-x86")):
                info = tarfile.TarInfo(f"project/{i % 7}/{n}")
                info.size, info.mtime = min(len(b), 200 * K), 1_700_000_000
                t.addfile(info, io.BytesIO(b[:200 * K]))
        yield "project.tar", out.getvalue()

    fill("tar", archive(), 1)

    def told():
        for p in films + [f[1] for f in listed.get(f"{side}/ogg", [])]:
            r = ffmpeg("-loglevel", "trace", "-i", p, "-frames:v", "200", "-f", "null", "-")
            yield name(p) + ".log", (r.stderr if r else b"")[:400 * K].replace(p.encode(), b"input")

    fill("logs", told(), 1500 * K, 8)


def is_utf8(b):
    try:
        return "\0" not in b.decode("utf-8")
    except UnicodeDecodeError:
        return False


def number_or_text(x):
    for form in (int, float):
        try:
            return form(x) if abs(form(x)) < 1 << 62 else x
        except (ValueError, OverflowError):
            pass
    return x


def download(x):
    """A file of the list as it is there, or the part of it that is wanted."""
    path = os.path.join(data.DATA, "downloads", x["kind"], x["side"], x["name"] + "." + x.get("unpack", "part" if "range" in x else "file"))
    if not os.path.exists(path):
        part = {"Range": "bytes={}-{}".format(*x["range"])} if "range" in x else {}
        try:
            with urllib.request.urlopen(urllib.request.Request(x["url"], headers={"User-Agent": "test-data-fetch/1.0", "Accept": "*/*", **part}), timeout=90) as r:
                if part and r.status != 206:
                    sys.exit(f"{x['url']} only comes as a whole")
                b = r.read(32 * M + 1)
        except OSError as e:
            sys.exit(f"{x['url']}: {e}")
        if len(b) > 32 * M:
            sys.exit(f"{x['url']} is too large")
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(b)
    with open(path, "rb") as f:
        b = f.read()
    return path, b


def unpacked(x, path, b):
    """What is in it: names and contents. All of it stays in memory, whatever the names in there are."""
    how = x.get("unpack")
    if how == "gz":  # can consist of many, and end in the middle of one
        out = bytearray()
        while b.startswith(b"\x1f\x8b") and len(out) < 64 * M:
            one = zlib.decompressobj(31)
            out += one.decompress(b, 64 * M)
            b = one.unused_data
        return [(x["name"], bytes(out))]
    if how == "z":
        seven = os.path.join(os.environ.get("ProgramFiles", ""), "7-Zip", "7z.exe")
        return [(x["name"], subprocess.run([seven, "x", "-so", "-tZ", path], capture_output=True, check=True).stdout)]
    if how == "zip":
        with zipfile.ZipFile(io.BytesIO(b)) as z:
            return [(x["name"] + e, z.read(i)) for e in x["pick"] for i in z.infolist() if i.filename.lower().endswith(e) and i.file_size < 64 * M]
    if how == "tar.gz":
        with tarfile.open(fileobj=io.BytesIO(b), mode="r:gz") as t:
            return [(x["name"], t.extractfile(m).read()) for m in t if m.isfile() and os.path.basename(m.name) == x["pick"] and m.size < 64 * M]
    if how == "tar.bz2":
        with tarfile.open(fileobj=io.BytesIO(bz2.decompress(b))) as t:
            all_of_it = sorted((number(x["kind"], m.name), m) for m in t if m.isfile() and 2 * K <= m.size <= 200 * K)
            return [(re.sub(r"[^\w.-]", "_", os.path.basename(m.name))[:40] + x["ending"], t.extractfile(m).read()) for _, m in all_of_it[:x["count"]]]
    return [(x["name"], b)]


def fetch():
    with open(DOWNLOADS, encoding="utf-8") as f:
        everything = json.load(f)
    with open(LIST, encoding="utf-8") as f:
        listed = json.load(f)
    todo = [x for x in everything["files"] if not os.path.isdir(os.path.join(data.DATA, x["side"], x["kind"]))]
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        there = list(pool.map(download, todo))
    for x, (path, b) in zip(todo, there):
        is_it = dict(sha256=hashlib.sha256(b).hexdigest(), bytes=len(b))
        wrong = [k for k in is_it if k in x and x[k] != is_it[k]]
        if wrong:
            sys.exit(f"{x['kind']}/{x['side']}/{x['name']} is not what it was ({', '.join(wrong)})" + (": it changes after a while. The master copies have the old one" if x.get("changes") else ""))
        x.update(is_it)
    chooser, new = Chooser([]), collections.defaultdict(list)
    for x, (path, b) in sorted(zip(todo, there), key=lambda t: not t[0]["side"].startswith("wide")):  # so that nothing gets into `blind` that has something in common with `wide`
        for name, content in unpacked(x, path, b):
            size, cut = len(content), x.get("cut", 0)
            if "first" in x:
                content = content[:x["first"]]
            elif cut and size > cut:  # the middle, as for all others
                at = (size - cut) // 2 // (4 * K) * (4 * K)
                content = content[at:at + cut]
            # genomes have an alphabet of four letters, so short pieces of them are the same everywhere
            if x["kind"] != "genomes" and not chooser.is_new(content, x["side"]):
                print(f"left out, because something like it is there: {x['side']}/{x['kind']}/{name}")
                continue
            entry = new[f"{x['side']}/{x['kind']}"]
            stem, ending = os.path.splitext(name)
            put(x["side"], x["kind"], f"{len(entry):02}-{stem}{'.part' if len(content) < size or 'range' in x else ''}{ending}", content)
            entry.append((name, x["url"], len(content)))
    listed.update(new)
    with open(LIST, "w", encoding="utf-8") as f:
        json.dump(listed, f, indent=0)
    with open(DOWNLOADS, "w", encoding="utf-8", newline="\n") as f:
        json.dump(everything, f, indent=1, ensure_ascii=False)
        f.write("\n")
    make_micro({k.partition("/")[2] for k in new if k.startswith("wide/")})


def make_micro(only=None):
    """Of every kind one file of about 64 KB, or as much of the smallest one."""
    root = os.path.join(data.DATA, "wide")
    for kind in sorted(os.listdir(root) if only is None else only):
        files = [(e.path, e.stat().st_size) for e in os.scandir(os.path.join(root, kind))]
        path, size = min(files, key=lambda f: (abs(f[1] - 64 * K) if f[1] <= 160 * K else f[1], f[0]))
        to = os.path.join(data.DATA, "micro", kind + os.path.splitext(path)[1])
        os.makedirs(os.path.dirname(to), exist_ok=True)
        with open(path, "rb") as f, open(to, "wb") as g:
            g.write(f.read(160 * K))
        shutil.copystat(path, to)


def show():
    for side in ("wide", "blind", "wide2", "blind2", "wide3", "blind3", "micro"):
        root, families = os.path.join(data.DATA, side), collections.defaultdict(list)
        if not os.path.isdir(root):
            continue
        for e in sorted(os.scandir(root), key=lambda e: e.name):
            files = [x.stat().st_size for x in os.scandir(e.path)] if e.is_dir() else [e.stat().st_size]
            kind = e.name if e.is_dir() else os.path.splitext(e.name)[0]
            families[KINDS[kind][0] if kind in KINDS else FETCHED.get(kind, "made")].append((kind, len(files), sum(files)))
        everything = [x for f in families.values() for x in f]
        print(f"{side}: {len(everything)} kinds, {sum(x[1] for x in everything):,} files, {sum(x[2] for x in everything) / 1e6:.0f} MB")
        if side != "micro":
            for family, kinds in families.items():
                print(f"  {family}: " + ", ".join(f"{k} {n}/{z / 1e6:.1f}" for k, n, z in kinds))


def main():
    rest = sys.argv[1:]
    if rest == ["show"]:
        return show()
    if rest == ["fetch"]:
        fetch()
        return show()
    if len(rest) < 2 or rest.pop(0) != "make":
        sys.exit(__doc__)
    benchlock.normal_io_priority()
    without, words, roots = list(NOT), [], []
    while rest:
        word = rest.pop(0)
        if word == "--not":
            without += rest.pop(0).lower().split(",")
        elif word == "--name":
            words = rest.pop(0).lower().split(",")
        else:
            roots.append(word)
    for side in ("wide", "blind", "micro"):
        if os.path.exists(os.path.join(data.DATA, side)):
            sys.exit(f"there is a folder {side} already")
    by, chooser, listed = scan(roots, without), Chooser(words), {}
    sides = {kind: halves(kind, [f for e in endings.split() for f in by.get(e, [])]) for kind, (_, endings, _) in KINDS.items()}
    for i, side in enumerate(("wide", "blind")):
        for kind in KINDS:
            listed[f"{side}/{kind}"] = chooser.choose(kind, side, sides[kind][i])
        make_more(side, listed)
    with open(LIST, "w", encoding="utf-8") as f:
        json.dump(listed, f, indent=0)
    make_micro()
    show()


if __name__ == "__main__":
    main()
