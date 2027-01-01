# Archives

How a folder becomes an archive and comes out again. The rules of [the engine](../../CLAUDE.md) go for all of it; `docs/FORMAT.md` has every byte of the format.

| Word | Meaning |
|---|---|
| group | up to 256 MB of the stream of contents, packed on its own |
| piece, block | what is left of a group is cut into pieces; a block has one or more of them, and a payload that one task makes and undoes |
| live bytes | long repeats are taken out of a group first. Everything behind that (extents, pieces, blocks) counts in the bytes that are left; `LiveMap` (`index.rs`) translates to raw positions |
| far copy | a copy from an earlier group |
| hole | a stretch of a group's memory that is no file's own, or that is made again in the end. Nobody may copy from there |
| lane | one kind of data (text, tables, programs, samples, photos, stored) on its way through the thorough way |
| vintage | which state of the codecs a group was made with |

## Packing (`create.rs`, `writer.rs`)

Scan folders, order files by type and name, cut the stream of contents into groups of 256 MB (192 for the thorough way, if there are several). A first look at every 64 KB
(`Survey` in `classify.rs`) and sampling for repeats (`repeats.rs`) come first; `-1` and `-2` only look at samples of a group that lies in one big file.
`encode_group` takes long repeats out and goes on in one of two ways:

- **Direct** (`direct.rs`, `-1` and `-2`): the samples decide how everything is cut and coded. Then each block is a single task, from the file or the group's memory to the
  finished payload, the longest first, in memory that the task before has used (`memory::Arena`). If a group lies in one big file, nothing reads it as a whole:
  every task reads its own piece and makes the checksum of that part of the file along with it.
- **Thorough** (`thorough.rs`, `-3` and `-4`): lanes run side by side; each is a chain of `Pool::each` loops driven by a thread that only waits.

`Level::Ultra` does what `Level::Maximum` does (ask for `level >= Level::Maximum`), but text may go a third way, piece by piece (`Coder::judge`): sorted, LZ, or foretold by many contexts (`codec/mix`), if that saves
3 to 5%, the more text there is the more (`against_mix`). It takes many times as long, also to unpack. A small sample is asked, and a larger one where that leaves it open (`is_open`). But samples can be wrong by half: they don't see what comes again far away, nor what sorting makes of 16 MB
(mixed blocks have 4 at most). So all of the text is also packed as Maximum does it, and once more with the better way for each piece if that promises half a percent (`Coder::settle`). The shortest one counts, so Ultra never makes more of a text than Maximum. Mixed text is cut into at most 32 blocks
that take equally long (`cut_evenly`), whatever the number of threads; they know nothing of each other, so repeats between them are taken out as copies (`copy_between`).

Up to 2 MB of text (`LITTLE`) are not judged by samples, from `-2` on: they go all ways at the same time, and the shortest counts (`Coder::all_ways`). If the short codes for words leave 80% of the text or more, LZ also gets it with its words as they were, which is better for tables of numbers; if that wins, there is no dictionary. Whatever is still open is packed by a `Coder` of its own (`in_these_ways`), with its own `Job`, `Sequence` and list of late copies: what a lane
leaves behind outside of its blocks has to go into one of these, or the ways that have lost leave it in the group as well.

Blocks of the stream for LZ are also foretold bit by bit at that level (`codec/foretell`), both in full, and the smaller one stays if it saves 1% (`lz_stream`). Such a block copies from nobody, but those with LZ may copy from it, as from any other: `Codec::is_in_stream`.
What is sorted goes through both coders behind the sort (`sort_and_code`), and the block gets the one that makes less. Samples do the same, so that `judge` compares what really comes out.

`-2` goes the thorough way, too, with smaller settings (`STANDARD`), where that hardly shows in the time. Tests change these limits to see all ways at work (`group::PATIENCE`):
- everything, if there are no more than 8 MB in all (`few`): that usually takes 40 to 70 ms longer;
- everything, if files have 48 KB or less on average, because to open them takes longer than all else;
- in haste (`MUCH`) what takes several groups, if files have 2 MB or less on average, but for groups that are full of packed data;
- else the text, if there is no more than 64 MB of it (`encode_little_text`).

More text than that goes the direct way, sorted in blocks of 2 MB, a task for one thread each. Only where most of it is prose they have 8 MB (`Plan::add_text`): other text gains less than it costs. Their steps are for all threads that have no block to begin (`make_large`, `Coder::sort_large`), as there are fewer of them than threads.

`-1` gives its blocks to the quick codec, but if files have 48 KB or less on average to LZ with the quick search and the better coder (`SMALL_FILES` in `direct.rs`).

**Up to 16 MB of binary data in a group** (`Tuning::few`) are divided into parts of 512 KB, once machine code has been found, so that each part gets its own answer (`Work::divide`). Neighbouring parts with the same answer become one
piece again (`Work::join`): if all agree, the archive is the same as without this. At the highest levels each part is tried as a whole then, instead of 128 KB from its middle.

**Random values that come again far away**, as in lists of keys, show in no sample. The survey marks some places in all that is not text, and `Recurring` counts how many of the
marks stand elsewhere as well; such pieces (`Fate::Scattered`) go through LZ as one stream, also in the direct way (`encode_scattered`).

**Tables of numbers** (`codec/columns`) are looked for in every piece that is neither a program nor samples (`Pieces::find_table`), and go to the lane for samples. Programs are full of what looks like a table, so `columns::find` gives up as soon as it can, and `Trial::is_table` is hard to convince where LZ
finds a lot: if a small sample leaves that open, a larger one decides (`is_table_in_more`), but in the direct way whoever packs the block tries both (`Work::is_open`), and at `-1` several that will share a block are tried together (`Neighbours`). Rows that come again far away, and several versions of a table, show in no sample; there `Recurring::saved` says what LZ would find if it saw
everything.

`pieces.rs` has what both ways need: cutting, trying samples in several ways (`decide`), payloads, and `Sequence`, which gives finished blocks their final order and lets the
writer have them while others are still being compressed. Groups overlap (`Flight`): the next one starts when the current one has hardly more left to begin than there are
threads (`RawGroup::nearly_done`).

## Copies from earlier groups (`earlier.rs`)

If an archive has several groups, each is also searched for what earlier ones have. Those are not in memory any more: `Knife` cuts all contents into pieces of about 1 KB, at
places that depend on the content alone, and `Earlier` keeps a fingerprint of 128 bits for each and where it came first. Pieces that come again are copied from there; what
repeats within the group itself is found in the same way, instead of by sampling. For the thorough way `Reading::fill_up` adds files to a group until 192 MB are left
besides the copies. Groups are loaded one after the other, while the one before is being packed, by threads that do nothing else (`Reading::readers`), so that the pool never
waits for the disk.

`read.rs` looks ahead which stretches of a group later ones need (`Lending`), sets them aside when it has been restored, and restores them once more if there is no memory for
that (`KEEP_AT_MOST`). Small files are written and closed by threads that do nothing else (`OfGroup::writers`), as the system holds up whoever closes a file. Tests make groups small to have several (`GROUP_SIZES`, `SmallGroups`); then files are also mapped from a smaller size on, or half of the ways
would never be seen.

## Files that are packed already (`opened.rs`, `codec/replay`)

`-2` and `-3` open streams of DEFLATE that lie in files (ZIP members, GZIP, PNG, programs with such data), the pictures of GIF files, and bytes that stand there as letters (`Kind`). Their contents and *notes* come into the group behind all its files,
where they are found as copies or packed like anything else; the packed bytes become holes and are made again in the end (`Decoder::make_again`). `opened::find`
follows the streams and decides, `Found::open` takes the notes.

Notes may take a third of the packed bytes. If they take more than a twelfth, a sample of the content decides whether opening the stream pays off; if not, it still stays open unless there are mistakes in it for sure (`Stream::has_mistakes`), because the sample knows nothing of numbers. PostgreSQL puts five
bytes after every 4 KB of a stream, and DEFLATE finds its way back after each of them: the content is nearly right then, but takes more than the packed bytes did. With a table of 512 bytes after every 64 KB, as in compound files, it still takes far less.

`-2` only opens what is worth its time (`the_best_of`, `Thrift`; the limits are in `group::PATIENCE`): streams with the least content for a packed byte come first, their sizes
come from headers, and contents go right behind the files. If there is little in all (`few`), all packers that could have made a stream have a go, not just a few, and the lines of pictures lose their filters; only strange packers are left to `-3` (`replay::Effort`). A group has two sizes then: `raw_size` is what belongs to files, `whole()` all it has in memory; `start`
counts the first, `held` the second, and far copies count in `held`.

**Letters** (base64, hexadecimal numbers) become bytes first (`read_letters`), and what is packed in these is looked for as if every `Text` was one more file, behind the others: a `Stream` whose `file` is no smaller than the number of files lies in a text. All packers are found out together. Then `Text::join` puts
the bytes and the contents of what can be made again into one content, and the notes about the streams into the notes about the letters: index, versions and readers know nothing of streams within streams. There was room for more than that takes, so everything behind it moves up (`Batch::close_gaps`).

At `-3` pictures from PNG files lose the filters of their lines (`codec/lines.rs`) if that makes them smaller: `undo_lines` gives up to 1 MB of neighbours one answer (`classify::is_better_without_filters`),
because variants of a picture have to go the same way. Then the filters of all lines lie there first and the dots behind them, which are samples of a known shape (`Known` in `sounds.rs`, like sounds).
`Remake::picture` says so; positions count as if the filters were still there, and `Remake::needs` tells what of the group it takes to make a stream again. A group without such pictures is written as before.

## Photographs and sound

`-3` looks for JPEG pictures (`photos.rs`), also inside of other files, and undoes their Huffman code.

What the head of a WAV or AIFF file says about its samples is taken as it is (`sounds::find`; `-3` looks everywhere, `-2` at the beginning of files and of what TAR files have
inside), and `-2` does not even try anything else for them. A header that claims more samples than the file has only counts at the start of a file, because programs that record sound contain
one. If LZ looks better for a sample of a sound, `-3` tries 256 KB from all over the piece (`classify::try_sound`). A sound can also end early (`sounds::end_at_photos`): every byte belongs to one lane,
whatever headers say. As a safety net, a block of numbers that comes out much larger than its sample promised (`is_no_promise_kept`) is also packed with LZ, and the smaller result is kept. Pieces end where big files do, also those inside of TAR files (`tar.rs`, `Border`), and at `-2` no sample of
one large file decides about another.

## Unpacking (`read.rs`, `decode.rs`)

Blocks are read when their turn comes. If a group lies inside one big file the results go straight into a mapping of it; one thread touches its pages ahead of the others, and
finished parts are let go of while others are still in work (`Needed`). Otherwise data goes to its file as soon as it is there. The order of work is up to an `Agenda`
(`base/agenda.rs`): the longest tasks first, but whatever a finished one leads to before the next long one, and block sorts as soon as an L3 cache has room for their
tables; threads with nothing else to do join them. There are no phases with a wait at their end.

**A test restores the same megabyte of a file only once** (`proven.rs`, `Way::once`): later versions of a large file consist of copies, and if a megabyte comes from the very same places as an earlier one, that one's checksum counts for it as well. It is made from what was unpacked in this very run. Every file still has to have its own checksum, and every block is still unpacked. Only the first pass does that: as soon as
anything is wrong, all files that are left go the usual way, so the same ones are named. Whoever wants the contents never gets there.

All of that takes it for granted that the archive is in order, and ends at the first mistake. If the target keeps a list (`Target::keeps_a_list`: extracting and testing), `salvage.rs` goes on then: `lost_blocks` finds what is wrong in the group where it
happened, the index tells how far that reaches, the files that it reaches are refused, and all that are still to come go the same way once more. So nothing about damage belongs into the usual way. Whoever checks what Furl itself has just made
(`read_back`), or compares with old contents (`older.rs`), keeps no list, and hears of the first mistake: that must stay so.

Damage in a stored block doesn't tell which of its bytes are wrong, so the files' checksums decide there. The same goes for packed files that are made again from such bytes: once the damage is known, one that can't be made again
leaves zeros behind instead of stopping the group (`Ends::goes_on`). Otherwise Furl would have to find it by trying files in ever smaller batches (`MOST_TRIES`), and refuse intact files if that takes too long.

Data that the disk can't read (`io/refused.rs`) counts as damage. Readers get filler bytes in its place, and the checksums show what is lost. Nothing is tried twice, because each try can take seconds. If nothing could be read for a minute, what comes next is passed over, but only from a place on that is refused itself, and never what somebody has read already (`pass_over`). A disk that dies refuses a place that it could read a moment before. Then `Refused::changes` is another number, and `salvage.rs` looks at the group again instead of taking files for lost that aren't. What lies between two bad places can be other files, so it's read as well, until refusals there have taken a minute in total (`Refused::between`). Code that changes an archive in place opens it with `Container::to_change`, which
stops at the first read error: the disk may be able to read the newest version again tomorrow, so nothing may overwrite it. `versions_on_a_disk_that_is_away_for_a_moment` tests this for every kind of change.

## Versions (`ledger.rs`, `versions.rs`, `older.rs`, `forget.rs`)

An archive that keeps versions grows in place.
- `ledger.rs` has the two pages that take turns, the sheets, and `Book`, all that is known of versions.
- `versions.rs` makes another one, for `snapshot()` as well as for `update()`: `sort_out` finds what has not changed by size and date, the rest goes through the `Writer`, always
  by way of `fill_up`.
- `older.rs`: `Older` says what earlier versions have of these files: whole files under any name (`find_whole` unpacks the old one and compares), large pieces by
  fingerprints, and what lies in between by comparing it with the older self of the file byte by byte (`OldFile`). What is packed in files is looked up by its
  large pieces (`see_contents`). Old groups are unpacked several at a time (`Restored::new`): within one, blocks often have to wait for each other. How many depends on the memory that is free, and nothing that comes of it does.
  A file that is made up can say where its older self lies, megabyte by megabyte (`MadeUp::in_place_of`). Then nobody has to guess, neither around the same place in the file nor beside what is known (`each_neighbour`).
  **No new version relies on a place that is damaged, as far as somebody has time to look** (`READ_AT_MOST`): a fingerprint only says what was stored there. So `leave_out_damaged` looks at the checksums of the blocks before anything is copied from them, and
  whatever lies in a damaged one counts as new. For images that say what nobody has to read, `Ahead` does it beside the work on the groups, with threads of its own: its `plan` says before the first group which blocks these are, so it is always the same ones, and
  whoever needs one that is `pending` waits for it, but never longer than there is an `Ahead`. So that has to belong to what the thread is going to do, and not begin in there: without memory the thread ends before its first step. What is left of the limit goes to reading back the new files, which `finish` in `versions.rs` does. Whoever finds damage calls `note_damage`, so that people hear of it and `--keep` deletes nothing this time.
- `forget.rs` takes versions out: `what_is_needed` goes through the groups from the last one on, `renew` packs one once more in place, `close_gaps` moves payloads.

- `recheck.rs` says whether an archive is still what was written, without unpacking it, and can go on where it was interrupted. Each group has a number made of where it lies and what it should have there, so one that `forget` has moved is read again. Whether a block is good, everybody asks `Container::is_good` or `Block::is`. The same damage has to lead to the same answer
  as `Archive::test`: a test damages all kinds of places and compares the two. Damaged fingerprints are in neither: the next version leaves them out.

**Somebody can open an archive while a version is added to it.** So whoever only reads asks for the size of the file after he has read the pages, and not before, and looks at a page that makes no sense a second time (`open_book`, `settled_pages`). Otherwise the newest version would look damaged to him, and with a password nearly always, as the key takes a while. Whoever changes an archive locks it before he looks at anything, and `forget` needs it alone.

Whatever such an archive is changed by, `turn_page` is the only thing that makes it count, and before that it reads back the page itself (a number beyond its limit would make the whole page unreadable) and what is `Fresh`: new sheets, and the files of a new
version as far as `READ_AT_MOST` goes. It also has the header say that the archive takes this version of the format (`renew_header`), before the page counts: an older Furl
would take what it cannot read for damage and write over it. A header that is only half written would cost all versions, so its copy goes to the disk before it. Whoever wants the header of a file asks `Header::read`, which knows the copies. `renew` compares checksums before and after, because the only other copy is about to go. Whoever opens an archive says how versions
are read (`container::Versions`): `open_own` does without, so `Furl.sfx` does not have any of that inside.

**Files from shadow copies** (`CreateOptions::shadow_copy`, `image/moment.rs`, `io::Copies`): `Found::source` and all messages have the path on the drive, and `Found::here()` says where the file is read. Whoever opens, lists or asks something that was found goes through `here()`. What only the drive itself can tell stays with `source`: where links lead, which file the archive is, and whether something was deleted. A link can lead to another drive, so everything behind it gets a way of its own.
The copies are made after `began`. Otherwise the next version would take a file for unchanged that somebody has changed in between. A drive without a copy is read as it is, and `Stats::without_copy` names it, also if only a link leads there.

Every version says which Furl has made it (`Edition::by`). When a mistake turns up that some release has made in the contents or names of a version, the next one can tell from that which versions have it, and read these files again.

## Archives on another PC (`io/elsewhere.rs`)

`mount(path, made)` gives a path to a file that lies somewhere else, and every function of the engine that takes a path takes this one as well. `MadeUp` says what the file has to be able to do: read, write, flush and change its size. Only Furl Backup mounts anything. As long as nobody does, that costs a look at one
flag for each file that is opened.
- An archive with versions needs no more than that, as it grows in place. The first version is no exception there: `begin_there` writes the header and two empty pages into the empty file, all at once, and then it's a version like any other. If it's never finished, the empty pages stay and say so (`has_nothing_yet`,
  `NO_VERSION_YET`). An archive without versions can be read, but not changed: that would take a new file in its place.
- **After the first request without an answer there are no others** (`Opened::gone`), neither to read nor to write, until somebody opens the file again. So a connection that breaks ends the job soon, everybody hears the same reason, and no page is ever written after something else got lost. What the job has written by then stays behind the end: the other PC cuts it off.
- What lies in front of everything that this job has written can't change, so payloads that were read from there are kept in memory for the second time (`read_lasting`): comparing takes them and reading back does. What the job has written itself always comes from over there.
- **This PC can't keep others from changing the archive.** The other PC has to: one who writes at a time, and nobody moves anything meanwhile. `turn_page` looks once more whether somebody has turned a page (`Fresh::is_next`), but by then something may have been written over. A page must arrive as a whole or not at all.
- What the disk of this PC has under the same path is something else: whoever looks at the file of an archive in another way than through `File` asks `is_elsewhere` first.
- **A backup server lets nobody else write the beginning of an archive.** It makes the header and the empty pages itself, and `begun` finds them there. What may count in such an archive is up to `furl-backup`, which opens it with `Container::newest` and never goes on from an older state, and
  reads a page from the network with `Ledger::of_page`, which has to be what this Furl would write, to the last bit.
- `tests/elsewhere.rs` runs all tests of `versions.rs` on such archives, and `versions/on_another_pc.rs` breaks the connection at every single request. Nothing else is needed for a new test: `pretend_elsewhere` takes every archive that keeps versions.

## An archive or an image of a drive in an archive (`inside.rs`)

`backup.furl/C.vhdx` is a path like any other: if nothing is found there, `open_there` looks whether a file lies on the way, and opens that as an archive. `Inside` reads one file of it at any place, without extracting all of it: it restores a part of 1 MB, and larger ones as long as somebody goes on where he has
been. It's mounted under a path of its own for as long as somebody has it open, so every kind of archive can be read from there.
- `limit` in `Request` means that nobody checks the file as a whole. But every block of an archive has a checksum of its own, and `decode.rs` looks at it.
- If something is damaged in the archive around it, the part that somebody wants is restored alone, as the rest may be good. What can't be restored looks like a bad place on a disk (`io::DAMAGED`), so everything else still comes out (`refused.rs`). `Within` translates all that people hear: the path, and that no disk is to blame.
- Whoever opens the image of a disk reads the table of all files, and then the rights that they have in common (`$SDS`). These lie in hundreds of places, and each one alone costs as much as a whole part, so `image::fetch_lists` has all of them restored at once (`Inside::fetch`). That made opening a Windows with 190,000 files almost three times as fast. It's only a head start: whatever is missing there, or damaged, is read the usual way.
- Only a `.furl` can be around it: in other kinds nobody gets to a place in the middle without unpacking everything before it. Disks that consist of several files aren't found there, as only one of them is mounted.
- The archive around it counts as the archive itself for whoever extracts (`MadeUp::lies_in`), so nothing replaces it.
- A part can take seconds at the highest level. Whoever restores one asks who wants it (`asked_by`), so that cancelling works. But nobody pauses there, because others may wait for the same part.

## Self-extracting archives (`program.rs`)

They are a program with an archive behind it; `Container::start` says where that begins, and all positions in the index count from there. The program has a mark inside with
its version and that of the format (`program::MARK`), because no other one is certain to read what this Furl writes. It is `Furl.sfx`, see
[the guide of the app](../../../furl-app/CLAUDE.md).

## Other kinds of archives (`other`)

`Contents` (`contents.rs`) is what all opened archives have in common: choosing files, safe names, writing to disk. `read.rs` has Furl's own kind, `open.rs` the others:
- `zip_archive.rs` reads ZIP itself;
- `system.rs` goes through the libarchive of Windows or Linux (`library.rs`, loaded when needed; GZIP is unpacked by `codec/deflate.rs`, LZ4 by `lz4.rs`, and both hand over everything in front of the place where a file is cut off or the disk refuses to go on);
  - If what is packed ends with an error, the library is only told that it ends (`Source::ended`): it looks far ahead to find out what a file is, and would not open a small one otherwise. So whoever gets `END` from it has to ask for that error.
  - A single packed file whose end is missing is listed as "log (incomplete).txt" and comes out as far as it goes, but every test and every whole extraction still ends with the damage (`is_incomplete`). Only for files that end too early: of others nobody knows
    how much is right. GZIP files say at their end how large they are unpacked, which tells the two apart (`Gunzip::has_its_end`).
  - The library cannot pass over a file in a CAB file with several folders, nor over damage in there: it goes on at the wrong place, and what comes out looks right (`can_pass_over`). So 7-Zip's library comes first for these. In XAR files, another reader starts
    from the front and passes over the damage (`behind`), but reads no more than eight times the archive.
  - More members behind the end of a TAR archive are only told (`more_behind`): they can be left from an older archive that lay there before.
- `borrowed.rs` goes through 7z.dll (`seven_zip.rs`), which comes first for 7z, RAR and CAB: the one beside the program, as that is the one it was tested with, or else that
  of an installed 7-Zip;
  - For virtual disks and images of drives it opens one layer at a time: the file with the disk, the table of partitions, the files (`seven_zip/disks.rs`). **Every drive that the library can look into gets layers of its own, down to the file:** the streams of one layer share the place where the one below
    reads, and each believes that nobody else moves it. Two partitions on the same ones would read each other's data without a word. Partitions that are only copied come out one after the other and share the first layers, because the tables of a disk can take hundreds of megabytes each time.
  - The library often only says in words that something is wrong with a disk (`ERROR`, `WARNING`): that the last changes stand in the log of a VHDX file, or that files have lost their folders. Images that end too early say how large they should be (`PHYSICAL`). No image in order has any of that, so all of it counts as damage.
  - It doesn't look at all that a QCOW2 image says it needs, so `needs_of_qcow` does.
  - It refuses a VHDX whose disk has an odd number of sectors, which is allowed and rare. It gets to see one sector more (`Odd`); the file itself, extracting the image and restoring don't change.
  - Where an image is damaged, the library gives up at the first file that lies there. `extract_from` goes on behind that one.
  - Two files with the same name are different files on a disk (`Catalog::all_stay`).
  - An image can name other files that belong to it. Only their names count, next to the image, and never one that leads to a device (`Opening::stream`).
  - The library gives zeros for files that Windows has packed (`WofCompressedData`), and the encrypted bytes for those of EFS and of ext4. So their attributes decide (`why_not`), and people hear why such a file stays behind.
  - Images stay closed if the library is older than 26.01, on Windows: it could write where it should not (CVE-2026-48095).
- `zpaq/` reads ZPAQ archives all by itself, see below.

libarchive has functions for filters that it was built without. These start a program of that name, from the current folder as well, and Furl up to 1.5.6 let that happen. `Library` tries each filter once and leaves out all that do not work by themselves
(`leave_out_what_it_cannot`): whoever needs another filter adds it there. `no_other_program_is_started` in `crates/furl-cli/tests/cli.rs` watches over it.

**Bad sectors.** All readers go through `Volumes`, and everything that opens the same archive shares the list of bad places (`Known`), so the disk isn't asked twice. Readers get filler bytes instead, and the checksums show what is lost. TAR, ISO and others have no checksums for file contents: there
`Reader::is_refused` and `Meaning::Loss` check which files touch a bad place. Solid streams end there (`ends_at_refused`, `Meaning::End`). Before Furl replaces a changed archive, `all_was_read` makes sure that nothing was missing. Add new formats to
`archives_on_a_disk_with_bad_sectors`, which tries every sector.

**Which archive is it?** ZIP files are found from their end, and an archive can have others in it as they are. So an end record only counts if its positions fit the file, or if what stands in front is a program or nothing that is an
archive itself (`ZipDirectory::look_for`, `Without::Another`). All parts of a file (`Volumes`) are joined before anybody looks. libarchive looks for the end as well and does not mind: if there is a foreign one it gets the ZIP file from
front to back (`Manner::no_directory`). `archives_with_archives_in_them` cuts archives at every place.

**Passwords and damage.** Encrypted ZIP entries go through libarchive, which stops for good at some damaged ones. Whatever it didn't get to is read entry by entry, each as a ZIP file of its own (`ZipArchive::reader_of`), so one bad
file never costs the ones behind it. A damaged file also makes the right password look wrong. If the first test fails, ZIP (`check_password`) and 7z (`try_password`) try other files, and those have to be right to the last byte.

**ZPAQ.** There are two kinds. Most archives keep versions (`journal.rs`): every one has a head with a jump over its data, the data, lists of the pieces in them, and lists of what has happened to files. Older ones are files one behind the other, and nothing says how many (`stream.rs`).
`whole.rs` makes one of several files and undoes the encryption, which spans all of them. `same.rs` says whether files are the same, also if they are cut into other pieces. `Budget` lets as many blocks be unpacked at the same time as there is memory for, as each can take gigabytes.
- Every version opens like those of Furl's own archives (`open_version`), and `info().versions` lists them. What is only left of the last one, without a list of files, is no version: somebody has stopped in the middle, or the archive has been cut off (`is_unfinished`, `is_cut`).
- If a list is damaged, the blocks themselves tell which pieces they have, and everything that can still be put together comes out. A piece only counts if its SHA-1 fits.
- **Files that belong together** (`parts.rs`): any number in a name may be the one that says which part it is (`Series::of`), and with `*` in the name that zpaq was given numbers have no zeros in front. So the name is only a guess. In each series the file has to have its own name again, or somebody gets an archive that he has not opened,
  and each part has to go on where the one before it ends: the number of its first piece fits, and it is newer. Everything else is an archive by itself.
- Whoever opens a part gets all that is there, or hears which file is missing, locked or belongs to something else. If nobody can tell whether a file belongs to an archive, that is said, too (`what_is_missed`). Only what is certainly the beginning of another archive is passed over in silence.
- **The length in a damaged block means nothing.** It can lead past all that comes later, up to the end of the archive. So the search for the next block goes on where the damaged one began (`Reader::give_up`), until much more has been read than there is.
- An encrypted archive has nothing that tells what it is, only its name. So `.zpaq` comes last, when nobody else knows it, and `Whole::new` makes sure that it is not one whose beginning is damaged.
- zpaqfranz writes checksums and dates of its own behind the attributes of files. They are left out, as nobody needs them to be certain. `VCOMMENT` is the comment of a version. Whatever else begins with `V...` and says that a file is gone, which was never there, means nothing.
- Records keep their place in the archive in `Item::start`, counted from 1, as `same()` and `all_there_is()` need it.

`write.rs` creates and changes them. `ParallelPacker` (`pack.rs`) lets the library's single-threaded coders work on parts side by side and joins the results. What the library of the system does not
have (`can_make`), as on Windows 10, the coders of 7z.dll pack in the same parts (`pack_with_7zip`); only ZSTD has nobody else.

`tar_writer.rs` writes the headers of TAR archives as libarchive 3.8 does, to the byte: older ones refuse names or shorten them in another way. `the_headers_of_libarchive` compares both. That library only writes encrypted ZIP files now.

When a TAR archive is changed, the entries that stay are copied byte for byte. But libarchive reads some of them differently depending on what comes before: hard links that state a size, and incomplete notes about holes in a file.
So if something in front of such an entry goes, Furl reads the list of the new archive and refuses the change if it isn't what it should be (`copy_tar`, `is_peculiar`, `has_all`).

Tests that go through all kinds ask `is_makeable()`, which knows what each system has to be able to do. A new kind, or one that Windows 10 lacks, goes in there.

What old ZIP files are written in, and passwords for them, is ANSI and OEM (`old_code_pages()`), for the libraries of 7-Zip and Windows as well. So the programs' manifest
(`crates/furl.manifest`) must not switch the character set of the process to UTF-8. Tests have no manifest: what depends on one belongs in
`crates/furl-cli/tests/cli.rs`, which runs the real program.

## Rules that are easy to break

**Old archives**
- Every archive that a released version of Furl has made must open for ever; `released_archives` in `tests/archives.rs` tries some of each. Older versions of Furl need not
  open new ones, so up to version 5 archives always had the latest version of the format.
- Version 4 is out with Furl 1.5.0 and version 5 with 1.6.0, and both stay as they are: LZ of the latest `Vintage`, `Codec::Mixed`, `Columns`, `Foretold` and `Weighed`, pictures without the filters of their lines, metadata of kind `MATCHED`. If a `frozen_*` test or one with archives of
  released versions fails, the change is wrong.
- **Whoever adds version 6** writes it only into archives that have something in them that version 5 does not know, and 5 into all others, so that Furl 1.6 opens those (`oldest_version_for` begins with that). A codec, a vintage, a manner of a packer or a value within a codec that Furl 1.6 has never
  seen is something new: it takes that for damage. An archive that keeps versions says 6 before a page counts that needs it (`renew_header`), or Furl 1.6 would go back to the page before and write over the new one. On a backup server only the server can do that,
  and it refuses such archives so far (`Container::newest`).
- The header says which Furl has written an archive, and each page of one that keeps versions as well (`Header::program`). If a mistake of a certain Furl comes to light, look there. It is never a reason to refuse anything.
- `LATEST_VERSION` is only for what is written, and for what this Furl does not know. Whoever asks whether an archive can have something uses the name of the version that has brought it (`WITH_...`), or the next version takes it away from old archives.
- `cut_overlaps()` opens archives of 1.5.0 in which copies overlap a little. That is only for whoever opens an archive.
- Before an archive takes its place, `can_be_opened()` reads what stands in the file with the strict rules, and archives that keep versions do so in `turn_page`. Never make that lenient, or mistakes of
  the packer show nowhere.

- What is encrypted has a context (`block_context`, `index_context`, `page_context`), and that depends on the vintage of the group or the version of the archive. Whatever is new gets a kind of its own (`FOR_...`), so that nothing can be used for something else.

**Copies**
- A copy of something else spoils a file, and nothing but its checksum tells, when it is unpacked. Whoever turns anything into copies that `RepeatFinder::find` has not taken
  itself compares it first (`RawBytes::check`).
- Copies of a group are in order and never overlap, not even by a byte: `Index::parse` refuses the whole archive otherwise. Whoever fills what others leave counts every byte that is taken, however
  little it is. Furl 1.5.0 did not (`photos::leave_to_copies`), and nobody could open some of its archives (`nothing_is_copied_twice`).
- What a far copy takes must be its group's own: neither a far copy itself nor a hole, and no copy within a group may begin in a far one. So nobody has to follow chains.
  `Index::parse` refuses everything else, and the packer must never make it: always the first place that has a piece.
- What lies between the files of a group and belongs to none is a hole, whatever is in memory there while the group is packed: files that an earlier version has, or parts that
  were only restored as the source of a copy. `encode_group` closes these gaps before anybody looks for repeats (`nothing_is_copied_from_holes`).
- Nobody copies from bytes that are made again, not even other groups (`Batch::sort_out`, `Index::parse`), as they come into being last. Nor from the notes about packers, which lie behind `notes_begin()`: they
  have to be able to move when a group is packed again.
- Whoever cuts copies around something leaves crumbs, as little as a single byte. Whatever makes copies shorter counts with that (`keep_in_step`): Furl 1.5.0 to 1.5.2 made some of size -1.
- Pictures that repeat themselves go to LZ, not to the lane for photos (`photos::leave_to_search`). The quick codec tells what LZ will make of them, first from a sample; what it leaves less than 75% of is also coded with models, in samples again, because everybody waits for this. Pictures of one file are judged together as well. Small ones stay photos: their bytes would change how their neighbours are judged.
- No lane sees a photo, and photos see nothing outside of them. Whatever one of them has in common with other data has to be a copy (`photos::leave_to_copies`), or it is
  stored twice.
- What goes to a lane of its own from the middle of other data leaves a gap of a multiple of 16 bytes (`Part::more`), so that the numbers behind it stay in step with those
  before.

**Fingerprints**
- They stand for contents that nobody can compare any more. Pieces are only remembered if their bytes really go into the archive. Whatever has been read for them and cannot
  be read again later ends the job (`Works::lost`), because other groups may rely on it.
- Those that are kept for later versions (`older.rs`) stand on two shelves. One has pieces that are their group's own from the first byte to the last. The other one, `Ledger::scattered`, has pieces with copies from other groups in them.
  It stands on a page where no Furl before 1.8 looks: up to 1.7.0 they could not add a version if they found such a piece on the shelf that they know. Whoever finds one takes every part from the group that has it as its own (`each_part`), so
  that nobody copies from a copy.
- How `cut_by()` cuts must not change: old ones would find nothing any more.
- Several pieces of a file can have the same place in the archive. Whoever does not read old contents because they are known has to count how often the old files have them, and how often the new ones (`more_often`). Otherwise what is left of a
  changed piece is stored once more.
- What lies behind the files of a group doesn't always stay there. When a group is packed again, the notes about packed files move to where contents were that nobody needs any more. Up to 1.7.1 the fingerprints of these contents stayed, and a file in the next version could get the
  notes instead of its contents. There are archives with such fingerprints and such files, and nothing in them says so. That's why `leave_out_wrong` compares what a fingerprint tells of in such places (`Group::unsure`) before anybody relies on it, and `made_of_unsure` has files from
  there read once more. The fuzzer looks at every fingerprint (`fingerprints.rs`).

- **Never treat two files as identical because size and checksum match.** In files full of numbers, the checksum misses 1-6% of small edits (`hash_leaf()`). For files in an archive use `same.rs`, which mostly gets by with the index. Compare files on the
  disk with the unpacked data (`There` in `contents.rs`). `lookalikes()` makes test data for this.

**What somebody has already**
- A file that is going to be replaced stays until the new one is complete and checked: `Place::Beside` in `contents.rs` writes beside it and changes places in one step. Never delete first: a damaged archive,
  a full disk or somebody who cancels must not cost a good file. Kinds whose checksum is at the end say so (`tells_in_the_end`), and their files change places last.
- Whoever replaces an archive by a changed one calls `flush()` first (`put_in_place`): systems write names to the disk before contents, and what was in the old one may be nowhere else. A new archive does without, as its
  sources are still there.
- What was free when somebody looked may be taken when it is written. Whatever has not been allowed to replace something is made in a way that fails if there is a file already (`FileTarget::make_new`), and then the question
  is asked again, or the next number tried. A look beforehand is only there to ask early. An answer is about one file as it was then (`Said`, `Occupant`): `may_go` compares that right before it is replaced (`put`), and asks again if it is another one.
- Whoever makes an archive out of one that is there takes `Original::hold()` before anything is read from it, and gives it to `put_in_place()`. It keeps away others who want to change the archive, but nobody who reads it, and notices what other programs have done to it.
  Archives that keep versions are changed where they lie, and `open_to_change` does the same for them.
- Disks differ, and the tests lie on one that can do everything. Pools of disks, memory cards and some network drives cannot replace a file while it is open, not even if Furl itself has it open; the folders of WSL have no locks.
  So Furl lets go of the old archive for just the moment in which it is replaced (`give_way`). On a busy PC even that moment was long enough for another Furl to finish, whose work was lost then, so only one at a time does that (`Turn`). And without locks the way in which it is opened keeps others away. `pretend` treats all disks like such ones in tests, and
  `python tools/disks.py FOLDER` tries the real ones: after every change to how files are opened, locked, made or replaced.
- `ends_early` (`ends.rs`) tells an archive whose end is missing from one that is only damaged, by what it says about its own length. Programs ask it when they report damage; no format has to do anything for that. What isn't certain counts as no.
- Without a password, `look_into` opens archives of other kinds that only encrypt their files and not the names (`ArchiveInfo::locked`): everything can be seen, and whatever needs contents says `PasswordRequired`. `open` stays strict, so nobody gets such an archive by accident.
- Extracting never replaces a file that the archive lies in (`is_own`), whatever somebody has answered. A kind that opens more files than the first one names them (`more_files`).
- What cannot be read stays in the next version as it was in the one before (`keep_unread`), even when an ordinary archive becomes version 1. The open index has that list.
  The base for storing differences may be much older. While a file may still need its previous copy, `Older` reserves that place in the stream for it alone. Links that lead to nothing count as unread:
  their drive may be missing. `Stats::stale` tells that something has been kept in this way, so that nobody forgets versions now. What has never been in the archive is no reason to wait, or a
  single file that is always locked would keep all versions for ever. What nobody finds any more when it is to be read is only deleted if its folder is still there (`is_deleted`): drives go away in the
  middle. And it is found again by its name: a folder that somebody renames while what is behind a link in there is out of reach takes nothing along.
  A folder whose listing breaks off counts as unread as a whole. Of several links to one place only one is followed, and not always the same: whatever cannot be read is also looked for under the names of the others (`look_elsewhere`),
  except for what is left out there by its name or by an answer (`Scanned::declined`). Only reading shows that a file cannot be read. So whatever may turn out to be that has its place in the stream reserved before anything is packed:
  a copy that got it would be the last one, and gone as soon as somebody deletes it.
- Several inputs can have the same name, and their files come together under it: which name a file gets there ("a", "a (2)") depends on what the others have at that moment. So no name says whose file the version
  before has. `Shared` knows such names. What may be the last copy of something out of reach stays beside the files that have the names now. That can also be an older state of a file that is there,
  and there would be one more every time, so no more than twice as many stay as there are inputs (`add_beside`). Whatever is not among them is in an earlier version, and these stay (`Stats::stale`) for as long as anything is out of reach.
  If the inputs are files themselves, the second one is called "a (2)", and that lies below the name of no input: `wanted_by_several` says whose name it is. By size and date alone such a file can pass for that of another input, so `is_certain` says when it has to be read. Furl up to 1.5.6 did not ask, so its versions do not
  vouch for such files (`Edition::proven`), and all of them are read once.
- Size and date only say that a file is as before if it's the same file. No version notes which folder its files came from, so `sort_out` reads a file again if anything speaks against that:
  - some version has had other contents under that name, with the same size and date (`Twins`). A number doesn't count as part of the name if there is a file without it. Without such numbers, and if nothing has come or gone in its folder, it's still the same file, so a large one that changed in place once isn't read every time. The last hundred versions are looked through for this, but only by what is on their own sheets (`new_in`). With 100,000 files and 40 versions that takes about 0.05 seconds;
  - its folder, or one that it lies in, has another date than in that version, and an older one than the version itself (`other_folders`). A folder's date only ever moves to the present, so this is another folder: it was renamed, or given instead. Everything below it is read, however much that is, because file by file it can look like what the version has. That's only necessary once, as the next version has the new date. There is one exception. Several folders of one name have only one date in the archive, that of the first one. If something of theirs is out of reach, or something was when that version was made, another date says little, so they are only read if that is quick (`FEW_FILES`, `FEW_BYTES`);
  - only an older version has the file, although the last one has a folder of that name. So several folders have had that name in turn, and unless the date of the folder is still the same, this can be yet another one;
  - the file has been there for less time than the version (`Found::since`). That is the change time on NTFS, ReFS and Linux, and elsewhere the time when it was created. It also gives away a file that was changed and got its old date back.
- "Than the version" means the last time that somebody looked at the disk (`has_looked`). If files were only added to a version or taken out of it, all others are as in the one before, and its time is an odd number (unless there are no others). Versions made by a Furl up to 1.6 don't say which of the two they are, and these missed changes that kept size and date. So until 1.7 has looked once, each file counts from the version that brought its contents (`when_read`), and what has changed since is read. If the versions before the oldest one have gone, nobody knows when its files were read, and all are read whose change time is later than their date. That can be nearly everything: copied files keep their date.
- What stays because it was out of reach gets a note (`NOT_SEEN`, a bit of the attributes that nothing else uses): nobody has looked at it for this version. `sort_out` then goes back to the last version without that note, and compares the file with that one. It jumps there by what stands on the sheets (`new_in`): a mailbox that is always open has its note in hundreds of versions, and to go through all of their lists took longer with every backup. Otherwise a file that changed before that and kept its size and date would keep its old contents for good. A folder speaks for everything in it (`note_not_seen`), so a drive with a million files costs one note, and nothing that hasn't changed is read again when it's back. If a folder comes anew, by adding files to a version, what it spoke for gets notes of its own. An older Furl drops the notes, so after one of its versions those of the last own version count as well.
- Nobody can know better if the archive had the right file more than a hundred versions ago, and in three cases if it never had it: another folder of the same name was given instead and something in it has come or gone since the last version; several folders of one name were given at once, and one of them other than the first was exchanged, or any of them while another one was out of reach; a single file was given, and now another one with its name. Each time the file has to be older than the last version. `--read-all` helps, and so would a note in the archive about where a file came from.
- No two files of a version lie at the same place in the stream. Contents move from name to name between versions, so whoever takes a place from an older version asks `Older` whether it is `taken` or
  `reserved`, and what stays gets its places before anybody else does.
- A folder that could not be made gets no attributes or times. A file may stand in its place.
- What belongs to a folder is asked of `Family`, for extracting as for deleting: for Windows "Docs/a" and "docs/b" lie in the same one. A file with the name of the folder does not belong to it: "notes/" in `UpdateRequest::remove` is the
  folder, "notes" the file if there is one.

**Files**
- A file that has lost a part must never pass for complete. `Source::is_complete` compares what has been read of it with what should have been, at every part and in the end,
  and ends the job if there is no known reason. Whoever brings contents into a group in a new way has to count them there.
- A file is closed with its last byte, and if a group has been made right in a mapping of it (`Target::direct`), that memory is gone then. Whoever still reads from there
  afterwards has to count as a byte to come (`one_less` in `read.rs`). `test()` never shows that, as it maps nothing: extract to files as well.
- What Windows says about a link is about the link: 0 bytes, and a date of its own. `facts_of` and `list_folder` ask what is behind it. Which links to folders are followed is up to `Links` and `Entered`
  (`io/scan.rs`), for the app as well: some projects have more ways through their links than anybody can go. Whatever is left out has to be told, with its name in the archive (`Missed`).
- Links that lead out of everything that somebody has named are up to `CreateOptions::links_outside`. `look_around` in `create.rs` asks, before anything is written, and then lists everything once more: the archive has
  to be the same as without the question. Whoever names a link has chosen what is behind it. The mark that tells links from files in the cloud is `leads_elsewhere`.
  An answer only counts for the links that people were shown. Those that nobody can follow at the moment were not among them, so they are missing like anything else, whatever the answer is: otherwise a
  "no" to one link took the last copy of what lies behind another. People take their time, and meanwhile a file or folder can become a link: so no list from before a question is used after it. `Agreed` takes along
  what they have said, also about links that lead nowhere by then. What is left out by its name (`exclude`) is not packed, so a link to it leads outside, also if it lies in a folder that is.
- The archive leaves itself out (`leave_out_itself`) by what it is, not by its name. With versions it is changed where it lies, and all its names lead to it; a new one takes the place of the old one, whose
  other names (hard links) are ordinary files from then on. An ordinary archive that begins to keep versions is a new one.
- What a folder says about its files on Windows can be older than they are: it only follows when a file is closed, and only under the name by which it was open. Whoever takes a file for unchanged asks the file
  itself (`look_again`, `Fresh`), and one that cannot answer is read (`Found::unsure`).
- Neither the date of a file nor that of its folder says that somebody has put another folder in its place. The number that the disk has for a file does (`Facts::which`, 0 if nobody knows). Versions keep a mark of it in the attributes
  (`with_mark`), and `sort_out` reads whatever has another one. A mark only has 9 or 12 bits, so one file in 511 or 4096 looks like the one before. That is why at least half of a folder has to be the same (`Exchanged`): each file and each folder in there has a
  vote, and where there are too few of them, the folders around it decide. Only a swapped file that is all alone can still be missed. Never let certain folders follow the ones around them: a large drive would be read again because something beside it was swapped.
- Only disks whose numbers stay the same when they are away for a while may give any: otherwise every backup would read everything. So NTFS by its driver, not by its name, and a list of disks on Linux. The number alone is not enough: two disks that were filled in the
  same way have the same numbers for all files (`Numbers`). NTFS, ext4 and F2FS say which disk it is, F2FS before Linux 6.9 only with the help of `/dev/disk/by-uuid`. XFS, Btrfs and others call themselves something else for every snapshot, or for every place where they are plugged in, so there it is the time when the file was made, which
  nobody can set. Where nobody has noted that, as on XFS of version 4, only the number is left, and two such disks can be taken for one. For all other disks the dates of folders have to do (`other_folders`, `Twins`, `Shared`).
- Files that are not mapped are written from front to back (`io::FrontToBack`): a write behind a gap makes NTFS fill it with zeros first.
- Map files only through `File`, `View` and `Mapping` in `io`. They ask which driver runs the disk and leave everything that is not NTFS, ReFS, exFAT or FAT by Microsoft
  unmapped. Never make sections of one file from several threads at once: StableBit DrivePool says it is NTFS, loses a lock then, and hangs the whole PC. The test
  `without_mappings` covers the other way.

**Memory of a group**
- Whoever reads it holds a copy of `RawGroup::owner` as long as it does, also in threads that count or look at samples: after an error or when everybody else is done, nothing
  else keeps it.

**Archives that keep versions**
- Nobody writes to a place that one of the two pages knows of, or whose page may still be the one that counts. First everything new, then `flush()`, then the page, then
  `flush()`: that is `turn_page()`. Before something is overwritten that the current state no longer needs, both pages have to know the new state (`Book::rewrite`).
- A group that is packed again (`renew`) keeps its place in the stream and must not get any longer, not by a byte, because the next one begins where it ends. Nothing of its own can be left of it: then it has copies only.
- To ask `decode_group` for no part of a group means all of it, with everything that takes from other groups.
- A newer page that nobody can read is told (`Lost`), but Furl never claims to know whether that is damage or a write that broke off. Whoever changes such an archive leaves out the number that the lost version may have had, sets
  `Stats::stale`, and cuts nothing off (`Undo::new`), because what is left tells that there was something. A page that nobody has written so far says so itself, with the count 0, because zeros
  could be damage (`begin`, `renew_header`). One that is complete but in the wrong place, or that the password does not open, is always told: somebody has done that.
- The end of the file is only cut by `Undo`, which looks at the pages itself, because the code may be unwinding, or behind what the current page knows of.
- `torn_writes`, `killed_at_any_moment` and `cargo fuzz --only attacks` (from "the power fails" on) try all of that.

**Linux**
- Nobody can keep others from changing a file there. So `File::open_still` always fails and inputs are read once, and whoever reads an archive that keeps versions has it
  `held()`, which is what `forget` looks for.
- A lock takes the right to write to the file, is gone as soon as the file is closed, and some disks have none. But who may only change the folder can replace the file all the same, and `give_way` closes it at the moment that matters. So
  whoever changes or replaces an archive has a `Claim` as well (`io/linux/claim.rs`): a name that the kernel keeps for a program, which takes no rights and no file, and ends with the program. Furl up to 1.5.6 only knows the lock, so both stay.
  Between opening a file and claiming it another Furl can have replaced it and be done: whoever has claimed one looks whether its name still leads to it (`for_us_alone`).
- What Linux takes from archives must stay in the folder that somebody has named: links are made when all else is done, nothing goes through one that is there already
  (`Ways` in `contents.rs`), and `disk_name` turns nothing back into a byte that is a letter, a dot or a `/`.
