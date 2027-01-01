# Working on Furl

How to build, test, measure and release Furl. How the source is organized, and the rules for changing it, are in [CLAUDE.md](../CLAUDE.md) and in the files of the same name in the folders below `crates`.

## Building

You need:

- [Rust](https://rustup.rs). rustup takes the right version from `rust-toolchain.toml`.
- The C++ build tools of Visual Studio with a Windows SDK, for the linker, the C runtime, the resource compiler and MakeAppx.
- PowerShell 7.
- [Inno Setup 6](https://jrsoftware.org/isinfo.php), only for the installer.

The flags for all builds are in `.cargo/config.toml` (static C runtime, AVX2), and those for CPUs without AVX2 in `.cargo/no-avx2.toml`.

| Command | What you get |
|---|---|
| `cargo sizes -p furl-cli` | `target\sizes\furl.exe`, 8 seconds after a change. Use it for everything except timing. Tests and the fuzzer are built this way too |
| `cargo build --profile quick -p furl-cli` | `target\quick\furl.exe`, for timing. Nearly the same as the released program, in one minute instead of six |
| `.\build.ps1 -ProgramsOnly` | `FurlApp.exe`, `furl.exe`, `FurlBackup.exe`, `FurlNoAVX2.dll`, `Furl.sfx` and `FurlMenu.dll` in `target\release`. Takes minutes, because all code is optimized as one piece |
| `.\build.ps1` | What people download, in `dist\`: folder, ZIP file, installer and the Linux package |
| `./build-linux.sh [--arm64]` | Only the Linux tool, as `dist\furl-<version>-linux-x64.tar.gz` or `-arm64`. Runs in Git Bash or on any Linux, and needs nothing but Rust |

Keep builds, test data and temporary files on an ordinary NTFS disk, not on a StableBit DrivePool pool. If several threads map the same file there, the whole PC hangs. A pool claims to be NTFS, so the only way to tell is to ask which driver runs it.

## Testing

**While you work**, run the new test for your change, and the lints of the crates you touched before a commit. **Before a pull request or a release**, run `python tools/check.py`. It checks formatting, all lints and all tests at the same time, takes a few minutes and only prints what's wrong. With `--fuzz [SECONDS]` it runs the fuzzer as well, with `--sizes OLD.exe` it compares archive sizes.

For parts of that:

| Command | What it does |
|---|---|
| `python tools/suite.py` | All tests side by side. `--only NAME,...` runs some of them, `--seeds 2-41` repeats them with other contents, once for each number |
| `cargo test --profile sizes -p furl-tests --test formats rar` | A single test, like `tools/suite.py --only rar`. Don't use the dev profile, it's too slow for the codecs |
| `python tools/app-test.py` | The app's self-test, in 30 seconds. Run it after every change to the app. Names of parts run only those. `--backup` runs that of the window of Furl Backup |
| `python tools/no_avx2.py test` | All tests with the build for [CPUs without AVX2](#cpus-without-avx2) |
| `python tools/fuzz.py` | All stages of the fuzzer side by side, 40 seconds each. With `--guard`, every block of memory ends at a page that nobody may touch |
| `cargo fuzz [--quick] [--seconds N] [--seed N] [--only STAGE] [--guard]` | The stages one after the other: `attacks`, `codecs`, `archives`, `leftovers`, `folders`, `versions`, `server`, `images`, `formats`. A failure prints the command that repeats it |
| `python tools/readers.py` | Whether Python and 7-Zip can read what Furl writes, and the other way round. Two seconds, part of `check.py` |
| `python tools/selftest.py` | Whether the tools themselves notice mistakes, part of `check.py`. If you change how a tool decides that something is right, add a mistake here that it has to find |

After certain changes, and before a release:

| Command | When |
|---|---|
| `python tools/sanitize.py` | After changes to `unsafe` code. Codecs, archives and damaged files under AddressSanitizer, four minutes |
| `python tools/disks.py FOLDER...` | After changes to how files are opened, locked, created or replaced. Changes and extracts archives on other kinds of disks: a pool, a memory stick, a network drive. Ten seconds each |
| `cargo test -p furl-app -- --ignored --nocapture online` | After changes to the updater. Asks the real GitHub instead of a pretended one |
| `.\installer\test.ps1 [-Only NAME]` | After changes to the installer, the updater or the entries in Explorer. Installs, updates and removes "Furl Test", which has its own registry keys and package. Needs administrator rights and the output of `build.ps1` |
| `.\tools\windows-test.ps1 -Iso FILE [-WithoutAvx] [-Before FILE]` | Before every release, with the oldest Windows that Furl supports, once more without AVX, and with Windows 11, which has a right-click menu of its own. Installs Furl in a virtual PC over an earlier version, adds Furl Backup, uses both, right-clicks in Explorer, updates Furl while it's open and removes everything. Ten minutes, five more the first time with an ISO, and nobody has to do anything. Nothing is attached to your own PC (see `tools/virtual-pc.ps1`). Needs administrator rights, Hyper-V and the output of `build.ps1` |
| `.\tools\image-test.ps1` | After changes to drive images or shadow copies. Makes an image of a drive that is in use (a virtual disk as drive X:) and lets Windows mount the result. Then saves a folder on it with `furl s --shadow-copy`. Run it as administrator inside a virtual PC with Windows 10 or 11. It needs nothing else there but `furl.exe` and a folder with files: `-Furl furl.exe -Files FOLDER` |
| `.\tools\backup-test.ps1 -Iso FILE -Programs target\quick [-Setup FILE -Before FILE]` | After changes to Furl Backup's services, and before every release. In a virtual PC it installs both services and checks what people without administrator rights can do. Then it backs up files, a whole drive, a folder on a second virtual PC and to a server, crashes the services and restarts Windows. With `-Setup` it also tries the installer, first as an update of the one in `-Before` |
| `.\tools\restore-test.ps1 -Iso FILE [-Bios]` | After changes to `furl restore`, and before a release, with Windows 10 and 11, and with `-Bios`. A virtual PC makes an image of its own disk while it is in use and restores it to a smaller drive. Another one starts from that drive, compares all files, and survives a power failure. 20 minutes, and nobody has to do anything. Nothing is attached to your own PC. Needs administrator rights and Hyper-V |
| `.\tools\stick-test.ps1 -Iso FILE -Programs target\quick [-Bios] [-FromIso] [-From Folder\|Server] [-Locked] [-Used] [-Cut] [-More]` | After changes to the USB stick of Furl Backup, and before a release. A virtual PC backs itself up and makes the stick, and a second one with an empty, smaller drive starts from that, restores the backup, and has to start Windows. `-From`: the backup is on a drive, in a shared folder, or on a backup server. `-Locked`: its drive is locked with BitLocker. `-Used`: the new drive isn't empty. `-Cut`: the network, or the drive with the backup, is gone for a minute in the middle. `-More`: drives that must not become a stick, and a PC whose recovery environment is off. Needs a FurlBackup.exe built with `--features furl-backup-app/dev`, and 20 minutes |
| `.\tools\boot-test.ps1` | The same for a whole disk with a small Windows on it. Virtual PCs start from every version that comes out, with EFI and with BIOS. Run it inside a virtual PC that may have virtual PCs of its own. Needs administrator rights, PowerShell 7 and Hyper-V there |

GitHub runs `suite.py`, the lints and the fuzzer for every pull request. Every Sunday it also runs the long tests on `experimental`: the fuzzer for 20 minutes, then with guard pages and with the build for CPUs without AVX2, and the codecs under AddressSanitizer (`weekly.yml`).

Without Python, these four do nearly the same as `check.py`:

```
cargo fmt --all --check
cargo test --profile sizes
cargo clippy --workspace --all-targets --features furl-app/mock,furl-backup-app/dev,furl-tests/fuzz -- -D warnings
cargo fuzz --quick
```

### Where the tests are

Unit tests are next to the code they test. `crates/furl-tests/tests` looks at the engine from outside:

| | |
|---|---|
| `archives` | Whole archives through the public interface |
| `versions` | Archives that keep versions |
| `elsewhere` | All of `versions` again, with archives that lie on another PC: every request to them is counted and can take its time (`crates/furl-tests/src/elsewhere.rs`) |
| `server` | The backup server: what a hacked PC can send, connections that break, archives that aren't in order (`crates/furl-tests/src/server.rs`) |
| `served` | All of `versions` again, with archives on a backup server: PC, protocol and server work together, without a network |
| `images` | Drive images. Windows and Linux check the results |
| `restore` | Disks that are restored from an image, also to another size. `furl_tests::ntfs` checks the results without the engine |
| `codecs` | Each compression method by itself |
| `formats` | Archives of other kinds: made here, made by hand, old, hostile and damaged |
| `windows10` | All of `formats` again, with a system library that can do no more than the one in Windows 10 |
| `inside` | Threads, memory and mapped files |

Some variables change what they do. `FURL_TESTS=long` makes them thorough, `FURL_SEED=5` gives them other contents, `FURL_WITHOUT_7ZIP=1` leaves everything to Windows' own library, `FURL_OLD_LIBRARY=1` limits that library to what Windows 10 has, `FURL_ELSEWHERE=1` puts archives with versions on another PC, and `FURL_SERVED=1` puts them on a backup server.

One test in `crates/furl-cli/tests/cli.rs` starts a self-extracting archive. It needs `Furl.sfx` next to `target\sizes\furl.exe` and tells you if it's missing.

### What a test has to show

**Extract to disk and compare every byte with the original.** That something was packed, or how large the archive is, doesn't prove that anyone can open it. Furl 1.5.0 made archives that nobody could open, and hundreds of tests hadn't noticed: none of them had the same pictures in several places. So:

- **Put new kinds of data in several places, with different neighbors.** `a_folder()` and `with_relatives()` in `crates/furl-tests/src/relatives.rs` make such folders: copies with some files missing, with a different beginning, without an end, or several files in one, like a disc image. If you teach the engine a new kind of data, add it there and to `Kind` in `content.rs`. The test `files_in_several_places` and the fuzzer's stage `folders` then use it as well.
- **Test every level, with one group and with several** (`SmallGroups`), after adding files, and from every version. Each of these takes a different way through the code.
- **Test with files that are already there.** Whatever writes files also has to be tried over older ones, with a damaged archive, and cancelled halfway. Afterwards, each file has to be the old one or the new one, never gone.
- **Take your fix out once** and check that the test fails. This is how we found out that the reader, which accepts the damaged archives of 1.5.0, was hiding the very mistake that a test was for.
- **Be strict when writing, even where reading is lenient.** `can_be_opened()` in `archive/writer.rs` reads every new archive before it replaces the old one. What Furl forgives old archives must not be forgiven there.
- **Try other disks.** Not every disk can do what NTFS can. For a few hours before 1.5.6, Furl couldn't change any archive on a DrivePool pool, because it still had the old one open while replacing it. Nearly 350 tests on an ordinary disk had passed. `never_map` and `pretend` make tests on an ordinary disk behave as on others, and `tools/disks.py` tries real ones.
- **Take "went well alone" seriously.** `suite.py` repeats what has failed, because some tests wait too long on a busy PC. On GitHub, the run fails even if the second try goes well. But the two that said so before 1.5.6 had found something real: in one of thirty runs, and only under load, a change to an archive got lost. Look for the reason with many copies of the test at once. And if a test program crashed the first time, a second run says nothing about the tests that never got their turn.
- **Don't let a busy PC decide.** While a release is built, a lot of tests run at the same time, and something that usually takes a moment can take seconds. Give whatever has to be quick three tries (`in_time` in `crates/furl-tests/src/pauses.rs`). Never measure how long a pretended disk takes: it has a clock of its own (`BadDisk::takes`), and nobody waits for it.
- **Test things together, not only one by one.** A declined link, a missing drive and `--keep` each worked, but together they lost the last copy of a file. Anything that affects which files get into an archive with versions belongs in `links_and_all_else_together` in `tests/versions.rs`. It mixes folders, links, copies, drives that come and go, inputs with the same name, open files, cancelled jobs and more at random, and compares every version with a simple walk through the folders. After changes there, run `python tools/suite.py --only together --seeds 2-60`. The test cancels jobs after a certain time, so the same number can go differently on a busy PC. Its log lists the steps that led to a failure.
- **Let archives with versions grow old.** Some mistakes only hurt after versions have been deleted, and then others: Furl 1.5.0 to 1.7.1 could damage files that way, and no test deleted versions often enough to notice. `tests/versions/histories.rs` works with one archive for a long time. It changes, packs, renames and brings back files, adds and deletes versions, cancels jobs and damages a byte here and there, and compares everything with its own copy of every version. After changes to versions, or to how groups are packed, run `python tools/suite.py --only histories --seeds 2-60`.
- **Try many different contents.** Test contents are random but the same every time, so passing tests say nothing about one folder in thirty. Furl 1.5.0 to 1.5.2 couldn't remove some versions from an archive. 7 of 200 contents showed it, and nobody had tried them. Before a release, and after changes to versions, copies or packed files, run `python tools/suite.py --only versions --seeds 2-41` (six minutes), and the other groups with a few numbers. A failure names its number, and `FURL_SEED=number` repeats it, but only with the same build: machine code in the contents comes from the test program itself. If a test fails on GitHub but not on your PC, look for it with `--seeds 2-200`.
- **Keep the checks for overflowing numbers on.** The profile `sizes` and the fuzzer have them, along with every `debug_assert!`; releases don't. A size of -1 once got into a list of copies, and nobody noticed until the archive couldn't be read. Where a codec is meant to wrap around, say so with `wrapping_add`.
- **Never create a link to a drive, not even in a test folder.** Whoever deletes that folder later could empty the drive through the link. `where_links_lead` judges such links by their paths alone.

### CPUs without AVX2

[The engine's guide](../crates/furl-engine/CLAUDE.md#cpus) explains how this works. Few of us have such a CPU, so here's how to test it anyway:

- `tools/check.py` builds that version too and checks every instruction in the finished library. `build.ps1` and `build-linux.sh` do the same for everything we ship. If new code checks the CPU before using a newer instruction, add it to the list in `tools/no_avx2.py`, with the reason.
- `python tools/no_avx2.py test` runs all tests with that build, and `python tools/app-test.py --no-avx2` runs the app's self-test through the library. `pretend` makes a copy of a program that acts as if the CPU had no AVX2.
- `tools/windows-test.ps1 -WithoutAvx` runs Furl on a Windows with AVX turned off (`bcdedit /set xsavedisable 1`), where any AVX instruction crashes the program.
- On Linux, `qemu-x86_64 -cpu Nehalem` emulates a CPU from 2008, and `tools/linux/tests.sh` can use it. The QEMU in Ubuntu 24.04 (8.2) crashes with Rust programs, but 10.0 works, and Debian's package doesn't need to be installed (`dpkg-deb -x`).

### Linux

The engine, the command line tool, the tests and the fuzzer also build on Linux; the app doesn't. You need `gcc`, and for other kinds of archives `libarchive13t64` and `7zip` (their names in Ubuntu 24.04).

```
cargo test --profile sizes -p furl-engine -p furl-cli -p furl-backup -p furl-tests
cargo fuzz --quick
```

- **From Windows:** `tools/linux/tests.sh` in Git Bash builds all tests on Windows and runs them in WSL, in about four minutes. Nothing has to be installed on the Linux side.
- **Inside WSL:** copy the source to Linux's own disk first, with `rsync -a --delete --exclude /target /mnt/... ~/furl/`. Windows disks are slow there and are never mapped.
- **Does it still compile?** This tells you within seconds, on Windows:

  ```
  cargo check -p furl-engine -p furl-cli -p furl-backup -p furl-tests --features furl-tests/fuzz --all-targets --target x86_64-unknown-linux-gnu
  ```

The fastest code uses x86-64 instructions. On ARM64, `base/simd` has its own version of each of them. The feature `portable` uses those on x86-64 too: `python tools/suite.py --features furl-engine/portable` runs all tests with them, in a quarter of an hour. Do that after changes to `base/simd`.

WSL shares the processors with Windows, so use `tools/benchlock.py` for `wsl.exe` as well.

### Looking into crashes

If Furl only crashes under `cdb`, the debugger is at fault: it mixes up the AVX registers of new threads (see "Looking for mistakes" in [RESEARCH.md](RESEARCH.md)). Look for the mistake without a debugger, with `--guard`.

## Measuring

Run every timing, and everything that keeps all processors busy, through `python tools/benchlock.py [--limit S] [--memory GB] -- command`. It makes sure that only one of them runs at a time, gives it slightly more than normal priority, and stops it after 90 seconds unless you set another limit. It also undoes the very low priority that programs inherit from a background session. With that, timings mean nothing, and tests seem to hang while the disk is busy.

Never time a program built with the profile `sizes`. It checks every number for overflow and isn't optimized across crates.

| What you want to know | How to find out |
|---|---|
| What does a change to a codec do to sizes? | `python tools/lab.py sizes --tests runs,lz2,...` shows within seconds what each set gains or loses, to the byte. It replays what the archiver handed to each codec. Record that again with `lab.py record` whenever something before the codec has changed |
| And to its speed? | `python tools/lab.py keep NAME`, then `python tools/pairs.py OLD NEW`. Two builds take turns, block by block, accurate to half a percent |
| Do two builds make the same archives? | `python tools/same.py A.exe B.exe` |
| How much do whole archives differ, and can each be extracted? | `python tools/sizes.py NEW.exe OLD.exe`, in a few minutes |
| Is a change worth it overall? | `python bench/trial.py OLD.exe NEW.exe --sets NAME,... --levels 2,3 -n 5` shows size, both times and peak memory for each set. The builds take turns, and everything is extracted and compared. Add `--threads 4,8,16`, or `--data FOLDER --work FOLDER` for another disk |
| What about tables of numbers, which the sets hardly have? | `python bench/tables.py FOLDER` makes some, always the same ones. Try them at every level if you change `codec/columns` or how it's chosen |
| Is a whole program faster? | `python bench/ab.py a 9 silesia.tar "old\furl.exe -2" "new\furl.exe -2"` lets the builds take turns. That's the only way to see a few percent on a busy PC |
| What did the archiver decide? | `cargo run --profile quick -p furl-tests --bin blocks -- ARCHIVE [--each]` shows which method packed how much, and what was left of it |
| Where does the time go? | Build `furl.exe` with `--features trace` and run `FURL_TRACE=log.txt furl.exe a x.furl input`. `python tools/trace.py log.txt` then shows what every thread did, and when |
| Where does the memory go? | With the same log, `python tools/ram.py log.txt` shows how it changes over time, and which stage had how much at the peak |
| How fast is each codec by itself? | `cargo run --release -p furl-tests --bin bench -- files...` |
| How does Furl compare with 7-Zip and zstd? | `python bench/compare.py input...` shows size, time, memory, and whether `-2` reaches its goal. With `--quick` it takes the others' results from `bench/others.json` |
| And with CompressionAlgo? | `sh bench/compressionalgo/build.sh FOLDER` builds it for Windows, then run `python bench/compare.py --algo FOLDER/fast.exe input...`. It has no license, so measure it but take nothing from it |

### Test data

Judge a change by every set, not by the total. `bench/sets.json` lists them. Use the ones marked `tune` to choose, and those marked `check` only to confirm your choice. If you look at a `check` set while choosing, it's spoiled. That has happened to some of them: `go.tar` and `photos2` decided about limits.

So there are more, made by `tools/wide.py` from 600 installed programs and development kits, and from small public files (`bench/downloads.json` has their addresses, licenses and checksums, and `python tools/wide.py fetch` downloads them):

| Set | What's in it |
|---|---|
| `wide` | 173 kinds of data, 279 MB: CSV, SQL, fonts, textures, neural networks, programs for eight processors, camera RAW, maps, genomes, disk images and more. Each kind is a set of its own (`wide/csv`) and counts the same. `tools/sizes.py NEW OLD --sets wide` takes ten seconds per level. Until 28 December 2026 there were 162 kinds, so older results are about those |
| `micro` | The same with one file of each kind, 12 MB. Two seconds, for trying things out |
| `blind` | The same kinds, 246 MB, but other files from other sources. Only for finished changes: you have to name it, `blind.txt` next to the data records who did, and the tools only show the result for all of them together |
| `wide2`, `blind2` | 56 more kinds, 85 and 60 MB, collected on 29 December 2026 from public test files with free licenses: 3D models, scientific formats, databases, event logs, old Office files, whole Linux programs with symbols and more. They follow the same rules as `wide` and `blind`, and are separate so that older numbers for those stay comparable |
| `wide3`, `blind3` | 80 more kinds, 128 and 105 MB, collected on 30 December 2026: language models, e-books, drawings with layers, databases, chips, buildings, measurements, packages, disks, maps and more. They follow the same rules. Some folders only have parts of large files, as `bench/downloads.json` says |
| `tables` | What `bench/tables.py` makes |

Name the folder with the data once for all worktrees with `git config furl.data FOLDER`, or set `FURL_DATA`. Master copies are in `corpora\`. `python tools/corpora.py check` tells you whether the data is unchanged, and `restore` brings it back. The data isn't public, because other people have rights to some of it. [BENCHMARKS.md](BENCHMARKS.md) describes the sets well enough to build similar ones.

## Benchmarks

The README always shows current numbers. If you change size, speed or memory, measure again with `bench/compare.py`, and update `README.md` and `docs/BENCHMARKS.md` in the same change, with the version you measured.

Never write a measured number into these pages by hand. `--json docs/benchmarks.json` saves the numbers, and `python bench/evidence.py` turns them into all the graphs, tables and sentences in the README, on the `BENCHMARKS` pages and on the [dream sheet](DREAM-SHEET.md).

- Each page starts with graphs that anyone can read: plain bars from zero, each with a number, and a sentence or two about what they show. Tables are folded away below.
- All sets in one graph have to be measured with the same number of processors.
- The dream sheet lists everything where 7-Zip or zstd is ahead, with a plan for each. What has no plan yet shows up there by itself. Write the plan in `bench/behind.py`.
- If other people use the PC too, `python bench/when_quiet.py UNTIL FURL.exe` measures only while the rest of it is quiet.

## Releases

Only the owner of the project can make releases, because only they have the key.

The version number is only in `Cargo.toml`. What's new is in `CHANGELOG.md`, which the app shows, so write it as [CLAUDE.md](../CLAUDE.md#rules-for-every-change) says.

`release.ps1` builds the commit that is checked out in a separate folder on the system drive, tests it, and signs a manifest of the installer (version, size, SHA-256) with `keys/update-signing-private.pem`. With `-Publish` it pushes and creates the release on GitHub. With `-Quick` it only runs the app's tests, for a small fix that touches nothing else.

- **Try every release on the oldest Windows that Furl supports.** That is Windows 10 1809, or LTSC 2019. `tools/windows-test.ps1` does it with a trial version from Microsoft. An old Windows may not know something that Furl asks for, and its answer looks like any other. Furl 1.2.0 to 1.6.1 didn't start there on any PC, and nobody had noticed. Run it again with `-WithoutAvx`, because few of us have a CPU without it.
- **Build programs for other people only with `build.ps1`.** It builds `-p furl-app -p furl-cli -p furl-backup-app` and nothing else, and `furl-no-avx2` and `Furl.sfx` in folders of their own. cargo combines the features of everything it builds together, and the engine's `testing` feature, which can refuse memory, is only for the fuzzer. The script also removes the paths of your PC, including your user name, from the programs.
- **The installer works for everyone who uses the PC.** It leaves changes in Explorer, and what happens to an old copy, to the app, see [DESIGN.md](DESIGN.md).
- **`Furl.msix`, `FurlMenu.dll`, `Furl.png` and `FurlBackup.exe` are only in the installer.** The first three add Furl to the right-click menu of Windows 11, and the last one needs its services. A copy unpacked from the ZIP file couldn't use either.
- **Add examples for new formats.** A new version of the format, or a codec that writes something new, needs archives in `crates/furl-tests/tests/released`, made with the released program (`make.py` there).
