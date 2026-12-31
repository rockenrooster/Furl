# The .furl format

This page describes how a `.furl` archive is laid out, and why. For the exact bytes of compressed data, the code is the definition. Every section names the files to look at, all below `crates/furl-engine/src`.

Fields of a fixed size are little endian. Where this page says **number**, it means an integer of variable length: seven bits per byte, the lowest first, with the top bit set in every byte but the last. A **signed** number is zigzag-encoded first.

## The idea

No single method suits every kind of data. So Furl looks at the data first and sends each part down the lane that fits:

| Lane | For | How |
|---|---|---|
| Text | prose, markup, logs, source code, in UTF-8 or UTF-16 | Frequent words become codes of one or two bytes, long repeats are taken out, then come a block sort and a run coder. Parts that get smaller with LZ, such as much source code and generated files, use that instead. At level -4, most structured text is predicted by many contexts |
| Tables | binary data with many short patterns | Reversed, then long repeats are taken out, then block sort and run coder |
| Numbers | records of measured or counted numbers | Column by column: only the distance of each number from the ones above is stored. Floating-point numbers become multiples of the unit that is hidden in them |
| Programs | machine code and everything else | The operands of x86 code are taken out and get models of their own. The rest goes through LZ with context-mixed literals |
| Pictures and sound | uncompressed samples | A filter that tunes itself predicts every sample, and only the errors are coded |
| Photographs | JPEG pictures, also inside other files | Their Huffman code is undone, and the coefficients get models that know the neighboring blocks. When unpacking, the same Huffman code is made again |
| Stored | already compressed or encrypted data | As it is, or through the quick codec where that still saves a few percent (many photographs) |

Level -1 takes a shorter way. Words, operands and samples are handled as above, but everything except pictures and sound goes through a quick LZ codec with plain Huffman codes. The other levels differ only in the size of the blocks and in how hard the encoder searches. A reader doesn't need to know the level.

Two things happen before that:

- Furl opens what's already compressed inside files: ZIP files and everything built like them, GZIP, PNG and GIF pictures, and PDF documents. It also turns letters that stand for bytes back into these bytes (base64, as in emails). That way, the contents are packed like everything else.
- It finds long repeats anywhere in the archive by their content, such as whole files or other versions of a file, and keeps them only once.

Everything is cut so that many threads can work at the same time, both when packing and when unpacking.

## File

`archive/container.rs`, `archive/crypto.rs`

| At | Size | |
|---:|---:|---|
| 0 | 8 | signature `46 55 52 4C 1A 0D 0A`, then the format version, `01` to `05` |
| 8 | 1 | flags: 1 = encrypted, 2 = keeps versions (from version 4 on, see [Versioned archives](#versioned-archives)). A reader refuses all others |
| 9 | 3 | from version 5 on, the Furl version that last wrote the archive: 0, 6, 1 means 1.6.0. Before version 5, these are flags as well, and zero |
| 12 | 4 | number of rounds of the password function |
| 16 | 8 | position of the index |
| 24 | 8 | size of the index |
| 32 | 8 | checksum of the index |
| 40 | 16 | salt |
| 56 | 8 | checksum of the 56 bytes before |
| 64 | | payload of the groups, block after block, then the index |

A new archive is written to a temporary file, which gets its final name once it's complete. So there's never a half-written archive. The same goes for changes to an archive, unless it keeps versions.

**Writer version.** The three bytes after the flags identify the Furl version that wrote the header. They are there for people, and for later versions that know of a bug in an earlier one. Readers must accept any value in these bytes. In archives that keep versions, the header says who wrote the header, and its copy on each page says who wrote that page.

**Format versions.** Furl reads all of them. Since 1.6, it writes the latest one, 5. Furl 1.5 writes version 4. If the format is too new for a Furl, it says that a newer version made the archive. Up to 1.4, an archive got the lowest version that could express everything in it.

- **Version 2** (Furl 1.3) is for groups that copy something from other groups. That takes more than one group, so more than 256 MB of files. It lists copies in another order, allows larger groups, and packs long metadata in parts.
- **Version 3** (Furl 1.4) is for archives in which something packed inside a file has been opened, see [Reconstructing compressed streams](#reconstructing-compressed-streams). Apart from that, the first three versions are the same.
- **Version 4** has everything that version 3 has, and two more fields for every group. In front of the position of its payload is a byte with the *vintage* of the codecs that its blocks were made for: 0 for those of Furl up to 1.4, 1 for those of 1.5, 2 for the current ones (from version 5 on). Behind the size of its payload is the number of cuts in it: none, except in archives that keep versions. When an older archive is changed, its groups stay as they are, so groups of different vintages can be next to each other.
- **Version 5** has everything that version 4 has. New are:
  - the LZ models of vintage 2;
  - text predicted by many contexts (codec 7), tables that are stored column by column (codec 8), programs predicted bit by bit (codec 9), and another coder behind the block sort (codec 10). These codecs can be in groups of any vintage;
  - PNG pictures whose lines are stored without their filters. A group with some of these has 128 added to the byte with its vintage, see [Reconstructing compressed streams](#reconstructing-compressed-streams);
  - opened GIF pictures, and letters that stand for bytes;
  - more data that is authenticated along with what is encrypted.

**Checksums** have 64 bits and aren't cryptographic (`base/hash.rs`). Those of the index, the sheets and the pages cover the bytes as they are in the file. A block's checksum covers what the codec made, before encryption, and the index keeps its lower 32 bits. So damage is noticed before anything is decoded. Each file also has a checksum of its contents: hashes of every megabyte, combined with the size.

A matching checksum doesn't prove that two files are identical. The hash adds up sixteen 128-byte blocks before mixing them, and a sum ignores order. So it misses two 8-byte numbers that are swapped within 2 KB, if both are in the same column of those blocks, and a count that moves from one to another (3 and 4 become 2 and 5). In files full of such numbers, that affects 1-6% of small edits. Random damage is still detected. Compare the contents before treating two files as identical, as Furl does. In version 6, the hash will include the position of each block.

**Encryption** is optional. It covers contents, names, sizes and all other metadata. Every block and the index are sealed separately with AES-256-GCM: 12 random bytes of nonce, the ciphertext, 16 bytes of tag. The key comes from the password (in UTF-8) through PBKDF2-HMAC-SHA512, with the salt and the number of rounds from the header, 210,000 by default.

Each seal also covers what the part is and where it belongs, so it can't be used in another place. For that, a list of 8-byte numbers is authenticated along with the part. The first one says what it is:

| | from version 5 on | before |
|---|---|---|
| block | 3, the start of its group in the stream, its number in the group | a single number: start x 65537 + number |
| index | 4, the header | a single number: 2^64 - 1 |
| page, see [Versioned archives](#versioned-archives) | 1, its count, the copy of the header on it | 1, its count, 0 |
| what follows on a page | 5, the count of the page, the copy of the header on it | |
| sheet | 2, its number | the same |

"The header" here means its first 56 bytes without the checksum of the index, so six numbers. Without the password, nobody can change it or point it to another index.

- **Blocks:** an update keeps old groups as they are. So the vintage of a block's group decides: 2 as from version 5 on, an older one as before.
- **Pages:** a page of version 4 has zeros where later ones have the copy of the header. It can still be the current page when the header already says 5. The copy on an encrypted page has to match the header of the archive, with two exceptions. Its format version may be lower, or higher on a page with the count 0. And its writer version is the Furl that wrote this page, not the header. If a page has the right checksum but can't be decrypted, or if it has a different copy, someone has changed it, and the other page counts, see [Versioned archives](#versioned-archives).

None of this keeps anyone from replacing the whole archive with an earlier state of it, or with a copy that someone else has continued. Nothing in the file shows that.

**Self-extracting archives** (`archive/program.rs`, usually called "name.furl.exe") contain a Windows program, optional settings and the archive, in that order:

| | |
|---|---|
| program | `Furl.sfx`, the file that comes with Furl. The part that Windows loads ends with its last section |
| settings | only if there are any: `46 55 52 4C 53 45 54 1A`, their size (4 bytes), then lines of UTF-8 text, `name=value`. `open` is the path of a file in the archive that the program offers to open after extracting. A reader ignores names that it doesn't know |
| archive | like any other. All positions in it count from its own signature, so it still works without the part in front of it |

A reader looks for the signature within a megabyte behind the last section, whatever the file is called. It finds 7z and RAR archives behind a program in the same way, and ZIP archives by searching from the end. Bytes behind the archive don't matter, such as a digital signature of the whole file. When the archive is changed, Furl removes that signature from the program's header, because it would be wrong.

## Index

`archive/index.rs`

The index begins with the size of its first half: four bytes up to version 4, which was enough for some 40 TB, and a number from version 5 on. Then come the two halves, each packed separately. The first byte of a half says how:

| | |
|---|---|
| 0 | not compressed |
| 1 | block sorted: the size, the starting point and the runs, as in codec 1 |
| 2 | LZ: the size and the LZ data, as in codec 2 |
| 3 | in parts, from version 2 on: the total size, then the size and content of every part, each packed in one of the other ways. All parts but the last hold 1 MB |
| 4 | LZ with the models of vintage 2, from version 5 on |

Values of the same kind are next to each other, because that compresses much better than records. So "for each" below means a list with one entry for each. All values are numbers unless it says otherwise.

**First half:** a byte with the level (0 to 4), the time of creation (8 bytes, in units of 100 ns since 1601, as in Windows), the size and text of the comment, the number of groups, then one group after the other:

- where it begins in the stream, and how much of the stream it has. From version 3 on, also how much lies behind its files, and the gap between it and the group before in memory, see [Contents behind files](#contents-behind-files). The first group of a list counts from 0;
- from version 4 on, a byte with the vintage, see [File](#file). Then the position and size of its payload. From version 4 on, also the number of cuts in the payload, and for one cut after the other at which byte it is and at which position in the file the payload continues;
- the number of blocks. For each, a byte with the codec + 16 x the lane (0 stored, 1 text, 2 tables, 3 programs, 4 samples); for each, the size of its payload; for each, its checksum (4 bytes); for each, the number of its pieces;
- for each piece of all blocks, its position, as the signed difference from the end of the piece before; for each, a byte with its transforms; for each, its size. Then for one piece after the other its size inside the block, and with transform 16 its size after that transform, where these are stored at all, see [Blocks and pieces](#blocks-and-pieces);
- the number of copies, and the copies, see [Copies](#copies). From version 3 on, also the streams that are made again. If the vintage has 128 added, the pictures among them follow, see [Reconstructing compressed streams](#reconstructing-compressed-streams).

**Second half:** the number of items (files and folders). For one item after the other, how many bytes its path has in common with the one before, and how many more it has. The size of all these additional bytes together, and the bytes. Then:

- for each item, its attributes x 2, + 1 for a folder;
- for each item, its time, as the signed difference from the one before;
- for each file, its size;
- for each file that isn't empty, the gap in the stream between the end of the file before and its beginning;
- for each file, its checksum (8 bytes).

**Attributes** (`archive/attributes.rs`). The lower 16 bits are those of Windows. If bit 15 (`8000`) is set, and the upper 16 bits are the mode that Linux has for a file, a folder or a link (octal 100000, 040000 or 120000 under the mask 170000), they contain the permissions. The usual permissions, 644 for files and 755 for folders, are left out, so that the same files make the same archive on every system.

The content of a link is the path that it leads to. A reader makes links after everything else, and never follows one that it finds on its way. So nothing gets to another place through them. On Windows, links are left out, and the reader says so.

**Names** are in UTF-8, with `/` between the parts of a path, and without the characters that Windows doesn't allow in them: `\ : * ? " < > |` and everything below 32. Linux allows every byte except `/` and zero. So what doesn't fit moves to an area that Unicode leaves for private use: byte `NN` becomes `U+F0NN`, as Cygwin and WSL do it on Windows drives. The same goes for bytes that aren't valid UTF-8, and for those of characters that are in that area already. On Linux, `U+F0NN` becomes the byte again if it's one of the characters above, or 128 and more. Everything else in that area stays as it is: `U+F02E` must not become a dot. On every system, files are in the order in which NTFS lists them.

### Stream and groups

The contents of all files, one after the other, form one long stream. Files are ordered by type and name, so that similar data comes together. The stream is cut into groups of up to 256 MB. Each group is packed on its own, but it may copy stretches from earlier groups. An update keeps the groups that are still needed, even if only by another group, and appends new ones.

### Copies

A group lists the stretches that repeat earlier ones, each with target, source and size. A copy whose source is its own target is a hole, such as a file that couldn't be read. Holes read as zeros, and copies within the group may begin or end in them. All bytes that no copy covers are the *live* bytes, numbered without gaps. Everything below only uses these numbers (`LiveMap`).

Every copy has three numbers: the gap to the copy before, the distance from source to target in the stream, and the size. Version 1 writes these for one copy after the other. From version 2 on, all gaps come first, then all distances, each as the difference from the one before, then all sizes. (Furl 1.5.0 made archives of version 4 in which a copy begins up to 63 bytes before the end of the copy before it. The gap is below zero then, in 64 bits, and the copy before ends there.)

**Far copies** (from version 2 on, `archive/earlier.rs`) have a distance that leads out of the group. Their source lies within one earlier group, and never touches a hole or a far copy there. Copies within a group take nothing from its far copies. So there are no chains: restoring a part of a group can take parts of other groups, but nothing beyond these.

### Contents behind files

From version 3 on, a group can have more in memory than its part of the stream. Behind the files are the contents of streams that have been opened, and at the very end the notes about these. Copies, blocks and pieces make no difference between them.

Every group then has two more numbers in front of the position of its payload: how much lies behind its files, and the gap between the end of the group before and its own beginning. Both count what groups have in memory, including contents and notes. Distances of far copies count in the same way, so a group can also copy such contents from other groups.

### Blocks and pieces

A block has a codec, a lane, a payload size, a checksum and a list of pieces. A piece says which live bytes it restores, how many bytes it has inside the block, and which transforms were applied, in this order:

| | |
|---|---|
| 16 | UTF-16 turned into UTF-8. The size after this transform is stored, too |
| 1 | reversed |
| 2 | words |
| 4 | repeats removed |
| 32 | call targets for ARM64, from version 5 on, only in LZ, quick and foretold blocks |
| 8 | operands taken out |

The size inside the block is only stored if a transform other than 1 and 32 was applied. These two don't change it.

### What damage affects

Opening an archive takes the header and the index. Beyond that, every block stands on its own. If its checksum is wrong, or if it can't be decrypted, only what needs it is lost:

- its own pieces;
- LZ blocks of the same lane that copy from it, directly or by way of others;
- all pieces with words, if it's the dictionary;
- whatever is copied from these bytes, in this group and in later ones;
- streams that are made again from such contents or notes.

All of this can be seen in the index, except what LZ blocks need from each other: only decoding shows that. Stored bytes don't need each other. So the checksums of the files tell which parts of a stored block are good, unless it's encrypted. Every file without any of the lost bytes comes out complete, and its own checksum says so.

## Versioned archives

`archive/ledger.rs`, `archive/older.rs`; from version 4 on

Such an archive has a version of its contents for every snapshot. Any of them can be opened. If you don't ask for a certain one, you get the latest. The archive isn't written once and for all, but grows in place. To make sure that nothing can go wrong with that, it's laid out differently behind its header:

| At | Size | |
|---:|---:|---|
| 0 | 64 | header as above, with flag 2, and 4096 as the position and size of the index. Nothing is ever written there again, with one exception: see [When the header is written again](#when-the-header-is-written-again) |
| 4096 | 4096 | first page |
| 8192 | 4096 | second page |
| 12288 | | payloads of groups, and sheets, in any order |

### Pages

A page has:

- the checksum of the rest (8 bytes), a count (8 bytes), and the size of what follows (4 bytes);
- five numbers: the end of the stream, the end of all that groups have in memory, the number of the next version, the number of the next sheet, and the position for the next data;
- three shelves: versions, groups, fingerprints. A shelf says how many sheets it has, 24 at most, and for each its position, its size, its checksum (8 bytes), its number, and how large it was before it was packed;
- from version 5 on, a copy of the header in its last 64 bytes.

Of the two pages, the one with the right checksum and the higher count is the current one. The first page has the even counts and the second page the odd ones, starting with 1. A change writes everything new behind what the current page knows of, makes sure that it's on the disk, and only then writes the other page with the next count. So the current state is always there, whatever happens to that other page while it's being written. If the newer page is right but something that it refers to isn't, the older page counts. But then the archive is damaged, and Furl says so.

From Furl 1.8 on, more can follow on a page: its size (4 bytes), and a fourth shelf with up to 8 sheets, for the fingerprints of scattered pieces (see [Sheets](#sheets)). In an encrypted archive, this part is encrypted by itself. An earlier Furl doesn't look there. It opens such an archive as always, but if it changes the archive, these fingerprints are gone, and the next version takes longer. They aren't needed to read an archive. So a reader has to act as if this part weren't there if it makes no sense, if a sheet on that shelf can't be read, or if it lies where something else is.

**Damaged pages.** A page with a wrong checksum was the newer one if its count is one higher than that of the other page, or if the file continues behind the position that the other page has for the next data. Then the other page counts, and there was a newer state that nobody can read: either the power failed while its page was being written, or the page is damaged. Nothing in the file shows which, so Furl mentions both. Otherwise it was the older page, and nothing is missing. After a lost state, the next version leaves out one number, because the lost one may have had a version of its own.

If a page has the right checksum, but the password doesn't open it, it has the copy of another header, or its count doesn't belong in its place, that's no accident. Someone has changed the file, and nobody can say what the newest state was. So Furl says the same as for a lost state then, whatever the count of that page is.

**Empty pages** (from version 5 on) have the count 0. They have nothing on their shelves, 1 as the number of the next version, 12288 as the position for the next data, and zeros for the other numbers. They are encrypted like any other page. An empty page says that no state has been written there yet, so nothing is lost, even if the file continues. A new archive has one as its first page until its second state is written. An empty page is never used as a state: if the other page can't be read, the archive is damaged. If both pages are empty, no version was ever finished. That only happens if an archive is made on another PC, where it has its name from the start. The next version is the first one then, and begins the archive again. In version 4, there were zeros instead, which say no more than a damaged page. If the file continues behind the first state, nobody can tell whether the second one was lost or never completed.

### When the header is written again

A reader that doesn't know what is new in a later version of the format would take it for damage, go on from the older page, and write over the new version the next time. So whoever adds something that the archive's format version doesn't have first writes the header again, with the new version, before the page that refers to the addition. If the power fails in the middle of that, nothing may be left of the header. So these three are written in this order, and each has to be on the disk before the next:

1. an empty page where the new page is going to be, with a copy of the new header at its end;
2. the header;
3. the page.

If the copy is there already, nobody writes it again, because it may be the only one.

If the header can't be read, or if its signature or checksum is wrong, a copy takes its place. That needs a page with the right checksum in the place where its count belongs, because another file may have such an archive inside. Of two copies, the one with the higher version counts, and if a reader doesn't know that version, it must not open the archive. The same goes for a header with the right checksum. So all later versions of the format have to leave the signature, the version, the checksum of the header and the copies where they are.

### Sheets

Sheets are packed like one half of an index in version 2, and never change. No two sheets in an archive ever have the same number, not even when one is gone.

**Versions:** how many there are, then for each:

- its number, and the time when its files were listed (8 bytes). From Furl 1.7 on, an odd time says that files were only added to the version before or removed from it, so nobody has looked at the others;
- a byte with the level. From version 5 on, 128 is added, and the number of the Furl that made this version follows. For Furl 1.6.0, that's 1 x 65536 + 6 x 256 + 0 = 67072. Another 64 says that this version *vouches* for the contents of its files, see below;
- the comment, the number of files, the number of folders, the bytes in all files, in those that were new or had changed, and those that the archive took in for this version, and how many files couldn't be read;
- how many versions back the one is that its list is told as a difference from (0: the list is complete), and the sheet with that list.

Up to Furl 1.5.6, a file could get the contents of another one if several inputs had something with the same name, size and date. A version vouches for its contents if it's the first one, if the version before does, or if every file whose name several inputs have was read for it, as far as it can be read, or comes from a version that vouches. If it doesn't, such files are read again as soon as all of these inputs can be reached. When files are added to a version or removed from it, the new version vouches if the old one did.

**Lists:** how many entries of the other version's list are gone; for each of these, how many entries stay between it and the one before; then the new entries, like the second half of an index. A list has all folders first, then all empty files, both by name, then the other files in the order of the stream.

- From Furl 1.7 on, bit 3 of the attributes (`8`), which no file has on Windows, says that this file, or everything in this folder, was out of reach. So nobody has looked at it for this version, and everything there is as in the version before. The next version compares it with the last one for which somebody has looked. A reader ignores that bit.
- From Furl 1.7.1 on, files that aren't empty have a mark that says which file on the disk it was (`io::which_of`). If the attributes have a mode, the mark is in bits 6 to 14, from 1 to 511. Otherwise it's the upper half: octal 170000, which is no kind of file, and 12 bits. When the next version is made, a file with another mark is read again, whatever its size and date say. So are all files in a folder in which at least half have other marks. A folder with only one or two files says little by itself, so there the folders around it count. Without a mark, nobody knows which file it was. How a mark is made is up to the program that writes it: if two of them do that in different ways, some files are read once more than necessary. A reader ignores marks.

**Groups:** like the first half of an index, without the part in front of the groups. The first group of a sheet counts its place in memory from 0.

**Fingerprints:** how many there are, the gaps between them (in the memory of all groups, see [Contents behind files](#contents-behind-files)), their sizes, and the first 24 bytes of the SHA-256 of each. A fingerprint stands for a piece of a group, 64 KB on average and 1 MB at most.

- The piece belongs to the group itself from the first byte to the last, so that a later group can copy it. Pieces are cut at places that depend only on the content, and at every multiple of 4 MB in a file (`cut_by()` in `earlier.rs`). A stretch of more than 1 MB without such a place is repetitive. From Furl 1.8 on, it's cut after every megabyte. Before that, it had no fingerprints. Files below 64 KB have none. The contents of packed files count as files here.
- The fourth shelf has scattered pieces. They contain copies from other groups, but have 512 parts at most, and nothing in them is made again. Whoever finds such a piece copies every part from the group that has it as its own.
- Up to Furl 1.7.1, a fingerprint could stay when versions were deleted, although notes about packed files had taken the place of its piece. Nothing in the archive says so. Before relying on a fingerprint that reaches behind the files of its group, compare the contents. That isn't necessary if the group has no holes except those of streams that are made again: then it has never been packed again.

New entries go on a sheet of their own, together with those from the last sheets of that shelf that have at most twice as much on them. So there are never many sheets.

### Groups in versioned archives

Groups are as in all archives, and versions share them. A file that hasn't changed stays at its place in the stream. A new version only adds groups with what's new, and these copy the rest from older ones. No place in the stream is used a second time. Payloads can be anywhere, also in several pieces: each cut of a group says at which byte of the payload, as it is stored, it's cut, and at which position it continues. Neither payloads nor sheets may overlap.

**When versions are deleted,** the groups that nothing else needs are deleted, too. If only a part of a group is still needed, the group can be packed again: it keeps its place in the stream, and what nobody needs becomes a hole. Far copies that nobody needs any more become holes as well. Then data from the end of the file moves into the gaps.

Payloads are encrypted as always. What is authenticated along with sheets and pages is under [File](#file).

**Drive images** are nothing special for the format: files called "C.vhdx", for example, that happen to be virtual disks in the format of Windows (`image/vhdx.rs`). Blocks of 1 MB with nothing in them are left out of these, and everything else that is free on the drive is zeros.

## Blocks

`archive/pieces.rs`, `archive/direct.rs` and `archive/thorough.rs` write them, `archive/decode.rs` reads them.

### Sorted (codec 1)

The number of symbols, the number of starting points, the starting points (4 bytes each), the number of parts, their sizes (0: stored as it is), then the parts. The block is the Burrows-Wheeler transform of its pieces, one behind the other (`codec/bwt`). Several starting points let one thread follow many chains at once, and many threads share a block. For the run coder, the transformed text is cut into parts of half a megabyte to two megabytes.

### LZ (codec 2)

The size of the LZ data (0: stored as it is), the LZ data, then the size and data of the operands of every piece that has any (`codec/lz`, `codec/exe`). All LZ blocks of a lane form one stream, and copies may reach back to its start. Still, blocks are decoded independently: first, every block restores all it can on its own, with zeros where bytes come from earlier blocks. Then those copies are repeated in order. The encoder predicts literals from what the decoder knows in the first pass.

A block is a series of segments of up to 48,000 symbols. A segment begins with 8 bytes: its size (3 bytes), the number of sequences and the number of literals behind the last one (2 bytes each), and a byte with the *stride* (6 bits, 1 to 32) and the *mode* (2 bits). A literal is predicted from the byte before it, from the one that would continue the last match, and from the one a stride earlier. Blocks of vintage 2 differ from older ones in three ways:

- **Mode.** The place of a byte in a number or a record says something about it, and about sequences that begin or end there. The mode tells which place counts:
  - 0, the only one in older blocks: the position in the block modulo 4;
  - 1, for text: none;
  - 2: for literals, the position modulo the stride, and for sequences, modulo 4;
  - 3: for literals, the position modulo the stride, and for sequences, modulo the stride of the segment before (4 for the first one).

  Places in records have models of their own.
- **Learning.** A model learns quickly in the beginning, and more slowly with every symbol that it has seen: a third of the way for the first one, then a quarter, and so on. In the end it's one part in 32 (for literals, the model that knows how the last match would continue), 128 (the other two for literals) or 64 (sequences). In older blocks, all models learn equally fast, depending on how far the block has come.
- **The byte before.** The lower half of a literal is predicted with the whole byte before it, and not only with the upper half of that byte.

### Dictionary (codec 3)

The words of the group, packed like one half of an index. It restores nothing itself.

### Samples (codec 4)

The shape, the length of a row (0 for sound), the number of bytes before the first sample, then the coded samples (`codec/samples`).

- In groups of vintage 0, the shape is one byte: bytes per sample - 1 (one bit), + 2 if big endian, + 4 if signed, + 8 for every channel but the first.
- In all others, it's bytes per sample - 1 (two bits), + 4 if big endian, + 8 if signed, + 16 for every channel but the first. Samples of three or four bytes have no rows, and two more bytes follow for them.
  - The first byte has flags. 1: the samples are floating-point numbers. 2: they still have a fraction after they have been doubled as often as the second byte says. 4: all of them are exact multiples of a number, which follows both bytes as an `f64`.
  - The second byte is signed: how many of the lowest bits are zero, or how often floating-point numbers are doubled to become whole numbers.
- The coded samples begin with the bytes before the first sample and those behind the last one, as they are. With three or four bytes per sample, a list of the samples that don't fit into all this comes next, such as the head of a file: how many there are, and for each how many lie between it and the one before, and its bytes.

### Quick (codec 5)

Used for everything at level -1, and for dense data at the other levels. It's laid out like an LZ block, but stands alone and holds at most 1 MB (`codec/quick`). It's cut into segments of 256 KB. A segment begins with six numbers: how many tokens, literals, new distances, rests of literal runs and rests of lengths it has, and how many bytes of distance bits. Then come five lists in this order: tokens, rests of literal runs, rests of lengths, literals, distance classes. At the end are the low bits of the distances, as they are.

A token is a byte that says how many literals come, how long the copy is, and whether its distance is new or one of the last three (1, 4 and 8 in the beginning). A list is plain, a single repeated byte, or coded with one to eight Huffman codes of up to 10 bits. The byte before says which of these codes to use, and four streams are decoded side by side.

### Photos (codec 6; from version 4 on)

Parts of JPEG pictures (`codec/jpeg`). Each is a piece, and they are coded one after the other by models that remember all before it. A part is some rows of units (MCUs) of a scan, from the byte with its first bit up to the one with the first bit of the next part. The head of the file isn't in there, but goes with other data. The block begins with this for every piece:

- a byte: 0 for the same head as before; 1 for the same except for width, height and restart interval, which follow; 2 if a head follows; 3 if a head follows, and the scans of a picture that has several. A head has the number of components (+ 8 if each is followed by its name, + 16 if progressive), width, height, restart interval, two bytes for each component with its sampling factors and tables, then the tables that are used: quantization (0: bytes, 1: words, 2 and more: quality 1 to 100 of the usual tables) and Huffman codes (0: counts and symbols follow as in the file, 1 to 4: the examples of the standard, 255: none);
- a byte with flags: 1 if the scan ends here, 2 if bytes are filled up with ones, 4 if the mark for the end of the picture follows, 8 to 32 for how many bits of the first byte belong to what comes before, 64 if other bytes come behind the picture. With 64, the next byte says how many, at most 15: pictures inside other files take up a multiple of 16 bytes, so that what follows stays in step;
- the first row and the number of rows, those bits, the means (DC) of the last blocks before, and the other bytes.

After all of these come segments of about 48,000 symbols: 3 bytes with the size, then the data. They stand for the coefficients of one block after the other, in the order of the units: the number of the last one that isn't zero, the inner ones, the edges (first row and column), the mean. Everything that can only be written in one way in the file is made again from that. Pictures that do it differently aren't packed this way. If a picture has several scans, all coefficients are restored first. Then all scans are written from them, with the heads between them as they were.

### Mixed (codec 7; from version 5 on)

Text of one or more pieces, 4 MB at most, each block by itself (`codec/mix`). The size of the coded text (0: stored as it is), then segments: 3 bytes with the size, then the data of up to 131,072 symbols.

There are twelve contexts: the last two to five bytes, the word so far, the word before, what's above in the line before, the column, the shape of the line, and pairs of these. Each remembers the last two bytes that came after it, and how often in a row the last one did. There is also the *match*, the latest place where the last five bytes occurred before. The byte that has come most often in a row is the *guess*.

The first symbol for every byte says whether the guess is right. How probable that is comes from a weighted sum over all contexts, with sets of weights chosen by the bytes before and the length of the match. If the guess is wrong, two symbols follow for the halves of the byte. Eight tables have logarithms of the probabilities of all sixteen values, and only learn from such bytes. The probabilities come from their weighted sum, with something added for bytes that contexts remember. In a match of 64 bytes and more, a single symbol says that the next sixteen all come from there.

### Foretold (codec 9; from version 5 on)

Programs and tables (`codec/foretell`), 8 MB at most. Such a block is in the stream of LZ blocks of its lane (codec 2) and looks like one of them: the size of the coded data, the coded data, then the operands of every piece that has any. It copies nothing from other blocks, but they may copy from it.

The coded data begins with a byte for the size of the tables: 0, 1 or 2 for 2^13, 2^14 or 2^15 pairs of places in each table of the twelve contexts, and half as many pairs of rows in each of the eight tables with rows. If 4 is added, the block is coded from its end to its start, and has to be turned around when it's complete. Then come the *periods* of all stretches of 4096 bytes: how many in a row have the same one (a number), and which it is (a byte, 2 to 64). The period says how many bytes further up the *byte above* is. Then come segments as in codec 7.

As in codec 7, twelve contexts remember what came after them. So do the last byte alone, and the latest place where the last five bytes occurred before. When a match of 8 bytes or more breaks off, its place is followed for a while longer. The contexts are made of the last five bytes, the one eight back, the one above, the one above that, the one above the next byte, the position in the record and modulo 4, and the byte that would continue the match. The guess is what came most often in a row. Only if its probability is 25,400 of 32,768 or more, the first symbol for a byte says whether it's right.

If it isn't, or if nobody asked, a symbol follows for each half of the byte. Its share of 32,768 is worked out in four steps, one for every bit, the highest first: what is left is divided by how probable a one is, and neither side gets less than 16, 8, 4 and 2. That probability comes from a weighted sum of 24 numbers. Eight contexts have a row with a number for each of the 15 decisions that half a byte can come to, and the bytes that are remembered add something as long as they fit. The weights are the sum of three sets, chosen by the match and the bits so far, by the last byte, and by the one before it. In a match of 64 bytes and more, a single symbol says that the next sixteen all come from there.

### Weighed (codec 10; from version 5 on)

The same block as with codec 1, but its parts are coded in another way (`codec/weighed`). A part consists of segments as in codec 7 and is coded run by run: first the letter, a symbol for each half, then the length.

As in codec 9, the share of 32,768 that a half has is worked out in four steps. How probable a one is comes from a weighted sum of eight numbers, from rows for eight contexts: two that know nothing and forget at different speeds, the letters of the last three runs, the letter that has come most often of late, and two pairs of these. The weights are the sum of three sets, chosen by the bits so far, by the last letter, and by which of the last letters are alike and how long their runs were. Then half of the probability comes from how often such probabilities have come true before. The letter of the last run can't come again, so a bit that follows from that isn't coded.

The length is asked for step by step: is it more than 1, 2, ... 8, then more than 9, 11, 15, ... For the latter, the bits follow that say which one of them it is, eight at a time.

### Columns (codec 8; from version 5 on)

A table of numbers: records of the same size with the same fields in the same places (`codec/columns`). Always a single piece, 4 MB at most. The layout comes first:

- the number of fields, and for each a byte: the kind (4 bits), the logarithm of its width of 1, 2, 4 or 8 bytes (2 bits), and 64 if the highest byte of a number comes first. The kinds are:
  - 0: the same byte in all records, which follows;
  - 1 and 2: single bytes. With 2, the last byte of the field knows the one in front of the field;
  - 3 to 6: whole numbers with a sign;
  - 7 to 10: floating-point numbers that are multiples of a unit;
  - 11 to 14: floating-point numbers that are whole numbers divided by a unit.

  The unit follows as an `f64`. Each of the last three comes in four ways, depending on what a number is compared with: nothing, the one in the record above, where the last two would go on, or the mean of those above, of which each new one counts a sixteenth. In the first record, that's zero. The second one has a single number above it;
- the number of bytes in front of the first record, these bytes, then those behind the last record. All fields together have 1 to 256 bytes.

Then come segments as in codec 7, of up to 65,536 symbols. They hold one field after the other, in all records.

- *Bytes* go from the last one of the field to the first, in two halves each. Three models are mixed: one chosen by the byte behind it in the field, one by the same byte in the record above, and one for all.
- *Numbers* are stored as the difference from what is expected: its number of bits, then the bits below the first one. A symbol has the upper part of the number of bits, one the lower part and the next two bits, and one four more bits. The rest is noise and is stored as it is. Then comes a sign, unless the difference is zero. Models are chosen by the numbers of bits of the last two differences. The upper part 15 stands for a number that is stored as it is, with all its bits.
- *Floating-point numbers* are stored as how many units they have. From that, the nearest number is calculated, and one more symbol corrects its bits as if they were a whole number: 0, -1, 1, -2 and so on. 15 stands for 15 and what the next 8 bits say. Numbers that are compared with nothing are stored as size and sign, so that a zero can have a sign, too. What doesn't fit (no number, infinite, too far off) is stored as it is, as above.

### Stored (codec 0)

The bytes themselves.

## Transforms

**UTF-16** (`codec/text/wide.rs`). UTF-16 text becomes UTF-8: half the bytes, and the same words as in all other text. In front is how many stretches there are, and for each how many bytes stay as they are and how many letters follow them. Halves of pairs that stand alone are written like any other letter of three bytes, so everything comes back exactly.

**Words** (`codec/text/words.rs`). Words, and in prose also what's between them, are replaced by byte values that the text doesn't use: one byte for the most frequent ones, two for the others. Capitals are written as a prefix. A space between two words is implied.

**Repeats** (`codec/text/lzp.rs`). A long repeat that a hash of the last bytes predicts is replaced by a mark and its length. That keeps the sort quick where data repeats a lot.

**Targets** (`codec/targets.rs`; from version 5 on). In ARM64 programs, two instructions count from themselves: BL, a call, has 26 bits for how many instructions away the function is, and ADRP has 21 bits for how many pages of 4 KB away an address is. The number of the instruction is added to the first, and that number divided by 1,024 (its page) to the second, with the remainder that fits. To unpack, both are subtracted again. A list beside the piece says where: the number of the first instruction in the list, which is its place in the file divided by four; then for each stretch how many bytes lie between the end of the last one and its start, and how many instructions it has. If a piece has both this and operands, the operands were taken out of the result of this transform. Then beside the piece are the size of the side stream for the operands, that stream, and the list.

**Operands** (`codec/exe`). The encoder goes through x86 code instruction by instruction, leaves opcodes in the main stream, and codes displacements, immediates and jump targets with models that know the instruction. The tables that linkers add (exception table, relocations, ...) get their own models.

## Reconstructing compressed streams

`archive/opened.rs`, `codec/replay`; from version 3 on

ZIP files, PNG pictures and many others contain DEFLATE streams, in which no codec finds anything to save any more. So such a stream is cut into units of whole blocks with about a megabyte of content. The content is kept instead of the packed bytes, and in the end the packed bytes are made from it again, bit for bit.

The content alone doesn't say how it was packed: which of many possible matches were chosen, where blocks end, and which codes they have. But nearly every such stream comes from zlib or one of its descendants, and what these do follows from the content and their settings. So a reader does what that packer would have done, and the *notes* only say where it did something else. For most files, the notes take a thousandth of the packed bytes, or less.

A group lists its streams behind its copies, sorted by place. First comes how many there are, then each of these numbers for all of them:

1. the gap between the end of the one before and the beginning of the packed bytes, which are in the files,
2. how many packed bytes there are,
3. the gap between the end of the content before (at first: of the files) and its own content,
4. how much content there is, 16 MB at most,
5. how many bytes in front of the content belong to the same stream and are needed as well, 32 KB at most,
6. how many bytes of notes there are; they are one behind the other at the end of the group,
7. how many slices the packed bytes are cut into, minus 1.

Then come the sizes of all slices but the last one of each stream, as differences from the one before. Slices are for PNG files: between two of them are 12 bytes that aren't part of the stream (checksum, size and name).

The packed bytes themselves are holes that the list of copies doesn't mention. They are made when everything else in the group has been restored, and nobody copies from there. Content that turned out to be of no use is a hole as well.

### Lines of pictures

From version 5 on. In a PNG picture, every line begins with a byte that names one of five filters. What follows is only what the filter has left: the difference from the bytes to the left and above. The models for pictures do better without that. So the content of such a stream can be in the group in another way: first the filters of all lines, one byte each, then the bytes of all lines as they were before (`codec/lines.rs`).

The position and size of the content stay the same, and count as if the filters had been applied. To make the packed bytes again, the filters are applied first, to the lines that are needed. If the group says that it has pictures (+ 128 to its vintage), there's one more entry here for every stream:

- 0 if the content isn't a picture, or is there as it is;
- 255 if it belongs to the same picture as the last unit that has one;
- otherwise the distance from a byte to the same one of the next pixel, 1 to 8, and three numbers: how many bytes a line has without its filter (a megabyte at most), how many lines there are, and how far the content of this unit is from the beginning of the picture.

All that a unit needs, including the bytes in front of its content, has to be in its picture, and the picture in front of all notes.

### Notes

Notes begin with the *manner* of the packer, one byte, see below. If that packer works in parts, a number says how much of the first part came before this unit. The next byte says at which bit of its first byte the unit begins, + 8 if the stream ends with it. If that isn't the first bit, a byte with the bits before it follows. Then come:

- the number of blocks, and for each a byte (0 stored, 1 usual codes, 2 own codes; + 4 for the last one of the stream; + 8 if its codes aren't those that zlib makes for these symbols), how many tokens or stored bytes it has, and with + 8 the size of the description of its codes in bits, and the bits;
- the number of tokens that aren't as predicted, and for each how many were right in between, its length - 2 or 0 for a single byte, and for a length its distance, or 0 if at least the distance was right.

**Manners** (`codec/replay/foresight.rs`, `MANNERS`) name a packer and its level: how it goes on from one match to the next, its hash function, how many places it looks at, and which matches it finds too short or too far away. There are those of zlib, zlib with more memory, zlib with the CRC instructions (Chromium, Cloudflare), Intel's version (.NET 3 to 8), zlib-ng and zlib-rs (.NET 9, Rust), the settings for pictures, and packages of Windows. This table and all that `Foresight` does with it are part of the format, down to the last guess: a change would make other bytes from the same notes. New packers can only be added at the end, with another version of the format. So that nobody can make a reader search forever, there's a limit to how many places it looks at (`patience_for`), and streams that would exceed it stay as they are.

### Pictures in GIF files

`codec/replay/gif.rs`; from version 5 on. They aren't DEFLATE, but are in the same list. The packed bytes begin behind the byte that says how many bits a pixel has, and go up to the empty block at the end, including that one. The content is the pixels, one byte each, at least one. There's nothing in front of it, and there are no slices.

The LZW codes follow from the pixels if the packer always takes the longest string that is known. Codes are written lowest bit first. At first they have one bit more than a pixel, and one more as soon as the reader of the file expects that, up to twelve. A table with 4,096 entries learns nothing more. The notes:

- 255, where others have their manner;
- a byte with how many bits a pixel has, 2 to 8. No pixel may have more;
- a byte with flags: 1 if the first code is the one for a new table, 2 if the last one is the one for the end, 4 if there's something behind it;
- a byte with the size of all blocks but the last one, 1 to 255;
- after how many codes there's a code for a new table, 0: never;
- how many tables have another size, and after how many codes each of them ends. These are the first ones;
- with flag 4: a byte whose lowest bits fill the last byte of the codes, how many bytes follow that, and these.

Then nothing may be left of the notes, and there have to be exactly as many packed bytes as there should be. A reader may give up if strings are so odd that its table finds hardly any of them at the first try (more than 2^20 further tries, plus 64 for each pixel). Writers leave such pictures as they are.

### Letters that stand for bytes

`codec/replay/letters.rs`; from version 5 on. These are in the same list, too: base64 and hexadecimal numbers. What is made again are the letters, with everything between their lines, and the `=` at the end. There's nothing in front of the content, and there are no slices. The content is the bytes that the letters stand for, except those of streams that have been opened in there. Behind them are the contents of these streams, one after the other. Bits that are left over in the last letter are zero. The notes:

- 254, where others have their manner;
- 0 for base64, 1 and 2 for hexadecimal numbers with small and with capital letters; + 4 if `=` stand for the letters that the last four lack, which only base64 has;
- how many letters a line has, 0: there's just one line. With several lines: how many letters the first one has, at least one and no more than the others, how many bytes are between two lines, 1 to 64, and these bytes. Only the last line may be shorter;
- how many streams, or parts of them, have been opened in there. Then one after the other of these numbers for all of them: how many bytes are between the end of the one before and this one, how many packed bytes it has, how much content, how many bytes in front of its content belong to the same stream and are needed as well (32 KB at most), the size of its notes, and how many slices it's cut into, minus 1;
- the sizes of all slices but the last one of each stream, none of them empty. Between two of them are 12 bytes, as above;
- the notes of all these streams, one behind the other. They begin with a manner or with 255: letters within letters stay letters.

Then nothing may be left of the notes or of the content, and the letters have to take exactly as many bytes as there should be.

## Entropy coding

`codec/cdf.rs`; the operands have a coder of their own, `codec/exe/coder.rs`.

All codecs but the quick one share one kind of model: sixteen cumulative probabilities in one 256-bit register. Decoding compares all of them at once, and an update moves all of them at once. A prediction mixes two to four models with weights that are learned by expectation maximization. Symbols are coded with interleaved range ANS (32-bit states, 16-bit renormalization, 15-bit probabilities). Floating point is only used where IEEE 754 defines the result exactly.

**Run coder** (`codec/runs.rs`). It codes a sorted block run by run: the byte as two nibbles, predicted from its recent frequencies and from the bytes of the last two runs, then the length, predicted from the byte and its usual length.

**Samples.** A normalized LMS filter with sixteen inputs (left, above, other channel) predicts each sample. The error is divided by a power of two that follows from how large the errors nearby were. The quotient is coded with models chosen by that size. The remainder is noise and is stored as it is.

Sound in groups of vintage 1 and 2 goes through another filter first (`samples/learn.rs`). Its 24 inputs are the latest samples of the channel, or 16 of them and eight of the channel before, up to two places ahead. The weights are those that would have predicted the samples so far best, by least squares. After every 256 samples, the equations are solved again, and what is older only counts 0.2 times as much from then on. The LMS filter gets what the first filter has left of the latest samples. Of samples with three and four bytes, the upper 24 bits are predicted, and of floating-point numbers the whole number that they are made into. The bits below are stored as they are. All of this is IEEE arithmetic in a fixed order.

## Limits

| | |
|---|---|
| Size of a file or archive | 2^60 bytes |
| Group | 257 MB (a file is only cut at whole megabytes); in version 2 with far copies 512 MB, and 257 MB without them; in version 3 512 MB with contents and notes |
| Content of a stream that is made again | 16 MB, streams are cut into units |
| Lines of pictures that all streams of a group need to be made again, each counted as often as something needs it | 8 times what lies between the files and the notes |
| Piece | 16 MB |
| Sorted block | 16 MB |
| LZ block, block of mixed text, table | 4 MB |
| Block that is foretold bit by bit | 8 MB |
| Record of a table | 256 bytes |
| Quick block | 1 MB |
| Block of photos | 16 MB; 2^19 blocks of 8 x 8 for a picture with several scans |
| Copy distance inside a lane | 1 GB |
| Sheets on a shelf | 24; 8 on the fourth one |
| Path | 32,000 characters, no `..`, no characters that Windows doesn't allow |

A reader must treat every number in an archive as hostile. Before anything is decoded, `Index::parse` checks ranges, sums and orders, and that memory and time stay in proportion to the size of the archive. No decoder writes outside its buffers, whatever it's given. `crates/furl-tests/src/bin/fuzz` attacks all of this with archives whose checksums are right.
