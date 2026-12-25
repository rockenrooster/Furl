# Benchmarks

Furl 1.5.0 against 7-Zip 26.06 and zstd 1.5.7, measured on 25 December 2026 with `bench/compare.py`. `bench/chart.py` draws the chart in the README from the same numbers and writes
the tables here; they are in `docs/benchmarks.json`.

## In short

- **Balanced** (`-2`, the default level) is meant to be smaller than 7-Zip at its strongest setting and no slower than zstd at its default, in both directions. On eight of the nine sets here it is. Python's source code comes out 10 % smaller than with 7-Zip, Silesia 1, Windows programs 3,
  sounds and photographs 11, packages 4 and the large folder 17 %, and packing is 24 to 220 times as quick. zstd takes as long to pack Silesia and the packages, 1.1 times as long for the source code, 1.4 to 2 times for programs, media and the large folder, and 1.3 to 4.2 times as long to
  unpack all of these.
- **Not for source code in a single tar file.** That comes out 10 % larger than with 7-Zip and takes 5 % longer to pack than with zstd. As a folder it does neither, and at Maximum it is 11 % smaller than with 7-Zip.
- **Files that are packed already.** Balanced opens the streams in them that are worth their time. It gets 15 % out of the packages, as quickly as zstd gets 9, and 59 times as quickly as 7-Zip gets 12. Maximum opens all of them: 58 %, in 5.7 seconds.
- **Large folders whose files have much in common.** 5.9 GB of what a compiler leaves behind come out 28 % smaller than with 7-Zip at its default and 17 % smaller than at its strongest setting, in 11 seconds instead of two and four minutes. Maximum gets another 3 %.
- **Maximum** (`-3`) is 11 to 52 % smaller than 7-Zip's strongest setting on all of them, and 5 to 50 times as quick to pack.
- **Fast** (`-1`) is smaller than zstd at its default on all of them, by 2 to 34 %. It packs 1.5 to 4.6 times and unpacks 1.1 to 5.4 times as fast.
- **Where zstd stays ahead.** Its quickest setting (`-1`) packs single files in half to three quarters of the time that Balanced takes, for archives that are 30 to 80 % larger, and it needs far less memory.

## Conditions

- Ryzen 9 5950X (16 cores, 32 threads), 64 GB DDR4-2666, NVMe SSDs, Windows 11 build 26300, on-access virus scanning off.
- The PC was in use: other programs needed 17 to 40 % of the processors before each set. So all times are a little longer than on an idle one. The tools take turns, so that this concerns
  all of them, and best and middle runs are close to each other.
- Times are for the whole program, from its start to its end, best and middle of all runs. Inputs are in the system's file cache, archives are written to the same disk. Everything
  unpacked is compared with the original.
- All programs ran a little above normal priority, with normal priority for the disk.
- zstd only knows single files. For folders it is connected to the `tar.exe` of Windows by a pipe, `tar | zstd` and `zstd | tar`, which is how it is used for them. Tar reads and writes one
  file after the other, and with a virus scanner, which looks at each of them, it would lose more.
- zstd's defaults are level 3 and up to 4 threads; `-T0` means all of them. 7-Zip and Furl use all threads by default.
- `-1` and `-2` of Furl and the quick settings of zstd ran fifteen times, `-3` of Furl eight times, zstd `-19` and 7-Zip at its default twice, 7-Zip `-mx9` once. For the large folder it was two runs, and one of `-3` and the slow ones. There 7-Zip had 16 threads
  at `-mx9`: with all 32 it needs 44 GB of memory, which were not free.

## Folders

### Python's source code

Nearly nine tenths of it are text. 5 MB are packed already (wheels, icons, pictures): Maximum opens all of them, Balanced what is worth its time.

<!-- numbers: py -->
**101,012,766 bytes in 4,498 files**

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 22,592,404 | 22.37 % | 0.138 / 0.172 s | 732 | 0.609 / 0.685 s | 166 | 294 / 304 MB |
| **Furl -2** (default) | 18,114,464 | 17.93 % | 0.584 / 0.724 s | 173 | 0.638 / 0.753 s | 158 | 805 / 440 MB |
| Furl -3 | 17,543,978 | 17.37 % | 1.025 / 1.175 s | 99 | 0.674 / 0.711 s | 150 | 986 / 597 MB |
| tar + zstd (default, -3) | 26,524,471 | 26.26 % | 0.640 / 0.685 s | 158 | 1.349 / 1.565 s | 75 | 85 / 20 MB |
| tar + zstd -T0 | 26,524,471 | 26.26 % | 0.643 / 0.718 s | 157 | 1.419 / 1.539 s | 71 | 132 / 20 MB |
| tar + zstd -1 | 28,483,612 | 28.20 % | 0.615 / 0.680 s | 164 | 1.390 / 1.573 s | 73 | 37 / 18 MB |
| tar + zstd -19 -T0 | 21,076,453 | 20.87 % | 17.682 / 18.050 s | 6 | 1.510 / 1.628 s | 67 | 485 / 26 MB |
| 7-Zip (default, -mx5) | 20,579,551 | 20.37 % | 19.623 / 20.073 s | 5 | 2.011 / 2.187 s | 50 | 406 / 130 MB |
| 7-Zip -mx9 | 20,021,623 | 19.82 % | 24.866 / 24.866 s | 4 | 2.129 / 2.129 s | 47 | 1,061 / 130 MB |
<!-- end -->

### Windows programs

<!-- numbers: x64 -->
**72,140,840 bytes in 7 files**

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 20,829,658 | 28.87 % | 0.104 / 0.109 s | 694 | 0.063 / 0.072 s | 1,145 | 317 / 272 MB |
| **Furl -2** (default) | 19,791,207 | 27.43 % | 0.126 / 0.140 s | 573 | 0.082 / 0.093 s | 880 | 355 / 347 MB |
| Furl -3 | 17,486,244 | 24.24 % | 0.517 / 0.586 s | 140 | 0.121 / 0.127 s | 596 | 708 / 369 MB |
| tar + zstd (default, -3) | 31,680,150 | 43.91 % | 0.175 / 0.193 s | 412 | 0.166 / 0.179 s | 435 | 94 / 20 MB |
| tar + zstd -T0 | 31,680,150 | 43.91 % | 0.186 / 0.196 s | 388 | 0.162 / 0.173 s | 445 | 115 / 20 MB |
| tar + zstd -1 | 35,558,220 | 49.29 % | 0.128 / 0.138 s | 564 | 0.155 / 0.168 s | 465 | 36 / 18 MB |
| tar + zstd -19 -T0 | 25,517,684 | 35.37 % | 15.926 / 15.950 s | 5 | 0.166 / 0.178 s | 435 | 372 / 26 MB |
| 7-Zip (default, -mx5) | 21,627,040 | 29.98 % | 16.212 / 17.219 s | 4 | 0.685 / 0.704 s | 105 | 404 / 103 MB |
| 7-Zip -mx9 | 20,496,190 | 28.41 % | 16.616 / 16.616 s | 4 | 0.655 / 0.655 s | 110 | 763 / 98 MB |
<!-- end -->

### Sounds and photographs

<!-- numbers: media -->
**49,878,984 bytes in 106 files**

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 30,254,224 | 60.66 % | 0.067 / 0.072 s | 744 | 0.058 / 0.063 s | 860 | 200 / 150 MB |
| **Furl -2** (default) | 30,228,220 | 60.60 % | 0.073 / 0.080 s | 683 | 0.059 / 0.063 s | 845 | 196 / 152 MB |
| Furl -3 | 23,274,979 | 46.66 % | 0.457 / 0.510 s | 109 | 0.279 / 0.315 s | 179 | 428 / 187 MB |
| tar + zstd (default, -3) | 41,576,622 | 83.35 % | 0.148 / 0.166 s | 337 | 0.162 / 0.176 s | 308 | 92 / 20 MB |
| tar + zstd -T0 | 41,576,622 | 83.35 % | 0.152 / 0.168 s | 328 | 0.153 / 0.180 s | 326 | 96 / 20 MB |
| tar + zstd -1 | 42,045,929 | 84.30 % | 0.109 / 0.124 s | 458 | 0.157 / 0.170 s | 318 | 38 / 18 MB |
| tar + zstd -19 -T0 | 39,444,817 | 79.08 % | 9.525 / 9.856 s | 5 | 0.171 / 0.175 s | 292 | 279 / 26 MB |
| 7-Zip (default, -mx5) | 33,872,485 | 67.91 % | 5.992 / 6.006 s | 8 | 0.799 / 0.803 s | 62 | 344 / 63 MB |
| 7-Zip -mx9 | 33,852,495 | 67.87 % | 6.402 / 6.402 s | 8 | 0.794 / 0.794 s | 63 | 344 / 63 MB |
<!-- end -->

## Files that are packed already

Packages from the public registries: 60 for .NET (nupkg), 119 for Java (jar) and 213 for Rust (crate). The first two are ZIP files, the last ones TAR files packed with GZIP. Maximum opens them, packs their
873 MB of contents, and makes the very same packages again when it unpacks. That takes time: it has to find out what zlib or another packer did with all of it. Balanced only opens the streams with the least content for a packed byte, up to 16 MB and an eighth of
the files' size.

<!-- numbers: packages -->
**259,973,188 bytes in 392 files**

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 231,835,751 | 89.18 % | 0.206 / 0.231 s | 1,262 | 0.154 / 0.172 s | 1,688 | 630 / 539 MB |
| **Furl -2** (default) | 219,811,375 | 84.55 % | 0.456 / 0.475 s | 570 | 0.277 / 0.286 s | 939 | 983 / 818 MB |
| Furl -3 | 110,073,816 | 42.34 % | 5.717 / 5.971 s | 45 | 1.719 / 1.799 s | 151 | 3,182 / 1,823 MB |
| tar + zstd (default, -3) | 236,523,063 | 90.98 % | 0.465 / 0.507 s | 559 | 0.634 / 0.714 s | 410 | 105 / 20 MB |
| tar + zstd -T0 | 236,523,063 | 90.98 % | 0.490 / 0.548 s | 531 | 0.653 / 0.716 s | 398 | 307 / 20 MB |
| tar + zstd -1 | 244,791,486 | 94.16 % | 0.430 / 0.454 s | 605 | 0.613 / 0.708 s | 424 | 38 / 18 MB |
| tar + zstd -19 -T0 | 228,584,722 | 87.93 % | 13.807 / 13.851 s | 19 | 0.654 / 0.677 s | 398 | 1,187 / 26 MB |
| 7-Zip (default, -mx5) | 228,484,880 | 87.89 % | 14.724 / 14.798 s | 18 | 1.829 / 1.854 s | 142 | 1,181 / 497 MB |
| 7-Zip -mx9 | 228,269,558 | 87.81 % | 26.910 / 26.910 s | 10 | 2.881 / 2.881 s | 90 | 2,624 / 497 MB |
<!-- end -->

## A large folder whose files have much in common

The folder of a Rust project with all that the compiler had left there: libraries, programs, debug information and caches, many of them twice or three times in different versions. Up to version 1.4 this was another folder,
with 7.3 GB.

<!-- numbers: bigfolder -->
**5,877,528,450 bytes in 10,061 files**

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 1,210,335,161 | 20.59 % | 4.014 / 4.067 s | 1,464 | 5.241 / 5.305 s | 1,121 | 2,421 / 1,548 MB |
| **Furl -2** (default) | 784,614,936 | 13.35 % | 10.781 / 11.784 s | 545 | 6.629 / 7.424 s | 887 | 2,293 / 3,147 MB |
| Furl -3 | 763,683,628 | 12.99 % | 22.405 / 22.405 s | 262 | 9.051 / 9.051 s | 649 | 4,149 / 2,762 MB |
| tar + zstd (default, -3) | 1,569,695,415 | 26.71 % | 18.167 / 18.664 s | 324 | 28.082 / 29.282 s | 209 | 110 / 20 MB |
| tar + zstd -T0 | 1,569,695,415 | 26.71 % | 13.785 / 16.097 s | 426 | 22.822 / 23.166 s | 258 | 341 / 20 MB |
| tar + zstd -1 | 1,748,184,875 | 29.74 % | 14.088 / 15.267 s | 417 | 23.526 / 24.927 s | 250 | 41 / 19 MB |
| tar + zstd -19 -T0 | 1,226,405,369 | 20.87 % | 114.593 / 114.593 s | 51 | 23.083 / 23.083 s | 255 | 4,295 / 26 MB |
| 7-Zip (default, -mx5) | 1,082,220,058 | 18.41 % | 123.227 / 123.227 s | 48 | 13.612 / 13.612 s | 432 | 8,205 / 5,208 MB |
| 7-Zip -mx9 | 947,484,594 | 16.12 % | 255.692 / 255.692 s | 23 | 35.930 / 35.930 s | 164 | 22,086 / 6,654 MB |
<!-- end -->

zstd can look farther back when told to: `-19 --long=31` makes 948,107,237 bytes of the tar file, in 314 s (measured with version 1.3.0 of Furl).

## Single files

### Silesia, one tar file

<!-- numbers: silesia.tar -->
**211,948,032 bytes**

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 57,500,356 | 27.13 % | 0.127 / 0.132 s | 1,669 | 0.075 / 0.087 s | 2,826 | 253 / 298 MB |
| **Furl -2** (default) | 48,050,559 | 22.67 % | 0.262 / 0.268 s | 809 | 0.154 / 0.180 s | 1,376 | 579 / 487 MB |
| Furl -3 | 42,358,826 | 19.99 % | 1.157 / 1.220 s | 183 | 0.273 / 0.277 s | 776 | 1,506 / 866 MB |
| zstd (default, -3) | 66,218,492 | 31.24 % | 0.264 / 0.287 s | 803 | 0.198 / 0.204 s | 1,070 | 103 / 15 MB |
| zstd -T0 | 66,218,492 | 31.24 % | 0.200 / 0.221 s | 1,060 | 0.197 / 0.204 s | 1,076 | 286 / 15 MB |
| zstd -1 | 73,292,293 | 34.58 % | 0.139 / 0.149 s | 1,525 | 0.172 / 0.180 s | 1,232 | 38 / 13 MB |
| zstd -19 -T0 | 52,849,006 | 24.93 % | 24.128 / 25.481 s | 9 | 0.210 / 0.221 s | 1,009 | 873 / 21 MB |
| 7-Zip (default, -mx5) | 49,610,026 | 23.41 % | 25.413 / 26.707 s | 8 | 0.919 / 1.050 s | 231 | 954 / 271 MB |
| 7-Zip -mx9 | 48,690,074 | 22.97 % | 58.703 / 58.703 s | 4 | 1.398 / 1.398 s | 152 | 2,191 / 269 MB |
<!-- end -->

### The three folders from above as tar files

All programs get the same ones.

**Python's source code**

<!-- numbers: py.tar -->
**104,684,032 bytes**

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 24,701,820 | 23.60 % | 0.072 / 0.074 s | 1,454 | 0.042 / 0.045 s | 2,492 | 148 / 170 MB |
| **Furl -2** (default) | 22,093,101 | 21.10 % | 0.154 / 0.157 s | 680 | 0.090 / 0.094 s | 1,163 | 507 / 260 MB |
| Furl -3 | 17,844,322 | 17.05 % | 1.004 / 1.032 s | 104 | 0.207 / 0.214 s | 506 | 959 / 707 MB |
| zstd (default, -3) | 26,524,475 | 25.34 % | 0.146 / 0.155 s | 717 | 0.096 / 0.098 s | 1,090 | 91 / 15 MB |
| zstd -T0 | 26,524,475 | 25.34 % | 0.114 / 0.122 s | 918 | 0.096 / 0.098 s | 1,090 | 150 / 15 MB |
| zstd -1 | 28,483,538 | 27.21 % | 0.080 / 0.083 s | 1,309 | 0.087 / 0.090 s | 1,203 | 34 / 13 MB |
| zstd -19 -T0 | 21,076,456 | 20.13 % | 16.510 / 17.303 s | 6 | 0.104 / 0.106 s | 1,007 | 479 / 21 MB |
| 7-Zip (default, -mx5) | 20,655,666 | 19.73 % | 19.167 / 21.122 s | 5 | 0.598 / 0.603 s | 175 | 402 / 134 MB |
| 7-Zip -mx9 | 20,099,252 | 19.20 % | 26.385 / 26.385 s | 4 | 0.620 / 0.620 s | 169 | 1,092 / 133 MB |
<!-- end -->

**Windows programs**

<!-- numbers: x64.tar -->
**72,146,432 bytes**

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 20,918,540 | 28.99 % | 0.084 / 0.089 s | 859 | 0.055 / 0.062 s | 1,312 | 241 / 198 MB |
| **Furl -2** (default) | 19,856,956 | 27.52 % | 0.104 / 0.114 s | 694 | 0.074 / 0.077 s | 975 | 292 / 280 MB |
| Furl -3 | 17,486,338 | 24.24 % | 0.523 / 0.588 s | 138 | 0.101 / 0.126 s | 714 | 722 / 317 MB |
| zstd (default, -3) | 31,680,151 | 43.91 % | 0.131 / 0.142 s | 551 | 0.092 / 0.095 s | 784 | 100 / 14 MB |
| zstd -T0 | 31,680,151 | 43.91 % | 0.104 / 0.122 s | 694 | 0.092 / 0.095 s | 784 | 127 / 14 MB |
| zstd -1 | 35,558,194 | 49.29 % | 0.070 / 0.075 s | 1,031 | 0.085 / 0.087 s | 849 | 37 / 13 MB |
| zstd -19 -T0 | 25,517,682 | 35.37 % | 16.135 / 16.635 s | 4 | 0.115 / 0.127 s | 627 | 366 / 21 MB |
| 7-Zip (default, -mx5) | 23,856,956 | 33.07 % | 18.558 / 19.214 s | 4 | 0.728 / 0.756 s | 99 | 402 / 104 MB |
| 7-Zip -mx9 | 23,603,602 | 32.72 % | 19.685 / 19.685 s | 4 | 0.797 / 0.797 s | 91 | 799 / 104 MB |
<!-- end -->

**Sounds and photographs**

<!-- numbers: media.tar -->
**49,899,520 bytes**

| | size | of original | pack: best / middle | MB/s | unpack: best / middle | MB/s | memory pack / unpack |
|---|---:|---:|---:|---:|---:|---:|---:|
| Furl -1 | 30,422,691 | 60.97 % | 0.062 / 0.066 s | 805 | 0.047 / 0.051 s | 1,062 | 172 / 152 MB |
| **Furl -2** (default) | 30,339,426 | 60.80 % | 0.066 / 0.070 s | 756 | 0.047 / 0.052 s | 1,062 | 162 / 148 MB |
| Furl -3 | 23,277,348 | 46.65 % | 0.436 / 0.477 s | 114 | 0.276 / 0.289 s | 181 | 485 / 201 MB |
| zstd (default, -3) | 41,576,626 | 83.32 % | 0.092 / 0.103 s | 542 | 0.051 / 0.056 s | 978 | 103 / 15 MB |
| zstd -T0 | 41,576,626 | 83.32 % | 0.082 / 0.090 s | 609 | 0.051 / 0.053 s | 978 | 112 / 15 MB |
| zstd -1 | 42,045,933 | 84.26 % | 0.047 / 0.052 s | 1,062 | 0.048 / 0.051 s | 1,040 | 39 / 13 MB |
| zstd -19 -T0 | 39,444,821 | 79.05 % | 8.301 / 8.586 s | 6 | 0.075 / 0.076 s | 665 | 273 / 21 MB |
| 7-Zip (default, -mx5) | 35,894,897 | 71.93 % | 3.952 / 4.381 s | 13 | 0.762 / 0.774 s | 65 | 401 / 94 MB |
| 7-Zip -mx9 | 35,877,977 | 71.90 % | 4.516 / 4.516 s | 11 | 0.767 / 0.767 s | 65 | 531 / 94 MB |
<!-- end -->

## Everyday folders

Measured with version 1.5.0 on the same day.
Smaller collections of one kind of files each, taken from the software on this PC; sizes in bytes. The columns with a percentage say how
much smaller (or larger) Furl's archive is than that of 7-Zip at its strongest setting, the last two compare the times of `-2` with those of tar
and zstd at its default. Best of five runs.

| | files | bytes | Furl -1 | Furl -2 | Furl -3 | 7-Zip -mx9 | -2 | -3 | pack: Furl / zstd | unpack: Furl / zstd |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C# and PowerShell | 559 | 6,174,090 | 792,425 | 687,242 | 680,067 | 720,889 | 4.7 % smaller | 5.7 % smaller | 0.08 / 0.14 s | 0.20 / 0.37 s |
| CSS | 363 | 10,039,343 | 395,109 | 322,026 | 318,562 | 329,634 | 2.3 % smaller | 3.4 % smaller | 0.08 / 0.08 s | 0.08 / 0.17 s |
| JavaScript | 1,022 | 30,153,455 | 6,701,866 | 5,536,316 | 5,502,966 | 5,520,630 | 0.3 % larger | 0.3 % smaller | 0.16 / 0.18 s | 0.16 / 0.35 s |
| Text and Markdown | 2,998 | 12,072,386 | 2,373,732 | 2,099,832 | 2,082,290 | 2,153,967 | 2.5 % smaller | 3.3 % smaller | 0.16 / 0.36 s | 0.41 / 0.85 s |
| JSON | 513 | 12,019,843 | 1,704,827 | 1,370,597 | 1,355,440 | 1,390,120 | 1.4 % smaller | 2.5 % smaller | 0.10 s | 0.15 s |
| HTML | 755 | 15,022,991 | 2,011,542 | 1,687,138 | 1,667,882 | 1,765,922 | 4.5 % smaller | 5.6 % smaller | 0.12 / 0.15 s | 0.14 / 0.33 s |
| XML | 178 | 21,171,105 | 1,455,575 | 1,063,452 | 1,063,500 | 1,177,979 | 9.7 % smaller | 9.7 % smaller | 0.09 / 0.08 s | 0.07 / 0.14 s |
| C headers | 3,306 | 59,766,132 | 5,246,643 | 4,232,135 | 4,187,813 | 4,468,123 | 5.3 % smaller | 6.3 % smaller | 0.23 / 0.47 s | 0.69 / 1.21 s |
| Python | 1,229 | 20,045,051 | 3,580,062 | 3,089,299 | 3,051,045 | 3,166,359 | 2.4 % smaller | 3.6 % smaller | 0.16 / 0.22 s | 0.18 / 0.49 s |
| SVG | 1,030 | 6,000,020 | 1,535,859 | 1,326,213 | 1,313,392 | 1,318,702 | 0.6 % larger | 0.4 % smaller | 0.11 / 0.18 s | 0.17 / 0.41 s |
| Libraries (DLL) | 31 | 43,402,360 | 9,828,426 | 8,816,134 | 7,612,265 | 9,054,611 | 2.6 % smaller | 15.9 % smaller | 0.10 / 0.14 s | 0.07 / 0.13 s |

All together, `-2` is 2.7 % smaller than 7-Zip and `-3` 7.2 %. The `tar.exe` of Windows gives up on the JSON files: some of their names are Czech,
Chinese and Korean.

## Other settings of 7-Zip

The sizes of 7-Zip were measured along with version 1.1.0, those of Furl are the ones of 1.5.0.
7-Zip can also use PPMd, which is made for text (`-m0=PPMd:o=32:mem=1g`, the best of the three settings tried except for the
programs, where it was `-m0=PPMd -mx9`):

| | 7-Zip -mx9 | 7-Zip PPMd | Furl -2 | Furl -3 |
|---|---:|---:|---:|---:|
| Silesia | 48,689,328 | 47,850,455 | 48,050,559 | 42,358,826 |
| Python source | 20,006,930 | 20,158,009 | 18,114,464 | 17,543,978 |
| Windows programs | 20,496,189 | 21,683,952 | 19,791,207 | 17,486,244 |

On folders with only one kind of file it can be ahead of Furl by more, above all for XML, C headers and HTML.

## Archives of other kinds

The same 212 MB (the twelve files of Silesia) with `bench/formats.py`, measured with version 1.0.0 on eight cores. The library that Furl uses for them has one thread for most
methods; Furl cuts the data into parts, has them packed side by side and joins the results to ordinary archives.

| | size | pack | MB/s | test | MB/s |
|---|---:|---:|---:|---:|---:|
| ZIP, Furl fast | 75,939,867 | 0.52 s | 405 | 0.16 s | 1,295 |
| ZIP, Furl balanced | 68,279,371 | 0.95 s | 223 | 0.16 s | 1,309 |
| ZIP, Furl maximum | 67,718,452 | 2.08 s | 102 | 0.18 s | 1,146 |
| 7z, Furl fast | 58,798,257 | 3.17 s | 67 | 0.23 s | 920 |
| 7z, Furl balanced | 49,639,400 | 13.66 s | 16 | 0.25 s | 862 |
| 7z, Furl maximum | 48,848,199 | 34.45 s | 6 | 0.58 s | 369 |
| TAR.GZ, Furl fast | 75,955,741 | 0.56 s | 380 | 1.03 s | 206 |
| TAR.GZ, Furl balanced | 68,306,731 | 1.18 s | 180 | 1.07 s | 198 |
| TAR.GZ, Furl maximum | 67,745,290 | 2.21 s | 96 | 0.97 s | 219 |
| TAR.XZ, Furl fast | 58,801,284 | 2.56 s | 83 | 0.51 s | 415 |
| TAR.XZ, Furl balanced | 49,655,120 | 12.13 s | 17 | 0.48 s | 439 |
| TAR.XZ, Furl maximum | 48,848,056 | 45.34 s | 5 | 1.38 s | 153 |
| TAR.ZST, Furl fast | 66,217,093 | 0.23 s | 921 | 0.55 s | 387 |
| TAR.ZST, Furl balanced | 59,184,717 | 1.35 s | 158 | 0.52 s | 406 |
| TAR.ZST, Furl maximum | 54,234,618 | 19.50 s | 11 | 0.75 s | 284 |
| TAR.BZ2, Furl fast | 60,532,012 | 1.57 s | 135 | 3.60 s | 59 |
| TAR.BZ2, Furl balanced | 54,613,724 | 2.08 s | 102 | 5.23 s | 41 |
| TAR.BZ2, Furl maximum | 54,613,724 | 2.05 s | 104 | 5.27 s | 40 |
| ZIP, 7-Zip -mx1 | 70,252,349 | 0.91 s | 232 | 0.89 s | 238 |
| ZIP, 7-Zip -mx5 | 65,636,292 | 4.53 s | 47 | 0.88 s | 241 |
| ZIP, 7-Zip -mx9 | 64,727,105 | 36.24 s | 6 | 0.84 s | 254 |
| 7z, 7-Zip -mx1 | 59,126,531 | 1.11 s | 192 | 0.21 s | 1,017 |
| 7z, 7-Zip -mx5 | 49,597,368 | 27.18 s | 8 | 0.90 s | 237 |
| 7z, 7-Zip -mx9 | 48,688,197 | 68.39 s | 3 | 1.78 s | 119 |

The ZIP files are 4 % larger than those of 7-Zip, which searches harder.

## How to repeat this

```
python tools/benchlock.py --limit 3000 -- python bench/compare.py -n 9 --zstd path\to\zstd.exe --json docs/benchmarks.json silesia.tar folder...
python bench/chart.py
python tools/benchlock.py --limit 3000 -- python bench/formats.py folder
```

Silesia is the usual [corpus](https://sun.aei.polsl.pl/~sdeor/index.php?page=silesia) as one tar file. The Python source is the
source tree of Python 3.12.4 (4,498 files). The packages are what a developer's PC had in its caches, chosen by a hash of their names. The Windows programs are 7 files: `7z.dll`, `KernelBase.dll`,
`Windows.UI.Xaml.dll`, `d3d11.dll`, `mshtml.dll`, `ntoskrnl.exe`, `shell32.dll`. Media are 70 sounds without compression and 36
photographs in JPEG. Other data gives other results; pictures, sound and video that are compressed already hardly shrink with any
of them.
