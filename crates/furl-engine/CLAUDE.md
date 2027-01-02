# The engine

`src/api.rs` is its interface, for the app and the command line tool. The modules behind it are public for the tests, and for the mark of the web, which the app needs as
well. Nothing unwinds across the interface. Whatever can fail behind it returns a `Res<T>` = `Result<T, Fault>`.

| Folder | What | Guide |
|---|---|---|
| `src/base` | what all stands on: threads, memory, failing disks, what the systems do differently | below |
| `src/codec` | the methods; they know nothing about archives | [codec/CLAUDE.md](src/codec/CLAUDE.md) |
| `src/archive` | the files: packing, unpacking, the format, archives of other kinds | [archive/CLAUDE.md](src/archive/CLAUDE.md) |
| `src/image` | images of drives | below |
| `src/card` | the graphics card helps to undo block sorts | below |

## Rules for all of it

**The same archive on every PC**
- The archive must be the same whatever the number of threads (`any_number_of_threads` in `tests/archives.rs`). No decision may depend on timing, thread count, or
  bytes in the slack.
- Blocks of memory are used again, with everything that stands in them. So whatever anybody looks at has to be written first, also what will not be packed: samples of it are looked at, and its words are counted (`memory_with_words_of_others`).
- Floating point in codecs: only IEEE operations with one possible result, no `mul_add`.
- Kernels take instructions from `crate::base::simd`, never from `core::arch`. On x86-64 these are the processor's own; elsewhere they are what `base/simd/own` makes of them, the same to the last bit. One that nobody has used before has to be added there, and compared in its
  `tests`. Threads hand something over with `Release` and `Acquire` or under a lock: x86-64 forgives it if somebody forgets that, ARM64 does not.
- Files are ordered by the UTF-16 units of their names (`sort_key`), which is not how Rust compares strings.

**Hostile input**
- Every number that comes from an archive is hostile, even with a valid checksum. New fields need checks in `Index::parse` or in the decoder, and a mutation in the
  fuzzer (`crates/furl-tests/src/bin/fuzz/vandal.rs`, `attacks.rs`).
- Check a number where it is read, not in the innermost loops: there it costs time and changes nothing.

**Memory that is refused, jobs that are cancelled**
- The code unwinds then (`NoMemory`, `Stopped`), as after a mistake, and `pool::attempt` makes a `Fault` of that. Tasks of the pool and the public functions go through
  it. A new thread, or a function that a library calls, has to do so itself. `panic = "unwind"` stays in the profiles.
- On Windows a thread needs a little memory of the C runtime the first time it unwinds, and the program ends if there is none. `attempt` sees to that before anything else (`system::can_unwind`), so whatever may unwind has to go through it.
- Lists that grow with the number of files or the size of a block use `base/heap.rs` (`add`, `gather`, `filled`, ...) instead of `push`, `collect` and `vec!`. Those end
  the program when there is no memory, and what it was making stays behind half done. For little things there is a reserve: when that is used, `heap::short()`
  ends the job. The fuzzer reports every request of 128 KB or more that nobody is prepared to see refused.
- Cancelling has to work within a fifth of a second. Tasks ask `Job::check()`, loops in codecs that take longer call `cancel_point()`, and what goes to somebody else's
  library goes there in small steps.
- Tasks also hear from `Job::check()` when their work is of no use any more, because the disk is full or the connection to the archive is lost: whoever finds that out calls `Pool::give_up`, and all of them end with that error.
- A pause works in the same places: `StopToken::stopped()` does not come back before it is over. So whoever asks it must not hold a lock that the window or the thread that reports needs, and
  whoever must not wait asks `cancelled()`. What measures the time of a job uses `Status::seconds()`, which leaves pauses out, and `while_asked()`, while somebody has to answer a question.
- `run_in_background()` lowers the priorities of the whole process, for processor, disk and memory. Never use `PROCESS_MODE_BACKGROUND_BEGIN` for that: Windows then leaves a process 32 MB of memory
  at a time.

**Buffers**
- They are readable `SLACK` bytes past their end, never more. Code that reads there does so on purpose.
- What is restored in its final place is never written past its end, because neighbouring pieces are restored by other threads at the same time. Decoders that may
  do that (`exe`, `lzp`) get memory of their own.
- While a task is in an `Arena` (`enter`), all memory comes from there and has to be back before the next one. What outlives the task, such as a finished payload,
  is made under `memory::outside()`. A task of several steps that need nothing of each other puts each in a `stage()`: then they use the same memory, and not one after the other.
- Blocks from `base/memory.rs` that come back wait for whoever asks next. Before the system is asked for a new one, those that have waited longest go back to it (`give_way`), as much as is asked for. Working memory that nobody needs after a step belongs
  in a `Stock` that ends with this step, or it stays until the end.

**Disks that fail**
- A disk that fails under a mapped file raises an exception that Rust knows nothing of. `base/disk.rs` catches it within `attempt`, and leaves the code in between without
  dropping anything: nothing that others wait for (a lock, a `OnceLock` being filled) may be around it.

**Speed**
- First-touch page faults and memory bandwidth cost as much as the algorithms. Take working memory from a `Stock`, an `Arena` or a `PerThread`, and big buffers from
  `Buffer` (recycled by `base/memory.rs`), and give them back as soon as possible.
- A step that needs a good deal of memory takes it from the arena of its task, inside of a `stage()`: the next step gets the same pages, which are there already. What has to
  last longer is taken before that, or `outside()`.
- Short steps that wait for each other must not stand behind long tasks. `Pool::each_while` puts them in the queue before the caller hands out anything else, and as long as
  somebody has a `keep_some_free()` an eighth of the threads does nothing but what is urgent.
- Nothing big in a plain `thread_local!`: the system destroys those of all threads one after the other.
- Whatever changes the address space (mapping and unmapping files, big allocations, vectors that grow by megabytes) stops all other threads that need a fresh page. Do it
  once and early, never per block. The trace shows it as stages that are "running" much less than 90% of their time.

**Systems**
- What Windows and Linux do differently stands in `base/system` (memory, threads, processors, failing disks, ciphers, libraries, old character sets) and `archive/io`
  (files, mappings, names), each with a folder `windows` and a folder `linux` that have the same functions. For the tool that is `console`, for the tests
  `furl-tests/src/system` and `bin/fuzz/system`. All the rest does not ask where it runs. If it has to do something differently there is a constant for the
  reason: `CASE_MATTERS`, `HAS_LINKS`, `HAS_MODES`.
- The same files make the same archive on both, up to what only Linux has: rights that are not the usual ones, links, and names that Windows does not take
  (`archive/attributes.rs`, `io/linux/names.rs`).
- The program for Linux runs with glibc 2.17. What came later does not link in `build-linux.sh`, although `cargo build` on a new system takes it: go through
  `libc::syscall` or `dlsym` then. `tools/linux/glibc-2.17.txt` lists what is there.

## CPUs

We build everything for x86-64 twice: once for CPUs with AVX2 and BMI2, and once for those that only have SSE4.2 and POPCNT (`--config .cargo/no-avx2.toml`). Both make identical archives; the second build is 10–20% slower.

- **The programs check the CPU before any other code runs** (`base/processor.rs`, `look_at_processor` in `base/system`). Without AVX2, `furl.exe` and `FurlApp.exe` load `FurlNoAVX2.dll` into their own process and call its only function. On Linux, `furl`
  replaces itself with `furl-no-avx2`. That file has to be in the same folder and from the same version. The check only uses instructions that every x64 CPU has, so nothing may run before it: no constructors, no `static` that needs a function.
- Ask the CPU what it can do, never Windows, because older versions don't know: up to 1.6.1, Furl didn't start on Windows 10 1809 to 1909.
- **`Furl.sfx` and `FurlMenu.dll` have no other files to fall back on,** so we only ship the second build of them.
- **A single newer instruction crashes the program on such a CPU, and we wouldn't notice.** Kernels can't use one by accident, because `base/simd/own/sse.rs` lists every intrinsic they may use and anything else doesn't compile. If you use `core::arch` directly, or add a
  library that does, check the CPU first (see `sha256.rs`) and add it to `tools/no_avx2.py`, which checks every instruction in the finished programs.
- Icons, manifest, command line and `current_exe()` come from the program that was started, even when the library does the work. `main()` of the app and the command line tool is in `lib.rs`, so both builds share it.
- `python tools/no_avx2.py test` runs all tests with the second build, and the command line tests again through the library. Run it after changes to `base/simd`, `processor.rs` or the way the programs start, and before a release.

## Images of drives (`src/image`)

`furl m` and `furl restore` are experimental. Furl Backup saves and restores whole PCs with the same code.

An image is one large file in an archive that keeps versions: a virtual disk (VHDX), which nobody ever writes to a disk before it is extracted. `Image` makes it up while
the `Writer` reads it (`io::MadeUp`, `Found::made`), so versions share what they have in common like those of any large file. `table.rs` finds the partitions
of a disk, or makes a table around a single volume; `ntfs.rs` says which clusters are in use, and takes out `pagefile.sys` and the like; `vhdx.rs` has what stands in
front of the blocks, and reads virtual disks of others. `volume.rs` and `shadow.rs` are for drives that are in use, on Windows alone: that takes administrator rights.
`moment.rs` has nothing to do with images: it makes the shadow copies from which a version of folders reads its files (`CreateOptions::shadow_copy`), see the guide of `archive`.

**A whole disk that is in use** (`of_disk_in_use`, `furl m ... --disk`) is what a PC needs to start again. All volumes on it are copied at the same moment, and `InUse` reads from the copies what lies in them. The rest comes from the disk itself: the
tables, the partition for EFI, which Windows cannot copy, and everything it does not know. If a small partition for repairs has no room for a copy, only volumes that people see are copied. Of what belongs to no partition 16 MB are taken at either end, and everything that says where the partitions are, wherever it lies: `table::look` notes all places that it reads, and without one of them the image has other partitions, or none. But if nobody knows the table, or Windows has a volume
where it shows no partition, all of the disk is in the image: it may be of a kind that Furl does not know. The image has the name of the first drive on the disk, because the numbers of disks change.
What Windows cannot copy at all, such as drives with FAT32 or those that are spread over several places, is read while others may write to it, and `ImageInfo::in_use` names it. That Windows does not answer is never taken for a no: if it does not
name the drives, or not say whether it can copy one, there is no image, and if it does not say where one lies, that one is named as well (`on_disk`). An image with such a drive may be damaged there, so `Stats::stale` keeps `--keep` from forgetting earlier versions, and the command line tool says so even with `-q`.

- A file that is made up (`MadeUp`) has to be the same whenever and in whatever order somebody reads it, if it says that it `is_still`: the `Writer` reads some parts several times. What is random in
  it is made once, in `Image::of`. One that is not still, like a whole disk in use, is read once.
- **The map of a volume only says what is free if its log is finished** (`journal::map_is_complete`). Windows writes into the log that a file has got a cluster, and into the map only later. So of a volume that nobody has closed, such as that of a virtual PC that was switched off, all clusters are in the image, and all are
  written to a drive. What Windows has copied is always complete (`Disk::is_copy`).
- **The next image only reads what may have changed** (`since.rs`, `image_since`). What is taken over by mistake is a damaged backup that nobody notices, so whatever isn't certain is read. The head of `since.rs` has the rule. Whoever changes it adds a case to its tests in which the contents change and only that one sign tells. Why it is like that:
  - What the entries in the table of files are compared without: their place in the log and the marks at the ends of sectors, because these also change when other files do, and the time of the last reading, because Windows would otherwise have files read only because somebody has opened them.
  - A file has to have been closed when the version before was made (`CLOSE`). NTFS makes one entry for the first change and none for those that follow, also if a file is mapped and its handle was closed long ago.
  - The journal can be short: 32 MB were three hours on a busy PC. So nobody relies on it having everything. Between two images, a file's own entry tells whether there was another one in the journal, as it has the number of the last (on a Windows 11 all 19,361 files with entries agreed). Whether somebody may still have a file open needs the journal back to the start of Windows, or a `Position` from before that.
  - What can change without an entry in the journal is never taken over. The head of `since.rs` has the list with the reasons, and `Names` knows it by what a file is called and what lies beside it: a file of the registry has a `.LOG1` of its own. A file that has the attribute "system" itself is one as well: drivers that write past NTFS give it to theirs, so that nobody moves them (Veeam's `.vct`, found by a check on a real PC). That of its folder is no reason. Whoever adds a name adds it to `who_writes_past_the_journal`, and whoever takes one out has to show why it can't change without an entry.
  - Folders and other metadata change without an entry. If that is no more than a quarter of a megabyte, it is read, and its digest counts. Otherwise all of that megabyte is read.
  - **What vouches by its contents has to be the same when it goes into the archive** (`Facts::is_steady`). Everything in a shadow copy stands still but for one thing: the file in which Windows keeps the old contents for that very copy. In a real Windows it changed between the first look and the reading, so the next image took over something else than what there was. That's also why a megabyte with anything from `System Volume Information` in it is never taken over.
  - A file that was written to within 15 minutes before the copy is read once more the next time (`SETTLED`). Nobody has seen that this is necessary.
  - When Windows started comes from its own clock. If somebody has set that since then, older entries don't count as closed.
  - `Known::missed_at` says where a check has found a change that was missed: the megabyte, the files in it and their last entries in the journal. Start there.
  - `Known::reasons` says why the rest was read, one reason for each megabyte. Whoever wants later images to be quicker starts with the largest one.
  - Everything comes from the shadow copy, the journal too. With two copies and 2,371 files changed in ten ways, none was missed, so nobody reads the journal of the drive itself.
  - What writes to the drive past NTFS leaves no trace. Only `Since::Check` finds that, and whether Windows was shut down properly the caller has to know.
  - The archive doesn't know anything of this. `MadeUp::as_before` tells the `Writer` which megabytes it can copy, and `Older::unread` only takes those whose blocks aren't damaged. There are zeros in memory then, so nothing may be stored from there (`lay_over` in `writer.rs`). These zeros cost nothing, and that has to stay so, as it can be 200 GB: they come from the system (`Buffer::with_zeros`), nobody fills them in, and nobody looks at them (`Survey::is_blank`).
  - Where the time went is in `Stats::times`, and Furl Backup writes it into its log for every backup. A drive is asked through several handles (`Device::next`), because Windows answers one question at a time for each.
  - If the disk can't read a place (`is_refusal`), that drive is skipped and named, and the others get their new version. Any other error while an image is read ends all of it, as Windows can give up a shadow copy at any moment.
- No test and no fuzzer opens a real drive or partition. Volumes for tests are files; `crates/furl-tests/tests/images/make.py` makes them on Linux, and says itself which
  clusters are in use. `tools/image-test.ps1` tries the rest with a virtual disk of its own, and `tools/boot-test.ps1` starts virtual PCs from images.
- Only `restore()` writes to a drive, for `furl restore` and the USB stick of Furl Backup, see below. What comes out of an archive otherwise is a file.

**A whole disk comes back** (`restore.rs`, `furl restore`, hidden and experimental), also onto a smaller or a larger one. Like an image, the new disk is made up while it is read, so nobody has written a byte when something turns out not to work:

- `plan.rs` says where the partitions go, and knows nothing but numbers. All of them stay, in their order. The largest volume with NTFS gives or takes the room, and only what lies behind it moves, by whole megabytes: with the older kind of table, Windows finds its partition by the place where that begins.
- **A drive of the same size or a larger one is never refused,** unless its sectors have another size: Windows wouldn't start from it. If something may not move (a dynamic disk, or with the older kind of table a second Windows, the marked partition, and what BitLocker has locked) or isn't understood, a larger drive gets every byte where it was, and the rest of it stays free. Nobody finds a drive with exactly the same size.
- `table.rs` writes the table once more, with the same numbers and names. Both copies of the newer kind, and what older programs look at.
- `smaller.rs` gives a volume another size. From some cluster on, everything in use slides to the front, in the same order, until nothing free is left in between. So no run is cut in two, no number in a record needs more bytes, and there is never a record without room. **Never move anything towards the end or out
  of its order**, or that is no longer true. Everything about the volume has to be understood first: each cluster in use belongs to one file, and the map says the same. The new one has to pass the same test. Where something goes (`place`) and where contents come from (`origin`) are calculated in two ways, and `is_right` compares them, the last cluster of every stretch included: reading back what was written doesn't notice contents from the wrong place.
- `journal.rs` looks whether the log is finished. If it is not, Windows writes the last changes into the old places when it starts, so such a volume keeps its size. The log is never emptied or changed.
- **Whoever adds something here asks what else knows a place on the volume.** What was looked at, and why it does no harm, stands in docs/RESEARCH.md ("A disk that comes back smaller").
- **Before anything is deleted, everything that will be written is read once** (`Writing::try_it`), through the same plan as the writing: the same pieces, and the volume with its new size. Every block of an archive has a checksum, so a damaged backup is found while the drive still has on it what it had. `skip_check` leaves that out. Whoever makes a new plan
  for a drive puts it into `Parts`, which both steps use.
- A drive is erased in an order that never leaves a half-finished one that looks complete: the old table goes first, the new one comes last, its first sector at the very end, and everything is read back before that. `archive/io/windows/drives.rs` says which drives must stay, locks the volumes on the one that goes, and then takes the partitions off it: as long as an old volume still has its letter, Windows asks people whether it should format what is just being written.
  **The number of the drive that Windows names for a file isn't always the one that it lies on.** It can be a storage pool, a pool of another program such as StableBit DrivePool, or a virtual disk in a file, and a path can lead back to this PC through the network. So `whereabouts` only believes it if the file system is one of Windows
  and the drive has a real connection. Otherwise, only a drive with nothing on it can be erased. Windows shows nothing at all on a drive in a storage pool, and maybe not all drives of a dynamic disk, so the table of the target is asked as well (`HasOnIt`). That a volume in use can't be locked is the last line of defence, and not a reason to leave this out.
  The same code writes to a file, so the tests try all of it but for that one module, and a drive in memory fails after every single write.
- `furl_tests::ntfs` reads volumes without the engine and compares them. Use that, and not the engine, to say that a restored volume is right. `tools/restore-test.ps1` does the rest with whole PCs.

## The graphics card (`src/card`)

It helps to undo block sorts if an archive has 700 MB of symbols or more in blocks of at least 4 MB (`LIMITS`). A thread of its own opens it while the job goes on
(`Help`), and it gets blocks as soon as it is there: `Decoder::send_to_card`, `wait_for_card`. Every block that comes back is checked, and after the first mistake
the processor does it all. `Helper` is what the unpacker knows of it; `vulkan.rs` is the real one, and `Pretended`, in the tests and the fuzzer, makes all kinds of
mistakes.

- Programs have to ask for all this with `allow_card()`: `Furl.sfx` does not, and so has none of it inside.
- What runs on the card is `unsort.comp`. After a change to it, compile it with the SDK of Vulkan, and commit both:
  `glslc --target-env=vulkan1.3 -O unsort.comp -o unsort.spv`.
