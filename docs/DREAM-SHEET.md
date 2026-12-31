# Furl compression dream sheet

What would make Furl better: smaller archives, in the same time or less, with less memory, for all kinds of files that people keep. First comes where others are ahead today, because that is worked on first. Then what each level is to reach, what has come of earlier ideas,
and what is still open.

`bench/evidence.py` writes the tables with measured numbers after every [benchmark](BENCHMARKS.md), so they are never out of date. The plans and aims in them stand in [`bench/behind.py`](../bench/behind.py).

## Where 7-Zip or zstd is better

7-Zip Ultra is 7-Zip at its strongest (`-mx9`), zstd runs at its default.

<!-- evidence: measured -->
Measured with Furl 1.7.0 on a PC with 12 cores.
<!-- end -->

<!-- evidence: behind -->
| | Fast | Balanced | Maximum | Ultra |
|---|---:|---:|---:|---:|
| Larger than with 7-Zip Ultra: public sets |  | 5 of 14 | 1 of 14 | 0 of 14 |
| ... folders with a single kind of files |  | 71 of 339 | 55 of 339 | 5 of 339 |
| ... by more than 5% |  | 9 of 339 | 5 of 339 | 1 of 339 |
| ... folders with the kinds that we collected later |  | 38 of 265 | 36 of 265 | 7 of 265 |
| ... by more than 5% |  | 5 of 265 | 4 of 265 | 2 of 265 |
| Larger than with zstd: folders with a single kind of files | 41 of 339 | 0 of 339 |  |  |
| ... with the kinds that we collected later | 42 of 265 | 10 of 265 |  |  |
| Longer than zstd to pack: public sets | 2 of 14 | 11 of 14 |  |  |
| ... to unpack | 0 of 14 | 3 of 14 |  |  |
<!-- end -->

### Larger archives than 7-Zip's

In the order in which it is worked on. A *folder* has a megabyte or two of a single kind of files; "(2)" is another one with the same kind.

<!-- evidence: larger -->
| What | Balanced | Maximum | Ultra | Plan |
|---|---|---|---|---|
| **Many programs in one folder or file** | vlc-3.0.21 +13.5%<br>another compiled project +1.6%<br>ubuntu-24.04.3.tar +1.0% |  |  | Libraries have code in common, but a block at Balanced only knows itself. Let blocks copy from each other: 4 to 10% in a first trial |
| **A few megabytes of programs, databases, fonts and the like** | 31 folders, up to +7.2% (coff-objects) | 26 folders, up to +6.6% (coff-objects) | 1 folder, +0.2% (elf-objects (2)) | Since 1.7, Balanced uses the better search for up to 8 MB ([how](RESEARCH.md#a-few-megabytes-at-balanced-29-december)). Next: the same for up to 16 MB, and object files |
| **Programs for ARM, RISC-V and WebAssembly** | 9 folders, up to +7.7% (webassembly) | 6 folders, up to +7.0% (webassembly) |  | ARM64 got 5 to 7% smaller [in 1.6](RESEARCH.md#calls-in-programs-for-arm64-27-december), and small folders of all of these in 1.7. Next: the calls of RISC-V and WebAssembly |
| **Old Office files** | 4 folders, up to +3.8% (excel-old) | 4 folders, up to +2.8% (word-old (2)) |  | Since 1.7, files full of screenshots are up to 20% smaller at Maximum ([why](RESEARCH.md#photographs)). Next: their parts of 512 bytes |
| **Source code in one TAR file** | linux-6.12.tar +13.1%<br>Python as one TAR file +9.7% |  |  | What its files have in common lies megabytes apart. Something has to find that and spend less than 40 ns on a byte for everything ([tried so far](RESEARCH.md#what-was-still-missing-with-14)) |
| **Games** | freedoom-0.13.0 +3.1%<br>5 folders, up to +1.4% (dds (2)) | 3 folders, up to +1.0% (game-levels) |  | Textures got 13 to 25% smaller at Maximum in a trial, and 8 to 17% at Ultra. That comes with version 6 of the format. Then pictures and levels in formats of their own |
| **Packed already** | 8 folders, up to +1.6% (jpeg-xl (2)) | 8 folders, up to +1.6% (jpeg-2000) | 6 folders, up to +1.6% (jpeg-2000) | GIF files get 23 to 38% smaller [with 1.6](RESEARCH.md#pictures-in-gif-files-28-december), as they are opened, and so is base64. Installers and CAB files: open what is DEFLATE in there. The rest is a tie, as nobody gets anything out of it |
| **Video without compression** | 2 folders, up to +66.0% (raw-video) | 1 folder, +12.7% (raw-video) | 1 folder, +12.6% (raw-video) | Most of a picture stands in the one before it, which is often farther away than a block at Balanced sees. Then its three planes, brightness and two colours, each as a picture of its own |
| **Numbers written as text** | stanford-dragon +3.8%<br>9 folders, up to +5.4% (csv) | stanford-dragon +2.5%<br>9 folders, up to +4.9% (csv) |  | Points, prices and measurements in letters: column by column, as [tables of binary numbers](RESEARCH.md#tables-of-numbers) go already |
| **Compiled translations and dictionaries** | 5 folders, up to +11.5% (translations-qm (2)) | 2 folders, up to +2.9% (translations-mo (2)) |  | `.qm` files are full of text in UTF-16 whose high byte comes first, which Furl does not take for text |
| **Small folders of text** | 15 folders, up to +7.2% (logs (2)) | 12 folders, up to +5.0% (logs (2)) |  | 1.6 packs little text in every way at the same time and takes the shortest, [up to 6% smaller](RESEARCH.md#little-text-goes-all-ways-28-december). Next: logs, where most is left |
| **Science and maps** | 11 folders, up to +10.8% (waveforms) | 10 folders, up to +10.4% (waveforms) |  | [Parquet](RESEARCH.md#eleven-more-kinds-of-files-28-december): find out what Maximum does better. Genomes: contexts of twelve letters and more |
| **Databases** | 5 folders, up to +12.5% (redis) | 6 folders, up to +18.3% (postgres-dumps) | 3 folders, up to +18.0% (postgres-dumps) | PostgreSQL's own backups have a few bytes between the parts of what is packed in them, so Furl can't open that yet: version 6 of the format |
| **3D models, buildings and chips** | 3 folders, up to +5.0% (chip-layouts (2)) | 2 folders, up to +10.6% (chip-layouts (2)) | 1 folder, +4.5% (gaussian-splats (2)) | Points and triangles: column by column, and more often than today |
| **Sound and pictures** | 2 folders, up to +0.4% (midi-tracker (2)) | 2 folders, up to +0.3% (midi-tracker (2)) |  | Tiny differences in small files |
<!-- end -->

<details>
<summary>Every one of these folders by itself</summary>

Percent more (+) or less (−) than 7-Zip, at Balanced / Maximum / Ultra; "?" is not measured yet. [All folders](BENCHMARKS-KINDS.md), also those where Furl is ahead.

<!-- evidence: larger-each -->
- **A few megabytes of programs, databases, fonts and the like:** coff-objects +7.2 / +6.6 / −13.3, elf-objects (2) +5.5 / +5.5 / +0.2, coff-objects (2) +5.4 / +5.1 / −17.2, roms +3.8 / +3.4 / −6.0, maps-shapes (2) +3.6 / −0.1 / −2.7, android-dex +3.6 / +3.5 / −27.5, java-classes +2.7 / +2.4 / −18.4, java-classes (2) +2.7 / +2.2 / −23.1, android-dex (2) +2.5 / +2.2 / −11.1, java-modules +2.1 / +2.4 / −15.9, resources +2.2 / +2.1 / −19.2, python-bytecode (2) +1.9 / +1.4 / −23.2, crash-dumps +1.3 / +1.3 / −8.7, ttf +1.1 / +0.8 / −6.3, ttf (2) +1.1 / +0.7 / −7.8, debug-symbols +1.0 / +0.2 / −11.1, registry-hives +0.9 / +0.3 / −13.4, time-zones +0.8 / +0.4 / −26.5, type-libraries (2) +0.7 / +0.4 / −16.7, bitmap-fonts (2) +0.7 / +0.3 / −9.3, signatures +0.6 / +0.3 / −2.0, signatures (2) +0.5 / +0.6 / −4.8, ttc +0.5 / +0.1 / −6.9, otf +0.4 / +0.3 / −8.8, otf (2) +0.4 / −0.2 / −12.3, resources (2) +0.4 / −0.2 / −16.8, rust-libraries (2) +0.3 / +0.1 / −7.9, static-libraries +0.3 / +0.2 / −13.2, ttc (2) +0.3 / −1.4 / −5.9, roms (2) +0.2 / +0.2 / −0.4, sqlite-made +0.1 / −1.0 / −23.0.
- **Programs for ARM, RISC-V and WebAssembly:** webassembly +7.7 / +7.0 / −7.3, programs-linux-arm64 (2) +6.9 / −6.2 / −17.0, webassembly (2) +2.5 / +1.6 / −16.5, programs-linux-arm64 +2.1 / −6.9 / −16.8, so-riscv +2.0 / −0.2 / −0.2, spir-v +1.8 / +2.0 / −16.2, dll-arm64 +1.8 / +1.3 / −11.8, so-arm64 +0.9 / +0.3 / −14.8, so-arm64 (2) +0.8 / +0.5 / −10.3.
- **Old Office files:** excel-old +3.8 / +2.5 / −53.9, word-old (2) +3.3 / +2.8 / −15.1, embroidery (2) +1.4 / +1.3 / −10.4, old-word-processors +0.9 / +0.8 / −4.6.
- **Games:** dds (2) +1.4 / +0.5 / −7.6, game-levels +1.2 / +1.0 / −11.7, console-roms (2) +1.1 / +0.6 / −11.2, game-levels (2) +0.6 / −0.1 / −11.3, bik +0.2 / same / same.
- **Packed already:** jpeg-2000 −0.2 / +1.6 / +1.6, jpeg-xl (2) +1.6 / +1.6 / −6.6, blender (2) +0.9 / +0.9 / +0.9, spreadsheets (2) +0.8 / −82.0 / −83.5, blender +0.7 / +0.7 / +0.7, tiff +0.5 / same / −11.4, djvu +0.1 / +0.1 / +0.1, djvu (2) +0.1 / +0.1 / +0.1, heic same / +0.1 / +0.1, latex (2) +0.1 / +0.1 / −2.0.
- **Video without compression:** raw-video +66.0 / +12.7 / +12.6, raw-video (2) +8.9 / −10.6 / −11.7.
- **Numbers written as text:** csv +5.4 / +4.9 / −8.4, genetic-variants +4.5 / +4.3 / −28.3, models-off-ply (2) +1.3 / +3.2 / −22.0, firmware-hex (2) +2.2 / +2.0 / −17.9, chip-libraries +1.5 / +1.3 / −45.4, iges (2) +1.5 / +0.9 / −27.3, maya (2) +1.4 / +1.2 / −16.7, molecules (2) same / +0.5 / −32.5, postscript +0.5 / same / −25.4, meshes +0.3 / +0.3 / −3.9.
- **Compiled translations and dictionaries:** translations-qm (2) +11.5 / −0.6 / −18.2, translations-mo (2) +3.9 / +2.9 / −9.7, dictionaries +2.3 / +2.0 / −25.7, translations-qm +0.9 / −0.1 / −15.9, dictionaries (2) +0.5 / −3.9 / −12.4.
- **Small folders of text:** logs (2) +7.2 / +5.0 / −33.0, toml-lock (2) +3.1 / +3.1 / −12.0, gpu-code (2) +2.1 / +1.8 / −19.1, assembler +2.0 / +1.6 / −22.9, tcl-lua (2) +1.4 / +0.9 / −15.8, csharp (2) +0.7 / +0.3 / −17.7, templates (2) +0.6 / +0.3 / −13.1, templates +0.6 / +0.3 / −15.0, qml +0.5 / +0.5 / −18.2, text-old-encodings (2) +0.5 / +0.5 / −22.8, build-files (2) +0.4 / +0.1 / −21.3, xbrl +0.3 / −0.4 / −12.9, ini-inf (2) +0.2 / −0.1 / −18.3, interface-lists (2) +0.2 / +0.2 / −16.6, kotlin-swift (2) +0.1 / −0.2 / −15.1.
- **Science and maps:** waveforms +10.8 / +10.4 / −6.8, netcdf +7.3 / −12.9 / −17.6, avro (2) +3.1 / +2.9 / −12.5, avro +2.3 / +2.5 / −4.4, genomes +2.3 / +0.6 / −13.7, sas +2.1 / +1.7 / −20.7, spss +1.5 / +1.6 / −11.8, stata (2) +1.4 / +1.3 / −15.4, arrow (2) +1.1 / +0.7 / −1.8, car-logs (2) +0.9 / +0.9 / −30.7, brain-waves +0.1 / −4.6 / −4.6, neural-tflite same / +0.1 / −0.8.
- **Databases:** postgres-dumps +12.0 / +18.3 / +18.0, redis +12.5 / +12.6 / +8.4, mysql-ibd (2) −7.8 / +4.0 / −57.8, leveldb (2) +3.8 / +3.9 / −26.7, postgres-dumps (2) +0.4 / +2.7 / +2.1, bson +0.2 / +0.3 / −8.1.
- **3D models, buildings and chips:** chip-layouts (2) +5.0 / +10.6 / −34.6, gaussian-splats (2) same / +4.5 / +4.5, models-stl +0.4 / −0.9 / −18.5, openvdb (2) +0.3 / −0.1 / −14.0.
- **Sound and pictures:** midi-tracker (2) +0.4 / +0.3 / −18.4, caf (2) +0.3 / +0.3 / −2.8.
- **Fast, larger than with zstd:** mysql-ibd +72.5, certificates +42.2, llvm-bitcode (2) +33.5, psd (2) +31.0, translations-qm +24.8, signatures +18.8, openvdb +18.6, avif +15.6, access +15.2, translations-qm (2) +12.6, openvdb (2) +11.5, raw-video +11.5, notebooks (2) +11.3, word-old +9.9, mysql-ibd (2) +9.2, ms-project +8.5, msi (2) +7.5, virtual-disks (2) +7.2, waveforms (2) +7.1, sqlite-made (2) +6.3, so-riscv +5.9, so-arm32 (2) +5.9, signatures (2) +5.8, maps-shapes (2) +5.4, rtf +4.7, otf +4.5, dbase (2) +4.5, resources (2) +4.0, robots +3.8, so-x86 (2) +3.3, gaussian-splats (2) +3.3, neural-tflite +3.2, neural-pytorch +3.0, mass-spectra (2) +2.8, ttf +2.8, jar +2.2, trackmania +2.0, business-records (2) +2.0, brain-waves +1.8, trackmania (2) +1.7, dwg (2) +1.7, rhino (2) +1.7, event-logs +1.4, caf +1.3, dbase +1.3, dictionaries (2) +1.3, unreal-maps +1.3, cab +1.2, parquet +1.2, inventor +1.1, neural-tflite (2) +1.1, mass-spectra +0.8, llvm-bitcode +0.8, inventor (2) +0.8, java-modules (2) +0.7, webp +0.7, dwg +0.7, jar (2) +0.7, git-packs +0.6, edited-video (2) +0.6, outlook-letters +0.5, illustrator +0.5, djvu +0.5, rhino +0.5, outlook-pst +0.4, help-files (2) +0.4, music-scores +0.4, webassembly +0.3, deb-rpm +0.3, msix (2) +0.3, game-replays +0.3, netcdf +0.2, help-files +0.2, woff +0.2, office-xml (2) +0.2, woff (2) +0.2, jpeg-2000 (2) +0.2, illustrator (2) +0.2, nupkg-whl +0.1, neural-onnx (2) +0.1, roms (2) +0.1, epub +0.1, duckdb (2) +0.1.
<!-- end -->

</details>

### Longer than zstd

How many times as long as zstd, to pack / to unpack. Bold is where Furl is slower.

<!-- evidence: slower -->
| What | Fast | Balanced | Plan |
|---|---|---|---|
| **Files that are opened** |  | kodak **8.3** / **2.8**<br>govdocs1-001 **2.5** / 0.74<br>packages **1.50** / 0.65<br>166 kinds in one folder **1.36** / 0.41<br>173 kinds in one folder **1.31** / 0.40<br>other packages **1.18** / 0.48 | Up to 16 MB are opened whatever else there is to do. A limit that knows how long the rest takes |
| **Tables as text** | covertype **2.5** / 0.47 | covertype **3.0** / 0.82<br>stanford-dragon **2.2** / 0.91 | Fast takes a gigabyte of memory for the 75 MB of `covertype`, and 0.1 for 100 MB of other text. Find out what for |
| **Single large files** | sounds and photographs as one TAR file 0.86 / **1.16**<br>minilm.safetensors **1.12** / 0.42 | minilm.safetensors **2.8** / **1.88**<br>linux-6.12.tar **1.73** / 0.59<br>freedoom-0.13.0 **1.70** / **1.10**<br>ubuntu-24.04.3.tar **1.42** / 1.02<br>Python as one TAR file **1.37** / 1.00<br>enwik8 **1.26** / 0.88<br>sounds and photographs as one TAR file 0.97 / **1.21**<br>silesia.tar **1.17** / 0.88<br>Windows programs as one TAR file **1.08** / 0.91 | zstd needs a sixth to a ninth of the processor time. Quicker sorts, more to do for threads that wait |
| **Folders** |  | another compiled project **1.76** / 0.41<br>nsynth-test **1.63** / 0.53<br>a compiled project **1.53** / 0.33<br>vlc-3.0.21 **1.21** / 0.61<br>Python as a folder **1.16** / 0.44<br>sounds of programs **1.06** / 0.58<br>Windows programs **1.04** / 0.96 | 1.6 finds out much sooner who has packed the icons in programs: [that took half of the time for VLC](RESEARCH.md#files-that-are-packed-already). Trials that do not win have to be given up sooner, above all in compiled projects |
<!-- end -->

**With one thread and with four,** for every program. Furl does four to nine times as much with a byte as zstd, so only quicker code for the same archive helps here: undoing the sort, the coder behind it, the search.

<!-- evidence: few-threads -->
| | Fast, 1 thread | Fast, 4 threads | Balanced, 1 thread | Balanced, 4 threads |
|---|---:|---:|---:|---:|
| enwik8 | **1.30** / **2.6** | **1.19** / 0.77 | **3.6** / **9.5** | **3.2** / **2.6** |
| vlc-3.0.21 | **2.8** / **2.2** | **1.72** / 0.76 | **6.0** / **4.2** | **3.7** / **1.31** |
| ubuntu-24.04.3.tar | **2.6** / **4.4** | **2.1** / **1.33** | **5.4** / **9.5** | **4.2** / **2.6** |
| covertype | **6.9** / 1.02 | **3.7** / 0.40 | **9.5** / **6.1** | **4.9** / **1.85** |
<!-- end -->

## What each level is to reach

**Today.** The first number is the mean over the 14 [public sets](BENCHMARKS-PUBLIC.md), the second one over six [sets of our own](BENCHMARKS.md#was-furl-made-to-fit-its-benchmarks) that nothing was chosen with. Every set counts the same.

<!-- evidence: standing -->
| | Size against 7-Zip Ultra | Size against zstd | Time, zstd = 1:<br>to pack, to unpack | Times as quick as 7-Zip Ultra:<br>to pack, to unpack | Memory in MB:<br>to pack, to unpack |
|---|---:|---:|---:|---:|---:|
| **Fast** `-1` | +9.0% · +6.4% | −21.4% · −16.2% | 0.67 · 0.51<br>0.48 · 0.45 | 90 · 72<br>8 · 7 | 241 · 383<br>180 · 266 |
| **Balanced** `-2` | −7.2% · −5.8% | −33.1% · −25.8% | 1.52 · 1.06<br>0.84 · 0.49 | 40 · 35<br>5 · 7 | 406 · 532<br>239 · 362 |
| **Maximum** `-3` | −16.3% · −18.1% | −39.6% · −35.5% | 4.12 · 4.13<br>1.17 · 0.99 | 15 · 9<br>3 · 3 | 600 · 694<br>315 · 464 |
| **Ultra** `-4` | −27.4% · −23.2% | −47.6% · −39.5% | 9.18 · 8.46<br>3.35 · 2.30 | 7 · 4<br>1 · 1 | 651 · 747<br>249 · 386 |
<!-- end -->

**Next.** The last aims are from 26 December 2026.

<!-- evidence: aims -->
| Level | What has become of the last aims | Next aim | What to protect |
|---|---|---|---|
| **Fast** `-1` | It has kept its lead, and 1.6 makes mixed data another 6% smaller | Quicker than zstd both ways on all 14 public sets (now 12), smaller for all 339 kinds of files (now 298) | Beat default zstd on size and both times. Keep expensive probes out |
| **Balanced** `-2` | 3 to 5% smaller archives: only for mixed data (6%), 1 to 2% for source code and programs. 25 to 40% less memory: a tenth to a quarter | Smaller than 7-Zip Ultra on 11 of 14 public sets (now 9) and for 270 of 339 kinds (now 268). At most 1.2 times the time of zstd to pack, in the mean with 12 cores (now 1.52) | Beat 7-Zip `-mx9` on size and match or beat default zstd on both times, for as many kinds of files as possible |
| **Maximum** `-3` | 8 to 12% smaller archives: 8% for mixed data, 1 to 3% for the rest. 30 to 50% less memory: reached | 20% smaller than 7-Zip Ultra in the mean (now 16.3%), larger on none of the public sets (now 1). Unpacks as quickly as zstd in the mean (now 1.17 times its time) | Extend the size lead over 7-Zip and keep packing many times as fast. Unpacking stays quick: whoever gets the archive has not chosen the level |
| **Ultra** `-4` | New with 1.6: source code 10 to 12% smaller than at Maximum, programs 5 to 9% | Silesia in 34.4 MB, a quarter more than PAQ8px (now 36.1, 31 % more), and smaller than ZPAQ at its strongest on every public set (now 6 of 9). Whatever is not made of small files unpacks at 100 MB/s (now 87 at least) | The same bytes on every processor. Unpacking in a time that people accept, and nobody gets it without having asked for it |
<!-- end -->

## Ultra

Ultra (`-4`) is for those who want the smallest archive and take the time for it, also when it is unpacked: whoever does that has to do all the work once more. It comes with 1.6, as an opt-in, and is never the default.

**What it does today.** All that Maximum does, and three things more. It [foretells text letter by letter](RESEARCH.md#mixing-contexts-for-text) from twelve things that stand before it, [programs and tables bit by bit](RESEARCH.md#programs-and-records-bit-by-bit), and
takes [more care behind the sort](RESEARCH.md#a-coder-that-weighs-27-december). Every block goes the way that makes it smallest.

**What it brings and what it costs** ([more numbers](RESEARCH.md#the-branch-against-156-29-december)).

<!-- evidence: ultra -->
12 cores, size in MB, seconds to pack / to unpack:

| | Ultra | Maximum | 7-Zip Ultra | Time: Ultra | Maximum | 7-Zip Ultra |
|---|---:|---:|---:|---:|---:|---:|
| Silesia, one file of 212 MB | 36.1 | 39.1 | 48.7 | 3.5 / 1.4 | 1.0 / 0.3 | 39 / 1.5 |
| Python, a folder of 101 MB | 15.0 | 17.1 | 20.0 | 1.9 / 1.2 | 0.9 / 0.9 | 18 / 3.6 |
| Windows programs, 72 MB | 16.6 | 17.4 | 20.5 | 1.0 / 0.7 | 0.4 / 0.1 | 12 / 0.6 |
| Packages, 260 MB | 98.1 | 108.5 | 228.3 | 12 / 6.2 | 5.6 / 1.9 | 20 / 3.0 |

The 339 folders with a single kind of files, in the mean: −20.2% against 7-Zip Ultra, −12.3% against Maximum.
<!-- end -->

With fewer cores it takes longer: on one thread, source code takes four to six times as long to unpack as at Maximum. Photographs, sound and what cannot be opened are as large as at Maximum.

**How far it is from the best that is known.** These programs only want the smallest result. Theirs are published numbers from other PCs, for [Silesia](http://mattmahoney.net/dc/silesia.html), a mixture of 212 MB, and for [enwik8](http://mattmahoney.net/dc/text.html), 100 MB of Wikipedia.

<!-- evidence: smallest -->
| | Silesia, MB | enwik8, MB | A gigabyte takes, to pack / to unpack |
|---|---:|---:|---:|
| silpack 0.2.0, made for just these twelve files | 19.5 |  | 2.2 / 2.2 hours |
| flz 2.3 `-smax` | 25.5 |  | 0.9 / 0.8 hours |
| PAQ8px (v218; v206 for enwik8) | 27.5 | 15.8 | 81 / 82 hours |
| cmix v21 | 28.3 | 14.6 | 173 / 177 hours |
| ZPAQ at its strongest | 39.0 | 17.9 | 1.9 / 4.1 hours |
| **Furl Ultra** | **36.1** | **22.7** | 17 / 7 seconds |
| 7-Zip Ultra | 48.7 | 24.8 | 185 / 7 seconds |
<!-- end -->

[silpack](https://github.com/Eppie/silpack/tree/v0.2.0) has code of its own for each of these twelve files, so its number says nothing about other data: one of them, 10 MB, becomes 76 bytes because silpack knows how it was made. [flz](https://github.com/kznsq/flz) packs any file, but knows a few of these especially well. [File by file, and what we can learn from them](RESEARCH.md#what-the-strongest-other-programs-show-30-december).

**What could still come:** textures of games, prices and MP3 files, [see below](#what-comes-next). Then what the comparison with PAQ8px shows, file by file: it has not been made yet. Books and other prose are the first suspect, as Ultra still sorts them. And whatever is ahead at Ultra in [the list above](#where-7-zip-or-zstd-is-better).

## Taken over

| Since | What | What it brings |
|---|---|---|
| 1.6 | [Tables of numbers](RESEARCH.md#tables-of-numbers), column by column | GPS tracks, prices, star catalogues: half and less. All levels |
| | [Letters that stand for bytes](RESEARCH.md#bytes-that-stand-as-letters-28-december) (base64) become bytes again | A mailbox with attachments 19 to 37% smaller, SVG drawings 12 to 18%. From Balanced on |
| | [Pictures in GIF files](RESEARCH.md#pictures-in-gif-files-28-december) are opened | 23, 31 and 38% smaller at Balanced, Maximum and Ultra |
| | [Calls in programs for ARM64](RESEARCH.md#calls-in-programs-for-arm64-27-december) say whom they call | 5 to 6.6% smaller. All levels |
| | [Models that count](RESEARCH.md#models-that-count-27-december-version-5-of-the-format) what they have seen | Up to 2.7% for folders of small files, 0.4 to 0.9% for most others |
| | [Pictures in PNG files](RESEARCH.md#line-filters-of-png-pictures) without the filters of their lines | 6 to 8% smaller at Maximum |
| | [Little text goes all ways](RESEARCH.md#little-text-goes-all-ways-28-december) at the same time | Up to 6% smaller, up to 20% quicker, never larger |
| | [Less memory](RESEARCH.md#less-memory-27-december) | A quarter to a half less to pack at Maximum, up to a third less at Balanced |
| | [Threads have something to do](RESEARCH.md#where-balanced-lost-its-time-28-december), and [no large pages](RESEARCH.md#what-the-system-takes-27-december) | 4 to 11% less time to pack at Balanced; up to a third less where Windows has hardly any memory free |
| | Ultra | See above |
| 1.5.7 | Damaged archives | Everything that the damage has not reached can be extracted |

## Tried and left out

So that nobody tries it again without a new idea. The links lead to the numbers.

| What | Why not |
|---|---|
| [LZ and the text mixer in one block](RESEARCH.md#mixing-contexts-for-text) | 2.8 to 3.6% of the mixed text at most, before positions and lengths are paid for |
| [A lighter mixer](RESEARCH.md#mixing-contexts-for-text) for few cores, or one that asks less | It still takes twice as long as without; asking less brings 0.1 to 0.3% |
| [Typical text in front of every block](RESEARCH.md#mixing-contexts-for-text) | 4 to 6% for 200 KB, below 1% from a megabyte on, and every program gets 16 KB larger |
| [The coder that weighs](RESEARCH.md#mixing-contexts-for-text) at Maximum | 1.3 to 4.4% smaller, but two to four times as long to unpack |
| [Text with filled lines](RESEARCH.md#a-coder-that-weighs-27-december) | 2.5 to 3% for books, 0.5 to 1% for documentation |
| [Better choices](RESEARCH.md#tables-of-numbers) between the methods | Perfect ones would save 0.04% at Balanced and 0.27% at Maximum, nearly all of it in tables, which are recognised now |
| [Another order](RESEARCH.md#tables-of-numbers) of the files in a TAR | Less than 1% |
| [Streams of DEFLATE that come twice](RESEARCH.md#tables-of-numbers) | 5% of one set of packages, 0.4% of the other |
| [Calls in programs for 32-bit ARM](RESEARCH.md#calls-in-programs-for-arm64-27-december) | 0.2% larger, and 1% smaller for the short instructions |
| [Letting earlier bytes go sooner](RESEARCH.md#less-memory-27-december) while unpacking | 62 of 1,517 MB |
| [The graphics card](RESEARCH.md#the-graphics-card) for anything but undoing the sort | The other models learn after every symbol, so nothing can go side by side |

## What comes next

In this order: first where others are ahead today, then by how much people have of it, what it saves and what it costs. [Why, and where the numbers come from](RESEARCH.md#what-comes-next-and-why-29-december).

1. **Programs at Balanced.** Libraries that have code in common see each other, and a few megabytes get a better search. First trials: 4 to 10% smaller, single kinds up to 26%.
2. **Source code in one TAR file at Balanced.** The same cheap search for repeats far away. An earlier trial of it beat sorting for Go, but not for Python.
3. **Photographs at Balanced,** about 15% smaller, if a simple coder turns out to be quick enough. 7-Zip and zstd get 2 to 3% out of them.
4. **Textures of games, and prices.** 13 to 25% smaller. It works; times and tests are missing.
5. **Files that are packed already, at Balanced.** Open more of them in the same time.
6. **Pictures without losses:** PNG, BMP, TIFF, camera RAW, and video that nobody has packed.
7. **Numbers written as text:** tables, SQL, 3D models, column by column. First trials go from 24% smaller to 59% larger, so every file has to be asked.
8. **More packed files that nobody opens:** CAB and MSI, fax pictures in PDF, layers in PSD, Snappy in Parquet, backups of PostgreSQL, tiles in offline maps. And Java classes.
9. **MP3 at Maximum and Ultra.** Another program makes them 16% smaller.
10. **Raw photos that the camera has already compressed** (Canon CR2, Nikon NEF, Sony ARW, Fujifilm RAF and others), at Maximum and Ultra. Nearly every program leaves them as they are; flz makes a CR2 file 23% smaller. The camera's own compression has to be undone and made again, bit for bit, and flz shows how under a licence that lets us use it.
11. **Screen recordings and other H.264 video at Ultra.** With flz, screen recordings shrink to 57–86%, videos from phones and cameras only by 2–4%, at about 2 MB a second for each core. It takes a good part of a video decoder.

1 and 2 need no new format. 3 and 4 are the first ones for version 6, and [recipes](#recipes) may do 4, 6 and 7 all at once.

### Recipes

Furl is far ahead where it knows how data is built: elevation maps are about half as large as with 7-Zip, sounds a quarter smaller. But each of these kinds needs its own code, and its own place in the format. With recipes the archive says
itself how a block was taken apart, as a short list of simple steps:

| Step | For |
|---|---|
| Take records apart into columns | tables, states of games, databases, 3D models |
| Take numbers apart into bytes or bits | measurements, AI models, textures |
| Keep the difference to the neighbour, or to the one before that | counters, times, coordinates, sounds |
| Keep the difference to the row above, or to the picture before | pictures, maps, medical pictures, raw video |
| Keep how that difference changes, up to three times over | height fields and simulations: about 27% smaller in a rough estimate |

- **The trial:** some twenty kinds that Furl knows nothing special about today, two folders of each, one to choose with and one to confirm. Outside of the format, against what Furl makes of them now.
- **It is worth it** if at least half of the kinds get 5% smaller and none gets larger, if looking for the recipe takes at most a tenth of the time to pack, and if unpacking is no slower than zstd at its default.
- **It has to be safe:** a recipe is a list and no program. It has no loops, at most eight steps, and every step says beforehand how much memory it needs, so a hostile archive cannot make it run for long or ask for much.
- **It brings nothing** for text and for what is packed already.
- **[OpenZL](RESEARCH.md#openzl-31-december)** from Meta works the same way, but needs a description of the data or samples to learn from. In the trial it's the yardstick, and its list of steps shows what we may have forgotten.

**Also open, for whenever it fits:**

| Idea | First comparison | Reason to stop |
|---|---|---|
| **The programs' predictor for text** at Ultra | JavaScript and CSS 3.1% smaller, XML 1.6, HTML 1.3. In general the text mixer is 2 to 4% ahead, and only a trial of both tells | The trial takes longer than 1% is worth |
| **Single texts of 5 to 50 MB** at Balanced | 1.3 to 3 times the time of zstd, for archives that are a third to a half smaller | A fifth of a second at most, and there is nothing to be had without giving up size |
| **Letters inside of something packed** | Base64 in a ZIP file or an Office document stays as it is. Needs a second list of notes in the index | Fewer than one set in a hundred has any |
| **Large mailboxes** at Balanced | Letters are only opened up to 16 MB and an eighth of the files. A mailbox of a gigabyte is all letters | Time to pack, against zstd |
| **Parquet and genomes** | [What Maximum does better](RESEARCH.md#eleven-more-kinds-of-files-28-december), and whether Balanced can afford it. Contexts of twelve letters and more | The gain at Balanced stays below 5% |
| **Matches in what is nearly noise** | Floating point numbers get 0.3 to 0.6% smaller without any match. Prices from what literals really cost would say so | It costs time for everything else |
| **Small files about the same thing** in other formats | [Genomes and maps](RESEARCH.md#eleven-more-kinds-of-files-28-december): 7-Zip makes more of what four files have in common | Below 3% for folders of small files, or other sets get larger |

## How to judge a trial

1. Change one thing. Choose with the `tune` sets of [`bench/sets.json`](../bench/sets.json), confirm with those that nothing was chosen with, once the choice is made.
2. [Measure](DEVELOPMENT.md#measuring) size, both times and the peaks of memory for **each** set, the old and the new build in turns. A win on one set cannot hide a loss on another. What lies within the noise is not decided yet.
3. Unpack to disk and compare every byte, also in archives with several groups, with versions, and in damaged ones. The same input makes the same archive, whatever the number of threads.
4. Write the decision into [RESEARCH.md](RESEARCH.md) with its numbers, also if the idea was left out, and bring this page up to date.
