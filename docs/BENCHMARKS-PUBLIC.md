# Benchmarks with public datasets

14 public datasets, 3.7 GB in 17,179 files. Anyone can download them, and others chose what is in them.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public-dark.svg">
  <img alt="Smaller or larger than 7-Zip Ultra? 9,000 tiny files (JSON): Balanced −39%, Maximum −40%, Ultra −53%; Recorded sounds (WAV): Balanced −37%, Maximum −37%, Ultra −37%; Photographs (PNG): Balanced −11%, Maximum −20%, Ultra −22%; A large table of numbers: Balanced −10%, Maximum −17%, Ultra −37%; A neural network: Balanced −7%, Maximum −7%, Ultra −7%; Log files of servers: Balanced −6%, Maximum −15%, Ultra −52%; PDF and Office files: Balanced −4%, Maximum −22%, Ultra −28%; Wikipedia as text: Balanced −1%, Maximum −7%, Ultra −9%; Photographs (JPEG): Balanced −0.7%, Maximum −24%, Ultra −24%; A system, Ubuntu: Balanced +1%, Maximum −17%, Ultra −22%; A game: Balanced +3%, Maximum −4%, Ultra −16%; A 3D scan: Balanced +4%, Maximum +2%, Ultra −27%; Source code of Linux: Balanced +13%, Maximum −2%, Ultra −19%; A program with its libraries: Balanced +13%, Maximum −7%, Ultra −10%" src="images/public-light.svg">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/programs-dark.svg">
  <img alt="All programs. Furl Ultra: size 171 MB, time to pack 19.3 s, time to unpack 9.55 s; Furl Maximum: size 197 MB, time to pack 8.66 s, time to unpack 3.33 s; Furl Balanced: size 218 MB, time to pack 3.19 s, time to unpack 2.39 s; 7-Zip Ultra: size 235 MB, time to pack 128 s, time to unpack 10.8 s; 7-Zip: size 244 MB, time to pack 89.6 s, time to unpack 10.1 s; Brotli: size 245 MB, time to pack 1,744 s, time to unpack 6.01 s; PPMd: size 253 MB, time to pack 141 s, time to unpack 171 s; xz: size 255 MB, time to pack 68.7 s, time to unpack 5.84 s; Furl Fast: size 257 MB, time to pack 1.42 s, time to unpack 1.35 s; zstd -19: size 262 MB, time to pack 113 s, time to unpack 3.05 s; BZip2: size 278 MB, time to pack 62.7 s, time to unpack 16.2 s; zstd: size 326 MB, time to pack 2.10 s, time to unpack 2.85 s; LZ4: size 464 MB, time to pack 1.70 s, time to unpack 2.49 s" src="images/programs-light.svg">
</picture>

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

Furl 1.7.0, 7-Zip 26.06, zstd 1.6.0, LZ4 1.12.0, xz 5.8.5, Brotli 1.2.1, ZPAQ 7.15, on a PC with 12 cores.

Each dataset on its own:

<details open>
<summary><b>Wikipedia as text</b>, 100 MB (enwik8)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/enwik8-dark.svg">
  <img alt="Wikipedia as text. The table below has the numbers." src="images/public/enwik8-light.svg">
</picture>

</details>

<details>
<summary><b>Source code of Linux</b>, 1.5 GB (linux-6.12.tar)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/linux-6-12-tar-dark.svg">
  <img alt="Source code of Linux. The table below has the numbers." src="images/public/linux-6-12-tar-light.svg">
</picture>

</details>

<details>
<summary><b>PDF and Office files</b>, 649 MB (govdocs1-001)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/govdocs1-001-dark.svg">
  <img alt="PDF and Office files. The table below has the numbers." src="images/public/govdocs1-001-light.svg">
</picture>

</details>

<details>
<summary><b>Photographs (PNG)</b>, 15 MB (kodak)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/kodak-dark.svg">
  <img alt="Photographs (PNG). The table below has the numbers." src="images/public/kodak-light.svg">
</picture>

</details>

<details>
<summary><b>Log files of servers</b>, 278 MB (loghub)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/loghub-dark.svg">
  <img alt="Log files of servers. The table below has the numbers." src="images/public/loghub-light.svg">
</picture>

</details>

<details>
<summary><b>A large table of numbers</b>, 75 MB (covertype)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/covertype-dark.svg">
  <img alt="A large table of numbers. The table below has the numbers." src="images/public/covertype-light.svg">
</picture>

</details>

<details>
<summary><b>A neural network</b>, 91 MB (minilm.safetensors)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/minilm-safetensors-dark.svg">
  <img alt="A neural network. The table below has the numbers." src="images/public/minilm-safetensors-light.svg">
</picture>

</details>

<details>
<summary><b>A program with its libraries</b>, 189 MB (vlc-3.0.21)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/vlc-3-0-21-dark.svg">
  <img alt="A program with its libraries. The table below has the numbers." src="images/public/vlc-3-0-21-light.svg">
</picture>

</details>

<details>
<summary><b>A system, Ubuntu</b>, 84 MB (ubuntu-24.04.3.tar)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/ubuntu-24-04-3-tar-dark.svg">
  <img alt="A system, Ubuntu. The table below has the numbers." src="images/public/ubuntu-24-04-3-tar-light.svg">
</picture>

</details>

<details>
<summary><b>A game</b>, 62 MB (freedoom-0.13.0)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/freedoom-0-13-0-dark.svg">
  <img alt="A game. The table below has the numbers." src="images/public/freedoom-0-13-0-light.svg">
</picture>

</details>

<details>
<summary><b>Recorded sounds (WAV)</b>, 527 MB (nsynth-test)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/nsynth-test-dark.svg">
  <img alt="Recorded sounds (WAV). The table below has the numbers." src="images/public/nsynth-test-light.svg">
</picture>

</details>

<details>
<summary><b>A 3D scan</b>, 43 MB (stanford-dragon)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/stanford-dragon-dark.svg">
  <img alt="A 3D scan. The table below has the numbers." src="images/public/stanford-dragon-light.svg">
</picture>

</details>

<details>
<summary><b>9,000 tiny files (JSON)</b>, 7 MB (github-users)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/github-users-dark.svg">
  <img alt="9,000 tiny files (JSON). The table below has the numbers." src="images/public/github-users-light.svg">
</picture>

</details>

<details>
<summary><b>Photographs (JPEG)</b>, 61 MB (flowers17)</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/public/flowers17-dark.svg">
  <img alt="Photographs (JPEG). The table below has the numbers." src="images/public/flowers17-light.svg">
</picture>

</details>

CPU time and memory:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/programs-more-dark.svg">
  <img alt="Processor time and memory. Furl Fast: processor time to pack 21.9 s, memory to pack 241 MB, memory to unpack 180 MB; Furl Balanced: processor time to pack 56.3 s, memory to pack 406 MB, memory to unpack 239 MB; Furl Maximum: processor time to pack 139 s, memory to pack 600 MB, memory to unpack 315 MB; Furl Ultra: processor time to pack 296 s, memory to pack 651 MB, memory to unpack 249 MB; zstd: processor time to pack 4.98 s, memory to pack 75.6 MB, memory to unpack 12.7 MB; zstd -19: processor time to pack 337 s, memory to pack 466 MB, memory to unpack 18.9 MB; LZ4: processor time to pack 3.35 s, memory to pack 23.4 MB, memory to unpack 35.6 MB; 7-Zip: processor time to pack 197 s, memory to pack 598 MB, memory to unpack 158 MB; 7-Zip Ultra: processor time to pack 234 s, memory to pack 1,120 MB, memory to unpack 157 MB; xz: processor time to pack 272 s, memory to pack 621 MB, memory to unpack 195 MB; Brotli: processor time to pack 1,740 s, memory to pack 213 MB, memory to unpack 25.9 MB; BZip2: processor time to pack 1,114 s, memory to pack 229 MB, memory to unpack 13.6 MB; PPMd: processor time to pack 141 s, memory to pack 267 MB, memory to unpack 264 MB" src="images/programs-more-light.svg">
</picture>

CPU time adds up all cores: four cores for one second count as four seconds. That says more about the energy used than the time on the clock.

<details>
<summary><b>Tables</b> of size, time, processor time and memory</summary>

**Size against 7-Zip Ultra, below zero is smaller**

| | Furl Fast | Furl Balanced | Furl Maximum | Furl Ultra | zstd | zstd -19 | LZ4 | 7-Zip | 7-Zip Ultra | xz | Brotli | BZip2 | PPMd | ZPAQ |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| enwik8 | +27.6% | −1.5% | −6.5% | −8.6% | +42.9% | +8.6% | +129.8% | +2.4% | same | +7.5% | +3.8% | +17.0% | −6.6% | −20.9% |
| linux-6.12.tar | +38.1% | +13.1% | −2.0% | −19.2% | +56.3% | +8.2% | +184.3% | +6.4% | same | +7.1% | +2.2% | +27.7% | +1.7% |  |
| govdocs1-001 | +7.2% | −3.7% | −21.5% | −27.6% | +13.9% | +1.6% | +41.0% | +1.0% | same | +0.4% | −0.2% | +7.9% | +6.3% |  |
| kodak | −0.2% | −11.5% | −20.5% | −21.9% | +0.4% | +0.2% | +0.4% | same | same | +0.1% | +0.4% | +0.3% | +0.8% | −1.3% |
| loghub | +14.2% | −5.8% | −14.7% | −52.2% | +47.2% | −6.1% | +159.2% | +12.5% | same | −0.9% | −12.4% | +8.1% | −8.7% |  |
| covertype | +20.2% | −10.3% | −17.0% | −37.2% | +44.5% | −0.4% | +128.4% | +3.4% | same | −0.6% | −11.9% | −7.8% | −12.3% | −24.8% |
| minilm.safetensors | +0.4% | −6.7% | −6.9% | −7.0% | +2.2% | +2.0% | +11.5% | +0.4% | same | +1.1% | +0.7% | +4.2% | +0.7% | −8.8% |
| vlc-3.0.21 | +30.1% | +13.5% | −7.1% | −9.9% | +85.1% | +35.1% | +194.7% | +14.5% | same | +28.4% | +22.2% | +81.4% | +43.1% |  |
| ubuntu-24.04.3.tar | +17.6% | +1.0% | −16.5% | −22.3% | +39.4% | +12.3% | +112.8% | +2.5% | same | +5.6% | +4.3% | +34.3% | +17.3% | −13.4% |
| freedoom-0.13.0 | +27.4% | +3.1% | −3.9% | −16.3% | +83.0% | +54.7% | +192.5% | +1.0% | same | +36.2% | +42.6% | +88.8% | +65.2% | −10.6% |
| nsynth-test | −36.3% | −36.5% | −36.5% | −36.7% | +48.9% | +40.0% | +78.3% | +0.7% | same | +24.8% | +24.6% | +8.4% | +4.5% |  |
| stanford-dragon | +30.9% | +3.8% | +2.5% | −26.9% | +68.9% | +14.4% | +169.2% | +0.3% | same | same | +8.5% | +28.8% | +48.0% | −29.2% |
| github-users | −19.9% | −39.4% | −40.1% | −52.8% | +47.9% | +3.8% | +146.4% | +9.2% | same | +18.1% | −14.4% | −3.4% | −21.5% | −10.1% |
| flowers17 | −1.2% | −0.7% | −24.2% | −24.2% | +0.1% | −0.3% | +1.7% | same | same | +0.3% | −0.7% | +0.6% | −1.1% | −3.4% |
| **Mean** | **+9.0%** | **−7.2%** | **−16.3%** | **−27.4%** | **+38.7%** | **+11.2%** | **+97.2%** | **+3.8%** | **same** | **+8.5%** | **+4.0%** | **+18.3%** | **+7.4%** |  |

**Time to pack in seconds, the best run**

| | Furl Fast | Furl Balanced | Furl Maximum | Furl Ultra | zstd | zstd -19 | LZ4 | 7-Zip | 7-Zip Ultra | xz | Brotli | BZip2 | PPMd | ZPAQ |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| enwik8 | 0.07 | 0.19 | 0.42 | 2.63 | 0.15 | 18.9 | 0.07 | 36.4 | 41.7 | 11.8 | 168 | 5.75 | 15.9 | 148 |
| linux-6.12.tar | 0.82 | 1.67 | 5.05 | 14.0 | 0.97 | 59.4 | 0.64 | 39.9 | 123 | 25.3 | 2,029 | 57.0 | 99.3 |  |
| govdocs1-001 | 0.40 | 2.48 | 10.3 | 19.1 | 0.98 | 35.0 | 0.93 | 39.3 | 59.2 | 18.9 | 1,202 | 38.1 | 105 |  |
| kodak | 0.03 | 0.27 | 0.47 | 1.00 | 0.03 | 2.26 | 0.03 | 0.79 | 0.79 | 3.07 | 11.8 | 1.52 | 5.46 | 43.1 |
| loghub | 0.17 | 0.29 | 0.89 | 1.95 | 0.37 | 23.1 | 0.40 | 8.97 | 31.9 | 7.14 | 427 | 10.2 | 10.1 |  |
| covertype | 0.33 | 0.39 | 3.67 | 4.23 | 0.13 | 17.1 | 0.10 | 12.1 | 16.4 | 6.39 | 139 | 3.47 | 5.57 | 98.8 |
| minilm.safetensors | 0.09 | 0.24 | 0.83 | 2.94 | 0.08 | 8.30 | 0.08 | 7.70 | 7.15 | 6.46 | 182 | 7.69 | 35.5 | 187 |
| vlc-3.0.21 | 0.22 | 0.41 | 1.13 | 3.01 | 0.34 | 11.4 | 0.33 | 23.0 | 25.5 | 7.58 | 379 | 11.7 | 21.5 |  |
| ubuntu-24.04.3.tar | 0.09 | 0.14 | 0.55 | 1.38 | 0.10 | 9.36 | 0.05 | 10.4 | 12.0 | 6.27 | 172 | 4.34 | 10.0 | 131 |
| freedoom-0.13.0 | 0.08 | 0.20 | 0.50 | 1.10 | 0.12 | 7.73 | 0.09 | 7.28 | 8.27 | 5.82 | 138 | 3.81 | 7.47 | 88.6 |
| nsynth-test | 0.69 | 1.71 | 1.93 | 2.35 | 1.05 | 18.3 | 1.02 | 24.8 | 63.1 | 10.4 | 1,097 | 31.2 | 99.1 |  |
| stanford-dragon | 0.05 | 0.23 | 0.36 | 0.83 | 0.10 | 15.3 | 0.07 | 10.2 | 12.0 | 10.4 | 68.0 | 2.22 | 5.09 | 95.9 |
| github-users | 0.12 | 0.13 | 0.13 | 0.31 | 0.62 | 3.64 | 0.63 | 0.91 | 1.18 | 1.79 | 14.2 | 1.25 | 1.14 | 9.73 |
| flowers17 | 0.17 | 0.10 | 0.49 | 0.63 | 0.20 | 6.39 | 0.19 | 4.26 | 4.51 | 5.67 | 144 | 5.00 | 21.3 | 173 |

**Time to unpack in seconds, the best run**

| | Furl Fast | Furl Balanced | Furl Maximum | Furl Ultra | zstd | zstd -19 | LZ4 | 7-Zip | 7-Zip Ultra | xz | Brotli | BZip2 | PPMd | ZPAQ |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| enwik8 | 0.04 | 0.11 | 0.18 | 0.53 | 0.12 | 0.12 | 0.05 | 0.71 | 0.73 | 0.29 | 0.27 | 1.04 | 16.9 | 150 |
| linux-6.12.tar | 0.48 | 1.01 | 1.14 | 6.35 | 1.73 | 1.73 | 1.43 | 1.90 | 2.08 | 2.34 | 2.11 | 11.1 | 106 |  |
| govdocs1-001 | 0.40 | 0.87 | 1.95 | 6.57 | 1.17 | 1.26 | 1.30 | 2.12 | 3.43 | 1.61 | 3.05 | 8.35 | 117 |  |
| kodak | 0.02 | 0.10 | 0.20 | 0.77 | 0.04 | 0.04 | 0.04 | 0.14 | 0.14 | 0.13 | 0.04 | 0.34 | 6.09 | 44.2 |
| loghub | 0.22 | 0.28 | 0.36 | 0.91 | 0.76 | 0.81 | 0.75 | 1.14 | 1.40 | 0.86 | 1.03 | 2.79 | 11.5 |  |
| covertype | 0.04 | 0.07 | 0.21 | 0.45 | 0.09 | 0.11 | 0.10 | 0.38 | 0.37 | 0.20 | 0.21 | 0.78 | 6.03 | 102 |
| minilm.safetensors | 0.04 | 0.18 | 0.22 | 0.80 | 0.10 | 0.10 | 0.05 | 2.10 | 2.23 | 0.66 | 0.78 | 1.66 | 39.3 | 189 |
| vlc-3.0.21 | 0.25 | 0.34 | 0.30 | 1.05 | 0.56 | 0.54 | 0.60 | 1.89 | 1.79 | 0.68 | 1.06 | 2.48 | 23.7 |  |
| ubuntu-24.04.3.tar | 0.06 | 0.09 | 0.13 | 0.65 | 0.08 | 0.10 | 0.05 | 0.65 | 0.61 | 0.28 | 0.25 | 0.83 | 11.1 | 134 |
| freedoom-0.13.0 | 0.05 | 0.09 | 0.14 | 0.61 | 0.08 | 0.12 | 0.09 | 0.44 | 0.45 | 0.28 | 0.29 | 0.65 | 8.28 | 90.3 |
| nsynth-test | 1.69 | 1.24 | 1.26 | 1.74 | 2.34 | 2.25 | 2.38 | 4.91 | 6.53 | 2.79 | 4.87 | 6.45 | 110 |  |
| stanford-dragon | 0.03 | 0.06 | 0.07 | 0.41 | 0.07 | 0.07 | 0.07 | 0.39 | 0.39 | 0.25 | 0.17 | 0.34 | 5.50 | 96.5 |
| github-users | 2.34 | 2.37 | 2.40 | 2.40 | 3.23 | 3.05 | 3.21 | 4.75 | 4.69 | 3.15 | 3.47 | 4.72 | 4.97 | 18.3 |
| flowers17 | 0.44 | 0.37 | 0.45 | 0.40 | 0.63 | 0.60 | 0.62 | 1.96 | 1.92 | 0.88 | 0.94 | 1.60 | 24.5 | 178 |

**Processor time to pack in seconds, all cores together**

| | Furl Fast | Furl Balanced | Furl Maximum | Furl Ultra | zstd | zstd -19 | LZ4 | 7-Zip | 7-Zip Ultra | xz | Brotli | BZip2 | PPMd | ZPAQ |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| enwik8 | 1.52 | 3.88 | 7.92 | 51.5 | 0.55 | 53.8 | 0.28 | 46.7 | 54.4 | 44.9 | 167 | 124 | 15.8 | 221 |
| linux-6.12.tar | 16.8 | 38.1 | 116 | 313 | 4.08 | 602 | 2.73 | 407 | 477 | 510 | 2,025 | 1,328 | 98.8 |  |
| govdocs1-001 | 8.09 | 50.8 | 217 | 398 | 2.89 | 281 | 1.61 | 161 | 185 | 259 | 1,199 | 760 | 104 |  |
| kodak | 0.28 | 3.48 | 6.16 | 7.91 | 0.05 | 2.27 | 0.03 | 1.44 | 1.39 | 3.08 | 11.7 | 22.2 | 5.45 | 42.9 |
| loghub | 2.97 | 6.12 | 17.9 | 35.3 | 0.78 | 161 | 0.52 | 25.2 | 48.1 | 45.7 | 426 | 210 | 10.0 |  |
| covertype | 5.27 | 5.84 | 24.7 | 32.9 | 0.25 | 37.3 | 0.23 | 15.7 | 20.8 | 19.0 | 139 | 72.5 | 5.56 | 111 |
| minilm.safetensors | 1.48 | 4.83 | 14.1 | 60.7 | 0.23 | 21.8 | 0.20 | 14.4 | 13.8 | 22.0 | 181 | 164 | 35.4 | 254 |
| vlc-3.0.21 | 4.05 | 8.62 | 21.5 | 61.0 | 1.00 | 53.7 | 0.72 | 36.7 | 40.6 | 43.4 | 379 | 217 | 23.5 |  |
| ubuntu-24.04.3.tar | 1.30 | 2.58 | 9.77 | 26.3 | 0.31 | 21.1 | 0.16 | 16.8 | 19.2 | 18.8 | 172 | 86.0 | 10.0 | 162 |
| freedoom-0.13.0 | 1.19 | 2.55 | 9.09 | 20.6 | 0.34 | 15.4 | 0.19 | 11.3 | 12.8 | 13.9 | 138 | 73.9 | 7.45 | 88.3 |
| nsynth-test | 14.4 | 37.9 | 39.5 | 43.9 | 2.27 | 147 | 1.39 | 133 | 168 | 153 | 1,094 | 609 | 99.3 |  |
| stanford-dragon | 0.59 | 4.08 | 5.28 | 13.5 | 0.28 | 22.7 | 0.16 | 16.5 | 18.5 | 18.2 | 68.0 | 48.5 | 5.06 | 95.8 |
| github-users | 0.88 | 1.30 | 1.03 | 1.77 | 0.64 | 3.72 | 0.66 | 1.27 | 1.88 | 2.42 | 14.2 | 4.52 | 1.12 | 9.70 |
| flowers17 | 2.80 | 1.88 | 9.36 | 9.73 | 0.28 | 12.3 | 0.23 | 8.12 | 8.16 | 13.5 | 143 | 106 | 21.2 | 172 |

**Memory to pack in megabytes, at most**

| | Furl Fast | Furl Balanced | Furl Maximum | Furl Ultra | zstd | zstd -19 | LZ4 | 7-Zip | 7-Zip Ultra | xz | Brotli | BZip2 | PPMd | ZPAQ |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| enwik8 | 108 | 542 | 468 | 532 | 80 | 387 | 21 | 401 | 1,048 | 522 | 214 | 238 | 278 | 1,509 |
| linux-6.12.tar | 450 | 844 | 1,802 | 1,898 | 78 | 1,601 | 19 | 5,801 | 10,884 | 3,079 | 218 | 234 | 278 |  |
| govdocs1-001 | 813 | 1,471 | 1,681 | 1,893 | 104 | 1,744 | 31 | 2,622 | 6,794 | 3,141 | 237 | 276 | 278 |  |
| kodak | 63 | 292 | 401 | 406 | 43 | 127 | 28 | 186 | 186 | 138 | 158 | 199 | 260 | 321 |
| loghub | 485 | 715 | 820 | 971 | 74 | 1,065 | 18 | 1,100 | 2,838 | 1,369 | 205 | 222 | 279 |  |
| covertype | 1,031 | 1,037 | 1,946 | 2,010 | 77 | 349 | 19 | 401 | 825 | 351 | 217 | 222 | 278 | 688 |
| minilm.safetensors | 176 | 199 | 519 | 523 | 122 | 434 | 26 | 401 | 966 | 568 | 216 | 274 | 278 | 1,262 |
| vlc-3.0.21 | 480 | 731 | 953 | 1,194 | 90 | 760 | 28 | 652 | 1,520 | 1,027 | 246 | 280 | 307 |  |
| ubuntu-24.04.3.tar | 166 | 202 | 614 | 578 | 87 | 366 | 23 | 401 | 905 | 495 | 236 | 246 | 278 | 1,335 |
| freedoom-0.13.0 | 169 | 314 | 481 | 485 | 86 | 261 | 27 | 401 | 637 | 379 | 238 | 247 | 278 | 866 |
| nsynth-test | 652 | 464 | 701 | 876 | 96 | 1,827 | 30 | 2,127 | 5,504 | 2,913 | 232 | 279 | 283 |  |
| stanford-dragon | 119 | 372 | 417 | 465 | 69 | 233 | 23 | 393 | 470 | 231 | 236 | 237 | 278 | 624 |
| github-users | 43 | 62 | 90 | 97 | 26 | 109 | 13 | 105 | 105 | 122 | 146 | 87 | 149 | 196 |
| flowers17 | 230 | 226 | 224 | 232 | 88 | 301 | 30 | 402 | 628 | 422 | 217 | 277 | 279 | 938 |

</details>

<details>
<summary><b>The data:</b> what it is, where it comes from and its license</summary>

None of it comes with Furl. Six small files from VLC are also in the folders of the [benchmarks by file type](BENCHMARKS-KINDS.md).

| | What | Files | Bytes | From | Terms |
|---|---|---:|---:|---|---|
| enwik8 | the first 100 million bytes of the English Wikipedia of 2006, one file of text | 1 | 100,000,000 | [Matt Mahoney, Large Text Compression Benchmark](https://mattmahoney.net/dc/textdata.html) | text of Wikipedia: CC BY-SA and GFDL |
| linux-6.12.tar | source code of the Linux kernel 6.12, one TAR file | 1 | 1,546,106,880 | [kernel.org](https://www.kernel.org/) | GPL-2.0 with the exception for system calls |
| govdocs1-001 | documents from web sites of the US government: PDF, Word, Excel, PowerPoint, HTML, text, pictures; 976 files, one of a thousand parts of that collection | 976 | 649,071,391 | [Digital Corpora, GovDocs1](https://digitalcorpora.org/corpora/file-corpora/files/) | may be used and passed on freely, says the page |
| kodak | 24 photographs without losses, PNG | 24 | 15,394,305 | [Eastman Kodak, by way of Rich Franzen](https://r0k.us/graphics/kodak/) | released by Kodak for unrestricted use, says the page |
| loghub | logs of servers, phones and programs: all sets of Loghub whose download is below 10 MB | 993 | 277,877,992 | [Loghub (Zhu, He, He, Liu, Lyu: a large collection of system log datasets, ISSRE 2023)](https://zenodo.org/records/8196385) | CC BY 4.0 |
| covertype | a table of 581,012 pieces of forest with 55 numbers each, as text | 3 | 75,188,774 | [Jock Blackard, UCI Machine Learning Repository](https://archive.ics.uci.edu/dataset/31/covertype) | CC BY 4.0 |
| minilm.safetensors | a small neural network for language, 32-bit floating point numbers | 1 | 90,868,376 | [Sentence Transformers, all-MiniLM-L6-v2](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2) | Apache-2.0 |
| vlc-3.0.21 | a program for Windows, 64 bits, with its libraries, skins and translations | 591 | 189,355,723 | [VideoLAN](https://www.videolan.org/vlc/) | GPL-2.0 or later |
| ubuntu-24.04.3.tar | the base system of Ubuntu 24.04.3 for Intel and AMD processors, one TAR file | 1 | 84,101,120 | [Canonical](https://cdimage.ubuntu.com/ubuntu-base/releases/24.04/release/) | free software under many licences, each in the package |
| freedoom-0.13.0 | a game: levels, pictures, sounds and music in two WAD files | 10 | 61,716,528 | [the Freedoom project](https://freedoom.github.io/) | BSD, 3 clauses |
| nsynth-test | 4,096 notes of instruments, 16-bit WAV, and a JSON file about them | 4,097 | 527,324,203 | [Magenta, Google: NSynth, the part for tests](https://magenta.tensorflow.org/datasets/nsynth) | CC BY 4.0 |
| stanford-dragon | a scanned figure as a mesh of points and triangles, in four resolutions, PLY as text | 5 | 43,189,125 | [Stanford 3D Scanning Repository](https://graphics.stanford.edu/data/3Dscanrep/) | free for research, not for commercial use without asking |
| github-users | records about users of GitHub, a small JSON file each | 9,114 | 7,484,607 | [the zstd project, as a sample for its dictionaries](https://github.com/facebook/zstd/releases/tag/v1.1.3) | published with zstd 1.1.3, without terms of its own |
| flowers17 | 1,360 photographs of flowers, JPEG | 1,362 | 60,640,185 | [Visual Geometry Group, University of Oxford](https://www.robots.ox.ac.uk/~vgg/data/flowers/17/) | for research; the photographs belong to those who took them |

</details>

ZPAQ is by far the slowest, so we only measured it with datasets below 110 MB. zstd, LZ4, xz and Brotli only handle single files, so folders went through the `tar.exe` that comes with Windows. BZip2 and PPMd are methods of 7-Zip. Unless noted otherwise, programs ran with their default settings.
