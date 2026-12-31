"""Makes the graphs, sentences and tables with numbers in README.md and docs/BENCHMARKS*.md, and the tables of docs/DREAM-SHEET.md, out of what was measured.

    python bench/evidence.py        all of docs/images/**/*.svg, docs/BENCHMARKS-KINDS.md, docs/BENCHMARKS-PUBLIC.md, and what stands between "<!-- evidence: NAME -->" and "<!-- end -->" in the other pages

It takes docs/benchmarks.json (our own sets), docs/benchmarks-public.json (the public sets of bench/public.py), docs/benchmarks-threads.json (some of them with one thread and with four), all three from bench/compare.py --json, and
docs/benchmarks-kinds.json: for each folder with one kind of files the size that every program makes of it. docs/benchmarks-scale.json comes from bench/scale.py: up to 100 GB and a million files. Each set counts the same in a mean, however large it is, and all means are geometric ones of proportions. Ultra appears as soon as
all of a kind of numbers have it ("Furl -4"). Graphs come first on every page, and tables are folded away: people want to see, and some want to check. So whatever has a table has a graph above it. Two tables in docs/BENCHMARKS.md
are written by hand, as nobody measures them again with every version: their graphs are drawn from what stands there.
"""
import glob, json, math, os, re, sys
from functools import partial

import behind, chart

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DOCS = os.path.join(ROOT, "docs")
# what methods are chosen with (`wide` since 28 December 2026), and what is only measured once a change is finished
MADE_WITH = ["py", "silesia.tar", "packages", "x64", "media", "bigfolder", "wide"]
CONFIRMED = behind.KEPT_ASIDE
OWN = {
    "silesia.tar": ("Silesia, one large file", "the well-known mix of texts, tables, programs and pictures as one TAR file"),
    "py": ("Python's source code", "of version 3.12.4"),
    "packages": ("Packages", "60 for .NET, 119 for Java and 213 for Rust: ZIP and GZIP files, which Furl opens and rebuilds"),
    "x64": ("Windows programs", "7z.dll, KernelBase.dll, Windows.UI.Xaml.dll, d3d11.dll, mshtml.dll, ntoskrnl.exe and shell32.dll"),
    "media": ("Sounds and photographs", "70 uncompressed sounds and 36 photos (JPEG)"),
    "bigfolder": ("A large project in Rust", "with everything the compiler left there. 7-Zip Ultra ran with 12 threads, because with 24 it needs more memory than the PC has"),
    "py.tar": ("Python's source code as one TAR file", "the same files as above"),
    "x64.tar": ("Windows programs as one TAR file", "the same files as above"),
    "media.tar": ("Sounds and photographs as one TAR file", "the same files as above"),
    "go": ("Go's source code", "with its tests; not used for choosing methods"),
    "packages2": ("Other packages", "for .NET, Java and Rust; not used for choosing methods"),
    "photos2": ("Other photographs", "JPEG; not used for choosing methods"),
    "everyday-wav": ("Sounds of games and programs", "WAV files; not used for choosing methods"),
    "bigfolder2": ("Another project in Rust", "not used for choosing methods. 7-Zip Ultra ran with 12 threads"),
    "wide": ("173 kinds of files in one folder", "we use these to find out where Furl can get better"),
    "blind": ("166 kinds of files in one folder", "the same kinds, but other files. Not used for choosing methods"),
}
REFERENCE, ZSTD, BALANCED = "7-Zip -mx9", "zstd (default, -3)", "Furl -2 (default)"
LEVELS = [("Furl -1", "Fast"), (BALANCED, "Balanced"), ("Furl -3", "Maximum"), ("Furl -4", "Ultra")]
MAIN = [*((name, "Furl " + called) for name, called in LEVELS), (ZSTD, "zstd"), ("7-Zip (default, -mx5)", "7-Zip"), (REFERENCE, "7-Zip Ultra")]
ALL_PROGRAMS = [*MAIN[:5], ("zstd -19 -T0", "zstd -19"), ("lz4 (default, -1)", "LZ4"), *MAIN[5:], ("xz (default, -6)", "xz"), ("brotli (default, -11)", "Brotli"), ("7-Zip BZip2 -mx9", "BZip2"), ("7-Zip PPMd -mx9", "PPMd"), ("zpaq -m5", "ZPAQ")]
OWN_PROGRAMS = [*MAIN[:5], ("zstd -T0", "zstd, all threads"), ("zstd -1", "zstd -1"), ("zstd -19 -T0", "zstd -19"), *MAIN[5:]]
# what people call the public sets
PUBLIC_NAMES = {
    "enwik8": "Wikipedia as text", "linux-6.12.tar": "Source code of Linux", "govdocs1-001": "PDF and Office files", "kodak": "Photographs (PNG)", "loghub": "Log files of servers", "covertype": "A large table of numbers",
    "minilm.safetensors": "A neural network", "vlc-3.0.21": "A program with its libraries", "ubuntu-24.04.3.tar": "A system, Ubuntu", "freedoom-0.13.0": "A game", "nsynth-test": "Recorded sounds (WAV)", "stanford-dragon": "A 3D scan",
    "github-users": "9,000 tiny files (JSON)", "flowers17": "Photographs (JPEG)",
}
# all kinds of files that were measured one by one, in groups and with names that people know: name of the folder=what it is
GROUPS = {group: dict(kind.split("=") for kind in kinds.split("; ")) for group, kinds in {
    "Source code": "assembler=Assembler; basic=Visual Basic; c=C; c-headers=C, headers; cmake-make=CMake, make; build-files=Project files of Visual Studio; cpp=C++; cpp-headers=C++, headers; csharp=C#; css=CSS, SCSS; editor-scripts=Scripts for Vim, Emacs; fortran=Fortran; go=Go; gpu-code=CUDA, OpenCL; html=HTML; java=Java; javascript=JavaScript; kotlin-swift=Kotlin, Swift, Gradle; perl=Perl; python=Python; qml=QML; rust=Rust; shaders=Shaders; shell=Shell, PowerShell, batch files; sql=SQL; tcl-lua=Tcl, Lua; templates=Templates for code; typescript=TypeScript; interface-lists=Interfaces (IDL, GIR); source-maps=Source maps (.map)",
    "Other text (JSON, XML, logs)": "ini-inf=Settings (INI, INF); json=JSON; latex=LaTeX; markdown=Markdown; plain-text=Plain text; policies=Windows policies (ADMX); protobuf-text=Protocol buffers, text; resx-xaml=XAML, RESX; rst-adoc=reStructuredText, AsciiDoc; schemas=XML schemas; svg=Drawings (SVG); text-foreign-utf-8=Other languages, UTF-8; text-old-encodings=Other languages, old encodings; text-utf-16=Text in UTF-16; toml-lock=TOML, lock files; translations-po=Translations (.po); xml=XML; yaml=YAML; logs=Logs of programs; server-logs=Logs of servers; usd=3D scenes (USD); base64-hex=Base64, hexadecimal; certificates=Certificates, signatures; csv=CSV, TSV",
    "Office files, PDF, mail": "pdf=PDF; office-xml=Word, Excel, PowerPoint; word-old=Office up to 2003 (.doc, .xls); rtf=RTF; spreadsheets=Spreadsheets; onenote=OneNote; postscript=PostScript, EPS; mail=Mail; manuals=Manuals of Unix; help-files=Windows help (.chm)",
    "Windows and Linux programs": "dll-x64=Windows libraries, 64 bits; dll-x86=Windows libraries, 32 bits; dll-dotnet=.NET libraries; drivers=Windows drivers; exe=Windows programs (.exe); so-x64=Linux libraries, 64 bits; so-x86=Linux libraries, 32 bits; elf-objects=Object files, Linux; coff-objects=Object files, Windows; static-libraries=Static libraries; debug-symbols=Debug symbols (.pdb); type-libraries=Type libraries (.winmd); resources=Resources of programs; firmware-efi=Firmware (.efi); python-extensions=Extensions for Python; node-extensions=Extensions for Node.js",
    "Programs for ARM, Java, web": "dll-arm64=Windows libraries, ARM64; so-arm32=Linux libraries, ARM, 32 bits; so-arm64=Linux libraries, ARM64; so-riscv=Linux libraries, RISC-V; dylib=macOS libraries; android-dex=Android programs (.dex); java-classes=Java classes; java-modules=Java modules; python-bytecode=Python bytecode; webassembly=WebAssembly; llvm-bitcode=LLVM bitcode; rust-libraries=Rust libraries; roms=ROMs, firmware; signatures=Catalogues of Windows (.cat)",
    "Packages, packed files": "jar=Java packages (.jar); nupkg-whl=NuGet packages, wheels; zip=ZIP; gzip=GZIP; zstd-7z-bz2=7z, XZ, Zstandard, BZip2; cab=CAB; msi=Windows Installer (.msi); msix=MSIX, APPX, APK; disk-images=Images of disks; tar=TAR",
    "Photographs and pictures": "jpeg=JPEG; jpeg-2000=JPEG 2000; png=PNG; gif=GIF; bmp=BMP; tiff=TIFF; tga=TGA; ppm=PPM, PGM; pcx-sgi=PCX, SGI; webp=WebP; hdr-exr=HDR, EXR; icons=Icons; camera-raw=Camera RAW; metafiles=Drawings (EMF, WMF); colour-tables=Colour tables",
    "Sound": "wav=WAV; flac=FLAC; ogg=Ogg Vorbis; mp3-m4a=MP3, M4A; opus-aac=Opus, AAC; midi-tracker=MIDI, tracker music; sound-banks=Sound banks; sound-other-numbers=WAV and AIFF, other numbers",
    "Video": "raw-video=Not compressed (Y4M); edited-video=For editing (MJPEG, MPEG-2); avi=AVI; bik=Bink, USM; mp4=MP4, MOV; webm-mkv=WebM, MKV",
    "Games and 3D": "dds=Textures (DDS); unity-assets=Unity; unreal-assets=Unreal, assets; unreal-maps=Unreal, maps; game-levels=Levels of games; game-paks=Data of games (.pak); old-models-maps=Old games, models and maps; meshes=Meshes (STL, PLY, glTF); fbx=FBX; materials=Materials (MaterialX, OSL); blender=Blender; trackmania=Trackmania; effects=Effects",
    "Databases, science, maps": "sqlite=SQLite, of programs; sqlite-made=SQLite, large tables; parquet=Parquet; hdf5=HDF5; numpy=NumPy; float-fields=Fields of numbers (.fits, .mat); dat-of-any-kind=Files called .dat; bin-of-any-kind=Files called .bin; genomes=Genomes; sequencing=Sequencing; elevation=Elevation; maps-osm=OpenStreetMap; maps-shapes=Maps (shapefiles); neural-onnx=Neural networks (ONNX); neural-others=Neural networks, others; network-captures=Recorded network traffic",
    "Fonts and translations": "ttf=TrueType (.ttf); otf=OpenType (.otf); ttc=Collections (.ttc); woff=For the web (.woff); bitmap-fonts=Bitmap fonts; font-metrics=Font metrics (.afm); dictionaries=Dictionaries for spelling; language-models=Language models of Windows; locale-tables=Language tables (ICU, NLS); translations-mo=Translations (.mo); translations-mui=Translations of Windows (.mui); translations-qm=Translations of Qt (.qm); time-zones=Time zones",
}.items()}
def named(groups):
    return {group: dict(kind.split("=") for kind in kinds.split("; ")) for group, kinds in groups.items()}


# Kinds that were collected later. Each collection has its own part of the page, so that older numbers stay comparable: its file, once it has been measured, where the data is from, and its groups.
MORE = [("benchmarks-kinds2.json", "on 29 December 2026 from the test data of other open-source projects", named({
    "3D models and CAD": "cad-dxf=AutoCAD drawings (DXF); cad-step=CAD models (STEP); gcode=G-code for 3D printers; gerber=Circuit boards (Gerber); models-3mf=3D printing (3MF); models-glb=glTF, binary (GLB); models-off-ply=PLY, OFF, OBJ; models-stl=STL",
    "More science and maps": "arrow=Apache Arrow; avro=Apache Avro; fits=Astronomy (FITS); geojson=GeoJSON; gpx-kml=GPS tracks (GPX, KML); grib=Weather (GRIB); matlab=MATLAB; molecules=Molecules (PDB, SDF); netcdf=NetCDF; neural-tflite=TensorFlow Lite; nifti=Brain scans (NIfTI); orc=Apache ORC; point-clouds=Laser scans (LAS); point-clouds-packed=Laser scans, packed (LAZ); r-data=R; sas=SAS; spss=SPSS; stata=Stata",
    "Databases and system files": "access=Access; crash-dumps=Crash dumps (.dmp); event-logs=Windows event logs; firmware-hex=Firmware (Intel HEX); git-packs=Git packs; minecraft=Minecraft worlds; outlook-pst=Outlook mailboxes (.pst); registry-hives=Windows registry; windows-databases=Windows databases (ESE)",
    "More programs": "programs-linux-arm64=Whole Linux programs, ARM64; programs-linux-x64=Whole Linux programs, 64 bits; spir-v=Shaders for Vulkan (SPIR-V); swf=Flash (SWF); verilog-vhdl=Verilog, VHDL",
    "More office files, music, notes": "calendars-contacts=Calendars and contacts; excel-old=Excel up to 2003; music-scores=Music scores (MXL); music-xml-krn=Music as text; notebooks=Jupyter notebooks; opendocument=OpenDocument; outlook-letters=Outlook messages (.msg); powerpoint-old=PowerPoint up to 2003; subtitles=Subtitles; visio-publisher=Visio, Publisher",
    "More pictures": "avif=AVIF; dicom=Medical pictures (DICOM); heic=HEIC; jpeg-xl=JPEG XL; ktx2=Textures (KTX2); psd=Photoshop",
})), ("benchmarks-kinds3.json", "on 30 December 2026 from open-source projects, public libraries and download pages", named({
    "AI models": "neural-gguf=Language models (GGUF); neural-safetensors=Safetensors; neural-pytorch=PyTorch",
    "E-books and older office files": "epub=EPUB; mobi-azw3=Kindle (MOBI, AZW3); djvu=DjVu; iwork=Numbers, Pages, Keynote; ms-project=Microsoft Project; old-word-processors=WordPerfect, Works, Lotus",
    "Drawings with layers": "gimp=GIMP (XCF); krita=Krita; illustrator=Adobe Illustrator; paint-net=Paint.NET; embroidery=Embroidery",
    "More sound and video": "aiff=AIFF; caf=Core Audio (CAF); wma=WMA; sound-lossless=WavPack, APE, ALS; sound-cinema=AC-3, DTS, TrueHD; music-projects=Ableton, FL Studio, LMMS; mpeg-ts=MPEG-TS, VOB; flv-wmv=FLV, VC-1; video-studio=MXF, ProRes, DV",
    "More packages and disks": "appimage=AppImage; squashfs=Router firmware (SquashFS); virtual-disks=Virtual disks (QCOW2, VHDX, VMDK); deb-rpm=DEB, RPM; gems-apk=Ruby gems, Alpine packages; android-apk=Android apps (APK)",
    "More databases": "leveldb=LevelDB, of browsers; mysql-ibd=MySQL; bson=MongoDB (BSON); redis=Redis; duckdb=DuckDB; search-indexes=Search indexes (Lucene); postgres-dumps=PostgreSQL dumps; dbase=dBase",
    "More maps": "osm-pbf=OpenStreetMap (PBF); map-tiles=Map tiles (MBTiles, PMTiles); geotiff=GeoTIFF",
    "Buildings and machines": "ifc=Buildings (IFC); dwg=AutoCAD (DWG); rhino=Rhino; revit=Revit; iges=IGES; inventor=Inventor; sketchup=SketchUp; collada=COLLADA; models-3ds=3D Studio (3DS); alembic=Alembic; maya=Maya; gaussian-splats=Gaussian splats; openvdb=OpenVDB; vtk=VTK",
    "Chips and circuits": "chip-layouts=Chip layouts (GDSII, OASIS); chip-libraries=Chip libraries (Liberty, LEF, DEF); waveforms=Waveforms (VCD, FST); kicad=KiCad; fpga=FPGA bitstreams",
    "Measurements": "mass-spectra=Mass spectrometry (mzML); flow-cytometry=Flow cytometry (FCS); brain-waves=Brain waves (EDF); seismic=Seismic data (SEG-Y); root=Particle physics (ROOT); cdf-space=Space physics (CDF); bufr=Weather reports (BUFR); bigwig=Genome tracks (bigWig); genetic-variants=Genetic variants (VCF); robots=Robots (ROS, MCAP); flight-logs=Drone logs; car-logs=Car logs (MDF4, BLF); tdms=LabVIEW (TDMS)",
    "More games": "source2-games=Source 2; game-replays=Replays; console-roms=Game Boy games; chess=Chess games (PGN)",
    "Records and scripts": "business-records=OFX, EDIFACT, X12; xbrl=XBRL; health-records=Health records (FHIR); minified-js=Minified JavaScript",
}))]


def mean(proportions):
    """The geometric one."""
    proportions = list(proportions)
    return math.exp(sum(map(math.log, proportions)) / len(proportions))


def tool(results, name, of):
    """zstd and others need tar for folders, and are called like that there."""
    tools = results[name]["tools"]
    return tools.get(of) or tools.get("tar + " + of)


def signed(v):
    return "same" if abs(v) < .0005 else f"{v:+.1%}".replace("-", "\u2212")


def than(v):
    return f"{abs(v):.0%} {'smaller' if v < 0 else 'larger'}"


def seconds(v):
    return f"{v:,.0f}" if v >= 99.5 else f"{v:.1f}" if v >= 9.95 else f"{v:.2f}"


class Numbers:
    """All that was measured, and what the graphs need of it."""

    def __init__(self, load):
        self.own, self.kinds, self.threads = load("benchmarks.json")["inputs"], load("benchmarks-kinds.json"), load("benchmarks-threads.json")
        self.scale = load("benchmarks-scale.json")["inputs"]
        self.more = [(load(file), where, groups) for file, where, groups in MORE if os.path.exists(os.path.join(DOCS, file))]
        self.all_kinds = {**self.kinds, **{at: k for kinds, *_ in self.more for at, k in kinds.items()}}
        with open(os.path.join(ROOT, "bench", "public.json"), encoding="utf-8") as f:
            self.about = json.load(f)
        public = load("benchmarks-public.json")["inputs"]
        self.public = {name: public[name] for name in self.about}  # all of them, or it is no fair list
        self.furl = next(iter(self.public.values()))["furl"].replace("furl", "Furl")
        self.cores = next(iter(self.public.values()))["threads"] // 2
        with open(os.path.join(DOCS, "BENCHMARKS.md"), encoding="utf-8") as f:
            self.page = f.read()

    def has(self, results, name, sets=None):
        return all(tool(results, s, name) for s in sets or results)

    def per_gigabyte(self, name):
        """Megabytes, seconds to pack, seconds to unpack: what becomes of a gigabyte in the mean of the public sets."""
        of = lambda value: mean(value(tool(self.public, s, name)) / x["bytes"] for s, x in self.public.items()) * 1e9
        return [of(lambda t: t["size"]) / 1e6, of(lambda t: t["pack"][0]), of(lambda t: t["unpack"][0])]

    def programs(self, names):
        return [(called, called.startswith("Furl"), self.per_gigabyte(name)) for name, called in names if self.has(self.public, name)]

    def against(self, results, sets, name, other, what=lambda t: t["size"]):
        return mean(what(tool(results, s, name)) / what(tool(results, s, other)) for s in sets)

    def sizes(self, results, sets, levels):
        return [self.against(results, sets, name, REFERENCE) - 1 for name, _ in levels]

    def groups(self, levels, measured=None, groups=GROUPS):
        """How much smaller or larger than with 7-Zip Ultra each group of kinds gets, in the mean of its folders, the best one first. `measured`, `groups`: of the kinds that were collected later."""
        if strange := {name.split("/")[1] for name in measured or self.kinds} ^ {kind for kinds in groups.values() for kind in kinds}:
            sys.exit(f"evidence.py: the groups and the measured kinds do not agree: {sorted(strange)}")
        return sorted(((group, self.of_folders(kinds, levels)) for group, kinds in groups.items()), key=lambda row: row[1][0])

    def of_folders(self, kinds, levels):
        """The same for some kinds. There are two folders of most, collected on different days."""
        return [mean(k[name.split(" (")[0]] / k[REFERENCE] for at, k in self.all_kinds.items() if at.split("/")[1] in kinds) - 1 for name, _ in levels]

    def results(self, results, s, programs):
        """A row for each program that a set was measured with, the smallest archive first."""
        rows = [(called, called.startswith("Furl"), [t["size"] / 1e6, t["pack"][0], t["unpack"][0]]) for name, called in programs if (t := tool(results, s, name))]
        return sorted(rows, key=lambda row: row[2][0])

    def by_hand(self, head):
        """The rows of the table in docs/BENCHMARKS.md that begins like that: name and cells."""
        lines = self.page[self.page.index(f"\n{head}\n") + 1:].split("\n")[2:]
        table = lines[:next(i for i, line in enumerate(lines) if not line.startswith("|"))]
        return [(cells[0], cells[1:]) for line in table for cells in [[c.strip() for c in line.strip("|").split("|")]]]


def slug(name):
    return re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")


def large(b):
    return f"{b / 1e9:.1f} GB" if b >= 1e9 else f"{b / 1e6:.0f} MB"


def graphs(n):
    """By name: what draws it for a theme. Those with a folder in their name belong to a single set or group and lie next to its table."""
    after = [x for x in LEVELS[1:] if n.has(n.public, x[0])]
    of_kinds = [x for x in LEVELS[1:] if all(x[0].split(" (")[0] in k for k in n.kinds.values())]
    of_own = [x for x in after if n.has(n.own, x[0], MADE_WITH + CONFIRMED)]
    count, title = len({name.split("/")[1] for name in n.kinds}), "Smaller or larger than 7-Zip Ultra?"
    called = lambda levels: [c for _, c in levels]
    collections = sorted(((PUBLIC_NAMES[s], n.sizes(n.public, [s], after)) for s in n.public), key=lambda row: row[1][0])
    few = list(next(iter(n.threads.values())))
    ways = {**{f"{k} thread" + "s" * (k != "1"): x for k, x in n.threads.items()}, f"All {n.cores * 2}": n.public}
    with_threads = lambda what: [(c, c.startswith("Furl"), [mean(tool(x, s, name)[what][0] / x[s]["bytes"] for s in few) * 1e8 for x in ways.values()]) for name, c in ((BALANCED, "Furl Balanced"), (ZSTD, "zstd"), (REFERENCE, "7-Zip Ultra"))]
    memory = [(c, c.startswith("Furl"), [mean(tool(n.public, s, name)["memory"][i] for s in n.public) for i in (0, 1)]) for name, c in MAIN if n.has(n.public, name)]
    fit = [(what, n.sizes(results, sets, of_own)) for what, results, sets in ((f"{len(MADE_WITH)} sets used to improve Furl", n.own, MADE_WITH), (f"{len(CONFIRMED)} other sets of our own", n.own, CONFIRMED), (f"{len(n.public)} public datasets", n.public, n.public))]
    three = [("Size", "MB"), ("Time to pack", "s"), ("Time to unpack", "s")]
    # what else it takes, for a gigabyte of each set
    more = [(c, c.startswith("Furl"), [mean(t["cpu"] / x["bytes"] for t, x in all_) * 1e9, *(mean(t["memory"][i] for t, _ in all_) for i in (0, 1))])
            for name, c in ALL_PROGRAMS if n.has(n.public, name) for all_ in [[(tool(n.public, s, name), x) for s, x in n.public.items()]]]
    # each of the sets that were measured with few threads
    each_of_few = lambda what: [row for s in few for row in [(PUBLIC_NAMES[s], False, None)] + [(c, c.startswith("Furl"), [tool(x, s, name)[what][0] for x in ways.values()]) for name, c in ((BALANCED, "Furl Balanced"), (ZSTD, "zstd"), (REFERENCE, "7-Zip Ultra"))]]
    cores = n.by_hand("| | 8 cores | 12 cores | 16 cores |")
    of_cores = lambda i: [(name, [float(cell.split(" / ")[i]) - 1 for cell in cells]) for name, cells in cores]
    # for a gigabyte each time; what is smaller than 10 MB only shows how long a program takes to start, and a test writes nothing
    each = lambda x, t: [t["pack"] / x["bytes"] * 1e9, None if t.get("tested") else t["unpack"] / x["bytes"] * 1e9]
    scale = [row for name, x in n.scale.items() if x["bytes"] >= 1e7 for row in [(size_in_words(name, x), False, None)]
             + [(called, called.startswith("Furl"), each(x, x["tools"][of])) for of, called in SCALED if of in x["tools"]]]
    formats = []
    for name, (size, pack, _, test, _) in n.by_hand("| | size | pack | MB/s | test | MB/s |"):
        kind, by = name.split(", ")
        formats += [(kind, False, None)] * (kind not in [x[0] for x in formats if not x[2]])
        formats.append((by.replace("fast", "Fast").replace("balanced", "Balanced").replace("maximum", "Maximum"), by.startswith("Furl"), [int(size.replace(",", "")) / 1e6, *(float(x.removesuffix(" s")) for x in (pack, test))], kind))
    formats = [x[:3] for kind in dict.fromkeys(x[0] for x in formats if not x[2]) for x in formats if x[0] == kind or x[3:] == (kind,)]
    own = sorted(((OWN[s][0], n.sizes(n.own, [s], of_own)) for s in OWN if s in n.own), key=lambda row: row[1][0])
    single = {f"own/{slug(s)}": partial(chart.beside, title=OWN[s][0], below=f"{large(n.own[s]['bytes'])}, smallest archive first", heads=three, rows=n.results(n.own, s, OWN_PROGRAMS)) for s in OWN if s in n.own}
    single |= {f"public/{slug(s)}": partial(chart.beside, title=PUBLIC_NAMES[s], below=f"{large(x['bytes'])}, smallest archive first", heads=three, rows=n.results(n.public, s, ALL_PROGRAMS)) for s, x in n.public.items()}
    single |= {f"kinds/{slug(group)}": partial(chart.both_sides, title=group, below=f"Size against 7-Zip Ultra, {len(kinds)} kinds of files", series=called(of_kinds), left=212,
                                               rows=sorted(((what, n.of_folders([kind], of_kinds)) for kind, what in kinds.items()), key=lambda row: row[1][0])) for groups in (GROUPS, *(x[2] for x in n.more)) for group, kinds in groups.items()}
    return {
        **single,
        "own": lambda t: chart.both_sides(t, title, f"Our own {len(own)} sets", own, called(of_own), left=236),
        "threads-pack-sets": lambda t: chart.beside(t, "Packing with few threads, set by set", "Seconds, the best run", [(w, "s") for w in ways], each_of_few("pack"), left=176),
        "threads-unpack-sets": lambda t: chart.beside(t, "Unpacking with few threads, set by set", "Seconds, the best run", [(w, "s") for w in ways], each_of_few("unpack"), left=176),
        "cores-pack": lambda t: chart.both_sides(t, "Packing on 8, 12 and 16 cores", "Time of Balanced against zstd", of_cores(0), ["8 cores", "12 cores", "16 cores"], heads=("Furl is quicker", "zstd is quicker")),
        "cores-unpack": lambda t: chart.both_sides(t, "Unpacking on 8, 12 and 16 cores", "Time of Balanced against zstd", of_cores(1), ["8 cores", "12 cores", "16 cores"], heads=("Furl is quicker", "zstd is quicker")),
        "formats": lambda t: chart.beside(t, "ZIP, 7z and TAR made by Furl", "The 212 MB of Silesia, version 1.7", [("Size", "MB"), ("Time to pack", "s"), ("Time to test", "s")], formats),
        "programs-more": lambda t: chart.beside(t, "Processor time and memory", f"For 1 GB, average of {len(n.public)} public datasets", [("Processor time to pack", "s"), ("Memory to pack", "MB"), ("Memory to unpack", "MB")], more),
        "overview": lambda t: chart.beside(t, "Archive size and time per 1 GB", f"Average of {len(n.public)} public datasets that Furl was not made with", three, n.programs(MAIN)),
        "kinds": lambda t: chart.both_sides(t, title, f"Furl at Balanced, {count} kinds of files", n.groups([LEVELS[1]]), ["Balanced"]),
        "kinds-levels": lambda t: chart.both_sides(t, title, f"{count} kinds of files, in {len(n.kinds)} folders", n.groups(of_kinds), called(of_kinds)),
        "public": lambda t: chart.both_sides(t, title, f"{len(n.public)} public datasets", collections, called(after)),
        "programs": lambda t: chart.beside(t, "All programs", f"Archive size and time per 1 GB, average of {len(n.public)} public datasets, smallest archive first", three, sorted(n.programs(ALL_PROGRAMS), key=lambda row: row[2][0])),
        "memory": lambda t: chart.beside(t, "Memory usage", f"Average of {len(n.public)} public datasets", [("To pack", "MB"), ("To unpack", "MB")], memory),
        "threads-pack": lambda t: chart.beside(t, "Compression with fewer threads", f"Seconds for 100 MB, average of {len(few)} public datasets", [(w, "s") for w in ways], with_threads("pack")),
        "threads-unpack": lambda t: chart.beside(t, "Extraction with fewer threads", f"Seconds for 100 MB, average of {len(few)} public datasets", [(w, "s") for w in ways], with_threads("unpack")),
        "scale": lambda t: chart.beside(t, "From 10 MB to 100 GB, and up to a million files", "Seconds for 1 GB, with the default settings of each program", [("Time to pack", "s"), ("Time to unpack", "s")], scale, left=144),
        "fit": lambda t: chart.both_sides(t, "Data used during development, and other data", "Size against 7-Zip Ultra", fit, called(of_own)),
    }


def picture(name, drawn, folder):
    """The tag for a page. What the graph says in numbers is there for those who cannot see it, unless a table with them follows."""
    said = re.search(r"<title>(.*?)</title>", drawn)[1].replace('"', "'")
    if "/" in name:
        said = said.split(".")[0] + ". The table below has the numbers."
    return f'<picture>\n  <source media="(prefers-color-scheme: dark)" srcset="{folder}images/{name}-dark.svg">\n  <img alt="{said}" src="{folder}images/{name}-light.svg">\n</picture>'


def in_words(n):
    """What each level does, in the mean of the public sets."""
    pack, unpack = lambda t: t["pack"][0], lambda t: t["unpack"][0]
    size = lambda name, other: n.against(n.public, n.public, name, other) - 1
    quick = lambda name, what: f"{1 / n.against(n.public, n.public, name, REFERENCE, what):.0f}"
    both = all(n.against(n.public, n.public, "Furl -1", ZSTD, what) < 1 for what in (pack, unpack))
    lines = [f"In our tests across {len(n.public)} public datasets, **Balanced**, the default setting, produced archives {than(size(BALANCED, REFERENCE))} than 7-Zip Ultra on average. Furl compressed the files {quick(BALANCED, pack)}x as fast and extracted them {quick(BALANCED, unpack)}x as fast.\n",
             "- **Fast** " + ("compressed and extracted files faster than zstd and " if both else "") + f"produced archives {than(size('Furl -1', ZSTD))} than zstd.",
             f"- **Maximum** produced archives {than(size('Furl -3', REFERENCE))} than 7-Zip Ultra and compressed files {quick('Furl -3', pack)}x as fast."]
    if n.has(n.public, "Furl -4"):
        lines.append(f"- **Ultra** produced the smallest archives, {than(size('Furl -4', REFERENCE))} than 7-Zip Ultra. Compression and extraction both took longer than with Maximum. Ultra is experimental and off by default.")
    return "\n".join(lines)


def used_for(n):
    """How Balanced does with the folders by kind that we look at to make Furl better, and with those that are only measured afterwards."""
    return [f"{abs(mean(k['Furl -2'] / k[REFERENCE] for at, k in n.kinds.items() if at.startswith(side)) - 1):.1%}" for side in ("wide/", "blind/")]


def in_the_explanation(n):
    """The passages with numbers that stand between other text: in README.md, docs/GUIDE.md, docs/HOW-IT-WORKS.md and docs/BENCHMARKS.md."""
    own, mb = n.own, lambda b: f"{b / 1e6:,.0f} MB" if b >= 1e8 else f"{b / 1e6:.1f} MB"
    took = lambda s: f"{s:.{2 if s < 9.995 else 1 if s < 99.95 else 0}f} s"
    result = lambda name, of: f"{mb(tool(own, name, of)['size'])} in {took(tool(own, name, of)['pack'][0])}"
    than = lambda v, more, less: f"{abs(v):.0%}" + " " + (more if v > 0 else less)
    levels = [x for x in LEVELS if tool(own, "py", x[0]) and tool(own, "bigfolder", x[0])]
    rows = ["| | " + " | ".join(f"{called} (`{of[5:7]}`)" for of, called in levels) + " | zstd | 7-Zip Ultra |", "|---|" + "---:|" * (len(levels) + 2)]
    for name, called in (("py", "101 MB of source code"), ("bigfolder", "A folder of 5.9 GB")):
        rows.append(f"| {called} | " + " | ".join(result(name, of) for of in [x[0] for x in levels] + [ZSTD, REFERENCE]) + " |")
    program = next(iter(own.values()))["furl"].replace("furl", "Furl")
    rows += ["", f"Measured with {program} on a PC with {n.cores} cores. zstd runs at its default, which is made for speed. 7-Zip Ultra is the strongest setting of 7-Zip (`-mx9`). [BENCHMARKS.md](BENCHMARKS.md) has all the numbers."]
    packed = f"For example, Balanced packs {own['packages']['bytes'] / 1e6:.0f} MB of software packages into {result('packages', BALANCED)}, and Maximum into {result('packages', 'Furl -3')}. 7-Zip Ultra gets to {result('packages', REFERENCE)}."
    others = [x for x in CONFIRMED if x in own]
    size = n.against(own, others, BALANCED, REFERENCE) - 1
    times = sorted(tool(own, x, BALANCED)["pack"][0] / tool(own, x, ZSTD)["pack"][0] - 1 for x in own)
    catch = f"In our [benchmarks](BENCHMARKS.md), Balanced makes archives {than(size, 'larger', 'smaller')} than 7-Zip Ultra on average, for data that we didn't use to choose its methods. Packing takes between {than(times[0], 'more', 'less')} and {than(times[-1], 'more', 'less')} time than with zstd at its default. Four things make that possible:"
    tar = [tool(own, "py.tar", BALANCED)[k] if k == "size" else tool(own, "py.tar", BALANCED)[k][0] for k in ("size", "pack")]
    size, time = tar[0] / tool(own, "py.tar", REFERENCE)["size"] - 1, tar[1] / tool(own, "py.tar", ZSTD)["pack"][0] - 1
    weak = f"- **Source code in one `tar` file:** Balanced makes it {than(size, 'larger', 'smaller')} than 7-Zip Ultra, and takes {than(time, 'longer', 'less time')} than zstd."
    # memory: of the large folder with all threads, and of a folder with programs with fewer
    gb = lambda name, at: f"{tool(own, 'bigfolder', name)['memory'][at] / 1000:.1f} GB"
    programs, fewer = "vlc-3.0.21", [n.public, n.threads["4"], n.threads["1"]]
    less = lambda name: [f"{tool(x, programs, name)['memory'][0]} MB" for x in fewer]
    of, balanced, fast = f"{n.public[programs]['bytes'] / 1e6:.0f} MB of programs", less(BALANCED), less("Furl -1")
    memory = (f"- **Memory.** For a 5.9 GB folder, Balanced needed {gb(BALANCED, 0)} to pack and {gb(BALANCED, 1)} to extract, Maximum {gb('Furl -3', 0)} and {gb('Furl -3', 1)}. zstd needed about {gb(ZSTD, 0)}. "
              "Part of what Maximum uses for large folders only saves time: up to half a gigabyte for the search for repeats that are far apart. On a PC with 8 GB, or if other programs need the memory, Furl makes do with less and goes through the data several times instead. The archive is the same. "
              f"Fewer threads need less memory, too. To pack {of}, Balanced needed {balanced[0]} with {n.cores * 2} threads, {balanced[1]} with four (`-t 4`, or **CPU threads** in the settings) and {balanced[2]} with one. Fast needed {fast[0]}, {fast[1]} and {fast[2]}. "
              "If there isn't enough memory, Furl tells you and leaves nothing half done.")
    most = [f"{gb(x, 0)} at {called}" for x, called in levels]
    limit = (f"- **Memory.** In a test with a 5.9 GB folder and {n.cores * 2} threads, Furl used {', '.join(most[:-1])} and {most[-1]}. Extraction used up to {max(gb(x, 1) for x, _ in levels)}. "
             f"Fewer threads need less memory: compressing {of} at Balanced took {balanced[1]} with four threads (`-t 4`) instead of {balanced[0]}.")
    few = n.threads["4"]
    ahead = 1 / mean(tool(few, x, ZSTD)["pack"][0] / tool(few, x, BALANCED)["pack"][0] for x in few)
    cores = f"Furl is made for PCs with many CPU cores. The fewer you have, the further zstd is ahead. With four threads, zstd compressed files {ahead:.1f}x as fast as Balanced in our tests, though into larger archives."
    seen, unseen = used_for(n)
    kinds = f"There are two folders of most file types, with different files. We use the first ones to find out where Furl can get better. The second ones are only measured once a change is finished, and Furl does just as well with them: at Balanced, they get {unseen} smaller on average than with 7-Zip Ultra, and the first ones {seen}. [All file types](BENCHMARKS-KINDS.md)"
    return {"how-levels": "\n".join(rows), "how-packed": packed, "how-catch": catch, "how-tar": weak, "how-memory": memory, "memory-used": limit, "few-cores": cores, "kinds-used": kinds}


def table(r):
    raw = r["bytes"]
    lines = ["| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |", "|---|---:|---:|---:|---:|---:|---:|---:|"]
    for name, t in r["tools"].items():
        name = "**Furl -2** (default)" if name.startswith("Furl -2") else name
        p, u, m = t["pack"], t["unpack"], t["memory"]
        lines.append(f"| {name} | {t['size']:,} | {100 * t['size'] / raw:.2f}% | {p[0]:.3f} / {p[1]:.3f} s | {raw / p[0] / 1e6:,.0f} | {u[0]:.3f} / {u[1]:.3f} s | {raw / u[0] / 1e6:,.0f} | {m[0]:,} / {m[1]:,} MB |")
    return "\n".join(lines)


def folded(summary, *text, shown=False):
    return "\n".join([f"<details{' open' * shown}>\n<summary>{summary}</summary>\n", *text, "\n</details>"])


def own_tables(n, pictures):
    many = lambda x: f", {x['files']:,} files" if x["files"] > 1 else ""
    sets = [s for s in OWN if s in n.own]
    return "\n\n".join(folded(f"<b>{OWN[s][0]}</b>, {large(n.own[s]['bytes'])}{many(n.own[s])}", f"{OWN[s][1][0].upper()}{OWN[s][1][1:]}.\n", pictures[f"own/{slug(s)}"] + "\n", table(n.own[s]), shown=s == sets[0]) for s in sets)


def few_threads(results):
    """What is left of Furl's speed if it may not use all cores. `results`: by the number of threads."""
    programs = [BALANCED, ZSTD, REFERENCE]
    lines = ["| | Threads | Pack: Balanced | zstd | 7-Zip Ultra | Unpack: Balanced | zstd | 7-Zip Ultra |", "|---|---:|---:|---:|---:|---:|---:|---:|"]
    for name in next(iter(results.values())):
        for threads, x in results.items():
            lines.append(f"| {name} | {threads} | " + " | ".join(f"{tool(x, name, p)[what][0]:.2f}" for what in ("pack", "unpack") for p in programs) + " |")
    return "\n".join(lines)


# what bench/scale.py calls them, and what people do
SCALED = [("Furl -2", "Furl Balanced"), ("zstd", "zstd"), ("tar + zstd", "zstd"), ("7-Zip", "7-Zip")]


def size_in_words(name, x):
    size = lambda b: f"{b / 1e9:,.0f} GB" if b >= 9.95e9 else f"{b / 1e9:.1f} GB" if b >= 1e9 else f"{b / 1e6:,.0f} MB"
    return f"{name}, {size(x['bytes'])}" if name.endswith("files") else name


def all_sizes(scale):
    lines = ["| | | Archive | Time to pack | Time to unpack | Memory to pack | Memory to unpack |", "|---|---|---:|---:|---:|---:|---:|"]
    for name, x in scale.items():
        first = size_in_words(name, x)
        for of, called in SCALED:
            if t := x["tools"].get(of):
                size = f"{t['size']:,} bytes" if t["size"] < 1e6 else f"{t['size'] / 1e6:,.1f} MB"
                took = lambda s: f"{s:.3f} s" if s < 1 else f"{s:,.1f} s"
                lines.append(f"| {first} | {called} | {size} | {took(t['pack'])} | {took(t['unpack'])}{' (test)' if t.get('tested') else ''} | {t['memory'][0]:,} MB | {t['memory'][1]:,} MB |")
                first = ""
    return "\n".join(lines)


def grid(results, value, middle=None):
    """A row for each set, a column for each program."""
    programs = [(name, called) for name, called in ALL_PROGRAMS if any(tool(results, s, name) for s in results)]
    lines = ["| | " + " | ".join(called for _, called in programs) + " |", "|---|" + "---:|" * len(programs)]
    for s in results:
        cells = [value(s, t) if (t := tool(results, s, name)) else "" for name, _ in programs]
        lines.append(f"| {s} | " + " | ".join(cells) + " |")
    if middle:
        lines.append("| **Mean** | " + " | ".join(f"**{middle(name)}**" if all(tool(results, s, name) for s in results) else "" for name, _ in programs) + " |")
    return "\n".join(lines)


def public_page(n, pictures):
    results = n.public
    with open(os.path.join(ROOT, "bench", "programs.json"), encoding="utf-8") as f:
        programs = json.load(f)
    versions = ", ".join(f"{name} {programs[key]['version']}" for key, name in (("zstd", "zstd"), ("lz4", "LZ4"), ("xz", "xz"), ("brotli", "Brotli"), ("zpaq", "ZPAQ")))
    size = grid(results, lambda s, t: signed(t["size"] / tool(results, s, REFERENCE)["size"] - 1), lambda p: signed(n.against(results, results, p, REFERENCE) - 1))
    tables = "\n\n".join(f"**{what}**\n\n{table_}" for what, table_ in (
        ("Size against 7-Zip Ultra, below zero is smaller", size),
        ("Time to pack in seconds, the best run", grid(results, lambda s, t: seconds(t["pack"][0]))),
        ("Time to unpack in seconds, the best run", grid(results, lambda s, t: seconds(t["unpack"][0]))),
        ("Processor time to pack in seconds, all cores together", grid(results, lambda s, t: seconds(t.get("cpu") or 0))),
        ("Memory to pack in megabytes, at most", grid(results, lambda s, t: f"{t['memory'][0]:,}"))))
    sets = list(results)
    each = "\n\n".join(folded(f"<b>{PUBLIC_NAMES[s]}</b>, {large(results[s]['bytes'])} ({s})", pictures[f"public/{slug(s)}"], shown=s == sets[0]) for s in sets)
    data = ["| | What | Files | Bytes | From | Terms |", "|---|---|---:|---:|---|---|"]
    data += [f"| {s} | {n.about[s]['what']} | {n.about[s]['files']:,} | {n.about[s]['bytes']:,} | [{n.about[s]['by']}]({n.about[s]['page']}) | {n.about[s]['terms']} |" for s in results]
    return f"""# Benchmarks with public datasets

{len(results)} public datasets, {sum(x['bytes'] for x in results.values()) / 1e9:.1f} GB in {sum(x['files'] for x in results.values()):,} files. Anyone can download them, and others chose what is in them.

{pictures['public']}

{pictures['programs']}

**How we chose them.** They should cover what people keep: text, source code, documents, programs, pictures, sound, tables, logs, models and many small files. We wrote the list before measuring any of it, three days after releasing the methods of Furl 1.5.6, and took nothing out afterwards.

## Do it yourself

With Python 3.12 or newer, 7-Zip, and Furl:

```
python bench/public.py programs programs
python bench/public.py measure data -- --programs programs --furl furl.exe
```

This downloads 1.2 GB, checks every file, runs the benchmarks, compares everything it extracts with the original, and shows your sizes next to ours. With the same versions, sizes are the same on every PC, apart from a few bytes for dates. The whole run takes hours, because some of the programs are slow. `python bench/public.py measure data enwik8 kodak -- ...` only measures two datasets.

The same benchmark also runs on GitHub's own computers, with the Furl that everyone downloads, zstd and 7-Zip. Open [one of the runs](https://github.com/rockenrooster/Furl/actions/workflows/benchmark.yml) for the averages, and its log for every number. Those computers only have 4 threads, so times are longer there, especially for Furl, which makes use of every core.

## All numbers

{n.furl}, 7-Zip 26.06, {versions}, on a PC with {n.cores} cores.

Each dataset on its own:

{each}

CPU time and memory:

{pictures['programs-more']}

CPU time adds up all cores: four cores for one second count as four seconds. That says more about the energy used than the time on the clock.

{folded("<b>Tables</b> of size, time, processor time and memory", tables)}

{folded("<b>The data:</b> what it is, where it comes from and its license", "None of it comes with Furl. Six small files from VLC are also in the folders of the [benchmarks by file type](BENCHMARKS-KINDS.md)." + chr(10), chr(10).join(data))}

ZPAQ is by far the slowest, so we only measured it with datasets below 110 MB. zstd, LZ4, xz and Brotli only handle single files, so folders went through the `tar.exe` that comes with Windows. BZip2 and PPMd are methods of 7-Zip. Unless noted otherwise, programs ran with their default settings.
"""


def kinds_page(n, pictures):
    total = lambda what, of=n.kinds: sum(k[what] for k in of.values())
    levels = [x for x in LEVELS if all(x[0].split(" (")[0] in k for k in n.kinds.values())]
    head = ["| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | " + " | ".join(called for _, called in levels) + " |", "|---|---|" + "---:|" * (4 + len(levels))]
    share = lambda v: signed(v - 1)

    def folder(what, at, k):
        cells = [share(k[t.split(" (")[0]] / k[REFERENCE]) for t in ("zstd", *(x for x, _ in levels))]
        return f"| {what} | {at.split('/')[1]}{' (2)' if at.startswith('blind') else ''} | {k['files']:,} | {k['bytes']:,} | {k[REFERENCE]:,} | " + " | ".join(cells) + " |"

    def of_all(measured, names, shown=False):
        each = []
        for group, (size,) in n.groups([LEVELS[1]], measured, names):
            kinds = sorted(names[group], key=lambda kind: n.of_folders([kind], [LEVELS[1]]))
            lines = [folder(names[group][kind], at, k) for kind in kinds for at, k in measured.items() if at.split("/")[1] == kind]
            each.append(folded(f"<b>{group}</b>, {len(kinds)} kinds: {than(size)} than 7-Zip Ultra at Balanced", pictures[f"kinds/{slug(group)}"] + "\n", *head, *lines, shown=shown and not each))
        return "\n\n".join(each)
    better = lambda name, of=n.kinds: sum(k[name] < k[REFERENCE] * .9995 for k in of.values())
    more = "".join(f"""
## {len({at.split('/')[1] for at in measured})} more kinds

{len(measured)} folders with {total('bytes', measured) / 1e6:,.0f} MB in {total('files', measured):,} files, collected {where}. They are kept apart from the ones above, so that those stay comparable from version to version.

Balanced makes {better('Furl -2', measured)} of them smaller than 7-Zip Ultra, Maximum {better('Furl -3', measured)}.

{of_all(measured, groups)}
""" for measured, where, groups in n.more)
    return f"""# Benchmarks by file type

{len(n.kinds)} folders, each with a single type of file.

{pictures['kinds-levels']}

Balanced makes {better('Furl -2')} of them smaller than 7-Zip Ultra does, and Maximum {better('Furl -3')}. The [dream sheet](DREAM-SHEET.md) lists what we want to do about the others.

**Did we tune Furl for these files?** For half of them. There are two folders of most file types, with files from different programs. We use the first ones to find out where Furl can get better. The second ones are only measured once a change is finished. The result is the same: at Balanced, the first ones get {used_for(n)[0]} smaller on average than with 7-Zip Ultra, and the second ones {used_for(n)[1]}.

We collected the files on 27 and 28 December 2026 from installed programs, development kits and public files. Most folders have a megabyte or two. Larger folders repeat more, and that's where Furl gains the most. The files belong to others, so we can't publish them. The [public datasets](BENCHMARKS-PUBLIC.md) have numbers you can check yourself.

## All file types

{total('bytes') / 1e6:,.0f} MB in {total('files'):,} files. Sizes are compared with 7-Zip Ultra: below zero means smaller. The graphs show the average of both folders. The tables list each of them, and (2) marks the second one.

{of_all(n.kinds, GROUPS, True)}
{more}"""


def everything():
    """Path and content of every file that this program writes."""
    load = lambda name: json.load(open(os.path.join(DOCS, name), encoding="utf-8"))
    n, made = Numbers(load), {}
    drawn = graphs(n)
    for name, draw in drawn.items():
        for theme in chart.THEMES:
            made[os.path.join(DOCS, "images", *f"{name}-{theme}.svg".split("/"))] = draw(theme)
    pictures = {folder: {name: picture(name, draw("light"), folder) for name, draw in drawn.items()} for folder in ("", "docs/")}
    made[os.path.join(DOCS, "BENCHMARKS-KINDS.md")] = kinds_page(n, pictures[""])
    made[os.path.join(DOCS, "BENCHMARKS-PUBLIC.md")] = public_page(n, pictures[""])
    written = {"levels": in_words(n), "own-tables": own_tables(n, pictures[""]), "threads": few_threads(n.threads), "scale": all_sizes(n.scale), "measured-with": f"Our own sets, with {next(iter(n.own.values()))['furl'].replace('furl', 'Furl')}, 7-Zip 26.06 and zstd 1.5.7.", **behind.tables(load), **in_the_explanation(n)}
    for path, folder in ((os.path.join(ROOT, "README.md"), "docs/"), (os.path.join(DOCS, "BENCHMARKS.md"), ""), (os.path.join(DOCS, "DREAM-SHEET.md"), ""), (os.path.join(DOCS, "HOW-IT-WORKS.md"), ""), (os.path.join(DOCS, "GUIDE.md"), "")):
        with open(path, encoding="utf-8") as f:
            page = f.read()
        made[path] = behind.fill(page, {**written, **{f"graph-{name}": x for name, x in pictures[folder].items()}})
    return made


def left_over(made):
    """Graphs that nothing draws any more."""
    return sorted(set(glob.glob(os.path.join(DOCS, "images", "**", "*.svg"), recursive=True)) - set(made))


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    made = everything()
    for path, content in made.items():
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(content)
    for path in left_over(made):
        os.remove(path)
    print(f"{len(made)} files")


if __name__ == "__main__":
    main()
