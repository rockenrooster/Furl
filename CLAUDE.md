# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Furl is an archive format (`.furl`), an engine for it in Rust, a command line tool (`furl.exe`, and `furl` for Linux) and a Windows app
(`FurlApp.exe`). Aims: smaller than 7-Zip -mx9, quicker than zstd in both directions, on many-core x86-64 machines (AVX2 and
BMI2 are required). It opens and makes archives of other kinds as well. `docs/FORMAT.md` describes the format, `docs/DESIGN.md`
the look and behaviour of the app, `docs/RESEARCH.md` what was tried and what it gave, `docs/ROADMAP.md` what is being done and what was decided. Up to version 1.1.1 it
was written in C++.

## Commands

The flags of all builds stand in `.cargo/config.toml` (static C runtime, AVX2). Linker and resource compiler come with the build tools of
Visual Studio.

```
.\build.ps1 -ProgramsOnly        target\release\FurlApp.exe, furl.exe and Furl.sfx; takes minutes, because all code is optimised as one
.\build.ps1                      what people get, in dist\: folder, ZIP file and installer (Inno Setup 6)
./build-linux.sh                 the tool for Linux, in dist\: furl-<version>-linux-x64.tar.gz; in Git Bash or on any Linux, with nothing but Rust.
                                 build.ps1 calls it, so .\build.ps1 makes it as well
.\release.ps1 [-Publish]         the whole release, see below
python tools/check.py            THE USUAL ROUND BEFORE A COMMIT: format, all lints and all tests at the same time, a minute and a half after a change in the
                                 engine; --fuzz [SECONDS] and --sizes OLD.exe for more. Shows only what is wrong
python tools/suite.py            all tests side by side, a minute; --only NAME,... for some. TEMP has to lie on an ordinary disk
cargo sizes -p furl-cli          target\sizes\furl.exe, 8 seconds after a change: for everything but timing. Tests and fuzzer are built like that, too
cargo build --profile quick -p furl-cli       target\quick\furl.exe, for timing: nearly what people get, in a minute instead of six
cargo test --profile sizes -p furl-tests --test formats rar        a single test (or tools/suite.py --only rar); in the dev profile the codecs are too slow
cargo clippy --workspace --all-targets --features furl-app/mock,furl-tests/fuzz, and with -p furl-app --features extractor        the lints of check.py
python tools/fuzz.py             the stages of the fuzzer side by side, 40 seconds each; with --guard every block of memory ends at a page that nobody may touch
cargo fuzz [--quick] [--seconds N] [--seed N] [--only attacks|codecs|archives|versions|images|formats] [--guard]
                                 hostile archives with valid checksums, and a system that fails: memory, system calls, single
                                 pages of mapped files; a failure prints the command that repeats it
cargo run --profile quick -p furl-app --features mock [-- --selftest [--only NAME] | -- --shot SCENE|all OUT]
                                 the app on a fake engine with made-up archives, for work on the interface; the self-test drives
                                 the real window off screen, --shot draws pictures of it; with --features dev on the real engine.
                                 --monkey [SECONDS] [SEED] clicks, types and drags at random and says where that panics
cargo test -p furl-app -- --ignored --nocapture online       the updater asks the real GitHub instead of a pretended one
.\tools\image-test.ps1           images of a drive that is in use, for real: makes a virtual disk as drive X:, and Windows mounts what comes out; needs
                                 administrator rights, half a minute
.\installer\test.ps1 [-Only NAME]     installs, updates and removes "Furl Test", with a part of the registry for itself, also over a
                                 copy of 1.1.1 (old.iss); needs administrator rights and what build.ps1 has made
```

Unit tests stand beside what they test. `crates/furl-tests/tests` looks at the engine from outside: `archives` (whole archives through
the public interface), `versions` (archives that keep them), `images` (of drives; Windows and Linux as witnesses), `codecs` (each by itself), `formats` (archives of other kinds: made here, by hand, old, hostile and
damaged) and `inside` (pool, memory, mapped files). `FURL_TESTS=long` makes them thorough, `FURL_SEED=5` gives them other
contents, `FURL_WITHOUT_7ZIP=1` leaves everything to the library of Windows.

**Linux.** Engine, tool, tests and fuzzer build there as well, the app does not: `cargo test --profile quick -p furl-engine -p furl-cli -p furl-tests`,
`cargo fuzz --quick`, and clippy with the same three packages. That needs `gcc`, and for the archives of others `libarchive13t64` and `7zip` (so they are
called in Ubuntu 24.04). In WSL copy the sources to its own disk first (`rsync -a --delete --exclude /target /mnt/... ~/furl/`): the disks of Windows are slow
there and never mapped, and `target\` of Windows stays as it is. On Windows
`cargo check -p furl-engine -p furl-cli -p furl-tests --features furl-tests/fuzz --all-targets --target x86_64-unknown-linux-gnu` tells within seconds whether it still
compiles. WSL shares the processors with Windows, so `tools/benchlock.py` is for `wsl.exe` as well.

Performance: wrap every timing run and every program that keeps all processors busy in `python tools/benchlock.py [--limit S]
[--memory GB] -- command`: one at a time on this machine, a little above normal priority, and ended after 90 seconds. It also undoes
the lowest disk and memory priority that programs started from a background session inherit, with which timings mean nothing and
tests seem to hang while the disk is busy.
**After a change to a codec** `python tools/lab.py sizes --tests runs,lz2,...` shows within seconds what every set gains or loses, to the byte: it replays what the
archiver has handed to each codec (recorded with `lab.py record`, once more whenever something before the codec has changed). `python tools/lab.py keep NAME` and
`python tools/pairs.py OLD NEW` compare the speed of two builds, block by block in turns, to half a percent. `python tools/same.py A.exe B.exe` tells whether
two builds make the same archives, `python tools/sizes.py NEW.exe OLD.exe` by how much whole archives of all sets differ, and whether each can be unpacked, in a few minutes. The size-only profile (`cargo sizes`) is up to 6 % off in speed: never time with it.
`bench/sets.json` lists the test data: `tune` for choosing, `check` only for confirming what was chosen. It lies in `S:\furl-test` (`FURL_DATA`), master copies in `corpora\`;
`python tools/corpora.py check` tells whether it is what it was, `restore` brings it back.
`cargo run --release -p furl-tests --bin bench -- files...` times every codec by itself. With a furl.exe built with `--features trace`,
`FURL_TRACE=log.txt furl.exe a x.furl input`, then `python tools/trace.py log.txt`, shows what every thread did when.
`python bench/when_quiet.py UNTIL FURL.exe` makes the final numbers on a PC that others use, too: every set waits until the rest of the PC is quiet.
`python bench/compare.py input...` compares size, time and memory with 7-Zip and zstd, and says for every set whether `-2` reaches the goal; with `--quick` it takes
the results of the others from `bench/others.json`. For small steps
`python bench/ab.py a 9 silesia.tar "old\furl.exe -2" "new\furl.exe -2"` lets builds take turns, the only way to see a few percent on a busy PC.
It also shows whether archives have the size they had.

## How it fits together

`crates/furl-engine/src/api.rs` is the interface of the engine; the modules behind it are public for the tests (and for the mark of the web, which
the app needs as well). Nothing unwinds across it. `base` has what all stands on (threads, memory, failing disks), `codec` the methods,
`archive` the files. Whatever can fail in there returns a `Res<T>` = `Result<T, Fault>`.

**Systems.** What Windows and Linux do differently stands in `base/system` (memory, threads, processors, failing disks, ciphers, libraries, old character
sets) and `archive/io` (files, mappings, names), each with a folder `windows` and a folder `linux` that have the same functions. For the tool that is `console`, for
the tests `furl-tests/src/system` and `bin/fuzz/system`. All the rest does not ask where it runs, and if it has to do something differently there is a constant for the reason:
`CASE_MATTERS`, `HAS_LINKS`, `HAS_MODES`. The same files make the same archive on both, up to what only Linux has: rights that are not the usual ones,
links, and names that Windows does not take (`archive/attributes.rs`, `io/linux/names.rs`).

**Packing** (`archive/create.rs`, `writer.rs`): scan folders, order files by type and name, cut the stream of contents into groups of
256 MB (192 for the thorough way, if there are several). A first look at every 64 KB (`Survey` in `classify.rs`) and sampling for
repeats (`repeats.rs`) come first; `-1` and `-2` only look at samples of a group that lies in one big file. `encode_group` takes long repeats
out and goes on in one of two ways:
- *Direct* (`direct.rs`, `-1` and `-2`): the samples decide how everything is cut and coded. Then each block is a single task,
  from the file or the group's memory to the finished payload, the longest first, in memory that the task before has used
  (`memory::Arena`). If a group lies in one big file, nothing reads it as a whole: every task reads its own piece and makes the
  checksum of that part of the file along with it.
- *Thorough* (`thorough.rs`, `-3`): lanes (text, tables, programs, samples, stored) run side by side; each is a chain of
  `Pool::each` loops driven by a thread that only waits.

`-2` goes the thorough way, too, with smaller settings (`STANDARD`), where that hardly shows in the time: everything if files have 48 KB or
less on average, because to open them takes longer than all else; in haste (`MUCH`) what takes several groups if files have 2 MB or less on average, but for groups that are full of packed data; and else
the text if there is no more than 64 MB of it (`encode_little_text`). Tests change these limits to see all ways at work (`group::PATIENCE`).

`-1` gives its blocks to the quick codec, but if files have 48 KB or less on average to LZ with the quick search and the better coder (`SMALL_FILES` in `direct.rs`).

Random values that come again far away, as in lists of keys, show in no sample. The survey marks some places in all that is not text, and `Recurring` counts how many
of the marks stand elsewhere as well; such pieces (`Fate::Scattered`) go through LZ as one stream, also in the direct way (`encode_scattered`).

`pieces.rs` has what both need: cutting, trying samples in several ways (`decide`), payloads, and `Sequence`, which gives finished blocks
their final order and lets the writer have them while others are still being compressed. Groups overlap (`Flight`): the next one
starts when the current one has hardly more left to begin than there are threads (`RawGroup::nearly_done`).

**Far copies** (`earlier.rs`). If an archive has several groups, each is also searched for what earlier ones have. Those are not in memory
any more: `Knife` cuts all contents into pieces of about 1 KB, at places that depend on the content alone, and `Earlier` keeps a fingerprint of
128 bits for each and where it came first. Pieces that come again are copied from there; what repeats within the group itself is found in the
same way, instead of by sampling. For the thorough way `Reading::fill_up` adds files to a group until 192 MB are left besides the copies. Groups
are loaded one after the other, while the one before is being packed, by threads that do nothing else (`Reading::readers`), so that the pool never waits for the disk. `read.rs` looks ahead which stretches of a group later ones need (`Lending`),
sets them aside when it has been restored, and restores them once more if there is no memory for that (`KEEP_AT_MOST`). Tests make groups small to have several (`GROUP_SIZES`, `SmallGroups`); then files are also
mapped from a smaller size on, or half of the ways would never be seen.

**Packed files** (`opened.rs`, `codec/replay`). `-2` and `-3` open streams of DEFLATE that lie in files (ZIP members, GZIP, PNG, programs with such data). Their contents and *notes* come into the group behind all its files, where they
are found as copies or packed like anything else; the packed bytes become holes and are made again in the end (`Decoder::make_again`). `foresight.rs` does what the packer would have done (`MANNERS`: zlib, zlib-ng, .NET, ...), and the notes only say where that
was wrong. `opened::find` follows the streams and decides, `Found::open` takes the notes. `-2` only opens what is worth its time (`the_best_of`, `Thrift`; the limits
are in `group::PATIENCE`): streams with the least content for a packed byte come first, their sizes come from headers, and contents go right behind the files. A group has two sizes then: `raw_size` is what belongs to files, `whole()` all it has in memory; `start` counts the first, `held` the second, and far copies
count in `held`. For files of made-up packers in tests there are `Kind::Packed`, `Packer` and `Wrap`.

**Photographs** (`photos.rs`, `codec/jpeg`). `-3` looks for JPEG pictures, also inside of other files, and undoes their Huffman code. `jpeg::find` cuts a scan into parts of some rows that can be made again by themselves; each is a
piece of the lane for photos. `jpeg::encode` makes every part again while it codes it and compares: a block that does not come out the same is stored as it is. `bits.rs` reads and writes the code, `head.rs` has the tables, `scans.rs` pictures that come in several scans
(progressive ones), `model.rs` the kernel. Pictures for tests come from `furl_tests::Camera`.

**Sound** (`sounds.rs`, `codec/samples`). What the head of a WAV or AIFF file says about its samples is taken as it is (`sounds::find`; `-3` looks everywhere, `-2` at the beginning of files and of what TAR files have inside), and `-2` does
not even try anything else for them. All other data is looked at by `guess.rs`. Samples of three and four bytes and floats become numbers of 24 bits with some noise below (`wide.rs`); `Shape::settle` finds out how, and has to see all that is coded
with a shape. `learn.rs` works out by least squares what foretells a sound best. Pieces end where big files do, also those inside of TAR files (`tar.rs`, `Border`), and at `-2` no sample of one large file decides about another.

**Unpacking** (`read.rs`, `decode.rs`): blocks are read when their turn comes. If a group lies inside one big file the
results go straight into a mapping of it; one thread touches its pages ahead of the others, and finished parts are let go of while
others are still in work (`Needed`). Otherwise data goes to its file as soon as it is there. The order of work is up to an `Agenda`
(`base/agenda.rs`): the longest tasks first, but whatever a finished one leads to before the next long one, and block sorts as soon as an L3
cache has room for their tables; threads with nothing else to do join them. There are no phases with a wait at their end.

**The graphics card** (`card`) helps to undo block sorts if an archive has 700 MB of symbols or more in blocks of at least 4 MB (`LIMITS`). It is opened by a thread of its own while the job goes on (`Help`), and
gets blocks as soon as it is there: `Decoder::send_to_card`, `wait_for_card`. Every block that comes back is checked, and after the first mistake the processor does it all. `Helper` is what the unpacker knows of it; `vulkan.rs` is the real
one, and `Pretended`, in the tests and the fuzzer, makes all kinds of mistakes. What runs on the card is `unsort.comp`. After a change to it, compile it with the SDK of Vulkan, and commit both:
`glslc --target-env=vulkan1.3 -O unsort.comp -o unsort.spv`. Programs have to ask for all this with `allow_card()`: `Furl.sfx` does not, and so has none of it inside.

**Other kinds of archives** (`archive/other`). `Contents` (`contents.rs`) is what all opened archives have in common: choosing
files, safe names, writing to disk. `read.rs` has Furl's own kind, `open.rs` the others: `zip_archive.rs` reads ZIP itself, `system.rs` goes
through the libarchive of Windows or Linux (`library.rs`, loaded when needed; GZIP is unpacked by `codec/deflate.rs`), `borrowed.rs` through 7z.dll
(`seven_zip.rs`), the one beside the program or that of an installed 7-Zip, which comes first for 7z and RAR. `write.rs` creates and
changes them. `ParallelPacker` (`pack.rs`) lets the library's single-threaded coders work on parts side by side and joins the results.

**Versions** (`ledger.rs`, `versions.rs`, `older.rs`, `forget.rs`). An archive that keeps versions grows in place: `ledger.rs` has the two pages that take turns, the sheets, and `Book`, all that is known of
versions. `versions.rs` makes another one, for `snapshot()` as well as for `update()`: `sort_out` finds what has not changed by size and date, the rest goes through the `Writer`, always by way of
`fill_up`. There `Older` says what earlier versions have of these files: whole files under any name (`find_whole` unpacks the old one and compares), large pieces by fingerprints, and what lies in between by
comparing it with the older self of the file byte by byte (`OldFile`). What is packed in files is looked up by its large pieces (`see_contents`). `forget.rs` takes versions out: `what_is_needed` goes through the groups from the last one on, `renew` packs one once more
in place, `close_gaps` moves payloads. Whatever such an archive is changed by, `turn_page` is the only thing that makes it count, and before that it reads back what is `Fresh`: new sheets, and the files of a new version if they
have 2 GB or less. `renew` compares checksums before and after, because the only other copy is about to go. Whoever opens an archive says how versions are read (`container::Versions`): `open_own` does without, so `Furl.sfx` does not have
any of that inside.

**Images of drives** (`crates/furl-engine/src/image`). An image is one large file in an archive that keeps versions: a virtual disk (VHDX), which nobody ever writes to a disk before it is extracted. `Image` makes it up while the
`Writer` reads it (`io::MadeUp`, `Found::made`), so versions share what they have in common like those of any large file. `table.rs` finds the partitions of a disk, or makes a table around a single volume; `ntfs.rs`
says which clusters are in use, and takes out `pagefile.sys` and the like; `vhdx.rs` has what stands in front of the blocks, and reads virtual disks of others. `volume.rs` and `shadow.rs` are for drives that are in use, on Windows alone: that takes
administrator rights. `tools/image-test.ps1` tries it with a virtual disk of its own, all other tests with a stand-in for what Windows does. No test ever opens a real drive.

**Self-extracting archives** are a program with an archive behind it (`archive/program.rs`); `Container::start` says where that begins, and all
positions in the index count from there. The program is `Furl.sfx`, which lies beside Furl's own: furl-app built with the feature `extractor` and the
profile `small`. There `EXTRACTOR` is true, a constant, and cuts off every way to the rest of the app where it branches, so that the compiler leaves it out;
`extractor.rs` starts it, `views/unfurl_view.rs` is its page. The app has that page as well (`App::unpack_itself`), for tests and pictures. The test in
`crates/furl-cli/tests/cli.rs` needs `Furl.sfx` beside `target\quick\furl.exe` and says so when it is not there.

**Live bytes.** Long repeats are taken out of a group first. Everything behind that (extents, pieces, blocks) counts in *live*
bytes, the ones that are left; `LiveMap` (`index.rs`) translates to raw positions.

**Codecs** (`codec/*`) know nothing about archives. Encoder and decoder of the adaptive ones share one kernel over a trait with two
sides (`Io`, in `exe` `Port`), or at least their models, so that they cannot drift apart. `cdf.rs` holds the shared models, mixing and rANS coder.

**App** (`crates/furl-app/src`): own small widget toolkit (`ui/`) on Direct2D/DirectComposition (`gfx/`). `core/app.rs` holds the state,
`views/` the screens. They know the window only as a `Host` (`ui/host.rs`): `shell/window.rs` is the real one, `dev/stage.rs` that of tests and
pictures. All of this lives in one thread; calls of the engine have threads of their own (`core/job.rs`, `worker.rs`) and report to it.
`shell/` is what concerns Windows: Explorer, drag and drop, screen readers, moving away from an old copy. `dev/mock_engine.rs`
replaces the engine with the feature `mock`. A mistake inside leaves a line in `%LOCALAPPDATA%\Furl\crash.log`.

**Benchmarks.** The README always shows current ones. Whoever changes size, speed or memory measures again with `bench/compare.py` and brings `README.md` and
`docs/BENCHMARKS.md` up to date in the same change, with the version that was measured. `--json docs/benchmarks.json` writes the numbers down, and `python bench/chart.py` draws the chart of the README from them
(`docs/images/benchmarks-light.svg` and `-dark.svg`): nobody writes numbers into it by hand. All sets in the chart have to be measured with the same number of processors.

**Releases and updates** (`crates/furl-app/src/update`, `installer/Furl.iss`, `release.ps1`). The version stands in `Cargo.toml` alone; what
is new in it stands in `CHANGELOG.md`, which the app shows. `release.ps1` builds the commit that is checked out in a folder of its own on
the system drive, tests it, and signs a manifest of the installer (version, size, SHA-256) with `keys/update-signing-private.pem`. The app
looks at the newest release on GitHub, trusts nothing but that signature (`key.rs`), downloads and installs only when told to. The installer
works for everybody who uses the PC. All it wants to have done in Explorer or to an old copy it leaves to the app, see `docs/DESIGN.md`.

## Rules that are easy to break

- What lies between the files of a group and belongs to none is a hole, whatever is in memory there while the group is packed: files that an earlier version has, or parts that were only restored as the source of a copy. Nobody may copy from there;
  `encode_group` closes these gaps before anybody looks for repeats. `nothing_is_copied_from_holes` has both cases.
- What a far copy takes must be its group's own: neither a far copy itself nor a hole, and no copy within a group may begin in a far one. So
  nobody has to follow chains. `Index::parse` refuses everything else, and the packer must never make it: always the first place that has a piece.
- Every archive that a released version of Furl has made must open for ever; `released_archives` in `tests/archives.rs` tries some of each. Older versions of Furl
  need not open new ones, so archives always have the latest version of the format. Whoever changes what a codec expects of its data does that for the latest `Vintage`
  (`index.rs`) alone. Once a released version has made archives with that one, it takes another.
- Notes only make sense together with exactly the guesses of `foresight.rs`: never change what a manner in `MANNERS` does, nor their order. `frozen_notes` finds out. New ones come at the end. Nobody copies from bytes that are made again, not even other groups (`Batch::sort_out`, `Index::parse`), as they come into being last.
- A photo is taken only if it can be written in one way: what `Reading` and `BitReader` accept has to be what `Writing` and `BitWriter` make of it. Whoever teaches one of them something teaches the other.
- `codec/samples/learn.rs` adds up and solves in a fixed order. To add the same numbers in another one gives other weights, and nothing that was packed before can be read any more. `frozen_samples` finds out. Whoever changes any of the constants there needs a new `Vintage`
  once a version with them is released.
- No lane sees a photo, and photos see nothing outside of them. Whatever one of them has in common with other data has to be a copy (`photos::leave_to_copies`), or it is stored twice.
- A copy of something else spoils a file, and nothing but its checksum tells, when it is unpacked. Whoever turns anything into copies that `RepeatFinder::find` has not taken itself compares it first (`RawBytes::check`).
- What crashes only under `cdb` on this PC is no mistake of Furl: it mixes up AVX registers of new threads (docs/RESEARCH.md, "Looking for mistakes"). Look for it without a debugger, with `--guard`.
- What goes to a lane of its own from the middle of other data leaves a gap of a multiple of 16 bytes (`Part::more`), so that the numbers behind it stay in step with those before.
- A file that has lost a part must never pass for complete. `Source::is_complete` compares what has been read of it with what should have been, at every
  part and in the end, and ends the job if there is no known reason. Whoever brings contents into a group in a new way has to count them there.
- In an archive that keeps versions nobody writes to a place that one of the two pages knows of, or whose page may still be the one that counts. First everything new, then `flush()`, then the page, then
  `flush()`: that is `turn_page()`. Before something is overwritten that the current state no longer needs, both pages have to know the new state (`Book::rewrite`). The end of the file is only cut by `Undo`, which looks at
  the pages itself, because the code may be unwinding, or behind what the current page knows of. `torn_writes`, `killed_at_any_moment` and `cargo fuzz --only attacks` (from "the power fails" on) try all of that.
- A file that is made up (`MadeUp`) has to be the same whenever and in whatever order somebody reads it: the `Writer` reads some parts several times. What is random in it is made once, in `Image::of`.
- No test and no fuzzer opens a real drive or partition. Volumes for tests are files; `crates/furl-tests/tests/images/make.py` makes them on Linux, and says itself which clusters are in use.
- Fingerprints that are kept for later versions (`older.rs`) are of pieces that are their group's own from the first byte to the last. How `cut_by()` cuts must not change: old ones would find nothing any more.
- Fingerprints stand for contents that nobody can compare any more. Pieces are only remembered if their bytes really go into the archive. Whatever
  has been read for them and cannot be read again later ends the job (`Works::lost`), because other groups may rely on it.
- Whoever reads a group's memory holds a copy of `RawGroup::owner` as long as it does, also in threads that count or look at samples:
  after an error or when everybody else is done, nothing else keeps it.
- Buffers are readable `SLACK` bytes past their end, never more. What is restored in its final place is never written past its end, because
  neighbouring pieces are restored by other threads at the same time. Decoders that may do that (`exe`, `lzp`) get memory of their own.
- The archive must be the same whatever the number of threads (`any_number_of_threads` in `tests/archives.rs` checks that). No decision may
  depend on timing, thread count, or bytes in the slack. Floating point in codecs: only IEEE operations with one possible result, no
  `mul_add`. Files are ordered by the UTF-16 units of their names (`sort_key`), which is not how Rust compares strings.
- Every number that comes from an archive is hostile, even with a valid checksum. New fields need checks in `Index::parse` or in the
  decoder and a mutation in the fuzzer (`src/bin/fuzz/vandal.rs`, `attacks.rs`).
- `codec/exe` is frozen: old side streams must decode to the same bytes (`tests/codecs/frozen-*.bin`). Its detection may change.
- When memory runs out or a job is cancelled the code unwinds (`NoMemory`, `Stopped`), as after a mistake, and `pool::attempt` makes a `Fault`
  of that. Tasks of the pool and the public functions go through it; a new thread, or a function that a library calls, has to do so itself.
  `panic = "unwind"` stays in the profiles.
- Lists that grow with the number of files or the size of a block use `base/heap.rs` (`add`, `gather`, `filled`, ...) instead of `push`, `collect`
  and `vec!`. Those end the program when there is no memory for them, and what it was making stays behind half done. For little things there
  is a reserve: when that is used, `heap::short()` ends the job. The fuzzer reports every request of 128 KB or more that nobody is prepared
  to see refused.
- Cancelling has to work within a fifth of a second. Tasks ask `Job::check()`, loops in codecs that take longer call `cancel_point()`, and
  what goes to somebody else's library goes there in small steps.
- A disk that fails under a mapped file raises an exception that Rust knows nothing of. `base/disk.rs` catches it within `attempt`, and leaves the
  code in between without dropping anything: nothing that others wait for (a lock, a `OnceLock` being filled) may be around it.
- A file is closed with its last byte, and if a group has been made right in a mapping of it (`Target::direct`), that memory is gone then. Whoever still reads from
  there afterwards has to count as a byte to come (`one_less` in `read.rs`). `test()` never shows that, as it maps nothing: extract to files as well.
- While a task is in an `Arena` (`enter`) all memory comes from there and has to be back before the next one. What outlives the task, such as a
  finished payload, is made under `memory::outside()`.
- First-touch page faults and memory bandwidth cost as much as the algorithms. Take working memory from a `Stock`, an `Arena` or
  a `PerThread`, and big buffers from `Buffer` (recycled by `base/memory.rs`), and give them back as soon as possible. Nothing big in a
  plain `thread_local!`: the system destroys those of all threads one after the other.
- Whatever changes the address space (mapping and unmapping files, big allocations, vectors that grow by megabytes) stops all
  other threads that need a fresh page. Do it once and early, never per block. The trace shows it as stages that are "running"
  much less than 90 % of their time.
- Map files only through `File`, `View` and `Mapping` in `archive/io`. They ask which driver runs the disk and leave everything that is not
  NTFS, ReFS, exFAT or FAT by Microsoft unmapped. Never make sections of one file from several threads at once: StableBit DrivePool
  (on the developer's PC) says it is NTFS, loses a lock then, and hangs the whole PC. The test `without_mappings` covers the other
  way. Do not run programs that are being developed on files on such a disk: builds, test data and temporary files belong on an ordinary NTFS disk.
- On Linux nobody can keep others from changing a file. So `File::open_still` always fails there and inputs are read once, and whoever reads an
  archive that keeps versions has it `held()`, which is what `forget` looks for.
- What Linux takes from archives must stay in the folder that somebody has named: links are made when all else is done, nothing goes through one that is
  there already (`Ways` in `contents.rs`), and `disk_name` turns nothing back into a byte that is a letter, a dot or a `/`.
- The program for Linux runs with glibc 2.17. What came later does not link in `build-linux.sh`, although `cargo build` on a new system takes it: go
  through `libc::syscall` or `dlsym` then. `tools/linux/glibc-2.17.txt` lists what is there.
- Files that are not mapped are written from front to back (`io::FrontToBack`): a write behind a gap makes NTFS fill it with zeros first.
- In the app no `RefCell` may stay borrowed while a widget or a handler is called: it may come back to the same place.
- Look for empty slices before they go to functions of Windows: a length of 0 often means "up to the next zero" there (`update/web.rs`, `trust.rs`).
- The programs' manifest (`crates/furl.manifest`) must not switch the character set of the process to UTF-8. What old ZIP files are written in,
  and passwords for them, is ANSI and OEM (`old_code_pages()`), for 7-Zip's and Windows' libraries as well. Tests have no manifest, so
  what depends on one belongs in `crates/furl-cli/tests/cli.rs`, which runs the real program.
- What a self-extracting archive does on somebody's PC is decided by whoever starts it, never by the archive: it can suggest to open a file, and that is all.
  `Furl.sfx` is started among downloads, so it must not take libraries from its own folder (`resources.rs` and the first line of `main()`). A new
  dependency on a library of Windows other than kernel32, user32 and the like goes into the list there. Anything new in the app that the extractor can
  reach makes every such archive larger: look at the size of `Furl.sfx` (1.6 MB).
- Programs for others come from `build.ps1`. It builds `-p furl-app -p furl-cli` and nothing else: cargo joins the features of all it builds at a
  time, and the engine's `testing`, with which memory can be refused, is for the fuzzer alone. It also takes the paths of this PC, with the
  name of its user, out of them.
- Never change the key in `crates/furl-app/src/update/key.rs`, the AppId in `installer/Furl.iss` and `update/installer.rs`, or the names and
  fields of the manifest: copies that people have installed know no others and would never be updated again.
- Do not switch on the app's Explorer integration (registry) on a machine you do not own, nor start the app with `--register`, `--clean-up` or
  `--leave-old-copy`. The self-tests use a pretended registry, only `installer/test.ps1` uses the real one, and cleans up.
