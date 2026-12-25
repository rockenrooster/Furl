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
| 3 | `-2` towards the goal: py, packages, py.tar, media.tar, bigfolder | under way |
| 4 | New kinds of data: JPEG, sound with 24 bits and floats, lines of PNG, then tuning of the models | under way, branch `new-kinds` |
| 5 | Snapshots: many versions of a folder in one archive | under way, branch `snapshots` |
| 6 | Drive images | open |
| 7 | Vulkan as an experiment | under way, branch `packer-gaps` |
| 8 | A release for Linux (added by the owner while the others were under way) | open |

## Decisions

- **Version 4 for everything new** (task 0). New archives are always of the latest version, there is no search for the oldest one that would do any more. All
  that these tasks add to the format goes into version 4, as no released version of Furl knows it yet. Every group says of which *vintage* the codecs were
  that made it (`Vintage` in `index.rs`): an update keeps old groups as they are, so both kinds stand next to each other in one archive.
- **Self-extracting archives of older versions** get the program of this version when they are changed. The old one in front could not read what they become.
- **The version is 1.5.0 from here on**, because `Furl.sfx` is told from older ones by that number.
- **Linux: the command line tool and the engine first.** The app is made of Direct2D, DirectComposition and Explorer, none of which is there.
- **Where the time of `-2` goes into files that are packed already** (task 3). Finding out what a packer did and doing it again takes 80 ns for every byte of content, on
  one thread, and saves about a fifth of the packed bytes. So `-2` opens the streams with the least content for a packed byte first, up to 24 MB and a quarter of the files'
  size, and none with more than 64 times as much. `-3` opens everything as before.
