# The .furl format

This describes how an archive is laid out and why. The byte-exact definition of the coded streams is the code; every
section names the files to look at, below `crates/furl-engine/src`. All numbers are little endian. "Number" means a
variable-length integer: seven bits per byte, lowest first, the top bit set on all bytes but the last. "Signed" numbers are
zigzag-mapped first.

## The idea

One method does not suit everything, so Furl looks at the data first and sends each part down the lane that fits:

| Lane | For | How |
|---|---|---|
| Text | prose, markup, logs, source code, in UTF-8 or UTF-16 | frequent words become one- or two-byte codes, long repeats go, then block sort and a run coder; parts that get smaller that way (much source code, generated files) go through LZ instead, and at level -4 most text with a structure is foretold by many contexts |
| Tables | binary data with many short patterns | reversed, long repeats out, block sort and run coder |
| Numbers | records of measured or counted numbers | column by column, each number by how far it is from those above; floating point numbers as multiples of the unit that is hidden in them |
| Programs | machine code and everything else | operands of x86 code are taken out and coded by models of their own, the rest goes through LZ with context-mixed literals |
| Pictures and sound | uncompressed samples | every sample is predicted by a filter that tunes itself; the errors are coded |
| Photographs | JPEG pictures, also inside of other files | their Huffman code is undone, the coefficients get models that know the blocks around, and the same Huffman code is made again |
| Stored | already compressed or encrypted data | as it is, or through the quick codec where a few percent can still be saved (many photographs) |

Level -1 takes a shorter way: words, operands and samples as above, but everything except pictures and sound goes through a
quick LZ codec with plain Huffman codes. The other levels differ only in how large the blocks are and how hard the encoder
searches; a reader does not need to know the level.

Before that, what is packed inside of files is opened (ZIP files and everything that is made like them, GZIP, PNG and GIF pictures, PDF
documents), and what stands in them as letters becomes bytes again (base64, as in e-mails), so that its content is packed like everything else, and long repeats anywhere in the archive (whole files, other
versions of a file) are found by content and kept only once. Everything is cut so that many threads can work at the same time,
both when packing and when unpacking.

## File

`archive/container.rs`, `archive/crypto.rs`

| At | Size | |
|---:|---:|---|
| 0 | 8 | signature `46 55 52 4C 1A 0D 0A`, format version `01` to `05` |
| 8 | 1 | flags: 1 = encrypted, 2 = keeps versions, see "Archives that keep versions" (from version 4 on). A reader refuses all others |
| 9 | 3 | from version 5 on, which Furl has written the archive last: 0, 6, 1 are 1.6.0. Before that these are flags as well, and zero |
| 12 | 4 | rounds of the password function |
| 16 | 8 | position of the index |
| 24 | 8 | its size |
| 32 | 8 | its checksum |
| 40 | 16 | salt |
| 56 | 8 | checksum of the 56 bytes before |
| 64 | | payload of the groups, block after block, then the index |

A new archive is written to a temporary file and renamed when it is complete, so there is never a half-written one. The same goes for an archive that
is changed, unless it keeps versions.

**Writer version.** The three bytes after the flags identify the Furl version that wrote the header. They are there for people, and for later versions that know of a bug in an earlier one. Readers must accept any value in these bytes. In archives that keep versions the header says who has written it, and its copy on each page who has written that page.

**Versions.** Furl reads all versions and writes the latest one, 5, from 1.6 on; 1.5 writes version 4. Older versions of Furl say that such an archive was made by a newer one. Up to 1.4 an archive had the first version that could say all there was to say: version 2 (Furl 1.3) as soon as a
group copied something from another one, which takes more than one group, so more than 256 MB of files; it lists copies in
another order, allows larger groups, and packs long metadata in parts. Version 3 (Furl 1.4) as soon as something that
was packed in a file had been opened, see "Reconstructing compressed streams". Everything else is the same in these three.

Version 4 has all that version 3 has, and in front of the position of its payload every group has a byte that says for which *vintage* of the codecs
its blocks were made: 0 for those of Furl up to 1.4, 1 for those of 1.5, 2 for the current ones (from version 5 on). Behind the size of its payload stands how many cuts that has: none but in
archives that keep versions. Groups of an older archive stay as they are when it is changed, so
both can stand next to each other.

Version 5 has all that version 4 has. New are the models of LZ (vintage 2), text that is foretold by many contexts (codec 7), tables that go column by column (codec 8), programs that are foretold bit by bit (codec 9), another coder behind the block sort (codec 10), and pictures whose lines have lost their filters: a group with some of these has 128 more in the byte with its
vintage, see "Streams that are made again", as well as pictures of GIF files and letters that stand for bytes, and more that is authenticated along with what is encrypted. Codecs 7 to 10 can stand in groups of any vintage.

Checksums are 64 bits, not cryptographic (`base/hash.rs`). Those of the index, the sheets and the pages cover the bytes in the file. That of a block covers what the codec has made, before that is encrypted, and the index
keeps the lower 32 bits. So damage is noticed before anything is decoded. Files have a second checksum over their contents: hashes of every megabyte, combined with the size.

A matching checksum doesn't prove that two files are identical. The hash adds up sixteen 128-byte blocks before mixing them, and a sum ignores order. So it misses two 8-byte numbers that are swapped within 2 KB, if both are in the same column of those blocks, and a count that moves from one to
another (3 and 4 become 2 and 5). In files full of such numbers, that affects 1-6% of small edits. Random damage is still detected. Compare the contents before treating two files as identical, as Furl does. In version 6, the hash will include the position of each block.

**Encryption** (optional) covers contents, names, sizes and all other metadata. Every block and the index are sealed on
their own with AES-256-GCM: 12 random bytes of nonce, ciphertext, 16 bytes of tag. The key comes from the password (UTF-8)
through PBKDF2-HMAC-SHA512 with the salt and the number of rounds from the header, 210,000 by default.

What something is and where it belongs is authenticated along with it, so nothing can be used in another place. That is a list of numbers of 8 bytes each, of which the first one says what it is:

| | from version 5 on | before |
|---|---|---|
| block | 3, the start of its group in the stream, its number in the group | start x 65537 + number, a single one |
| index | 4, the header | 2^64 - 1, a single one |
| page, see "Archives that keep versions" | 1, its count, the copy of the header that stands on it | 1, its count, 0 |
| what follows on a page | 5, the count of the page, the copy of the header that stands on it | |
| sheet | 2, its number | the same |

"The header" is its first 56 bytes without the checksum of the index, so six numbers. Nobody can change it without the password then, or say that the index lies elsewhere. An update keeps old groups as they are, so for
blocks it is the vintage of their group that counts, 2 or an older one. A page of version 4 has zeros where later ones have the copy, and can still be the one that counts when the header says 5 already. The copy on an encrypted page has to be the
header of the archive, but its version may be a lower one, or on a page with the count 0 a higher one, and it says which Furl has written this page, not the header. If a page has the right checksum and cannot be opened, or has another copy, somebody has changed it, and the other one counts, see "Versioned archives".
What none of this prevents: whoever has a copy of an earlier state of an archive can put that back as a whole, and the same goes for a copy that somebody else has gone on with. Nothing in the file tells.

**Self-extracting archives** (`archive/program.rs`, usually called "name.furl.exe") contain a Windows program, optional settings and the archive data, in that order:

| | |
|---|---|
| program | `Furl.sfx` as it lies beside Furl's own programs. What Windows loads of it ends with its last section |
| settings | only if there are any: `46 55 52 4C 53 45 54 1A`, their size (4 bytes), then lines of UTF-8 text, `name=value`. `open`: path in the archive of a file that is suggested to be opened when all is unpacked. A reader passes over names that it does not know |
| archive | like any other. All positions in it count from its own signature, so it is still one when what lies before it is cut off |

A reader looks for the signature within a megabyte behind the last section, whatever the file is called. 7z and RAR archives behind a
program are found in the same way, ZIP archives from their end. Bytes behind the archive, such as a signature of the whole
file, do not matter. Such a signature is taken out of the program's header when the archive is changed, because it would be wrong.

## Index

`archive/index.rs`

The size of the first half (up to version 4 as four bytes, which was enough for some 40 TB, from then on as a number), then the two halves, each packed on its own. The first byte says how: 0 plain, 1 block
sorted (then the size, the starting point and the runs, as in codec 1), 2 LZ (the size and the LZ data, as in codec 2), 4 LZ with the models of vintage 2, from version 5 on. From version 2 on a half
can also consist of parts (first byte 3): the size of all together, then size and content of every part, packed in one of
the other ways. All parts but the last hold 1 MB. Numbers of one kind stand next to each other, which packs much better than records: "for each" below means one list with an entry for each. All are numbers if nothing else is said.

*First half:* a byte with the level (0 to 4), the time of creation (8 bytes, in 100 ns since 1601 as in Windows), size and text of the comment, how many groups there are, then one group after the other:

- where it begins in the stream, and how much of that it has; from version 3 on how much lies behind that, and the gap to the group before in memory, see "Contents behind files" (the first one of a list counts from 0);
- from version 4 on a byte with the vintage, see "File"; position and size of its payload; from version 4 on how many cuts that has, and for one after the other from which byte on, and at which position it goes on;
- how many blocks it has. For each a byte with the codec and 16 times the lane (0 stored, 1 text, 2 tables, 3 programs, 4 samples); for each the size of its payload; for each its checksum (4 bytes); for each how many pieces it has;
- for each piece of all blocks its position, as the signed difference to the end of the piece before; for each a byte with its transforms; for each its size; then for one after the other the size inside the block, and with transform 16 the size after that, if these are there at all, see "Blocks and pieces";
- how many copies it has, and these, see "Copies"; from version 3 on the streams that are made again, and with + 128 in the byte with the vintage the pictures among them, see there.

*Second half:* how many items there are (files and folders), then for one after the other how many bytes its path has in common with the one before, and how many more it has; the size of these and all of them; for each twice its attributes, + 1 for a folder; for each its time,
as the signed difference to the one before; for each file its size; for each file that is not empty the gap between the end of the one before in the stream and its beginning; for each file its checksum (8 bytes).

**Attributes** (`archive/attributes.rs`). The lower 16 bits are those of Windows. If bit 15 (`8000`) is set and the upper 16 bits are the mode that Linux has
for a file, a folder or a link (octal 100000, 040000 or 120000 under the mask 170000), these say who may do what with it. The usual ones, 644 for files and
755 for folders, are left out, so that the same files make the same archive on every system. The content of a link is the path it leads to. A reader makes
links when everything else is done and does not go through any that it finds on its way, so nothing gets to another place through them. On Windows they
are left out, and the reader says so.

**Names** are in UTF-8, with `/` between the parts of a path and without what Windows does not take in them: `\ : * ? " < > |` and characters below 32. Linux
takes every byte but `/` and zero, so what does not fit is moved to a place that Unicode leaves to everybody: byte `NN` becomes `U+F0NN`, as Cygwin
and the Linux in Windows (WSL) do it on disks of Windows. So do bytes that are no UTF-8, and those of characters that are in that place already. On
Linux `U+F0NN` becomes the byte again if it is one of these or 128 and more. Everything else in that place stays as it is: `U+F02E` must not
become a dot. Files stand in an archive in the order that NTFS lists them in, on every system.

**Stream and groups.** The contents of all files, one after the other, form one long stream. Files are ordered by type and
name so that alike data comes together. The stream is cut into groups of up to 256 MB. They are packed on their own, except
that a group may copy stretches from earlier ones. An update keeps the groups that somebody still needs, if only another
group, and appends new ones.

**Copies.** A group lists stretches that repeat earlier ones: target, source, size. A copy whose source is its own target is a
hole (a file that could not be read); holes read as zeros, and copies within the group may begin or end in them. What copies
leave over are the *live* bytes, numbered without gaps; everything below only knows these numbers (`LiveMap`).

For every copy there is the gap to the one before, the distance from source to target in the stream, and the size. (Furl 1.5.0 has made archives of version 4 in which a copy begins up to 63 bytes before the end of the one before: a gap below zero, in 64 bits. The one before ends there then.) Version 1
writes these three numbers for one copy after the other, version 2 first all gaps, then all distances, each as the difference
to the one before, then all sizes.

**Far copies** (version 2, `archive/earlier.rs`) have a distance that leads out of the group. Their source lies within one
earlier group and touches nothing there that is a hole or a far copy itself, and copies within a group take nothing from its
far copies. So there are no chains: whoever restores a part of a group needs some parts of others for it, and nothing beyond.

**Contents behind files** (version 3). A group can have more in memory than its part of the stream: behind the files lie the
contents of streams that have been opened, and at the very end the notes about these. Copies, blocks and pieces do not care what
is what. In front of the position of its payload every group then has two more numbers: how much lies behind its files, and the gap
between the end of all that the group before has in memory and its own beginning, both counted with contents and notes. Distances
of far copies count in the same way, so contents can be copied from other groups, and others from them.

**Blocks and pieces.** A block has a codec, a lane, a payload size, a checksum, and a list of pieces. A piece says which live
bytes it restores, how many bytes it has inside the block, and which transforms were applied, in this order: 16 = UTF-16
narrowed (then the size after that follows), 1 = reversed, 2 = words, 4 = repeats removed, 32 = targets of calls for ARM64 (from version 5 on, only in LZ and quick blocks and foretold ones), 8 = operands taken out.
The size inside the block is only there if it can be another one, so not for 1, 32 and both.

**What damage reaches.** Whoever opens an archive needs the header and the index. Behind that every block stands for itself: if its checksum is wrong, or it cannot be decrypted, only what needs it is lost. That is its own pieces; LZ
blocks of the same lane that copy from it, directly or by way of others; all pieces with words, if it is the dictionary; whatever is copied from these bytes, in the group and in later ones; and streams that are made again from such contents or notes. All
of it stands in the index, but for what LZ blocks need of each other, which only decoding them tells. Stored bytes do not need each other, so in such a block the checksums of the files tell which of them are good, unless it is encrypted.
Every file that has none of the lost bytes comes out whole, and its own checksum says so.

## Versioned archives

`archive/ledger.rs`, `archive/older.rs`; from version 4 on

Such an archive has a version of its contents for every snapshot that was made. Any of them can be opened, the latest one is what everybody sees who does not
ask for another. It is not written once and for all, but grows in place, and so that nothing can go wrong with that it looks different behind its header:

| At | Size | |
|---:|---:|---|
| 0 | 64 | header as above with flag 2, position and size of the index 4096. Nobody ever writes there again, but for one thing: see "The header is written once more" |
| 4096 | 4096 | first page |
| 8192 | 4096 | second page |
| 12288 | | payloads of groups, and sheets, in any order |

**Pages.** Eight bytes with the checksum of the rest, eight with a count, four with the size of what follows, then five numbers and three lists: the end of the
stream, the end of all that groups have in memory, the number of the next version, that of the next sheet, where the next data goes, and three shelves:
versions, groups, fingerprints. A shelf says how many sheets there are on it, 24 at most, and for each its position, its size, its checksum (8 bytes), its number, and how
large it was before it was packed. From version 5 on, the last 64 bytes of a page are a copy of the header. Of the two pages that one counts whose checksum is right and whose count is higher. A change writes everything new behind what the current page
knows of, makes sure that the disk has it, and then writes the other page with the next count. The first page has the even ones, the second page the odd ones, from 1 on. So the current state is always there, whatever happens
to that page while it is being written. If the newer page is right but what it tells of is not, the older one still counts, but the archive is damaged, and Furl says so.

From Furl 1.8 on, something more can follow on a page: four bytes with its size, and a fourth shelf with 8 sheets at most, for the fingerprints of pieces that lie apart (see "Sheets"). With a password it is encrypted by itself.
An earlier Furl does not look there. It opens such an archive as always, and if it changes the archive, these fingerprints are gone and the next version takes longer. Nobody needs them to read an archive, so a reader has to go on as if nothing was
there if this part makes no sense, if a sheet on that shelf cannot be read, or if it lies where something else is.

If the checksum of a page is wrong, it was the newer one if its count is one higher than that of the other page, or if the file goes on behind the place where the other page says that the next data goes.
Then the other page counts, and there was a newer state that nobody can read: either the power went off while its page was written, or the page is damaged. Nothing in the file tells which, so Furl says both.
Otherwise it was the older page, and nothing is missing. The next version after a state that is lost leaves out one number, as that state may have had a version of its own.

If a page has the right checksum, but the password does not open it, it has the copy of another header, or it stands where one with its count does not belong, that is no accident: somebody has changed the file, and nobody can say what the newest state was.
So Furl says the same then, whatever that page has for a count.

A page with the count 0 is no state at all (from version 5 on). It has nothing on its shelves, 1 as the number of the next version, 12288 as the place of the next data and zeros for the other numbers, and it is encrypted like any other. It says that nobody has written a state there so far, so nothing is lost,
even if the file goes on. A new archive has one as its first page, until its second state comes. Nobody goes back to it: if nothing else can be read, the archive is damaged. In version 4 there were zeros instead. These say the same as a page that is damaged: if the file goes on behind the first state,
nobody can tell whether the second one is lost or never came to its end.

**The header is written once more.** A reader that does not know what is new in a later version of the format would take it for such damage, go on from the older page, and write over the new version the next time. So
whoever adds something that an older version of the format does not have first writes the header once more, with the new version, before the page that tells of it. If the power fails in the middle of that, there may be nothing left of
the header. So this is the order, and after each step the disk has to have it: where the page is going to be, one with the count 0, which has the copy of the new header at its end; the header; the page. If the copy is there already nobody
writes it again, because it may be the only one.

If the header cannot be read, or its signature or checksum is wrong, a copy takes its place, but only if there is a page with the right checksum where one with its count belongs (another file may have such an archive inside). Of two copies the one with the higher version
counts, and if a reader does not know that version, it must not open the archive. The same goes for a header whose checksum is right. So all later versions of the format have to leave the signature, the version, the checksum of the header and the copies where
they are.

**Sheets** are packed like half an index in version 2 and never change. No two in an archive ever have the same number, not even when one is gone.

- *Versions:* how many, then for each: its number, the time when its files were listed (from Furl 1.7 on, an odd number says that files were only added to the version before or taken out of it, so nobody has looked at the others), a byte with the level, comment, numbers of files and folders, bytes in all files, in those that
  were new or had changed, and that came into the archive for it, how many files could not be read, how many versions before it the one lies that its list is told as a difference
  to (0: the list is complete), and the sheet with that list.
  From version 5 on, the byte with the level has 128 more, and the number of the Furl that has made this version follows it: 65536 for each 1 in the first part, 256 in the second, 1 in the third, so 67072 is Furl 1.6.0. 64 more say that this version vouches for the contents of its files. Up to
  1.5.6 a file could get those of another one, if several inputs had something of the same name, size and date. A version vouches if it is the first one, if the one before does, or if all files with names that several inputs have were read for it, as far as they can be read, or come from a version that vouches. If it does
  not, such files are read again as soon as none of these inputs is out of reach. If files are added to a version or taken out, the new one vouches if the old one did.
- *Lists:* how many entries of the other version's list have gone, for each how many stay between it and the one before, then the new ones like the second half of an index. A list is in the order of the
  stream; before that come all folders, then all empty files, both by name.
  Bit 3 of the attributes (`8`), which no file has on Windows, says that nobody has looked at this file for this version, or at anything in this folder, because it was out of reach: everything there is as in the version before (from Furl 1.7 on). Whoever
  adds the next version compares it with the last one that has looked. A reader ignores that bit.
  From Furl 1.7.1 on, files with something in them have a mark that says which file on the disk that was (`io::which_of`). If there is a mode, it stands in the bits 6 to 14, from 1 to 511. Otherwise it is the upper half: 170000 octal, which is no
  kind of file, and 12 bits. Whoever adds the next version reads a file if it is another one than before, and all files in a folder in which at least half are others, whatever size and date say. A folder with only one or two files says little by itself, so there it counts what is around it. Without a mark, nobody knows which file it was. How a mark is
  made is up to the program that writes it: if two of them do that in different ways, some files are read once more than necessary. A reader ignores marks.
- *Groups:* like the first half of an index, without what stands there in front of the groups. The first group of a sheet counts its place in memory from 0.
- *Fingerprints:* how many, the gaps between them (in the memory of all groups, see "Contents behind files"), their sizes, and of each the first 24 bytes of SHA-256. A fingerprint stands for a piece of a group, 64 KB on average and 1 MB at most, that is the
  group's own from the first byte to the last, so that a later group can copy it. Pieces are cut at places that depend on the content alone, and at every multiple of
  4 MB in a file (`cut_by()` in `earlier.rs`). What goes on for more than 1 MB without such a place repeats itself: from Furl 1.8 on it is cut after every megabyte, and before it had no fingerprints. Files below 64 KB have none. The contents of packed files count as files here.
  The fourth shelf has pieces that lie apart: with copies from other groups in them, but in 512 parts at most, and with nothing that is made again. Whoever finds such a piece copies every part from the group that has it as its own.
  Up to Furl 1.7.1 a fingerprint could stay when versions went, although notes about packed files had taken the place of what it stands for. Nothing in the archive says so. So whoever wants to rely on one that reaches behind the files of its group has to compare first, unless this group
  has no holes but those of what is made again: then it has never been packed once more.

Whoever adds something writes it on a sheet of its own, together with what stands on the last sheets of that shelf if they have at most twice as much on them. So there are never many.

**Groups** are as in all archives. Versions have them in common: a file that has not changed stays at its place in the stream, and a new version adds groups with nothing but
what is new, which copy the rest from older ones. No place in the stream is used a second time. Payloads may lie anywhere, also in several pieces: the cuts of a group
say from which byte of its payload on, as it is stored, it goes on at which position. Nothing may overlap, neither payloads nor sheets.

**When versions go**, groups go that no other one needs. One that is needed in part only can be packed once more: it keeps its place in the stream, and what nobody needs is a
hole. Far copies from there that nobody needs any more become holes as well. What lies at the end of the file then moves to where others have gone.

Encryption seals payloads as always. What is authenticated along with sheets and pages stands under "File".

**Images of drives** are nothing special for the format: files called "C.vhdx", which happen to be virtual disks as Windows has them (`image/vhdx.rs`). Blocks of 1 MB in which there is nothing are not in them, and what else is free on
the drive is zeros.

## Blocks

`archive/pieces.rs`, `archive/direct.rs` and `archive/thorough.rs` write them, `archive/decode.rs` reads them.

**Sorted** (codec 1). Number of symbols, number of starting points, the starting points (4 bytes each), number of parts, their
sizes (0 = stored as it is), then the parts. The block is the Burrows-Wheeler transform of its pieces, one behind the
other (`codec/bwt`). Several starting points let one thread follow many chains at once, and many threads share a
block. The transformed text is cut into parts of half a megabyte to two for the run coder.

**LZ** (codec 2). Size of the LZ data (0 = stored as it is), LZ data, then size and data of the operands of every piece that
has any (`codec/lz`, `codec/exe`). All LZ blocks of a lane form one stream. Copies may reach back to its start,
yet blocks are decoded independently: first every block restores all it can on its own, with zeros where bytes come from
earlier blocks, then those copies are repeated in order. The encoder predicts literals from what the decoder knows in the
first pass.

A block is a series of segments of up to 48,000 symbols. A segment begins with 8 bytes: its size (3 bytes), the number of sequences and that of the literals behind the last one (2 bytes each), and a byte with the *stride*
(6 bits, 1 to 32) and the *mode* (2 bits). A literal is predicted from the byte before it, from the one that the last match would go on with, and from the one a stride earlier. Blocks of vintage 2 differ from older ones in this:

- **Mode.** The place of a byte in a number or a record tells something about it, and about sequences that begin or end there. 0, and nothing else in older blocks: the position in the block modulo 4 counts. 1: no place, for text. 2: for literals,
  the position modulo the stride, for sequences modulo 4. 3: as 2, and for sequences the position modulo the stride of the segment before (4 for the first one). Places in records have models of their own.
- **Counting.** A model learns fast in the beginning and slower with every symbol that it has seen: a third of the way for the first one, then a quarter, and so on, until it is one part in 32 (for literals the model that knows with what the last match would go on), 128 (the
  other two for literals) or 64 (sequences). Older ones all learn equally fast, by how far the block has come.
- **The whole byte before** a literal counts for its lower half, and not only the upper half of that.

**Dictionary** (codec 3). The words of the group, packed like half an index. Restores nothing itself.

**Samples** (codec 4). The shape, length of a row (0 for sound), bytes before the first sample, then the coded samples (`codec/samples`).

- In groups of vintage 0 the shape is one byte: bytes per sample - 1 (one bit), + 2 if big endian, + 4 if signed, + 8 for every channel but the first.
- In all others: bytes per sample - 1 (two bits), + 4 if big endian, + 8 if signed, + 16 for every channel but the first. If a sample has three or four bytes, two
  more follow. The first: 1 floats, 2 they have something behind the point even when they are doubled as often as the second byte says, 4 all of them are multiples of a number, which follows
  both as an `f64`, and nothing else. The second, signed: how many of the lowest bits are zero, or how often floats are doubled to become whole numbers. Samples of three and four bytes have no rows.
- The coded samples begin with the bytes before the first sample and those behind the last one as they are. With three or four bytes comes a list of the samples that do not fit into all this, such as the
  head of a file: how many there are, and for each how many lie between it and the one before, and its bytes.

**Quick** (codec 5; everything at level -1, dense data at the others). Laid out like an LZ block, but it stands alone and holds at most 1 MB
(`codec/quick`). It is cut into segments of 256 KB. A segment begins with six numbers (tokens, literals, new
distances, rests of literal runs, rests of lengths, bytes of distance bits), then come five lists in the order tokens,
rests of literal runs, rests of lengths, literals, distance classes, and in the end the low bits of the distances as
they are. A token is a byte that says how many literals come, how long the copy is, and whether its distance is new or
one of the last three (1, 4 and 8 in the beginning). Lists are plain, a single repeated byte, or coded with one to eight
Huffman codes of up to 10 bits, where the byte before says which one to use; four streams are decoded side by side.

**Photos** (codec 6; from version 4 on). Parts of JPEG pictures (`codec/jpeg`), each a piece, one coded after the other by models that remember
all before it. A part is some rows of units (MCUs) of a scan, from the byte with its first bit up to the one with the first bit of the next part;
the head of the file is not in there but goes with other data. For every piece there is first

- a byte: 0 the same head as before, 1 the same but for width, height and restart interval, which follow, 2 a head follows, 3 a head and the
  scans of a picture that comes in several. A head has the number of components (+ 8 if their names follow each, + 16 if progressive), width,
  height, restart interval, for each component its sampling factors and tables in two bytes, then the tables that are used: quantisation (0:
  bytes, 1: words, 2 and more: quality 1 to 100 of the usual tables), Huffman codes (0: counts and symbols follow as in the file, 1 to 4: the
  examples of the standard, 255: none).
- a byte with flags: 1 the scan ends here, 2 bytes are filled up with ones, 4 the mark for the end of the picture follows, 8 to 32 how many bits
  of the first byte belong to what comes before, 64 so many other bytes come behind it (a number, at most 15; pictures inside of other files take up a
  multiple of 16 bytes, so that what follows stays in step). Then the first row and how many there are, those bits, the means (DC) of the
  last blocks before, and the other bytes.

After all of these come segments (3 bytes with the size, then the data) of about 48,000 symbols. They stand for the coefficients of one block after the other, in the order
of the units: the number of the last one that is not zero, the inner ones, the edges (first row and column), the mean. Everything that is written in only one way
in the file is made again from that; pictures that do it differently are not taken. Of a picture with several scans all coefficients are restored
first, then all scans are written from them, with the heads between them as they were.

**Mixed** (codec 7; from version 5 on). Text of one or more pieces, 4 MB at most, each block for itself (`codec/mix`). Size of the coded text (0 = stored as it is), then segments: 3 bytes with the size, then the data
of up to 131,072 symbols.

Twelve contexts remember the last two bytes that came after them, and how often in a row the last one did: the last two to five bytes, the word so far, the word before, what stands above, the column, the shape of the line, and pairs of these. There is also the latest place where
the last five bytes stood before. The byte that has come most often in a row is the *guess*. The first symbol for every byte says whether that is right; how probable that is comes from a weighted sum over all contexts, with sets of weights chosen by the bytes before and
the length of the match. If the guess is wrong, two symbols follow for the halves of the byte. Eight tables have logarithms of the probabilities of all sixteen values, which only learn from such bytes. Their weighted sum, with something on top for bytes that contexts
remember, makes the probabilities. In a match of 64 bytes and more a single symbol says that the next sixteen all come from there.

**Foretold** (codec 9; from version 5 on). Programs and tables (`codec/foretell`), 8 MB at most. It stands in the stream of LZ blocks of its lane (codec 2) and looks like one of them: size of the coded data, these, then the operands of every
piece that has any. It copies nothing from other blocks, but they may copy from it.

The coded data begins with a byte for the size of the tables: 0, 1 or 2 for 2^13, 2^14 or 2^15 pairs of places in each table of the twelve contexts, and half as many pairs of rows in each of the eight. If it has 4 more, the block is coded from its end to its start, and has to be turned round when it is complete. Then come the *periods* of all stretches of 4096 bytes: how many in a row have
the same (a number), and which it is (a byte, 2 to 64). It says how many bytes further up the *byte above* stands. Then come segments as in codec 7.

As in codec 7, twelve contexts remember what came after them, and so do the last byte alone and the latest place where the last five bytes stood before. When a match of 8 bytes or more breaks off, the place is followed for a while. The contexts are made of the last
five bytes, the one eight back, the one above, the one above that and the one above the next byte, the place in the record and in four bytes, and what the match goes on with. The guess is what came most often in a row. Only if its probability is 25,400 of 32,768 or more
the first symbol for a byte says whether it is right. If it is not, or was not asked for, a symbol follows for each half of the byte. The part of 32,768 that it has is worked out in four steps, one for every bit, the highest first: what is left is divided by
how probable a one is, and neither side gets less than 16, 8, 4 and 2. That probability comes from a weighted sum of 24 numbers: eight contexts have a row with a number for each of the 15 bits that a half can still have to decide on, and
the bytes that are remembered say something as long as they fit. The weights are the sum of three sets, chosen by the match and the bits so far, by the last byte, and by the one before it. In a match of 64 bytes and more a single symbol says that the next sixteen all come from there.

**Weighed** (codec 10; from version 5 on). The same block as with codec 1, but its parts are coded in another way (`codec/weighed`). Such a part consists of segments as in codec 7 and codes run by run: first the letter, a symbol for each half, then the length. As in codec 9 the part of 32,768 that a half has
is worked out in four steps. How probable a one is comes from a weighted sum of eight numbers, from rows for eight contexts: two that know nothing and forget at different speeds, the letter of the last run, of the one before it and of the one before that, the one that has come most often of late, and two pairs of these. The sum of three sets of weights
is taken, by the bits so far, by the last letter, and by which of the last letters are alike and how long their runs were; then half of the probability comes from what has come of such ones before. The letter of the last run cannot come again, so a bit that is certain by that is not coded. The length is asked for step by step: is it more
than 1, 2, ... 8, then more than 9, 11, 15, ... For the latter follow the bits that say which one of them it is, eight at a time.

**Columns** (codec 8; from version 5 on). A table of numbers: records of the same size with the same fields at the same places (`codec/columns`). Always a single piece, 4 MB at most. First the layout:

- the number of fields, and for each a byte: the kind (4 bits), the logarithm of its width of 1, 2, 4 or 8 bytes (2 bits), and 64 if the highest byte of a number comes first. Kind 0: the same byte in all records, which follows. 1 and 2: single bytes; with 2 the
  last byte of the field knows the one in front of the field. 3 to 6: whole numbers with a sign. 7 to 10: floating point numbers that are multiples of a unit, 11 to 14: that are whole numbers divided by it. The unit follows as an `f64`. Each of these three
  comes in four ways, by what a number is compared with: nothing, the one in the record above, where the last two would go on, or the mean of those above, of which each new one counts a sixteenth. In the first record that is zero, and the second one has a single number above;
- the number of bytes in front of the first record, then these, then those behind the last record. All fields together have 1 to 256 bytes.

Then come segments as in codec 7, of up to 65,536 symbols. They hold one field after the other, in all records.

- *Bytes* go from the last one of the field to the first, in two halves each. Three models are mixed: by the byte behind it in the field, by the same byte of the record above, and one for all.
- *Numbers.* The difference to what is expected goes out as its number of bits and the bits below the first one: a symbol with the upper part of the number of bits, one with the lower part and the next two bits, one with four more bits; the rest is noise and goes out
  as it is. Then a sign, if it is not zero. Models are chosen by the numbers of bits of the last two differences. The upper part 15 stands for a number that goes out as it is, with all its bits.
- *Floating point numbers* stand for how many units they have. When that is known, the number nearest to so many units is calculated, and one more symbol corrects its bits as if they were a whole number: 0, -1, 1, -2 and so on; 15 stands for 15 and what the next 8 bits say.
  Numbers compared with nothing go out as size and sign, so that a zero can have one. What does not fit (no number, infinite, too far off) goes out as it is, like above.

**Stored** (codec 0). The bytes themselves.

## Transforms

**UTF-16** (`codec/text/wide.rs`). Text in UTF-16 becomes UTF-8, half the bytes and the same words as in all other text.
In front stands how many stretches there are, and for each one how many bytes stay as they are and how many letters follow
them. Halves of pairs that stand alone are written like any other letter of three bytes, so everything comes back exactly.

**Words** (`codec/text/words.rs`). Words, and in prose what stands between them, are replaced by byte values the text
does not use: one byte for the most frequent ones, two for the others. Capitals are written as a prefix, a space between two
words is implied.

**Repeats** (`codec/text/lzp.rs`). A long repeat that a hash of the last bytes predicts is replaced by a mark and its
length. Keeps the sort quick where data repeats a lot.

**Targets** (`codec/targets.rs`; from version 5 on). In programs for ARM64 two instructions count from themselves: BL, a call, has 26 bits that say how many instructions away the function is, and ADRP 21 bits that say how many pages of 4 KB away an address is. To the first the number of the instruction is
added, to the second that number divided by 1,024 (its page), with the remainder that fits; to unpack, both are taken off again. Beside the piece stands where: the number of the first instruction in the list, its place in the file divided by four; then for each stretch how many bytes lie before it since the last one ended, and how many
instructions it has. If a piece has both this and operands, the operands were taken out of what this has made, and beside it stands the size of the side stream for these, that stream, and the list.

**Operands** (`codec/exe`). The encoder walks x86 code instruction by instruction, leaves opcodes in the main stream and
codes displacements, immediates and jump targets with models that know the instruction. The tables linkers add (exception
table, relocations, ...) get their own models.

## Reconstructing compressed streams

`archive/opened.rs`, `codec/replay`; from version 3 on

ZIP files, PNG pictures and many others hold streams of DEFLATE, in which no codec finds anything any more. Such a stream is cut into
units of whole blocks with about a megabyte of content. The content is kept instead of the packed bytes, and in the end those are
made of it again, bit for bit.

The content alone does not say how it was packed: which of many possible matches were chosen, where blocks end, which codes
they have. But nearly every such stream comes from zlib or one of its descendants, and what these do follows from the content and
their settings. So a reader does what that packer would have done, and the *notes* only say where it did something else. For most
files that is one byte in a thousand of the packed ones, or less.

A group lists its streams behind its copies, sorted by place. First how many there are, then each of these numbers for all of them:

1. the gap between the end of the one before and the beginning of the packed bytes, which lie in the files,
2. how many packed bytes there are,
3. the gap between the end of the content before (at first: of the files) and its own content,
4. how much content there is, 16 MB at most,
5. how many bytes in front of the content belong to the same stream and are needed as well, 32 KB at most,
6. how many bytes of notes there are; they lie one behind the other at the end of the group,
7. in how many slices the packed bytes are cut, minus 1.

Then come the sizes of all slices but the last one of each, as differences to the one before. Slices are for PNG files: 12 bytes
lie between two of them that are not part of the stream (checksum, size and name).

**Lines of pictures** (version 5). In a PNG picture every line begins with a byte that names one of five filters, and what follows is only what the
filter has left: the difference to bytes to the left and above. Models for pictures do better without. So the content of such a stream can lie in the group in another way: first the filters of all lines,
one byte each, then the bytes of all lines as they were before (`codec/lines.rs`). Position and size of the content stay the same, and count as if the filters had been applied; whoever makes the packed bytes again applies them
first, to the lines that are needed. Only if the group says that it has pictures (+ 128 to its vintage) there is one more entry for every stream here. It is

- 0 if the content is no picture or lies there as it is,
- 255 if it belongs to the same picture as the last unit that has one,
- or the distance from a byte to the same one of the next dot, 1 to 8, and three numbers: how many bytes a line has without its filter (a megabyte at most), how many lines there are, and how far
  the content of this unit is from the beginning of the picture.

All that a unit needs, with the bytes in front of its content, has to lie in its picture, and the picture in front of all notes.

The packed bytes themselves are holes that the list of copies does not mention. They are made when everything else in the group has
been restored. Nobody copies from there. Content that turned out to be of no use is a hole as well.

**Notes** begin with the manner of the packer, one byte, see below. If that packs in parts, a number says how much of the first part
came before this unit. The next byte says in which bit of its first byte the unit begins, + 8 if the stream ends with it. If that is
not the first bit, a byte with the bits before it follows. Then

- the number of blocks, and for each a byte (0 stored, 1 usual codes, 2 own codes; + 4 for the last one of the stream; + 8 if its codes
  are not those that zlib makes for these symbols), how many tokens or stored bytes it has, and with + 8 the size of the
  description of its codes in bits, and the bits;
- the number of tokens that are not as foretold, and for each how many were right in between, its length - 2 or 0 for a
  single byte, and for a length its distance, or 0 if at least the distance was right.

**Manners** (`codec/replay/foresight.rs`, `MANNERS`) name a packer and its level: how it goes on from one match to the next, its hash
function, how many places it looks at, which matches it finds too short or too far away. There are those of zlib, zlib with more
memory, zlib with the CRC instructions (Chromium, Cloudflare), Intel's version (.NET 3 to 8), zlib-ng and zlib-rs (.NET 9, Rust), the
settings for pictures, and packages of Windows. This table and all that `Foresight` does with it are part of the format, down to the
last guess: a change would make other bytes of the same notes. New packers can only be added at the end, with another version
of the format. So that nobody can make a reader search for ever, there is a limit to how many places it looks at (`patience_for`),
and streams that would exceed it stay as they are.

**Pictures of GIF files** (`codec/replay/gif.rs`; from version 5 on) are no DEFLATE, but stand in the same list. The packed bytes begin behind the one that tells how many bits a dot has, and go up to the empty block at the end, that one included. The content is the dots, a byte each,
at least one; there is nothing in front of it, and there are no slices. Their LZW follows from the dots if whoever packs always takes the longest string that is known. Codes are written lowest bit first, with one bit more than a dot at first, and with one more as soon as the reader of the file expects
that, up to twelve. A table with 4,096 entries learns nothing any more. The notes:

- 255, where others have their manner;
- how many bits a dot has, 2 to 8, and no dot may have more;
- + 1 if the first code is the one for a new table, + 2 if the last one is that for the end, + 4 if there is something behind it;
- the size of all blocks but the last one, 1 to 255;
- after how many codes there is a code for a new table, 0: never;
- how many tables have another size, and after how many codes each of them ends: these are the first ones;
- with + 4: a byte whose lowest bits fill the last byte of the codes, how many bytes follow that, and these.

Nothing may be left of the notes then, and the packed bytes have to be exactly as many as there should be. A reader may give up when strings are so odd that its table finds hardly any of them at the first try (more than 2^20 + 64 further tries for each dot); writers leave such pictures as they are.

**Letters that stand for bytes** (`codec/replay/letters.rs`; from version 5 on) stand in the same list, too: base64 and hexadecimal numbers. What is made again are the letters, with all that stands between their lines, and the `=` at the end. There is nothing in front of the content, and there are
no slices. The content is the bytes that the letters stand for, but for those of streams that have been opened in there, and behind them the contents of these streams, one after the other. Bits that are left over in the last letter are zero. The notes:

- 254, where others have their manner;
- 0 for base64, 1 and 2 for hexadecimal numbers with small and with capital letters; + 4 if `=` stand for the letters that the last four lack, which only base64 has;
- how many letters a line has, 0: there is just one line. With several: how many the first one has, at least one and no more than the others, how many bytes stand between two lines, 1 to 64, and these bytes. Only the last line may be shorter;
- how many streams have been opened in there, or parts of them, and one after the other of these numbers for all of them: how many bytes lie between the end of the one before and this one, how many packed bytes it has, how much content, how many bytes in front of its content belong to the same
  stream and are needed as well, 32 KB at most, the size of its notes, and in how many slices it is cut, minus 1;
- the sizes of all slices but the last one of each stream, none of them empty. 12 bytes lie between two of them, as above;
- the notes of all these streams, one behind the other. They begin with a manner or with 255: letters within letters stay letters.

Nothing may be left of the notes or of the content, and the letters have to take exactly as many bytes as there should be.

## Entropy coding

`codec/cdf.rs`; the operands have a coder of their own, `codec/exe/coder.rs`.

All codecs but the quick one share one kind of model: sixteen cumulative probabilities in one 256-bit register. Decoding
compares all of them at once and an update moves all of them at once. A prediction mixes two to four models with weights
that are learned by expectation maximisation. Symbols are coded with interleaved range ANS (32-bit states, 16-bit
renormalisation, 15-bit probabilities). Floating point is only used where IEEE 754 defines the result exactly.

**Run coder** (`codec/runs.rs`). Codes a sorted block run by run: the byte as two nibbles, predicted from its recent
frequencies and from the bytes of the last two runs, then the length, predicted from the byte and its usual length.

**Samples.** A normalised LMS filter with sixteen inputs (left, above, other channel) predicts each sample. The error is
divided by a power of two that follows from how large the errors nearby were; the quotient is coded with models chosen by
that size, the remainder is noise and goes out as it is.

Sound in groups of vintage 1 and 2 has another filter in front of that (`samples/learn.rs`). Its 24 inputs are the latest samples of the channel, or 16 of them and eight of the channel before, up to two places
ahead. The weights are what would have foretold the samples so far best, by least squares: after every 256 samples the equations are solved once more, and what is older counts 0.2 times as much then. The
LMS filter gets what the first one has left of the latest samples. Of samples with three and four bytes the upper 24 bits are predicted, of floats the whole number that they are made into; the bits below
go out as they are. All of this is IEEE arithmetic in a fixed order.

## Limits

| | |
|---|---|
| Size of a file or archive | 2^60 bytes |
| Group | 257 MB (a file is only cut at whole megabytes); in version 2 with far copies 512 MB, and 257 MB without them; in version 3 512 MB with contents and notes |
| Content of a stream that is made again | 16 MB, streams are cut into units |
| Lines of pictures that all streams of a group need to be made again, each counted as often as somebody needs it | 8 times what lies between the files and the notes |
| Piece | 16 MB |
| Sorted block | 16 MB |
| LZ block, block of mixed text, table | 4 MB |
| Block that is foretold bit by bit | 8 MB |
| Record of a table | 256 bytes |
| Quick block | 1 MB |
| Block of photos | 16 MB; 2^19 blocks of 8 x 8 for a picture with several scans |
| Copy distance inside a lane | 1 GB |
| Sheets on a shelf | 24 |
| Path | 32,000 characters, no `..`, no characters Windows does not allow |

A reader must treat every number in an archive as hostile. `Index::parse` checks ranges, sums and orders before anything is
decoded, and that memory and time stay in proportion to the size of the archive. No decoder writes outside its buffers
whatever it is given. `crates/furl-tests/src/bin/fuzz` attacks all of this with archives whose checksums are right.
