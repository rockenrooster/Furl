"""Where somebody else is better, and what each level is to reach: the tables of docs/DREAM-SHEET.md.

    python bench/behind.py        prints them; bench/evidence.py writes them into the page

The numbers come from docs/benchmarks-public.json, benchmarks.json, benchmarks-kinds.json (and -kinds2, -kinds3: collected later) and benchmarks-threads.json, the words from here. Whatever is larger than with 7-Zip -mx9 (Balanced, Maximum, Ultra) or takes longer than with zstd at its default (Fast, Balanced) stands in
one row of LARGER or SLOWER, which says what is planned for it. The rows are in the order in which they are worked on. What has no row yet shows up as "No plan yet", so nothing that a new measurement brings to light gets lost.
"""
import json, math, os, re, sys

DOCS = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "docs")
LEVELS = {"Furl -1": "Fast", "Furl -2": "Balanced", "Furl -3": "Maximum", "Furl -4": "Ultra"}
SEVEN, ZSTD = "7-Zip -mx9", "zstd"
SAME = .0005  # smaller differences in size are none
NOISE = .03  # the same for time
LATER = ("benchmarks-kinds2.json", "benchmarks-kinds3.json")
PAQ8PX = 27_541_219  # the twelve files of Silesia by themselves, version 218 with -12L: http://mattmahoney.net/dc/silesia.html
# What others publish who only want the smallest result: Silesia, enwik8, and nanoseconds for a byte to pack and to unpack (http://mattmahoney.net/dc/text.html). flz and silpack: their own pages, for Silesia
SMALLEST = [("silpack 0.2.0, made for just these twelve files", 19_508_675, None, 7_851, 7_743), ("flz 2.3 `-smax`", 25_533_040, None, 3_072, 2_737), ("PAQ8px (v218; v206 for enwik8)", PAQ8PX, 15_849_084, 291_916, 294_847), ("cmix v21", 28_261_094, 14_623_723, 622_949, 638_442), ("ZPAQ at its strongest", 38_995_519, 17_855_729, 6_699, 14_739)]
# Ultra and Maximum on 8 cores, from docs/RESEARCH.md, "The branch against 1.5.6": only until docs/benchmarks.json has numbers for Ultra. Size, seconds to pack and to unpack; 7-Zip at its strongest needed 24 s to pack the packages with 12 cores
BEFORE = {"silesia.tar": {"Furl -4": (36_145_843, 2.84, 1.79), "Furl -3": (39_048_090, 1.20, .32), SEVEN: (48_690_074, 53.2, 1.39)}, "py": {"Furl -4": (14_988_261, 1.84, 1.16), "Furl -3": (17_127_451, 1.18, .38), SEVEN: (20_021_623, 21.1, 1.73)},
          "x64": {"Furl -4": (16_571_602, 1.42, 1.01), "Furl -3": (17_385_834, .63, .11), SEVEN: (20_496_190, 18.9, .63)}, "packages": {"Furl -4": (98_180_520, 14.7, 7.72), "Furl -3": (108_505_005, 9.20, 2.58), SEVEN: (228_300_000, 24, None)}}
KEPT_ASIDE = ["go", "packages2", "photos2", "everyday-wav", "bigfolder2", "blind"]  # nothing was chosen with these, only measured once a change was finished
NAMES = {
    "py": "Python as a folder", "packages": "packages", "x64": "Windows programs", "media": "sounds and photographs", "py.tar": "Python as one TAR file", "x64.tar": "Windows programs as one TAR file", "media.tar": "sounds and photographs as one TAR file",
    "bigfolder": "a compiled project", "bigfolder2": "another compiled project", "wide": "173 kinds in one folder", "blind": "166 kinds in one folder", "everyday-wav": "sounds of programs", "photos2": "other photographs", "packages2": "other packages", "go": "Go as a folder",
}

# what: the kinds of docs/BENCHMARKS-KINDS.md and the sets that belong to it, and the plan
LARGER = [
    ("Many programs in one folder or file", [], ["vlc-3.0.21", "ubuntu-24.04.3.tar", "bigfolder2", "x64", "x64.tar", "bigfolder", "silesia.tar", "wide", "blind", "packages", "packages2"],
     "Libraries have code in common, but a block at Balanced only knows itself. Let blocks copy from each other: 4 to 10% in a first trial"),
    ("A few megabytes of programs, databases, fonts and the like",
     ["access", "android-dex", "bin-of-any-kind", "bitmap-fonts", "coff-objects", "colour-tables", "crash-dumps", "dat-of-any-kind", "debug-symbols", "dll-dotnet", "dll-x64", "dll-x86", "drivers", "dylib", "elf-objects", "event-logs", "exe",
      "firmware-efi", "fpga", "java-classes", "java-modules", "language-models", "locale-tables", "maps-shapes", "node-extensions", "otf", "programs-linux-x64", "python-bytecode", "python-extensions", "registry-hives", "resources", "roms",
      "rust-libraries", "signatures", "so-x64", "so-x86", "sqlite", "sqlite-made", "static-libraries", "time-zones", "translations-mui", "ttc", "ttf", "type-libraries", "windows-databases"], [],
     "Since 1.7, Balanced uses the better search for up to 8 MB ([how](RESEARCH.md#a-few-megabytes-at-balanced-29-december)). Next: the same for up to 16 MB, and object files"),
    ("Programs for ARM, RISC-V and WebAssembly", ["dll-arm64", "programs-linux-arm64", "so-arm32", "so-arm64", "so-riscv", "spir-v", "webassembly"], [],
     "ARM64 got 5 to 7% smaller [in 1.6](RESEARCH.md#calls-in-programs-for-arm64-27-december), and small folders of all of these in 1.7. Next: the calls of RISC-V and WebAssembly"),
    ("Old Office files", ["embroidery", "excel-old", "ms-project", "old-word-processors", "onenote", "outlook-letters", "outlook-pst", "powerpoint-old", "rtf", "visio-publisher", "word-old"], ["govdocs1-001"], "Since 1.7, files full of screenshots are up to 20% smaller at Maximum ([why](RESEARCH.md#photographs)). Next: their parts of 512 bytes"),
    ("Source code in one TAR file", [], ["linux-6.12.tar", "py.tar", "go", "py"], "What its files have in common lies megabytes apart. Something has to find that and spend less than 40 ns on a byte for everything ([tried so far](RESEARCH.md#what-was-still-missing-with-14))"),
    ("Large single texts", [], ["enwik8", "loghub"], "Since 1.7, Balanced sorts prose 8 MB at a time instead of 2, which makes it 6 to 8% smaller ([how](RESEARCH.md#larger-sorted-blocks-for-large-texts-at-balanced-29-december)). Larger blocks than 16 MB need a new version of the format"),
    ("Games",
     ["bik", "console-roms", "dds", "game-levels", "game-paks", "minecraft", "old-models-maps", "pcx-sgi", "source2-games", "swf", "tga", "trackmania", "unity-assets", "unreal-assets", "unreal-maps"], ["freedoom-0.13.0"],
     "Textures got 13 to 25% smaller at Maximum in a trial, and 8 to 17% at Ultra. That comes with version 6 of the format. Then pictures and levels in formats of their own"),
    ("Packed already",
     ["android-apk", "appimage", "avi", "avif", "base64-hex", "blender", "cab", "certificates", "deb-rpm", "disk-images", "djvu", "epub", "fbx", "flac", "flv-wmv", "game-replays", "gems-apk", "gif", "git-packs", "gzip", "hdr-exr", "heic",
      "help-files", "icons", "illustrator", "iwork", "jar", "jpeg", "jpeg-2000", "jpeg-xl", "krita", "ktx2", "latex", "map-tiles", "mobi-azw3", "models-3mf", "mp3-m4a", "mp4", "mpeg-ts", "msi", "msix", "music-projects", "music-scores", "nupkg-whl",
      "office-xml", "ogg", "opendocument", "opus-aac", "osm-pbf", "paint-net", "pdf", "png", "point-clouds-packed", "sound-cinema", "sound-lossless", "spreadsheets", "squashfs", "tar", "tiff", "virtual-disks", "webm-mkv", "webp", "wma", "woff",
      "zip", "zstd-7z-bz2"], ["kodak", "flowers17"], "GIF files get 23 to 38% smaller [with 1.6](RESEARCH.md#pictures-in-gif-files-28-december), as they are opened, and so is base64. Installers and CAB files: open what is DEFLATE in there. The rest is a tie, as nobody gets anything out of it"),
    ("Video without compression", ["edited-video", "raw-video"], [], "Most of a picture stands in the one before it, which is often farther away than a block at Balanced sees. Then its three planes, brightness and two colours, each as a picture of its own"),
    ("Numbers written as text",
     ["cad-dxf", "cad-step", "chip-libraries", "collada", "csv", "firmware-hex", "font-metrics", "gcode", "genetic-variants", "geojson", "gerber", "gpx-kml", "ifc", "iges", "kicad", "maya", "meshes", "models-off-ply", "molecules", "postscript"], ["stanford-dragon", "covertype"], "Points, prices and measurements in letters: column by column, as [tables of binary numbers](RESEARCH.md#tables-of-numbers) go already"),
    ("Compiled translations and dictionaries", ["dictionaries", "translations-mo", "translations-qm"], [], "`.qm` files are full of text in UTF-16 whose high byte comes first, which Furl does not take for text"),
    ("Small folders of text",
     ["assembler", "basic", "build-files", "business-records", "c", "c-headers", "calendars-contacts", "chess", "cmake-make", "cpp", "cpp-headers", "csharp", "css", "editor-scripts", "effects", "fortran", "go", "gpu-code", "health-records", "html",
      "ini-inf", "interface-lists", "java", "javascript", "json", "kotlin-swift", "logs", "mail", "manuals", "markdown", "materials", "minified-js", "music-xml-krn", "notebooks", "perl", "plain-text", "policies", "protobuf-text", "python", "qml",
      "resx-xaml", "rst-adoc", "rust", "schemas", "server-logs", "shaders", "shell", "source-maps", "sql", "subtitles", "svg", "tcl-lua", "templates", "text-foreign-utf-8", "text-old-encodings", "text-utf-16", "toml-lock", "translations-po",
      "typescript", "usd", "verilog-vhdl", "xbrl", "xml", "yaml"], ["github-users"], "1.6 packs little text in every way at the same time and takes the shortest, [up to 6% smaller](RESEARCH.md#little-text-goes-all-ways-28-december). Next: logs, where most is left"),
    ("Bits that do not begin at a byte", ["llvm-bitcode"], [], "What compilers pass on to each other. Rare, but the libraries that come with Rust have it inside"),
    ("Science and maps",
     ["arrow", "avro", "bigwig", "brain-waves", "bufr", "car-logs", "cdf-space", "elevation", "fits", "flight-logs", "float-fields", "flow-cytometry", "genomes", "geotiff", "grib", "hdf5", "maps-osm", "mass-spectra", "matlab", "netcdf",
      "network-captures", "neural-gguf", "neural-onnx", "neural-others", "neural-pytorch", "neural-safetensors", "neural-tflite", "nifti", "numpy", "orc", "parquet", "point-clouds", "r-data", "robots", "root", "sas", "seismic", "sequencing", "spss",
      "stata", "tdms", "waveforms"], ["minilm.safetensors"],
     "[Parquet](RESEARCH.md#eleven-more-kinds-of-files-28-december): find out what Maximum does better. Genomes: contexts of twelve letters and more"),
    ("Databases", ["bson", "dbase", "duckdb", "leveldb", "mysql-ibd", "postgres-dumps", "redis", "search-indexes"], [],
     "PostgreSQL's own backups have a few bytes between the parts of what is packed in them, so Furl can't open that yet: version 6 of the format"),
    ("3D models, buildings and chips", ["alembic", "chip-layouts", "dwg", "gaussian-splats", "inventor", "models-3ds", "models-glb", "models-stl", "openvdb", "revit", "rhino", "sketchup", "vtk"], [],
     "Points and triangles: column by column, and more often than today"),
    ("Sound and pictures",
     ["aiff", "bmp", "caf", "camera-raw", "dicom", "gimp", "metafiles", "midi-tracker", "ppm", "psd", "sound-banks", "sound-other-numbers", "video-studio", "wav"], ["media", "media.tar", "nsynth-test", "everyday-wav", "photos2"], "Tiny differences in small files"),
]
SLOWER = [
    ("Files that are opened", ["kodak", "govdocs1-001", "packages", "packages2", "wide", "blind"], "Up to 16 MB are opened whatever else there is to do. A limit that knows how long the rest takes"),
    ("Tables as text", ["covertype", "stanford-dragon"], "Fast takes a gigabyte of memory for the 75 MB of `covertype`, and 0.1 for 100 MB of other text. Find out what for"),
    ("Single large files", ["enwik8", "linux-6.12.tar", "ubuntu-24.04.3.tar", "minilm.safetensors", "freedoom-0.13.0", "silesia.tar", "py.tar", "x64.tar", "media.tar"], "zstd needs a sixth to a ninth of the processor time. Quicker sorts, more to do for threads that wait"),
    ("Folders", ["vlc-3.0.21", "bigfolder", "bigfolder2", "py", "x64", "go", "loghub", "nsynth-test", "media", "photos2", "everyday-wav", "github-users", "flowers17"], "1.6 finds out much sooner who has packed the icons in programs: [that took half of the time for VLC](RESEARCH.md#files-that-are-packed-already). Trials that do not win have to be given up sooner, above all in compiled projects"),
]


def mean(proportions):
    """The geometric one: every set counts the same."""
    proportions = list(proportions)
    return math.exp(sum(map(math.log, proportions)) / len(proportions))


def plain(name):
    """What the measurements call a program, without its settings and without the `tar` that zstd needs for folders."""
    name = name.removeprefix("tar + ")
    return ZSTD if name == "zstd (default, -3)" else name.removesuffix(" (default)")


class Numbers:
    """All that has been measured: `sets` and `kinds` by name, and in there by program the size, and for sets the best times and the peaks of memory."""

    def __init__(self, load):
        read = lambda inputs: {name: {plain(t): x for t, x in set_["tools"].items()} for name, set_ in inputs.items()}
        self.public, self.own = read(load("benchmarks-public.json")["inputs"]), read(load("benchmarks.json")["inputs"])
        self.few = {threads: read(inputs) for threads, inputs in load("benchmarks-threads.json").items()}
        self.sets = {**self.public, **self.own}
        both = {**load("benchmarks-public.json")["inputs"], **load("benchmarks.json")["inputs"]}
        self.bytes, self.files = ({name: x[what] for name, x in both.items()} for what in ("bytes", "files"))
        kinds = lambda name: {at: {t: {"size": v} for t, v in k.items() if t not in ("files", "bytes")} for at, k in (load(name) or {}).items()}
        self.kinds = kinds("benchmarks-kinds.json")
        # collected later: they have a row of their own, so that the other numbers stay comparable
        self.later = {at: k for name in LATER if os.path.exists(os.path.join(DOCS, name)) for at, k in kinds(name).items()}
        self.versions = sorted({x["furl"] for inputs in (load("benchmarks-public.json"), load("benchmarks.json")) for x in inputs["inputs"].values()})


def against(x, level, other, what="size", at=0):
    """How many times as large, or as long; None if that has not been measured."""
    if level not in x or other not in x:
        return None
    a, b = x[level][what], x[other][what]
    return a / b if what == "size" else a[at] / b[at]


def behind(ratio, margin=SAME):
    return ratio is not None and ratio > 1 + margin


def signed(ratio):
    return "same" if abs(ratio - 1) < SAME else f"{ratio - 1:+.1%}".replace("-", "\u2212")


def pace(ratio):
    return f"{ratio:.2f}" if ratio < 1.995 else f"{ratio:.1f}"


def label(name):
    """A folder with one kind of files as docs/BENCHMARKS-KINDS.md calls it, or a set."""
    kind = name.split("/")
    return kind[1] + " (2)" * kind[0].startswith("blind") if len(kind) > 1 else NAMES.get(name, name)


def rows(groups, names):
    """The groups with the names that belong to them, and behind them one for those that nobody has thought of."""
    left = list(names)
    for what, kinds, sets, plan in groups:
        mine = [n for n in left if (n.split("/")[1] in kinds if "/" in n else n in sets)]
        left = [n for n in left if n not in mine]
        yield what, mine, plan
    if left:
        yield "No plan yet", left, ""


def larger(numbers):
    """What an archive of Furl is larger for than that of 7-Zip: the table, and every folder by itself."""
    size, levels = {**numbers.sets, **numbers.kinds, **numbers.later}, list(LEVELS)[1:]
    names = [n for n, x in size.items() if any(behind(against(x, level, SEVEN)) for level in levels)]
    lines, each = ["| What | Balanced | Maximum | Ultra | Plan |", "|---|---|---|---|---|"], []
    for what, mine, plan in rows(LARGER, names):
        if not mine:
            continue
        cells = []
        for level in levels:
            ratios = {n: against(size[n], level, SEVEN) for n in mine}
            sets = sorted((n for n in mine if "/" not in n and behind(ratios[n])), key=lambda n: -ratios[n])
            kinds = sorted((n for n in mine if "/" in n and behind(ratios[n])), key=lambda n: -ratios[n])
            said = [f"{label(n)} {signed(ratios[n])}" for n in sets]
            if kinds:
                said.append(f"{len(kinds)} folder{'s' * (len(kinds) > 1)}, {'up to ' * (len(kinds) > 1)}{signed(ratios[kinds[0]])} ({label(kinds[0])})")
            cells.append("<br>".join(said) or ("not measured" if all(r is None for r in ratios.values()) else ""))
        lines.append(f"| **{what}** | " + " | ".join(cells) + f" | {plan} |")
        kinds = sorted((n for n in mine if "/" in n), key=lambda n: -max(against(size[n], level, SEVEN) or 0 for level in levels))
        if kinds:
            each.append(f"- **{what}:** " + ", ".join(f"{label(n)} " + " / ".join(signed(r).removesuffix("%") if (r := against(size[n], level, SEVEN)) else "?" for level in levels) for n in kinds) + ".")
    worse = sorted((n for n, x in size.items() if behind(against(x, "Furl -1", ZSTD))), key=lambda n: -against(size[n], "Furl -1", ZSTD))
    if worse:
        each.append("- **Fast, larger than with zstd:** " + ", ".join(f"{label(n)} {signed(against(size[n], 'Furl -1', ZSTD)).removesuffix('%')}" for n in worse) + ".")
    return "\n".join(lines), "\n".join(each)


def times(x, level):
    """To pack / to unpack against zstd, bold where Furl takes longer; nothing if that has not been measured."""
    both = [against(x, level, ZSTD, what) for what in ("pack", "unpack")]
    return "" if None in both else " / ".join(f"**{pace(t)}**" if behind(t, NOISE) else pace(t) for t in both)


def slower(numbers):
    """What Fast or Balanced takes longer for than zstd."""
    levels = list(LEVELS)[:2]
    longest = lambda x, level: max(against(x, level, ZSTD, what) or 0 for what in ("pack", "unpack"))
    names = [n for n, x in numbers.sets.items() if any(behind(longest(x, level), NOISE) for level in levels)]
    lines = ["| What | Fast | Balanced | Plan |", "|---|---|---|---|"]
    for what, mine, plan in rows([(w, [], s, p) for w, s, p in SLOWER], names):
        if not mine:
            continue
        cells = []
        for level in levels:
            slow = sorted((n for n in mine if behind(longest(numbers.sets[n], level), NOISE)), key=lambda n: -longest(numbers.sets[n], level))
            cells.append("<br>".join(f"{label(n)} {times(numbers.sets[n], level)}" for n in slow))
        lines.append(f"| **{what}** | " + " | ".join(cells) + f" | {plan} |")
    return "\n".join(lines)


def with_few_threads(numbers):
    """The same if all programs may only use so many threads, for whatever has been measured in that way."""
    levels = list(LEVELS)[:2]
    lines = ["| | " + " | ".join(f"{LEVELS[level]}, {threads} thread{'s' * (threads != '1')}" for level in levels for threads in numbers.few) + " |", "|---|" + "---:|" * len(levels) * len(numbers.few)]
    names = list(dict.fromkeys(n for inputs in numbers.few.values() for n in inputs))
    lines += [f"| {label(n)} | " + " | ".join(times(inputs.get(n, {}), level) for level in levels for inputs in numbers.few.values()) + " |" for n in names]
    return "\n".join(lines)


def standing(numbers):
    """Where the levels stand: means over the public sets, and over our own that nothing was chosen with."""
    groups = [list(numbers.public.values()), [numbers.own[s] for s in KEPT_ASIDE if s in numbers.own]]

    def both(value, form):
        """Of both groups of sets, for programs that have been measured with all of them."""
        found = [mean(v) if (v := [value(x) for x in group]) and None not in v else None for group in groups]
        return " · ".join("?" if v is None else form(v) for v in found)

    def row(called, level):
        if not any(level in x for group in groups for x in group):
            return f"| {called} | " + " | ".join(["not measured"] * 6) + " |"
        times = lambda other, what: both(lambda x: against(x, level, other, what), lambda v: f"{v:.2f}")
        quicker = lambda what: both(lambda x: against(x, level, SEVEN, what), lambda v: f"{1 / v:.0f}")
        memory = lambda at: both(lambda x: x[level]["memory"][at] if level in x else None, lambda v: f"{v:,.0f}")
        cells = [both(lambda x: against(x, level, SEVEN), signed), both(lambda x: against(x, level, ZSTD), signed), f"{times(ZSTD, 'pack')}<br>{times(ZSTD, 'unpack')}", f"{quicker('pack')}<br>{quicker('unpack')}", f"{memory(0)}<br>{memory(1)}"]
        return f"| {called} | " + " | ".join(cells) + " |"

    lines = ["| | Size against 7-Zip Ultra | Size against zstd | Time, zstd = 1:<br>to pack, to unpack | Times as quick as 7-Zip Ultra:<br>to pack, to unpack | Memory in MB:<br>to pack, to unpack |", "|---|---:|---:|---:|---:|---:|"]
    lines += [row(f"**{called}** `{level[5:]}`", level).replace(" | not measured" * 6, " | not measured" * 5) for level, called in LEVELS.items()]
    return "\n".join(lines)


def aims(numbers):
    """What comes next for each level. "Now" is counted, never written by hand."""
    public, kinds = numbers.public.values(), numbers.kinds.values()
    count = lambda some, good: sum(bool(good(x)) for x in some)
    smaller = lambda level, other: lambda x: not behind(against(x, level, other))
    quicker = lambda level: lambda x: not any(behind(against(x, level, ZSTD, what), NOISE) for what in ("pack", "unpack"))
    size = lambda level: signed(mean(against(x, level, SEVEN) for x in public)).removeprefix("\u2212")
    pace = lambda level, what: f"{mean(against(x, level, ZSTD, what) for x in public):.2f}"
    one, two, three, four = LEVELS
    silesia = of_ultra(numbers)["silesia.tar"][four][0]
    speeds = [numbers.bytes[s] / x[four]["unpack"][0] / 1e6 for s, x in numbers.sets.items() if four in x and numbers.bytes[s] > 2**20 * numbers.files[s]]
    compared = [x for x in public if four in x and "zpaq -m5" in x]
    zpaq = f" (now {count(compared, smaller(four, 'zpaq -m5'))} of {len(compared)})" if compared else ""
    slowest = f"now {min(speeds):.0f} at least" if speeds else "now 34 for packages, 71 for programs, 87 for source code, with 8 cores"
    texts = [
        ("**Fast** `-1`", "It has kept its lead, and 1.6 makes mixed data another 6% smaller",
         f"Quicker than zstd both ways on all {len(public)} public sets (now {count(public, quicker(one))}), smaller for all {len(kinds)} kinds of files (now {count(kinds, smaller(one, ZSTD))})",
         "Beat default zstd on size and both times. Keep expensive probes out"),
        ("**Balanced** `-2`", "3 to 5% smaller archives: only for mixed data (6%), 1 to 2% for source code and programs. 25 to 40% less memory: a tenth to a quarter",
         f"Smaller than 7-Zip Ultra on 11 of {len(public)} public sets (now {count(public, smaller(two, SEVEN))}) and for 270 of {len(kinds)} kinds (now {count(kinds, smaller(two, SEVEN))}). At most 1.2 times the time of zstd to pack, in the mean with 12 cores (now {pace(two, 'pack')})",
         "Beat 7-Zip `-mx9` on size and match or beat default zstd on both times, for as many kinds of files as possible"),
        ("**Maximum** `-3`", "8 to 12% smaller archives: 8% for mixed data, 1 to 3% for the rest. 30 to 50% less memory: reached",
         f"20% smaller than 7-Zip Ultra in the mean (now {size(three)}), larger on none of the public sets (now {len(public) - count(public, smaller(three, SEVEN))}). Unpacks as quickly as zstd in the mean (now {pace(three, 'unpack')} times its time)",
         "Extend the size lead over 7-Zip and keep packing many times as fast. Unpacking stays quick: whoever gets the archive has not chosen the level"),
        ("**Ultra** `-4`", "New with 1.6: source code 10 to 12% smaller than at Maximum, programs 5 to 9%",
         f"Silesia in {1.25 * PAQ8PX / 1e6:.1f} MB, a quarter more than PAQ8px (now {silesia / 1e6:.1f}, {silesia / PAQ8PX - 1:.0%} more), and smaller than ZPAQ at its strongest on every public set{zpaq}. Whatever is not made of small files unpacks at 100 MB/s ({slowest})".replace("% more", " % more"),
         "The same bytes on every processor. Unpacking in a time that people accept, and nobody gets it without having asked for it"),
    ]
    return "\n".join(["| Level | What has become of the last aims | Next aim | What to protect |", "|---|---|---|---|", *("| " + " | ".join(t) + " |" for t in texts)])


def of_ultra(numbers):
    """Size and best times of Ultra, Maximum and 7-Zip for some of our sets."""
    if not all("Furl -4" in numbers.own.get(name, {}) for name in BEFORE):
        return BEFORE
    return {name: {program: (x["size"], x["pack"][0], x["unpack"][0]) for program, x in numbers.own[name].items()} for name in BEFORE}


def ultra(numbers):
    """What Ultra brings and costs, and how far it is from the smallest results that anybody has published."""
    found, programs = of_ultra(numbers), ["Furl -4", "Furl -3", SEVEN]
    short = lambda v: "?" if v is None else f"{v:.0f}" if v >= 9.95 else f"{v:.1f}"
    lines = [f"{'8' if found is BEFORE else '12'} cores, size in MB, seconds to pack / to unpack:", "", "| | Ultra | Maximum | 7-Zip Ultra | Time: Ultra | Maximum | 7-Zip Ultra |", "|---|---:|---:|---:|---:|---:|---:|"]
    for name, what in (("silesia.tar", "Silesia, one file of 212 MB"), ("py", "Python, a folder of 101 MB"), ("x64", "Windows programs, 72 MB"), ("packages", "Packages, 260 MB")):
        x = found[name]
        lines.append(f"| {what} | " + " | ".join(f"{x[p][0] / 1e6:.1f}" for p in programs) + " | " + " | ".join(f"{short(x[p][1])} / {short(x[p][2])}" for p in programs) + " |")
    kinds = list(numbers.kinds.values())
    if all("Furl -4" in x for x in kinds):
        than = lambda other: signed(mean(against(x, "Furl -4", other) for x in kinds))
        lines += ["", f"The {len(kinds)} folders with a single kind of files, in the mean: {than(SEVEN)} against 7-Zip Ultra, {than('Furl -3')} against Maximum."]
    else:
        lines += ["", "162 kinds of files, each by itself, come out 18% smaller than with 7-Zip Ultra in the mean."]
    hours = lambda ns: f"{ns / 3600:,.0f}" if ns >= 36_000 else f"{ns / 3600:.1f}"
    size, pack, unpack = found["silesia.tar"]["Furl -4"]
    enwik8 = numbers.public.get("enwik8", {})
    known = ["| | Silesia, MB | enwik8, MB | A gigabyte takes, to pack / to unpack |", "|---|---:|---:|---:|"]
    known += [f"| {name} | {a / 1e6:.1f} | {f'{b / 1e6:.1f}' if b else ''} | {hours(c)} / {hours(d)} hours |" for name, a, b, c, d in SMALLEST]
    known.append(f"| **Furl Ultra** | **{size / 1e6:.1f}** | {'**%.1f**' % (enwik8['Furl -4']['size'] / 1e6) if 'Furl -4' in enwik8 else 'not measured'} | {pack / .212:.0f} / {unpack / .212:.0f} seconds |")
    size, pack, unpack = found["silesia.tar"][SEVEN]
    known.append(f"| 7-Zip Ultra | {size / 1e6:.1f} | {enwik8[SEVEN]['size'] / 1e6 if SEVEN in enwik8 else 0:.1f} | {pack / .212:.0f} / {unpack / .212:.0f} seconds |")
    return "\n".join(lines), "\n".join(known)


def in_short(numbers):
    """How often somebody else is ahead."""
    public, kinds, later = numbers.public.values(), numbers.kinds.values(), numbers.later.values()
    lines = ["| | " + " | ".join(LEVELS.values()) + " |", "|---|" + "---:|" * len(LEVELS)]

    def row(what, some, count, levels):
        """`count` says True or False for one of them; levels that nobody has measured with all of them have no number."""
        cells = [("" if level not in levels else f"{sum(count(x, level) for x in some)} of {len(some)}" if all(level in x for x in some) else "not measured") for level in LEVELS]
        lines.append(f"| {what} | " + " | ".join(cells) + " |")

    above, quick = list(LEVELS)[1:], list(LEVELS)[:2]
    row("Larger than with 7-Zip Ultra: public sets", public, lambda x, level: behind(against(x, level, SEVEN)), above)
    row("... folders with a single kind of files", kinds, lambda x, level: behind(against(x, level, SEVEN)), above)
    row("... by more than 5%", kinds, lambda x, level: behind(against(x, level, SEVEN), .05), above)
    if later:
        row("... folders with the kinds that we collected later", later, lambda x, level: behind(against(x, level, SEVEN)), above)
        row("... by more than 5%", later, lambda x, level: behind(against(x, level, SEVEN), .05), above)
    row("Larger than with zstd: folders with a single kind of files", kinds, lambda x, level: behind(against(x, level, ZSTD)), quick)
    if later:
        row("... with the kinds that we collected later", later, lambda x, level: behind(against(x, level, ZSTD)), quick)
    row("Longer than zstd to pack: public sets", public, lambda x, level: behind(against(x, level, ZSTD, "pack"), NOISE), quick)
    row("... to unpack", public, lambda x, level: behind(against(x, level, ZSTD, "unpack"), NOISE), quick)
    return "\n".join(lines)


def tables(load):
    numbers = Numbers(load)
    table, each = larger(numbers)
    brings, known = ultra(numbers)
    versions = ", ".join(v.replace("furl", "Furl") for v in numbers.versions)
    return {"measured": f"Measured with {versions} on a PC with 12 cores.", "behind": in_short(numbers), "larger": table, "larger-each": each, "slower": slower(numbers), "few-threads": with_few_threads(numbers), "standing": standing(numbers), "aims": aims(numbers), "ultra": brings, "smallest": known}


def fill(page, written):
    """A page with what is written between its marks."""
    return re.sub(r"(<!-- evidence: (\S+) -->)\n.*?(<!-- end -->)", lambda m: f"{m[1]}\n{written[m[2]]}\n{m[3]}", page, flags=re.S)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    for name, text in tables(lambda name: json.load(open(os.path.join(DOCS, name), encoding="utf-8"))).items():
        print(f"== {name}\n{text}\n")
