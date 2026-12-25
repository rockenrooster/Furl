# Roadmap

What is being done, what comes next, and what was decided on the way, so that another session can go on from here. Numbers of what was tried
stand in `RESEARCH.md`, those that these tasks come from in `RESEARCH-2026-12-24.md`.

**The goal.** One level, `-2` (the default), that makes smaller archives than 7-Zip -mx9 and packs and unpacks faster than zstd at its default. It is not
reached everywhere and may not be for a long time: it is the direction for every decision, not a condition for being done. Where `-2` is far ahead on one side, that lead is spent on the other.

**The other levels** (the owner on 25 December 2026). `-3` may be slower than zstd, but has to be much smaller than 7-Zip and still much faster than it. `-1` has to beat zstd at its default always: smaller, and faster in both directions.

**Rules for this work.** Changes are judged by every data set, not by the total, and confirmed on data that was not used for tuning. What does not deliver is
written down with its numbers and left out. New versions open every archive that a released version has made; older versions of Furl do not have to open
new ones. Pushing and releasing is left to the owner.

## Where to go on (25 December 2026)

**1.4.2 has been published** on 25 December, with the crash fix alone.

**1.5.0 is what is on `towards-the-goal`**, without the three branches below: the owner decided that they come later. 287 tests, all lints, the fuzzer, the self-test of the app, and the tests of the engine on Linux pass; `build.ps1` makes the installer, the ZIP file and the package for Linux.
Before it can go out:

1. `.\installer\test.ps1` with administrator rights. It opens windows for three minutes.
2. The final numbers, on a quiet PC: `python bench/when_quiet.py 23:30 target\release\furl.exe`, then `python bench/chart.py`, then the text of `docs/BENCHMARKS.md` ("In short", "Conditions", the large folder, everyday folders) and of the README (chart, the three levels).

Then the owner merges it into `main` and starts `.\release.ps1 -Publish`.

**The version after that** takes the three branches, in this order:

1. **Merge `png-lines`** (d1f50b5, a finished step). At `-3` pictures get 8.1 % (the half to choose with) and 6.2 % (the half to check) smaller, `py` 0.9 % and `py.tar` 1.5 %; no set gets larger, and `-1` and `-2` make the same archives to the byte. Still to be written: its line in
   `CHANGELOG.md`.
2. **Check and merge `tuning`** (8a514ad, on top of `png-lines`): additions to the coder of LZ (a warm start for its models, and places in records), described in `FORMAT.md` there. 294 tests and all lints pass. Both branches together against `towards-the-goal`, every archive tested: at `-3` 24 of 36 sets
   get smaller (`silesia.tar` 0.6 %, `py` 1.7, `py.tar` 2.1, `go` 0.6, `sil-sao` 5.6) and none larger; at `-2` 24 get smaller and 2 larger (`photos2` 0.06 %, `e-js` 0.08); at `-1` 11 smaller and none larger. Missing: times in both directions, above all at `-2`, which is only level with zstd for `packages`
   and `media.tar`: what makes it slower there stays out. An experiment is out again (it is in 1dd740a: the fraction of a prediction as a context for samples). It is worth 0.1 to 0.2 % for sound, but only the new format of sound may use it: as it was, archives of released versions could not be read.
3. **Finish `mixing`** (e5f3b48): a codec that foretells text by many contexts, for text at `-3` alone. It works in whole archives, each of them tested: `py` 12.8 % smaller, `py.tar` 11.7, `go` 11.4, `go.tar` 11.0, `silesia.tar` 2.3, `x64` 0.1. 291 tests pass. (The message of commit 1265d0d says less than there
   is.) What is missing:
   - clippy has one complaint, in `direct.rs`, line 713;
   - sizes of all other sets: none may get larger by more than 0.05 %. Text goes there only if that saves 5 % or more;
   - times: `furl x` of `py`, `py.tar`, `go` and `go.tar` must not take longer than with 7-Zip on 16 cores (`py.tar` 0.66 s). If other lanes get in the way, the mixed blocks go first in the `Agenda`. Memory in both directions;
   - hostile input: the fuzzer (codecs and archives) does not know the codec yet, only `damaged_input` in `tests/codecs/mix.rs` tries it. Sizes, states and positions have to be checked, no table may be read beyond its end, and cancelling has to work;
   - the same bytes on every processor: tables are constants or made with integers alone, and so is everything that decides about a bit. The number of blocks must not depend on the number of threads. To be checked; then a frozen example as for the other codecs;
   - `FORMAT.md`, `CHANGELOG.md`, `CLAUDE.md`, `tools/trace.py`, `bench`, the size of `Furl.sfx`, Linux.

   It changes the same files as `tuning` (`classify.rs`, `direct.rs`, `group.rs`, `thorough.rs`), so merge `tuning` into it first. What each part of the model is worth stands in `RESEARCH.md` of that branch, "Mixing contexts for text"; `experiments/mix` is the scratch program it comes from (kernel: `src/lean.rs`) and
   goes in the end.

**They need version 5 of the format.** With 1.5.0 version 4 is out and must stay as it is, `frozen-samples.bin` and `frozen-photos.bin` included. The branches still call what they add version 4. So `LATEST_VERSION` becomes 5, whatever asks for `version >= LATEST_VERSION` today because 1.5.0 has it
asks for 4 from then on, and changed codecs get another `Vintage` (`index.rs`). `released_archives` has examples made by 1.5.0 and finds out if that goes wrong.

**Pull requests #1 to #8 and #10, and issue #9 on GitHub** came on 25 December, from an audit of 1.4.1. Nothing of their code has been taken; whether to merge any of it is up to the owner. What has been checked against this branch:

- #1 is right about the crash, which 1.4.2 has fixed, and about streams of DEFLATE with more than 16 MB in a block, which made archives that could not be unpacked. That is corrected here in another way, with a test (`blocks_with_too_much_in_them`).
- #8 is right that `-y` let a self-extracting archive open a file without asking, and that `furl d` forgot a password that was typed. Both are corrected here. The rest of it has not been checked.
- #4 says that links could lead out of the folder when extracting. Six hostile archives did not get out, neither on Windows nor on Linux (there only as ZIP; TAR goes through the same code). The rest has not been checked.
- #6 lists reads beyond buffers. `exceed` has its limit already, behind the list of `expand_rests` there are zeros for that very case, and the two bytes that `learn` reads too many are masked out. The rest has not been checked by hand; the fuzzer runs all decoders between guarded pages.
- #3 says that working memory is used after a disk has failed. It is lost then, but nobody else gets it. The rest has not been checked.
- #2, #5, #7 and #10 have only been read. They make things stricter; no way to do harm with them is known.
- #9 proposes other numbers to tie encrypted blocks to their places, as two places could have the same. In archives that Furl makes a group has more bytes than blocks, so that does not happen. If the format changes anyway, a longer one costs nothing.

## Tasks

| | | state |
|---|---|---|
| 0 | Version 4 of the format as common ground, archives of released versions as tests, `tools/suite.py` | done |
| 1 | A faster and more accurate test loop | done, but for the reference results of 7-Zip and zstd on the new sets (need a quiet PC) |
| 2 | Gaps in the packer at `-3`: lists of GUIDs and hashes, shorter trials | done |
| 3 | `-2` towards the goal: py, packages, py.tar, media.tar, bigfolder | done but for `py.tar`, see below. With the virus scanner off zstd gets quicker as well: `packages` and `media.tar` are level with it then, all others ahead |
| 4 | New kinds of data: JPEG, sound with 24 bits and floats, lines of PNG, then tuning of the models | JPEG and sound done and merged: photos 19 to 27 % smaller than with 7-Zip at `-3`, sound with 24 bits and floats smaller than the research file thought possible. Lines of PNG finished on branch `png-lines`, tuning works on branch `tuning`: both for the version after 1.5.0, see above |
| 5 | Snapshots: many versions of a folder in one archive | done and merged |
| 6 | Drive images | done and merged, experimental for now (the owner on 25 December): no more work or tests go into it before somebody uses it. Tried with administrator rights on a virtual disk of 3 GB that was in use, with a locked file: 4,604 of 4,604 files are the same in both versions, Windows mounts the VHDX and finds no errors (`tools/image-test.ps1`) |
| 7 | Vulkan as an experiment | done and merged: unpacking 1 GB of text 1.3 to 1.5 times as fast, 3 GB 1.7 to 1.8 times, so it stays |
| 8 | A release for Linux (added by the owner while the others were under way) | done and merged: engine, command line tool, tests, fuzzer and package. Never tried on a PC that runs Linux itself, only in WSL |

What the goals for the other levels leave to do, after the tasks above:

| | | state |
|---|---|---|
| 9 | `-1` always ahead of zstd | done as far as it is up to Furl: smaller on all 34 sets that were measured, by 0.4 to 49 %, and two to five times as quick to pack. Unpacking is quicker, too, twice as quick for folders of thousands of small files. But there the virus scanner of Windows holds up programs that nobody has signed: with it Furl takes as long as tar and zstd, or longer (see `RESEARCH.md` and "For the owner") |
| 10 | `-3` much smaller than 7-Zip everywhere | works on branch `mixing`, not finished, for the version after 1.5.0, see above: a codec that mixes contexts, for text at `-3`. go, go.tar, py and py.tar get 11 to 13 % smaller, which is 10 to 24 % smaller than with 7-Zip |
| 11 | A quicker way to work on Furl (added by the owner on 25 December: within reason) | done: the usual round of format, lints and tests takes a minute and a half instead of five, with one command (`tools/check.py`). Tests and fuzzer are built incrementally and without optimisation across crates (8 seconds instead of 112 after a change in the engine), and the longest tests come first, each in a process of its own (55 seconds instead of 100) |

## Research list

- **Context mixing at the speed of a block sort: [CompressionAlgo](https://github.com/Dizzident/CompressionAlgo)** (found by the owner on 25 December 2026). An engine in C that tries on samples how to read data (text, records, columns of numbers, rows of a picture, sound, streams of DEFLATE)
  and foretells it with a dozen contexts whose guesses are mixed, much of it with AVX2. Its author's own numbers, not checked here: 101 files that it was not made with, a megabyte of each at most, come out 4.5 % larger than with paq8px, which takes thousands of times as long. On whole
  files it is 10.9 % behind paq8px, on programs and source code 35 to 58 %. One large file is packed at 17 to 61 MB/s on 12 threads and unpacked at 18 to 150, one thread does 5 to 50.
  - *What it would mean for `-3`.* The twelve files of Silesia one by one: 32.7 MB there, 41.8 with Furl `-3`, so 22 % less. Star catalogue -54 %, database -36, chemical tables -33, source code (samba) -28, programs (mozilla) -21, dictionary -13, English prose -11, a DLL -7.
  - *The price.* Mixing takes as long to unpack as to pack. Furl `-3` unpacks Silesia at 540 MB/s now, 7-Zip at 125.
  - *What to take from it.* Ideas, but no code and no tables: the project has no licence. Its findings (`prototype/FINDINGS.md`) say what each idea was worth and what was tried in vain. Early versions lost data, as the author says.
  - *A first trial of our own* (25 December): contexts of one to six bytes, word, column and a match model, with today's words replaced and blocks of 4 MB, make text blocks 14 % (py), 15 % (go) and 17 % (samba) smaller than `-3` does now. Without any thought for speed.
  - *First step.* A codec of our own on the models of `cdf.rs`, with a match model, contexts of one to six bytes and words, and two layers of mixing, tried in the lab on the recorded blocks of go, go.tar, py and samba. It is worth going on if source code gets 10 % smaller than with `-3` now, with
    packing at least ten times as fast as 7-Zip and unpacking no slower than 7-Zip. Numbers in columns (star catalogue, database) are the second step.

## Decisions

- **Version 4 for everything new** (task 0). New archives are always of the latest version, there is no search for the oldest one that would do any more. All
  that these tasks add to the format goes into version 4, as no released version of Furl knows it yet. Every group says of which *vintage* the codecs were
  that made it (`Vintage` in `index.rs`): an update keeps old groups as they are, so both kinds stand next to each other in one archive.
- **Self-extracting archives of older versions** get the program of this version when they are changed. The old one in front could not read what they become.
- **The version is 1.5.0 from here on**, because `Furl.sfx` is told from older ones by that number.
- **Linux: the command line tool and the engine first.** The app is made of Direct2D, DirectComposition and Explorer, none of which is there.
- **Where the time of `-2` goes into files that are packed already** (task 3). Finding out what a packer did and doing it again takes 80 ns for every byte of content, on
  one thread, and saves about a fifth of the packed bytes. So `-2` opens the streams with the least content for a packed byte first, up to 16 MB and an eighth of the files'
  size, and none with more than 64 times as much. `-3` opens everything as before.
- **Large folders at `-2`** (task 3) were packed twice as fast as with zstd and got 36 % larger than with 7-Zip. That lead is spent now: they go the thorough way with settings that
  save time, 17 % smaller than with 7-Zip and still quicker than zstd in both directions.
- **`py.tar` stays as it is.** Everything that makes it smaller costs two to three times the processor time, and there is none left: zstd needs 0.15 s for it. `RESEARCH.md` says what it would take.
- **A crash of released versions came up on the way:** extracting folders of several groups with version 1.4 can end with an access violation. Archives are not damaged. The fix is in this branch
  and has been released alone as 1.4.2.

- **Mixing contexts at `-3`** (task 10) takes as long to unpack as to pack. With 16 cores the text of a 100 MB tar file takes 0.5 s, and 7-Zip needs 0.7 for that file, `-3` until now 0.25. With 16, 8 and 4 threads it is 1.0, 1.3 and 2.8 s, so a small
  PC unpacks source code more slowly than with 7-Zip. That is accepted, because `-3` is for the smallest size and packs many times as fast as 7-Zip everywhere; but text only goes there if that saves 5 % or more. Whoever wants to unpack often takes `-2`.

## For the owner

- **A signature for the programs** would make Furl quicker for many small files. The virus scanner of Windows looks longer at files from programs that nobody has signed: 0.6 ms for each file from Furl and 0.63 from 7-Zip, 0.38 from Python and
  0.41 from Windows' own `tar.exe`, which are signed (4,498 files, one after the other). After the first thousand files it gets worse: 11,476 files take 9.2 s with the scanner and 2.7 without. That takes a certificate, which costs money every year.
- **What `release.ps1` publishes now:** the package for Linux as well. For that the PC needs Git for Windows in its usual place, and Rust downloads the target `x86_64-unknown-linux-gnu` once. The checks on GitHub have a second job
  for Linux, which has never run, as nothing has been pushed.

## Left out so far

- **Images of drives:** never tried on a physical drive or on one of many hundred gigabytes; no restore that a PC could start from; partitions with FAT, exFAT or ReFS are taken as a whole, with their free space; the drive is read as a whole every time; shadow copies that are on it already come along; the image of an unlocked BitLocker drive is only
  protected with `-p`; they are not in the app, and a single file only comes out after the whole disk has been extracted. On Linux only files with the contents of a disk work.
- **Versions:** `-2` does not look whether the contents of packed files are known already before it decides what to open. Self-extracting archives cannot keep versions.

- **Linux:** the app; making self-extracting archives without `Furl.sfx` from the package for Windows; owners, access lists, extended attributes and hard links; the graphics card (WSL has none to try it with); Alpine, ARM, and packages for
  distributions. In WSL packing takes 1.5 to 1.9 times as long as on Windows, zstd as well; nobody has looked closer.
