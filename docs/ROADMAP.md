# Roadmap

What is being done, what comes next, and what was decided on the way, so that another session can go on from here. Numbers of what was tried
stand in `RESEARCH.md`, those that these tasks come from in `RESEARCH-2026-12-24.md`.

**The goal.** One level, `-2` (the default), that makes smaller archives than 7-Zip -mx9 and packs and unpacks faster than zstd at its default. It is not
reached everywhere and may not be for a long time: it is the direction for every decision, not a condition for being done. `-3` is for the smallest size
but stays many times faster than 7-Zip, `-1` is for speed. Where `-2` is far ahead on one side, that lead is spent on the other.

**Rules for this work.** Changes are judged by every data set, not by the total, and confirmed on data that was not used for tuning. What does not deliver is
written down with its numbers and left out. New versions open every archive that a released version has made; older versions of Furl do not have to open
new ones. Pushing and releasing is left to the owner.

## Tasks

| | | state |
|---|---|---|
| 0 | Version 4 of the format as common ground, archives of released versions as tests, `tools/suite.py` | done |
| 1 | A faster and more accurate test loop | done, but for the reference results of 7-Zip and zstd on the new sets (need a quiet PC) |
| 2 | Gaps in the packer at `-3`: lists of GUIDs and hashes, shorter trials | done |
| 3 | `-2` towards the goal: py, packages, py.tar, media.tar, bigfolder | done but for `py.tar`, see below; final numbers need a quiet PC |
| 4 | New kinds of data: JPEG, sound with 24 bits and floats, lines of PNG, then tuning of the models | JPEG done and merged, the rest under way on branch `new-kinds` |
| 5 | Snapshots: many versions of a folder in one archive | done and merged |
| 6 | Drive images | under way, branch `snapshots` |
| 7 | Vulkan as an experiment | done and merged: unpacking 1 GB of text 1.3 to 1.5 times as fast, 3 GB 1.7 to 1.8 times, so it stays |
| 8 | A release for Linux (added by the owner while the others were under way) | done and merged: engine, command line tool, tests, fuzzer and package. Never tried on a PC that runs Linux itself, only in WSL |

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
- **A crash of released versions came up on the way:** extracting folders of several groups with version 1.4 can end with an access violation. Archives are not damaged. The fix is in this branch and, alone,
  ready to be released as 1.4.2 on branch `fix-1.4.2`, which begins at `main`.

## For the owner

- **A signature for the programs** would make Furl quicker for many small files. The virus scanner of Windows looks longer at files from programs that nobody has signed: 0.6 ms for each file from Furl and 0.63 from 7-Zip, 0.38 from Python and
  0.41 from Windows' own `tar.exe`, which are signed (4,498 files, one after the other). That takes a certificate, which costs money every year.
- **What `release.ps1` publishes now:** the package for Linux as well. For that the PC needs Git for Windows in its usual place, and Rust downloads the target `x86_64-unknown-linux-gnu` once. The checks on GitHub have a second job
  for Linux, which has never run, as nothing has been pushed.

## Left out so far

- **Linux:** the app; making self-extracting archives without `Furl.sfx` from the package for Windows; owners, access lists, extended attributes and hard links; the graphics card (WSL has none to try it with); Alpine, ARM, and packages for
  distributions. In WSL packing takes 1.5 to 1.9 times as long as on Windows, zstd as well; nobody has looked closer.
