# Benchmarks

How Furl compares with 7-Zip and zstd in size, speed and memory. We extracted every archive again and compared it byte for byte. Nothing is left out, so you also see where other programs do better.

<!-- evidence: graph-overview -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/overview-dark.svg">
  <img alt="Archive size and time per 1 GB. Furl Fast: size 257 MB, time to pack 1.42 s, time to unpack 1.35 s; Furl Balanced: size 218 MB, time to pack 3.19 s, time to unpack 2.39 s; Furl Maximum: size 197 MB, time to pack 8.66 s, time to unpack 3.33 s; Furl Ultra: size 171 MB, time to pack 19.3 s, time to unpack 9.55 s; zstd: size 326 MB, time to pack 2.10 s, time to unpack 2.85 s; 7-Zip: size 244 MB, time to pack 89.6 s, time to unpack 10.1 s; 7-Zip Ultra: size 235 MB, time to pack 128 s, time to unpack 10.8 s" src="images/overview-light.svg">
</picture>
<!-- end -->

<!-- evidence: levels -->
In our tests across 14 public datasets, **Balanced**, the default setting, produced archives 7% smaller than 7-Zip Ultra on average. Furl compressed the files 40x as fast and extracted them 5x as fast.

- **Fast** compressed and extracted files faster than zstd and produced archives 21% smaller than zstd.
- **Maximum** produced archives 16% smaller than 7-Zip Ultra and compressed files 15x as fast.
- **Ultra** produced the smallest archives, 27% smaller than 7-Zip Ultra. Compression and extraction both took longer than with Maximum. Ultra is experimental and off by default.
<!-- end -->

## By file type

<!-- evidence: graph-kinds-levels -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds-levels-dark.svg">
  <img alt="Smaller or larger than 7-Zip Ultra? Packages, packed files: Balanced −22%, Maximum −24%, Ultra −31%; Sound: Balanced −13%, Maximum −13%, Ultra −16%; Office files, PDF, mail: Balanced −13%, Maximum −23%, Ultra −32%; Databases, science, maps: Balanced −10%, Maximum −10%, Ultra −18%; Games and 3D: Balanced −9%, Maximum −10%, Ultra −19%; Windows and Linux programs: Balanced −8%, Maximum −8%, Ultra −20%; Photographs and pictures: Balanced −7%, Maximum −11%, Ultra −18%; Other text (JSON, XML, logs): Balanced −7%, Maximum −7%, Ultra −24%; Source code: Balanced −4%, Maximum −4%, Ultra −21%; Programs for ARM, Java, web: Balanced −2%, Maximum −3%, Ultra −15%; Fonts and translations: Balanced −1%, Maximum −2%, Ultra −14%; Video: Balanced +5%, Maximum −4%, Ultra −4%" src="images/kinds-levels-light.svg">
</picture>
<!-- end -->

<!-- evidence: kinds-used -->
There are two folders of most file types, with different files. We use the first ones to find out where Furl can get better. The second ones are only measured once a change is finished, and Furl does just as well with them: at Balanced, they get 7.1% smaller on average than with 7-Zip Ultra, and the first ones 7.4%. [All file types](BENCHMARKS-KINDS.md)
<!-- end -->

## Public datasets

<!-- evidence: graph-public -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public-dark.svg">
  <img alt="Smaller or larger than 7-Zip Ultra? 9,000 tiny files (JSON): Balanced −39%, Maximum −40%, Ultra −53%; Recorded sounds (WAV): Balanced −37%, Maximum −37%, Ultra −37%; Photographs (PNG): Balanced −11%, Maximum −20%, Ultra −22%; A large table of numbers: Balanced −10%, Maximum −17%, Ultra −37%; A neural network: Balanced −7%, Maximum −7%, Ultra −7%; Log files of servers: Balanced −6%, Maximum −15%, Ultra −52%; PDF and Office files: Balanced −4%, Maximum −22%, Ultra −28%; Wikipedia as text: Balanced −1%, Maximum −7%, Ultra −9%; Photographs (JPEG): Balanced −0.7%, Maximum −24%, Ultra −24%; A system, Ubuntu: Balanced +1%, Maximum −17%, Ultra −22%; A game: Balanced +3%, Maximum −4%, Ultra −16%; A 3D scan: Balanced +4%, Maximum +2%, Ultra −27%; Source code of Linux: Balanced +13%, Maximum −2%, Ultra −19%; A program with its libraries: Balanced +13%, Maximum −7%, Ultra −10%" src="images/public-light.svg">
</picture>
<!-- end -->

Others made and published these datasets, so you can download them and check our numbers. [What's in them, results for LZ4, xz, Brotli, ZPAQ and others, and how to run it yourself](BENCHMARKS-PUBLIC.md)

## Memory

<!-- evidence: graph-memory -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/memory-dark.svg">
  <img alt="Memory usage. Furl Fast: to pack 241 MB, to unpack 180 MB; Furl Balanced: to pack 406 MB, to unpack 239 MB; Furl Maximum: to pack 600 MB, to unpack 315 MB; Furl Ultra: to pack 651 MB, to unpack 249 MB; zstd: to pack 75.6 MB, to unpack 12.7 MB; 7-Zip: to pack 598 MB, to unpack 158 MB; 7-Zip Ultra: to pack 1,120 MB, to unpack 157 MB" src="images/memory-light.svg">
</picture>
<!-- end -->

Furl uses several times as much memory as zstd, and a few gigabytes for very large folders. On a PC with little memory, it makes do with less.

## Performance with fewer CPU cores

<!-- evidence: graph-threads-pack -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/threads-pack-dark.svg">
  <img alt="Compression with fewer threads. Furl Balanced: 1 thread 2.01 s, 4 threads 0.58 s, all 24 0.25 s; zstd: 1 thread 0.35 s, 4 threads 0.15 s, all 24 0.15 s; 7-Zip Ultra: 1 thread 31.7 s, 4 threads 20.5 s, all 24 20.5 s" src="images/threads-pack-light.svg">
</picture>
<!-- end -->

<!-- evidence: graph-threads-unpack -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/threads-unpack-dark.svg">
  <img alt="Extraction with fewer threads. Furl Balanced: 1 thread 1.03 s, 4 threads 0.30 s, all 24 0.12 s; zstd: 1 thread 0.15 s, 4 threads 0.15 s, all 24 0.14 s; 7-Zip Ultra: 1 thread 0.68 s, 4 threads 0.70 s, all 24 0.70 s" src="images/threads-unpack-light.svg">
</picture>
<!-- end -->

Furl does more work on your files than zstd, and gets its speed from using all cores at once. The fewer cores you have, the further zstd is ahead.

## From one file to a million

<!-- evidence: graph-scale -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/scale-dark.svg">
  <img alt="From 10 MB to 100 GB, and up to a million files. 10 MB; Furl Balanced: time to pack 8.60 s, time to unpack 2.60 s; zstd: time to pack 3.90 s, time to unpack 1.60 s; 7-Zip: time to pack 124 s, time to unpack 6.50 s; 1 GB; Furl Balanced: time to pack 0.95 s, time to unpack 0.64 s; zstd: time to pack 0.57 s, time to unpack 0.69 s; 7-Zip: time to pack 24.4 s, time to unpack 1.52 s; 10 GB; Furl Balanced: time to pack 0.96 s, time to unpack 0.70 s; zstd: time to pack 1.79 s, time to unpack 2.16 s; 7-Zip: time to pack 23.0 s, time to unpack 2.16 s; 100 GB; Furl Balanced: time to pack 3.73 s; 10,000 files, 48 MB; Furl Balanced: time to pack 5.34 s, time to unpack 44.9 s; zstd: time to pack 17.2 s, time to unpack 80.6 s; 7-Zip: time to pack 204 s, time to unpack 181 s; 100,000 files, 1.5 GB; Furl Balanced: time to pack 3.00 s, time to unpack 14.6 s; zstd: time to pack 6.07 s, time to unpack 26.3 s; 7-Zip: time to pack 33.7 s, time to unpack 59.1 s; 1,000,000 files, 17 GB; Furl Balanced: time to pack 5.82 s" src="images/scale-light.svg">
</picture>
<!-- end -->

Large amounts of data don't slow Furl down. On this PC, it packed a file of 100 GB in 6 minutes and a million files (17 GB) in 100 seconds, and never needed more than 2 GB of memory. For 100 GB, the SSD was the limit.

<details>
<summary><b>The table</b></summary>

Source code of Linux and the programs of VLC, with Furl 1.7.1. To get enough data, copies were made in which all letters have changed places with each other. For the two largest sets, Furl tested the archive instead of unpacking it.

<!-- evidence: scale -->
| | | Archive | Time to pack | Time to unpack | Memory to pack | Memory to unpack |
|---|---|---:|---:|---:|---:|---:|
| 1 KB | Furl Balanced | 274 bytes | 0.011 s | 0.009 s | 8 MB | 6 MB |
|  | zstd | 150 bytes | 0.007 s | 0.007 s | 4 MB | 4 MB |
|  | 7-Zip | 255 bytes | 0.012 s | 0.011 s | 9 MB | 7 MB |
| 100 KB | Furl Balanced | 27,492 bytes | 0.016 s | 0.010 s | 12 MB | 7 MB |
|  | zstd | 31,737 bytes | 0.007 s | 0.007 s | 5 MB | 4 MB |
|  | 7-Zip | 28,070 bytes | 0.019 s | 0.012 s | 12 MB | 8 MB |
| 10 MB | Furl Balanced | 1.7 MB | 0.086 s | 0.026 s | 69 MB | 41 MB |
|  | zstd | 2.4 MB | 0.039 s | 0.016 s | 20 MB | 8 MB |
|  | 7-Zip | 1.9 MB | 1.2 s | 0.065 s | 138 MB | 19 MB |
| 1 GB | Furl Balanced | 95.4 MB | 0.955 s | 0.641 s | 788 MB | 559 MB |
|  | zstd | 142.2 MB | 0.568 s | 0.691 s | 87 MB | 9 MB |
|  | 7-Zip | 90.1 MB | 24.4 s | 1.5 s | 3,829 MB | 1,099 MB |
| 10 GB | Furl Balanced | 1,018.1 MB | 9.6 s | 7.0 s | 1,174 MB | 917 MB |
|  | zstd | 1,962.3 MB | 17.9 s | 21.6 s | 92 MB | 9 MB |
|  | 7-Zip | 1,250.1 MB | 229.8 s | 21.6 s | 6,071 MB | 3,813 MB |
| 100 GB | Furl Balanced | 10,340.8 MB | 372.8 s | 57.2 s (test) | 1,405 MB | 973 MB |
| 1,000 files, 6 MB | Furl Balanced | 1.1 MB | 0.097 s | 0.257 s | 59 MB | 29 MB |
|  | zstd | 1.5 MB | 0.115 s | 0.399 s | 21 MB | 15 MB |
|  | 7-Zip | 1.2 MB | 0.658 s | 0.813 s | 88 MB | 15 MB |
| 10,000 files, 48 MB | Furl Balanced | 8.5 MB | 0.259 s | 2.2 s | 263 MB | 192 MB |
|  | zstd | 12.4 MB | 0.832 s | 3.9 s | 71 MB | 15 MB |
|  | 7-Zip | 9.1 MB | 9.9 s | 8.8 s | 407 MB | 67 MB |
| 100,000 files, 1.5 GB | Furl Balanced | 150.3 MB | 4.6 s | 22.5 s | 1,313 MB | 812 MB |
|  | zstd | 236.2 MB | 9.4 s | 40.7 s | 77 MB | 16 MB |
|  | 7-Zip | 160.2 MB | 52.2 s | 91.5 s | 5,883 MB | 1,735 MB |
| 1,000,000 files, 17 GB | Furl Balanced | 1,629.2 MB | 99.8 s | 10.4 s (test) | 1,896 MB | 1,533 MB |
<!-- end -->

</details>

## Was Furl made to fit its benchmarks?

<!-- evidence: graph-fit -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/fit-dark.svg">
  <img alt="Data used during development, and other data. 7 sets used to improve Furl: Balanced −9%, Maximum −25%, Ultra −29%; 6 other sets of our own: Balanced −6%, Maximum −18%, Ultra −23%; 14 public datasets: Balanced −7%, Maximum −16%, Ultra −27%" src="images/fit-light.svg">
</picture>
<!-- end -->

We use seven of our own datasets to improve Furl, and it does best with those, as the first row shows. The other two rows are the ones that count: we only measure the six other sets once a change is finished, and the public datasets were chosen by others.

Furl doesn't contain anything from these files, no dictionary and no word list. It only comes with typical statistics about programs (106 KB), which give it a head start with code for Intel and AMD processors.

## All tables

<!-- evidence: measured-with -->
Our own sets, with Furl 1.7.0, 7-Zip 26.06 and zstd 1.5.7.
<!-- end -->

<!-- evidence: graph-own -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own-dark.svg">
  <img alt="Smaller or larger than 7-Zip Ultra? Sounds of games and programs: Balanced −25%, Maximum −25%, Ultra −25%; A large project in Rust: Balanced −17%, Maximum −19%, Ultra −23%; Windows programs as one TAR file: Balanced −17%, Maximum −26%, Ultra −30%; Sounds and photographs as one TAR file: Balanced −16%, Maximum −35%, Ultra −35%; Sounds and photographs: Balanced −11%, Maximum −31%, Ultra −31%; Python's source code: Balanced −11%, Maximum −14%, Ultra −25%; Silesia, one large file: Balanced −9%, Maximum −20%, Ultra −26%; Windows programs: Balanced −5%, Maximum −15%, Ultra −19%; 166 kinds of files in one folder: Balanced −4%, Maximum −11%, Ultra −15%; 173 kinds of files in one folder: Balanced −4%, Maximum −12%, Ultra −15%; Packages: Balanced −4%, Maximum −52%, Ultra −57%; Go's source code: Balanced −3%, Maximum −3%, Ultra −17%; Other packages: Balanced −0.7%, Maximum −40%, Ultra −47%; Other photographs: Balanced −0.3%, Maximum −21%, Ultra −21%; Another project in Rust: Balanced +2%, Maximum −0.7%, Ultra −8%; Python's source code as one TAR file: Balanced +10%, Maximum −14%, Ultra −24%" src="images/own-light.svg">
</picture>
<!-- end -->

Each dataset on its own, with a graph and a table:

<!-- evidence: own-tables -->
<details open>
<summary><b>Silesia, one large file</b>, 212 MB</summary>

The well-known mix of texts, tables, programs and pictures as one TAR file.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/silesia-tar-dark.svg">
  <img alt="Silesia, one large file. The table below has the numbers." src="images/own/silesia-tar-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 54,220,876 | 25.58% | 0.136 / 0.137 s | 1,558 | 0.084 / 0.085 s | 2,523 | 204 / 270 MB |
| **Furl -2** (default) | 44,506,251 | 21.00% | 0.283 / 0.286 s | 749 | 0.184 / 0.193 s | 1,152 | 688 / 486 MB |
| Furl -3 | 39,057,433 | 18.43% | 0.967 / 0.974 s | 219 | 0.331 / 0.349 s | 640 | 1,040 / 783 MB |
| Furl -4 | 36,140,516 | 17.05% | 3.503 / 3.692 s | 61 | 1.417 / 1.443 s | 150 | 979 / 586 MB |
| zstd (default, -3) | 66,218,492 | 31.24% | 0.241 / 0.244 s | 879 | 0.209 / 0.211 s | 1,014 | 98 / 11 MB |
| zstd -T0 | 66,218,492 | 31.24% | 0.137 / 0.142 s | 1,547 | 0.210 / 0.211 s | 1,009 | 195 / 10 MB |
| zstd -1 | 73,292,293 | 34.58% | 0.134 / 0.135 s | 1,582 | 0.180 / 0.183 s | 1,177 | 34 / 9 MB |
| zstd -19 -T0 | 52,849,006 | 24.93% | 17.303 / 17.303 s | 12 | 0.214 / 0.214 s | 990 | 867 / 17 MB |
| 7-Zip (default, -mx5) | 49,610,026 | 23.41% | 19.594 / 19.594 s | 11 | 0.945 / 0.945 s | 224 | 953 / 270 MB |
| 7-Zip -mx9 | 48,690,074 | 22.97% | 39.324 / 39.324 s | 5 | 1.455 / 1.455 s | 146 | 2,190 / 268 MB |

</details>

<details>
<summary><b>Python's source code</b>, 101 MB, 4,498 files</summary>

Of version 3.12.4.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/py-dark.svg">
  <img alt="Python's source code. The table below has the numbers." src="images/own/py-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 22,012,119 | 21.79% | 0.153 / 0.156 s | 660 | 0.815 / 0.884 s | 124 | 273 / 288 MB |
| **Furl -2** (default) | 17,875,137 | 17.70% | 0.549 / 0.561 s | 184 | 0.915 / 1.004 s | 110 | 703 / 409 MB |
| Furl -3 | 17,122,251 | 16.95% | 0.854 / 0.862 s | 118 | 0.947 / 0.966 s | 107 | 698 / 568 MB |
| Furl -4 | 14,983,002 | 14.83% | 1.946 / 2.022 s | 52 | 1.235 / 1.256 s | 82 | 750 / 372 MB |
| tar + zstd (default, -3) | 26,524,223 | 26.26% | 0.473 / 0.480 s | 214 | 2.082 / 2.264 s | 49 | 81 / 15 MB |
| tar + zstd -T0 | 26,524,223 | 26.26% | 0.476 / 0.488 s | 212 | 1.899 / 2.195 s | 53 | 126 / 15 MB |
| tar + zstd -1 | 28,484,886 | 28.20% | 0.450 / 0.461 s | 224 | 1.956 / 2.066 s | 52 | 33 / 14 MB |
| tar + zstd -19 -T0 | 21,071,312 | 20.86% | 12.355 / 12.355 s | 8 | 2.104 / 2.104 s | 48 | 480 / 22 MB |
| 7-Zip (default, -mx5) | 20,579,422 | 20.37% | 15.420 / 15.420 s | 7 | 3.708 / 3.708 s | 27 | 405 / 130 MB |
| 7-Zip -mx9 | 20,021,495 | 19.82% | 18.416 / 18.416 s | 5 | 3.639 / 3.639 s | 28 | 1,060 / 129 MB |

</details>

<details>
<summary><b>Packages</b>, 260 MB, 392 files</summary>

60 for .NET, 119 for Java and 213 for Rust: ZIP and GZIP files, which Furl opens and rebuilds.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/packages-dark.svg">
  <img alt="Packages. The table below has the numbers." src="images/own/packages-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 231,835,742 | 89.18% | 0.201 / 0.203 s | 1,293 | 0.165 / 0.177 s | 1,576 | 585 / 483 MB |
| **Furl -2** (default) | 219,699,051 | 84.51% | 0.503 / 0.511 s | 517 | 0.305 / 0.309 s | 852 | 816 / 752 MB |
| Furl -3 | 108,504,904 | 41.74% | 5.578 / 5.639 s | 47 | 1.916 / 1.922 s | 136 | 1,725 / 1,339 MB |
| Furl -4 | 98,119,929 | 37.74% | 12.361 / 12.573 s | 21 | 6.167 / 6.336 s | 42 | 2,390 / 1,153 MB |
| tar + zstd (default, -3) | 236,523,062 | 90.98% | 0.335 / 0.344 s | 776 | 0.469 / 0.497 s | 554 | 101 / 15 MB |
| tar + zstd -T0 | 236,523,062 | 90.98% | 0.338 / 0.345 s | 769 | 0.479 / 0.511 s | 543 | 168 / 15 MB |
| tar + zstd -1 | 244,791,485 | 94.16% | 0.307 / 0.315 s | 847 | 0.566 / 0.646 s | 459 | 34 / 14 MB |
| tar + zstd -19 -T0 | 228,584,719 | 87.93% | 10.496 / 10.496 s | 25 | 0.462 / 0.462 s | 563 | 1,181 / 22 MB |
| 7-Zip (default, -mx5) | 228,484,887 | 87.89% | 11.141 / 11.141 s | 23 | 2.033 / 2.033 s | 128 | 1,180 / 496 MB |
| 7-Zip -mx9 | 228,269,559 | 87.81% | 19.846 / 19.846 s | 13 | 2.997 / 2.997 s | 87 | 2,623 / 496 MB |

</details>

<details>
<summary><b>Windows programs</b>, 72 MB, 7 files</summary>

7z.dll, KernelBase.dll, Windows.UI.Xaml.dll, d3d11.dll, mshtml.dll, ntoskrnl.exe and shell32.dll.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/x64-dark.svg">
  <img alt="Windows programs. The table below has the numbers." src="images/own/x64-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 20,829,658 | 28.87% | 0.100 / 0.103 s | 721 | 0.069 / 0.070 s | 1,046 | 265 / 239 MB |
| **Furl -2** (default) | 19,485,763 | 27.01% | 0.133 / 0.135 s | 542 | 0.090 / 0.091 s | 802 | 281 / 316 MB |
| Furl -3 | 17,385,835 | 24.10% | 0.394 / 0.402 s | 183 | 0.087 / 0.091 s | 829 | 455 / 321 MB |
| Furl -4 | 16,571,603 | 22.97% | 1.004 / 1.147 s | 72 | 0.690 / 0.703 s | 105 | 459 / 241 MB |
| tar + zstd (default, -3) | 31,680,159 | 43.91% | 0.128 / 0.131 s | 564 | 0.094 / 0.097 s | 767 | 98 / 15 MB |
| tar + zstd -T0 | 31,680,159 | 43.91% | 0.122 / 0.124 s | 591 | 0.093 / 0.099 s | 776 | 113 / 15 MB |
| tar + zstd -1 | 35,558,240 | 49.29% | 0.093 / 0.096 s | 776 | 0.086 / 0.092 s | 839 | 35 / 14 MB |
| tar + zstd -19 -T0 | 25,517,796 | 35.37% | 11.867 / 11.867 s | 6 | 0.115 / 0.115 s | 627 | 367 / 22 MB |
| 7-Zip (default, -mx5) | 21,627,044 | 29.98% | 12.646 / 12.646 s | 6 | 0.681 / 0.681 s | 106 | 403 / 102 MB |
| 7-Zip -mx9 | 20,496,194 | 28.41% | 12.381 / 12.381 s | 6 | 0.632 / 0.632 s | 114 | 762 / 97 MB |

</details>

<details>
<summary><b>Sounds and photographs</b>, 50 MB, 106 files</summary>

70 uncompressed sounds and 36 photos (JPEG).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/media-dark.svg">
  <img alt="Sounds and photographs. The table below has the numbers." src="images/own/media-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 30,254,228 | 60.66% | 0.064 / 0.066 s | 779 | 0.065 / 0.067 s | 767 | 187 / 117 MB |
| **Furl -2** (default) | 30,219,064 | 60.58% | 0.075 / 0.076 s | 665 | 0.065 / 0.067 s | 767 | 192 / 119 MB |
| Furl -3 | 23,274,768 | 46.66% | 0.492 / 0.498 s | 101 | 0.289 / 0.292 s | 173 | 316 / 162 MB |
| Furl -4 | 23,265,404 | 46.64% | 0.508 / 0.515 s | 98 | 0.295 / 0.299 s | 169 | 311 / 163 MB |
| tar + zstd (default, -3) | 41,580,732 | 83.36% | 0.094 / 0.100 s | 531 | 0.107 / 0.112 s | 466 | 91 / 15 MB |
| tar + zstd -T0 | 41,580,732 | 83.36% | 0.097 / 0.102 s | 514 | 0.109 / 0.114 s | 458 | 91 / 15 MB |
| tar + zstd -1 | 42,072,075 | 84.35% | 0.071 / 0.074 s | 703 | 0.109 / 0.117 s | 458 | 34 / 14 MB |
| tar + zstd -19 -T0 | 39,439,685 | 79.07% | 6.506 / 6.506 s | 8 | 0.109 / 0.109 s | 458 | 274 / 22 MB |
| 7-Zip (default, -mx5) | 33,872,487 | 67.91% | 4.923 / 4.923 s | 10 | 0.828 / 0.828 s | 60 | 343 / 62 MB |
| 7-Zip -mx9 | 33,852,497 | 67.87% | 5.053 / 5.053 s | 10 | 0.833 / 0.833 s | 60 | 343 / 62 MB |

</details>

<details>
<summary><b>A large project in Rust</b>, 5.9 GB, 10,061 files</summary>

With everything the compiler left there. 7-Zip Ultra ran with 12 threads, because with 24 it needs more memory than the PC has.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/bigfolder-dark.svg">
  <img alt="A large project in Rust. The table below has the numbers." src="images/own/bigfolder-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 1,202,508,951 | 20.46% | 3.424 / 7.828 s | 1,717 | 4.331 / 4.934 s | 1,357 | 1,345 / 1,090 MB |
| **Furl -2** (default) | 782,456,331 | 13.31% | 12.162 / 12.163 s | 483 | 6.524 / 6.623 s | 901 | 1,368 / 2,238 MB |
| Furl -3 | 762,773,710 | 12.98% | 21.399 / 21.399 s | 275 | 6.421 / 6.421 s | 915 | 2,221 / 2,190 MB |
| Furl -4 | 733,762,023 | 12.48% | 56.730 / 56.730 s | 104 | 25.579 / 25.579 s | 230 | 2,736 / 2,011 MB |
| tar + zstd (default, -3) | 1,679,875,362 | 28.58% | 7.936 / 7.939 s | 741 | 19.986 / 20.038 s | 294 | 105 / 16 MB |
| tar + zstd -T0 | 1,679,875,362 | 28.58% | 8.024 / 8.066 s | 732 | 17.149 / 18.656 s | 343 | 173 / 16 MB |
| tar + zstd -1 | 1,882,642,992 | 32.03% | 7.346 / 7.373 s | 800 | 19.576 / 19.957 s | 300 | 36 / 14 MB |
| tar + zstd -19 -T0 | 1,303,412,280 | 22.18% | 166.125 / 166.125 s | 35 | 19.440 / 19.440 s | 302 | 1,712 / 22 MB |
| 7-Zip (default, -mx5) | 1,082,219,957 | 18.41% | 110.083 / 110.083 s | 53 | 19.606 / 19.606 s | 300 | 6,188 / 3,938 MB |
| 7-Zip -mx9 | 947,484,462 | 16.12% | 259.972 / 259.972 s | 23 | 22.818 / 22.818 s | 258 | 11,053 / 5,091 MB |

</details>

<details>
<summary><b>Python's source code as one TAR file</b>, 105 MB</summary>

The same files as above.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/py-tar-dark.svg">
  <img alt="Python's source code as one TAR file. The table below has the numbers." src="images/own/py-tar-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 24,701,826 | 23.60% | 0.065 / 0.066 s | 1,611 | 0.043 / 0.044 s | 2,435 | 126 / 151 MB |
| **Furl -2** (default) | 22,058,728 | 21.07% | 0.163 / 0.164 s | 642 | 0.096 / 0.099 s | 1,090 | 463 / 230 MB |
| Furl -3 | 17,333,787 | 16.56% | 0.872 / 0.891 s | 120 | 0.166 / 0.167 s | 631 | 692 / 656 MB |
| Furl -4 | 15,182,084 | 14.50% | 2.029 / 2.067 s | 52 | 0.902 / 0.922 s | 116 | 757 / 460 MB |
| zstd (default, -3) | 26,524,475 | 25.34% | 0.119 / 0.122 s | 880 | 0.096 / 0.097 s | 1,090 | 87 / 11 MB |
| zstd -T0 | 26,524,475 | 25.34% | 0.074 / 0.078 s | 1,415 | 0.096 / 0.096 s | 1,090 | 153 / 11 MB |
| zstd -1 | 28,483,538 | 27.21% | 0.070 / 0.070 s | 1,495 | 0.084 / 0.086 s | 1,246 | 30 / 9 MB |
| zstd -19 -T0 | 21,076,456 | 20.13% | 12.123 / 12.123 s | 9 | 0.093 / 0.093 s | 1,126 | 474 / 17 MB |
| 7-Zip (default, -mx5) | 20,655,666 | 19.73% | 15.384 / 15.384 s | 7 | 0.604 / 0.604 s | 173 | 401 / 133 MB |
| 7-Zip -mx9 | 20,099,252 | 19.20% | 18.605 / 18.605 s | 6 | 0.590 / 0.590 s | 177 | 1,091 / 132 MB |

</details>

<details>
<summary><b>Windows programs as one TAR file</b>, 72 MB</summary>

The same files as above.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/x64-tar-dark.svg">
  <img alt="Windows programs as one TAR file. The table below has the numbers." src="images/own/x64-tar-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 20,918,530 | 28.99% | 0.086 / 0.087 s | 839 | 0.059 / 0.059 s | 1,223 | 168 / 165 MB |
| **Furl -2** (default) | 19,555,542 | 27.11% | 0.113 / 0.116 s | 638 | 0.080 / 0.081 s | 902 | 186 / 243 MB |
| Furl -3 | 17,404,290 | 24.12% | 0.377 / 0.385 s | 191 | 0.084 / 0.085 s | 859 | 456 / 301 MB |
| Furl -4 | 16,600,226 | 23.01% | 1.155 / 1.188 s | 62 | 0.829 / 0.853 s | 87 | 457 / 197 MB |
| zstd (default, -3) | 31,680,151 | 43.91% | 0.105 / 0.109 s | 687 | 0.088 / 0.088 s | 820 | 96 / 10 MB |
| zstd -T0 | 31,680,151 | 43.91% | 0.072 / 0.076 s | 1,002 | 0.088 / 0.089 s | 820 | 122 / 10 MB |
| zstd -1 | 35,558,194 | 49.29% | 0.059 / 0.060 s | 1,223 | 0.079 / 0.079 s | 913 | 31 / 9 MB |
| zstd -19 -T0 | 25,517,682 | 35.37% | 11.871 / 11.871 s | 6 | 0.110 / 0.110 s | 656 | 361 / 16 MB |
| 7-Zip (default, -mx5) | 23,856,956 | 33.07% | 13.463 / 13.463 s | 5 | 0.713 / 0.713 s | 101 | 401 / 103 MB |
| 7-Zip -mx9 | 23,603,602 | 32.72% | 14.710 / 14.710 s | 5 | 0.759 / 0.759 s | 95 | 798 / 103 MB |

</details>

<details>
<summary><b>Sounds and photographs as one TAR file</b>, 50 MB</summary>

The same files as above.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/media-tar-dark.svg">
  <img alt="Sounds and photographs as one TAR file. The table below has the numbers." src="images/own/media-tar-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 30,422,683 | 60.97% | 0.060 / 0.060 s | 832 | 0.050 / 0.051 s | 998 | 137 / 118 MB |
| **Furl -2** (default) | 30,312,790 | 60.75% | 0.068 / 0.070 s | 734 | 0.052 / 0.052 s | 960 | 132 / 126 MB |
| Furl -3 | 23,276,995 | 46.65% | 0.506 / 0.507 s | 99 | 0.283 / 0.285 s | 176 | 308 / 188 MB |
| Furl -4 | 23,267,111 | 46.63% | 0.518 / 0.527 s | 96 | 0.292 / 0.297 s | 171 | 306 / 186 MB |
| zstd (default, -3) | 41,576,626 | 83.32% | 0.070 / 0.070 s | 713 | 0.043 / 0.043 s | 1,160 | 104 / 10 MB |
| zstd -T0 | 41,576,626 | 83.32% | 0.059 / 0.060 s | 846 | 0.043 / 0.044 s | 1,160 | 107 / 10 MB |
| zstd -1 | 42,045,933 | 84.26% | 0.034 / 0.034 s | 1,468 | 0.039 / 0.040 s | 1,279 | 34 / 9 MB |
| zstd -19 -T0 | 39,444,821 | 79.05% | 6.553 / 6.553 s | 8 | 0.068 / 0.068 s | 734 | 268 / 17 MB |
| 7-Zip (default, -mx5) | 35,894,897 | 71.93% | 3.881 / 3.881 s | 13 | 0.800 / 0.800 s | 62 | 400 / 93 MB |
| 7-Zip -mx9 | 35,877,977 | 71.90% | 4.207 / 4.207 s | 12 | 0.804 / 0.804 s | 62 | 530 / 93 MB |

</details>

<details>
<summary><b>Go's source code</b>, 127 MB, 11,476 files</summary>

With its tests; not used for choosing methods.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/go-dark.svg">
  <img alt="Go's source code. The table below has the numbers." src="images/own/go-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 22,943,433 | 18.00% | 0.241 / 0.243 s | 529 | 2.477 / 2.658 s | 51 | 330 / 365 MB |
| **Furl -2** (default) | 19,383,870 | 15.20% | 0.627 / 0.637 s | 203 | 2.568 / 2.727 s | 50 | 780 / 453 MB |
| Furl -3 | 19,266,955 | 15.11% | 0.844 / 0.845 s | 151 | 2.740 / 2.821 s | 47 | 642 / 513 MB |
| Furl -4 | 16,611,078 | 13.03% | 2.464 / 2.473 s | 52 | 2.910 / 2.915 s | 44 | 737 / 314 MB |
| tar + zstd (default, -3) | 27,920,237 | 21.90% | 1.045 / 1.049 s | 122 | 4.573 / 4.896 s | 28 | 78 / 15 MB |
| tar + zstd -T0 | 27,920,237 | 21.90% | 1.042 / 1.045 s | 122 | 4.533 / 4.797 s | 28 | 146 / 15 MB |
| tar + zstd -1 | 31,096,569 | 24.39% | 1.028 / 1.034 s | 124 | 4.516 / 4.822 s | 28 | 31 / 14 MB |
| tar + zstd -19 -T0 | 21,971,509 | 17.23% | 12.427 / 12.427 s | 10 | 4.808 / 4.808 s | 27 | 598 / 22 MB |
| 7-Zip (default, -mx5) | 20,836,872 | 16.34% | 16.923 / 16.923 s | 8 | 9.585 / 9.585 s | 13 | 410 / 158 MB |
| 7-Zip -mx9 | 19,958,378 | 15.65% | 21.296 / 21.296 s | 6 | 9.631 / 9.631 s | 13 | 1,304 / 157 MB |

</details>

<details>
<summary><b>Other packages</b>, 140 MB, 315 files</summary>

For .NET, Java and Rust; not used for choosing methods.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/packages2-dark.svg">
  <img alt="Other packages. The table below has the numbers." src="images/own/packages2-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 107,778,604 | 76.99% | 0.120 / 0.124 s | 1,167 | 0.108 / 0.111 s | 1,296 | 391 / 301 MB |
| **Furl -2** (default) | 103,575,535 | 73.98% | 0.238 / 0.242 s | 588 | 0.143 / 0.148 s | 979 | 568 / 431 MB |
| Furl -3 | 62,780,699 | 44.84% | 2.998 / 3.002 s | 47 | 0.935 / 0.935 s | 150 | 1,433 / 1,036 MB |
| Furl -4 | 55,753,049 | 39.82% | 6.048 / 6.068 s | 23 | 3.469 / 3.499 s | 40 | 1,594 / 751 MB |
| tar + zstd (default, -3) | 108,571,751 | 77.55% | 0.202 / 0.208 s | 693 | 0.301 / 0.315 s | 465 | 101 / 15 MB |
| tar + zstd -T0 | 108,571,751 | 77.55% | 0.206 / 0.210 s | 680 | 0.290 / 0.329 s | 483 | 168 / 15 MB |
| tar + zstd -1 | 110,281,474 | 78.77% | 0.180 / 0.185 s | 778 | 0.297 / 0.315 s | 471 | 36 / 14 MB |
| tar + zstd -19 -T0 | 105,608,913 | 75.44% | 10.735 / 10.735 s | 13 | 0.292 / 0.292 s | 479 | 684 / 22 MB |
| 7-Zip (default, -mx5) | 104,530,301 | 74.67% | 10.871 / 10.871 s | 13 | 1.271 / 1.271 s | 110 | 664 / 252 MB |
| 7-Zip -mx9 | 104,334,676 | 74.53% | 10.955 / 10.955 s | 13 | 1.357 / 1.357 s | 103 | 1,543 / 252 MB |

</details>

<details>
<summary><b>Other photographs</b>, 39 MB, 199 files</summary>

JPEG; not used for choosing methods.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/photos2-dark.svg">
  <img alt="Other photographs. The table below has the numbers." src="images/own/photos2-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 37,928,728 | 97.04% | 0.053 / 0.053 s | 737 | 0.074 / 0.080 s | 528 | 170 / 115 MB |
| **Furl -2** (default) | 37,875,244 | 96.90% | 0.069 / 0.071 s | 566 | 0.075 / 0.076 s | 521 | 176 / 122 MB |
| Furl -3 | 30,115,813 | 77.05% | 0.532 / 0.534 s | 73 | 0.348 / 0.354 s | 112 | 229 / 162 MB |
| Furl -4 | 30,112,282 | 77.04% | 0.550 / 0.555 s | 71 | 0.358 / 0.361 s | 109 | 226 / 162 MB |
| tar + zstd (default, -3) | 38,281,310 | 97.94% | 0.087 / 0.089 s | 449 | 0.133 / 0.138 s | 294 | 81 / 15 MB |
| tar + zstd -T0 | 38,281,310 | 97.94% | 0.088 / 0.089 s | 444 | 0.132 / 0.141 s | 296 | 81 / 15 MB |
| tar + zstd -1 | 38,527,072 | 98.57% | 0.067 / 0.069 s | 583 | 0.138 / 0.144 s | 283 | 33 / 14 MB |
| tar + zstd -19 -T0 | 37,933,739 | 97.05% | 5.749 / 5.749 s | 7 | 0.141 / 0.141 s | 277 | 261 / 22 MB |
| 7-Zip (default, -mx5) | 37,976,820 | 97.16% | 2.341 / 2.341 s | 17 | 0.599 / 0.599 s | 65 | 389 / 85 MB |
| 7-Zip -mx9 | 37,975,134 | 97.16% | 2.308 / 2.308 s | 17 | 0.621 / 0.621 s | 63 | 433 / 85 MB |

</details>

<details>
<summary><b>Sounds of games and programs</b>, 60 MB, 196 files</summary>

WAV files; not used for choosing methods.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/everyday-wav-dark.svg">
  <img alt="Sounds of games and programs. The table below has the numbers." src="images/own/everyday-wav-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 25,424,851 | 42.14% | 0.101 / 0.103 s | 597 | 0.100 / 0.103 s | 603 | 206 / 96 MB |
| **Furl -2** (default) | 25,396,379 | 42.09% | 0.116 / 0.116 s | 520 | 0.095 / 0.097 s | 635 | 215 / 97 MB |
| Furl -3 | 25,330,533 | 41.98% | 0.428 / 0.429 s | 141 | 0.124 / 0.126 s | 487 | 205 / 94 MB |
| Furl -4 | 25,324,905 | 41.97% | 0.997 / 1.000 s | 61 | 0.212 / 0.214 s | 285 | 207 / 100 MB |
| tar + zstd (default, -3) | 46,351,648 | 76.82% | 0.109 / 0.112 s | 554 | 0.164 / 0.172 s | 368 | 98 / 15 MB |
| tar + zstd -T0 | 46,351,648 | 76.82% | 0.110 / 0.110 s | 549 | 0.163 / 0.168 s | 370 | 101 / 15 MB |
| tar + zstd -1 | 46,946,576 | 77.81% | 0.090 / 0.093 s | 670 | 0.160 / 0.163 s | 377 | 33 / 14 MB |
| tar + zstd -19 -T0 | 41,474,348 | 68.74% | 6.421 / 6.421 s | 9 | 0.197 / 0.197 s | 306 | 286 / 22 MB |
| 7-Zip (default, -mx5) | 33,960,940 | 56.29% | 5.752 / 5.752 s | 10 | 1.116 / 1.116 s | 54 | 329 / 48 MB |
| 7-Zip -mx9 | 33,956,340 | 56.28% | 5.883 / 5.883 s | 10 | 1.083 / 1.083 s | 56 | 329 / 48 MB |

</details>

<details>
<summary><b>Another project in Rust</b>, 3.7 GB, 6,027 files</summary>

Not used for choosing methods. 7-Zip Ultra ran with 12 threads.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/bigfolder2-dark.svg">
  <img alt="Another project in Rust. The table below has the numbers." src="images/own/bigfolder2-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 841,747,742 | 22.70% | 2.449 / 5.433 s | 1,514 | 3.552 / 3.624 s | 1,044 | 1,302 / 769 MB |
| **Furl -2** (default) | 547,262,780 | 14.76% | 8.946 / 9.027 s | 414 | 4.646 / 4.682 s | 798 | 1,307 / 1,425 MB |
| Furl -3 | 534,892,353 | 14.43% | 16.995 / 16.995 s | 218 | 4.757 / 4.757 s | 779 | 2,150 / 1,467 MB |
| Furl -4 | 495,868,334 | 13.37% | 42.060 / 42.060 s | 88 | 24.738 / 24.738 s | 150 | 2,573 / 1,354 MB |
| tar + zstd (default, -3) | 985,338,137 | 26.57% | 5.074 / 5.110 s | 731 | 11.293 / 11.302 s | 328 | 98 / 16 MB |
| tar + zstd -T0 | 985,338,137 | 26.57% | 5.147 / 5.178 s | 720 | 11.299 / 11.398 s | 328 | 166 / 16 MB |
| tar + zstd -1 | 1,116,111,519 | 30.10% | 4.721 / 4.796 s | 785 | 10.746 / 10.803 s | 345 | 35 / 14 MB |
| tar + zstd -19 -T0 | 740,616,665 | 19.97% | 109.830 / 109.830 s | 34 | 11.848 / 11.848 s | 313 | 1,703 / 22 MB |
| 7-Zip (default, -mx5) | 584,348,710 | 15.76% | 78.203 / 78.203 s | 47 | 14.606 / 14.606 s | 254 | 6,070 / 3,744 MB |
| 7-Zip -mx9 | 538,569,848 | 14.53% | 198.316 / 198.316 s | 19 | 16.414 / 16.414 s | 226 | 11,023 / 3,928 MB |

</details>

<details>
<summary><b>173 kinds of files in one folder</b>, 279 MB, 3,444 files</summary>

We use these to find out where Furl can get better.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/wide-dark.svg">
  <img alt="173 kinds of files in one folder. The table below has the numbers." src="images/own/wide-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 122,598,482 | 43.97% | 0.294 / 0.297 s | 948 | 0.664 / 0.715 s | 420 | 590 / 429 MB |
| **Furl -2** (default) | 111,113,343 | 39.85% | 0.794 / 0.804 s | 351 | 0.677 / 0.808 s | 412 | 1,026 / 745 MB |
| Furl -3 | 102,151,039 | 36.64% | 2.849 / 2.881 s | 98 | 0.959 / 0.963 s | 291 | 918 / 1,007 MB |
| Furl -4 | 98,062,617 | 35.17% | 6.698 / 6.773 s | 42 | 3.127 / 3.165 s | 89 | 1,421 / 738 MB |
| tar + zstd (default, -3) | 134,703,832 | 48.31% | 0.605 / 0.615 s | 461 | 1.698 / 1.899 s | 164 | 95 / 15 MB |
| tar + zstd -T0 | 134,703,832 | 48.31% | 0.606 / 0.621 s | 460 | 1.669 / 1.761 s | 167 | 163 / 15 MB |
| tar + zstd -1 | 144,777,916 | 51.93% | 0.563 / 0.588 s | 495 | 1.671 / 1.756 s | 167 | 36 / 14 MB |
| tar + zstd -19 -T0 | 123,859,319 | 44.43% | 10.694 / 10.694 s | 26 | 1.649 / 1.649 s | 169 | 1,185 / 22 MB |
| 7-Zip (default, -mx5) | 118,378,816 | 42.46% | 12.809 / 12.809 s | 22 | 3.705 / 3.705 s | 75 | 1,059 / 374 MB |
| 7-Zip -mx9 | 115,500,207 | 41.43% | 27.747 / 27.747 s | 10 | 4.471 / 4.471 s | 62 | 2,685 / 371 MB |

</details>

<details>
<summary><b>166 kinds of files in one folder</b>, 246 MB, 2,859 files</summary>

The same kinds, but other files. Not used for choosing methods.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/own/blind-dark.svg">
  <img alt="166 kinds of files in one folder. The table below has the numbers." src="images/own/blind-light.svg">
</picture>

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 116,867,648 | 47.42% | 0.261 / 0.263 s | 944 | 0.537 / 0.560 s | 459 | 533 / 380 MB |
| **Furl -2** (default) | 106,968,100 | 43.41% | 0.720 / 0.729 s | 342 | 0.566 / 0.766 s | 435 | 1,034 / 688 MB |
| Furl -3 | 99,054,747 | 40.19% | 2.717 / 2.730 s | 91 | 0.842 / 0.845 s | 293 | 1,202 / 841 MB |
| Furl -4 | 95,016,326 | 38.56% | 5.715 / 5.834 s | 43 | 3.678 / 3.722 s | 67 | 1,232 / 638 MB |
| tar + zstd (default, -3) | 128,155,018 | 52.00% | 0.529 / 0.537 s | 466 | 1.393 / 1.401 s | 177 | 97 / 15 MB |
| tar + zstd -T0 | 128,155,018 | 52.00% | 0.524 / 0.532 s | 470 | 1.440 / 1.652 s | 171 | 164 / 15 MB |
| tar + zstd -1 | 135,214,391 | 54.87% | 0.482 / 0.488 s | 511 | 1.381 / 1.458 s | 178 | 35 / 14 MB |
| tar + zstd -19 -T0 | 119,411,227 | 48.46% | 9.452 / 9.452 s | 26 | 1.506 / 1.506 s | 164 | 1,063 / 22 MB |
| 7-Zip (default, -mx5) | 114,681,532 | 46.54% | 11.513 / 11.513 s | 21 | 3.522 / 3.522 s | 70 | 1,022 / 337 MB |
| 7-Zip -mx9 | 111,757,844 | 45.35% | 21.812 / 21.812 s | 11 | 3.972 / 3.972 s | 62 | 2,280 / 334 MB |

</details>
<!-- end -->

<details>
<summary><b>One thread and four</b></summary>

Four of the public datasets.

<!-- evidence: graph-threads-pack-sets -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/threads-pack-sets-dark.svg">
  <img alt="Packing with few threads, set by set. Wikipedia as text; Furl Balanced: 1 thread 1.75 s, 4 threads 0.49 s, all 24 0.19 s; zstd: 1 thread 0.49 s, 4 threads 0.15 s, all 24 0.15 s; 7-Zip Ultra: 1 thread 58.0 s, 4 threads 41.2 s, all 24 41.7 s; A program with its libraries; Furl Balanced: 1 thread 4.06 s, 4 threads 1.13 s, all 24 0.41 s; zstd: 1 thread 0.67 s, 4 threads 0.31 s, all 24 0.34 s; 7-Zip Ultra: 1 thread 44.1 s, 4 threads 25.4 s, all 24 25.5 s; A system, Ubuntu; Furl Balanced: 1 thread 1.49 s, 4 threads 0.41 s, all 24 0.14 s; zstd: 1 thread 0.28 s, 4 threads 0.10 s, all 24 0.10 s; 7-Zip Ultra: 1 thread 21.9 s, 4 threads 12.1 s, all 24 12.0 s; A large table of numbers; Furl Balanced: 1 thread 1.85 s, 4 threads 0.59 s, all 24 0.39 s; zstd: 1 thread 0.20 s, 4 threads 0.12 s, all 24 0.13 s; 7-Zip Ultra: 1 thread 21.6 s, 4 threads 16.7 s, all 24 16.4 s" src="images/threads-pack-sets-light.svg">
</picture>
<!-- end -->

<!-- evidence: graph-threads-unpack-sets -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/threads-unpack-sets-dark.svg">
  <img alt="Unpacking with few threads, set by set. Wikipedia as text; Furl Balanced: 1 thread 1.17 s, 4 threads 0.32 s, all 24 0.11 s; zstd: 1 thread 0.12 s, 4 threads 0.12 s, all 24 0.12 s; 7-Zip Ultra: 1 thread 0.74 s, 4 threads 0.73 s, all 24 0.73 s; A program with its libraries; Furl Balanced: 1 thread 2.35 s, 4 threads 0.74 s, all 24 0.34 s; zstd: 1 thread 0.56 s, 4 threads 0.56 s, all 24 0.56 s; 7-Zip Ultra: 1 thread 1.52 s, 4 threads 1.78 s, all 24 1.79 s; A system, Ubuntu; Furl Balanced: 1 thread 0.79 s, 4 threads 0.22 s, all 24 0.09 s; zstd: 1 thread 0.08 s, 4 threads 0.08 s, all 24 0.08 s; 7-Zip Ultra: 1 thread 0.62 s, 4 threads 0.60 s, all 24 0.61 s; A large table of numbers; Furl Balanced: 1 thread 0.61 s, 4 threads 0.18 s, all 24 0.07 s; zstd: 1 thread 0.10 s, 4 threads 0.10 s, all 24 0.09 s; 7-Zip Ultra: 1 thread 0.37 s, 4 threads 0.37 s, all 24 0.37 s" src="images/threads-unpack-sets-light.svg">
</picture>
<!-- end -->

Best run, in seconds:

<!-- evidence: threads -->
| | Threads | Pack: Balanced | zstd | 7-Zip Ultra | Unpack: Balanced | zstd | 7-Zip Ultra |
|---|---:|---:|---:|---:|---:|---:|---:|
| enwik8 | 1 | 1.75 | 0.49 | 57.99 | 1.17 | 0.12 | 0.74 |
| enwik8 | 4 | 0.49 | 0.15 | 41.21 | 0.32 | 0.12 | 0.73 |
| vlc-3.0.21 | 1 | 4.06 | 0.67 | 44.07 | 2.35 | 0.56 | 1.52 |
| vlc-3.0.21 | 4 | 1.13 | 0.31 | 25.39 | 0.74 | 0.56 | 1.78 |
| ubuntu-24.04.3.tar | 1 | 1.49 | 0.28 | 21.86 | 0.79 | 0.08 | 0.62 |
| ubuntu-24.04.3.tar | 4 | 0.41 | 0.10 | 12.06 | 0.22 | 0.08 | 0.60 |
| covertype | 1 | 1.85 | 0.20 | 21.65 | 0.61 | 0.10 | 0.37 |
| covertype | 4 | 0.59 | 0.12 | 16.68 | 0.18 | 0.10 | 0.37 |
<!-- end -->

</details>

<details>
<summary><b>8, 12 and 16 cores</b></summary>

How long Balanced takes to compress / extract, compared with zstd. Below 1.00, Furl is faster. All of this was measured with older versions, and 8 and 16 cores on a different PC (Ryzen 9 5950X), so it only shows the trend.

<!-- evidence: graph-cores-pack -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/cores-pack-dark.svg">
  <img alt="Packing on 8, 12 and 16 cores. Python's source code: 8 cores +40%, 12 cores +19%, 16 cores −9%; Windows programs: 8 cores +22%, 12 cores +4%, 16 cores −28%; Sounds and photographs: 8 cores −12%, 12 cores −24%, 16 cores −51%; Packages: 8 cores +67%, 12 cores +32%, 16 cores −2%; The large folder: 8 cores +69%, 12 cores +34%, 16 cores −41%; Silesia: 8 cores +42%, 12 cores +4%, 16 cores −1%; Source code, one tar file: 8 cores +62%, 12 cores +38%, 16 cores +5%; Programs, one tar file: 8 cores +28%, 12 cores +11%, 16 cores −21%; Media, one tar file: 8 cores +12%, 12 cores −3%, 16 cores −28%" src="images/cores-pack-light.svg">
</picture>
<!-- end -->

<!-- evidence: graph-cores-unpack -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/cores-unpack-dark.svg">
  <img alt="Unpacking on 8, 12 and 16 cores. Python's source code: 8 cores −62%, 12 cores −54%, 16 cores −53%; Windows programs: 8 cores +27%, 12 cores −2%, 16 cores −51%; Sounds and photographs: 8 cores −22%, 12 cores −40%, 16 cores −64%; Packages: 8 cores −10%, 12 cores −38%, 16 cores −56%; The large folder: 8 cores −33%, 12 cores −67%, 16 cores −76%; Silesia: 8 cores +12%, 12 cores −16%, 16 cores −22%; Source code, one tar file: 8 cores +34%, 12 cores −3%, 16 cores −6%; Programs, one tar file: 8 cores +18%, 12 cores −8%, 16 cores −20%; Media, one tar file: 8 cores +42%, 12 cores +15%, 16 cores −8%" src="images/cores-unpack-light.svg">
</picture>
<!-- end -->

| | 8 cores | 12 cores | 16 cores |
|---|---:|---:|---:|
| Python's source code | 1.40 / 0.38 | 1.19 / 0.46 | 0.91 / 0.47 |
| Windows programs | 1.22 / 1.27 | 1.04 / 0.98 | 0.72 / 0.49 |
| Sounds and photographs | 0.88 / 0.78 | 0.76 / 0.60 | 0.49 / 0.36 |
| Packages | 1.67 / 0.90 | 1.32 / 0.62 | 0.98 / 0.44 |
| The large folder | 1.69 / 0.67 | 1.34 / 0.33 | 0.59 / 0.24 |
| Silesia | 1.42 / 1.12 | 1.04 / 0.84 | 0.99 / 0.78 |
| Source code, one tar file | 1.62 / 1.34 | 1.38 / 0.97 | 1.05 / 0.94 |
| Programs, one tar file | 1.28 / 1.18 | 1.11 / 0.92 | 0.79 / 0.80 |
| Media, one tar file | 1.12 / 1.42 | 0.97 / 1.15 | 0.72 / 0.92 |

</details>

<details>
<summary><b>ZIP, 7z and TAR made by Furl</b></summary>

The Silesia files (212 MB), best of three runs with version 1.7.

<!-- evidence: graph-formats -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/formats-dark.svg">
  <img alt="ZIP, 7z and TAR made by Furl. ZIP; Furl Fast: size 75.9 MB, time to pack 0.38 s, time to test 0.14 s; Furl Balanced: size 68.3 MB, time to pack 0.71 s, time to test 0.14 s; Furl Maximum: size 67.7 MB, time to pack 1.39 s, time to test 0.13 s; 7-Zip -mx1: size 70.3 MB, time to pack 0.83 s, time to test 0.83 s; 7-Zip -mx5: size 65.6 MB, time to pack 4.23 s, time to test 0.79 s; 7-Zip -mx9: size 64.7 MB, time to pack 28.8 s, time to test 0.80 s; 7z; Furl Fast: size 58.8 MB, time to pack 1.41 s, time to test 0.18 s; Furl Balanced: size 49.6 MB, time to pack 8.57 s, time to test 0.23 s; Furl Maximum: size 48.8 MB, time to pack 29.2 s, time to test 0.58 s; 7-Zip -mx1: size 59.1 MB, time to pack 0.56 s, time to test 0.16 s; 7-Zip -mx5: size 49.6 MB, time to pack 19.8 s, time to test 0.88 s; 7-Zip -mx9: size 48.7 MB, time to pack 39.4 s, time to test 1.38 s; TAR.GZ; Furl Fast: size 76.0 MB, time to pack 0.44 s, time to test 0.94 s; Furl Balanced: size 68.3 MB, time to pack 0.76 s, time to test 0.89 s; Furl Maximum: size 67.7 MB, time to pack 1.50 s, time to test 0.88 s; TAR.XZ; Furl Fast: size 58.8 MB, time to pack 1.30 s, time to test 0.35 s; Furl Balanced: size 49.7 MB, time to pack 8.39 s, time to test 0.43 s; Furl Maximum: size 48.8 MB, time to pack 29.0 s, time to test 1.15 s; TAR.ZST; Furl Fast: size 66.2 MB, time to pack 0.18 s, time to test 0.48 s; Furl Balanced: size 59.2 MB, time to pack 0.76 s, time to test 0.45 s; Furl Maximum: size 54.2 MB, time to pack 11.2 s, time to test 0.46 s; TAR.BZ2; Furl Fast: size 60.5 MB, time to pack 1.07 s, time to test 3.28 s; Furl Balanced: size 54.6 MB, time to pack 1.29 s, time to test 4.22 s; Furl Maximum: size 54.6 MB, time to pack 1.29 s, time to test 4.23 s" src="images/formats-light.svg">
</picture>
<!-- end -->

| | size | pack | MB/s | test | MB/s |
|---|---:|---:|---:|---:|---:|
| ZIP, Furl fast | 75,939,867 | 0.38 s | 554 | 0.14 s | 1,524 |
| ZIP, Furl balanced | 68,279,371 | 0.71 s | 300 | 0.14 s | 1,566 |
| ZIP, Furl maximum | 67,718,452 | 1.39 s | 153 | 0.13 s | 1,573 |
| 7z, Furl fast | 58,798,259 | 1.41 s | 150 | 0.18 s | 1,179 |
| 7z, Furl balanced | 49,639,402 | 8.57 s | 25 | 0.23 s | 920 |
| 7z, Furl maximum | 48,848,201 | 29.22 s | 7 | 0.58 s | 368 |
| TAR.GZ, Furl fast | 75,955,756 | 0.44 s | 487 | 0.94 s | 226 |
| TAR.GZ, Furl balanced | 68,306,735 | 0.76 s | 278 | 0.89 s | 239 |
| TAR.GZ, Furl maximum | 67,745,306 | 1.50 s | 142 | 0.88 s | 241 |
| TAR.XZ, Furl fast | 58,801,268 | 1.30 s | 163 | 0.35 s | 603 |
| TAR.XZ, Furl balanced | 49,654,880 | 8.39 s | 25 | 0.43 s | 489 |
| TAR.XZ, Furl maximum | 48,844,136 | 28.98 s | 7 | 1.15 s | 185 |
| TAR.ZST, Furl fast | 66,217,119 | 0.18 s | 1,158 | 0.48 s | 439 |
| TAR.ZST, Furl balanced | 59,184,716 | 0.76 s | 280 | 0.45 s | 476 |
| TAR.ZST, Furl maximum | 54,235,916 | 11.20 s | 19 | 0.46 s | 465 |
| TAR.BZ2, Furl fast | 60,532,010 | 1.07 s | 199 | 3.28 s | 65 |
| TAR.BZ2, Furl balanced | 54,614,113 | 1.29 s | 164 | 4.22 s | 50 |
| TAR.BZ2, Furl maximum | 54,614,113 | 1.29 s | 165 | 4.23 s | 50 |
| ZIP, 7-Zip -mx1 | 70,252,349 | 0.83 s | 254 | 0.83 s | 256 |
| ZIP, 7-Zip -mx5 | 65,636,292 | 4.23 s | 50 | 0.79 s | 268 |
| ZIP, 7-Zip -mx9 | 64,727,105 | 28.76 s | 7 | 0.80 s | 266 |
| 7z, 7-Zip -mx1 | 59,126,532 | 0.56 s | 381 | 0.16 s | 1,307 |
| 7z, 7-Zip -mx5 | 49,597,369 | 19.75 s | 11 | 0.88 s | 242 |
| 7z, 7-Zip -mx9 | 48,688,198 | 39.35 s | 5 | 1.38 s | 153 |

</details>

## How we measured

- **PC:** Ryzen 9 3900X (12 cores, 24 threads), 16 GB DDR4-3200, SATA SSD, Windows 11. The virus scanner was off, and nobody was using the PC.
- **Times** cover each program from start to finish, with the files already in the system's cache. The programs took turns. Fast ones ran five to nine times, slower ones one to four times.
- **Settings:** 7-Zip Ultra is `-mx9`. Everything else runs with its defaults. For the largest folders, 7-Zip Ultra uses fewer threads by itself, because more of them would need more memory than this PC has. zstd only handles single files, so folders go through the `tar.exe` that comes with Windows, which is how people use it.
- **Averages:** we use the geometric mean of the ratios, so each dataset has the same weight, however large it is.

## Run the benchmarks yourself

The [public datasets](BENCHMARKS-PUBLIC.md#do-it-yourself) take two commands. To measure your own files:

```
python bench/compare.py -n 5 --furl furl.exe --zstd zstd.exe D:\Some\folder
```
