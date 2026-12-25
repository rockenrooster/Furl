# The .furl format

This describes how an archive is laid out and why. The byte-exact definition of the coded streams is the code; every
section names the files to look at, below `crates/furl-engine/src`. All numbers are little endian. "Number" means a
variable-length integer: seven bits per byte, lowest first, the top bit set on all bytes but the last. "Signed" numbers are
zigzag-mapped first.

## The idea

One method does not suit everything, so Furl looks at the data first and sends each part down the lane that fits:

| Lane | For | How |
|---|---|---|
| Text | prose, markup, logs, source code, in UTF-8 or UTF-16 | frequent words become one- or two-byte codes, long repeats go, then block sort and a run coder; parts that get smaller that way (much source code, generated files) go through LZ instead |
| Tables | binary data with many short patterns | reversed, long repeats out, block sort and run coder |
| Programs | machine code and everything else | operands of x86 code are taken out and coded by models of their own, the rest goes through LZ with context-mixed literals |
| Pictures and sound | uncompressed samples | every sample is predicted by a filter that tunes itself; the errors are coded |
| Photographs | JPEG pictures, also inside of other files | their Huffman code is undone, the coefficients get models that know the blocks around, and the same Huffman code is made again |
| Stored | already compressed or encrypted data | as it is, or through the quick codec where a few percent can still be saved (many photographs) |

Level -1 takes a shorter way: words, operands and samples as above, but everything except pictures and sound goes through a
quick LZ codec with plain Huffman codes. The other levels differ only in how large the blocks are and how hard the encoder
searches; a reader does not need to know the level.

Before that, what is packed inside of files is opened (ZIP files and everything that is made like them, GZIP, PNG pictures, PDF
documents), so that its content is packed like everything else, and long repeats anywhere in the archive (whole files, other
versions of a file) are found by content and kept only once. Everything is cut so that many threads can work at the same time,
both when packing and when unpacking.

## File

`archive/container.rs`, `archive/crypto.rs`

| At | Size | |
|---:|---:|---|
| 0 | 8 | signature `46 55 52 4C 1A 0D 0A`, format version `01` to `04` |
| 8 | 4 | flags: 1 = encrypted, 2 = keeps versions, see "Archives that keep versions" (version 4) |
| 12 | 4 | rounds of the password function |
| 16 | 8 | position of the index |
| 24 | 8 | its size |
| 32 | 8 | its checksum |
| 40 | 16 | salt |
| 56 | 8 | checksum of the 56 bytes before |
| 64 | | payload of the groups, block after block, then the index |

A new archive is written to a temporary file and renamed when it is complete, so there is never a half-written one. The same goes for an archive that
is changed, unless it keeps versions.

**Versions.** Furl reads all versions and writes the latest one, 4, since 1.5. Older versions of Furl say that such an archive was made by
a newer one. Up to 1.4 an archive had the first version that could say all there was to say: version 2 (Furl 1.3) as soon as a
group copied something from another one, which takes more than one group, so more than 256 MB of files; it lists copies in
another order, allows larger groups, and packs long metadata in parts. Version 3 (Furl 1.4) as soon as something that
was packed in a file had been opened, see "Streams that are made again". Everything else is the same in these three.

Version 4 has all that version 3 has, and in front of the position of its payload every group has a byte that says for which *vintage* of the codecs
its blocks were made: 0 for those of Furl up to 1.4, 1 for the current ones. Behind the size of its payload stands how many cuts that has: none but in
archives that keep versions. Groups of an older archive stay as they are when it is changed, so
both can stand next to each other.

Checksums are 64 bits, not cryptographic (`base/hash.rs`); of those of the blocks the index keeps the lower 32. They cover
stored bytes, so damage is noticed before anything is decoded. Files have a second checksum over their contents: hashes of
every megabyte, combined.

**Encryption** (optional) covers contents, names, sizes and all other metadata. Every block and the index are sealed on
their own with AES-256-GCM: 12 random bytes of nonce, ciphertext, 16 bytes of tag. The key comes from the password (UTF-8)
through PBKDF2-HMAC-SHA512 with the salt and the number of rounds from the header, 210,000 by default. The position of a
block in the archive is authenticated as well, so blocks cannot be swapped.

**Archives that unpack themselves** (`archive/program.rs`, usually called "name.furl.exe") are a program with an archive behind it:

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

Four bytes with the size of the first half, then the two halves, each packed on its own (first byte: 0 plain, 1 block
sorted, 2 LZ). Numbers of one kind stand next to each other, which packs much better than records. In version 2 a half
can also consist of parts (first byte 3): the size of all together, then size and content of every part, packed in one of
the other ways. All parts but the last hold 1 MB.

*First half:* level, time of creation, comment, then the groups. *Second half:* the items (files and folders): paths
as differences from the previous one, attributes, times, sizes, positions in the stream, checksums.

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

For every copy there is the gap to the one before, the distance from source to target in the stream, and the size. Version 1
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
narrowed (then the size after that follows), 1 = reversed, 2 = words, 4 = repeats removed, 8 = operands taken out.

## Archives that keep versions

`archive/ledger.rs`, `archive/older.rs`; version 4 only

Such an archive has a version of its contents for every snapshot that was made. Any of them can be opened, the latest one is what everybody sees who does not
ask for another. It is not written once and for all, but grows in place, and so that nothing can go wrong with that it looks different behind its header:

| At | Size | |
|---:|---:|---|
| 0 | 64 | header as above with flag 2, position and size of the index 4096. Nobody ever writes there again |
| 4096 | 4096 | first page |
| 8192 | 4096 | second page |
| 12288 | | payloads of groups, and sheets, in any order |

**Pages.** Eight bytes with the checksum of the rest, eight with a count, four with the size of what follows, then six numbers and lists: the end of the
stream, the end of all that groups have in memory, the number of the next version, that of the next sheet, where the next data goes, and three shelves:
versions, groups, fingerprints. A shelf says how many sheets there are on it, 24 at most, and for each its position, its size, its checksum (8 bytes), its number, and how
large it was before it was packed. Of the two pages that one counts whose checksum is right and whose count is higher. A change writes everything new behind what the current page
knows of, makes sure that the disk has it, and then writes the other page (count modulo 2 says which) with the next count. So the current state is always there, whatever happens
to that page while it is being written. If the newer page is right but what it tells of is not, the older one still counts, but the archive is damaged, and Furl says so.

**Sheets** are packed like half an index in version 2 and never change. No two in an archive ever have the same number, not even when one is gone.

- *Versions:* how many, then for each: its number, the time when its files were listed, level, comment, numbers of files and folders, bytes in all files, in those that
  were new or had changed, and that came into the archive for it, how many files could not be read, how many versions before it the one lies that its list is told as a difference
  to (0: the list is complete), and the sheet with that list.
- *Lists:* how many entries of the other version's list have gone, which (as gaps between them), then the new ones like the second half of an index. A list is in the order of the
  stream; folders and empty files come before that, by name.
- *Groups:* like the first half of an index, without what stands there in front of the groups. The first group of a sheet counts its place in memory from 0.
- *Fingerprints:* how many, the gaps between them, their sizes, and of each the first 24 bytes of SHA-256. A fingerprint stands for a piece of a group, 64 KB on average, that is the
  group's own from the first byte to the last, so that a later group can copy it. Pieces are cut at places that depend on the content alone, and at every multiple of
  4 MB in a file (`cut_by()` in `earlier.rs`). Files below 64 KB have none. The contents of packed files count as files here.

Whoever adds something writes it on a sheet of its own, together with what stands on the last sheets of that shelf if they have at most twice as much on them. So there are never many.

**Groups** are as in all archives. Versions have them in common: a file that has not changed stays at its place in the stream, and a new version adds groups with nothing but
what is new, which copy the rest from older ones. No place in the stream is used a second time. Payloads may lie anywhere, also in several pieces: the cuts of a group
say from which byte of its payload on, as it is stored, it goes on at which position. Nothing may overlap, neither payloads nor sheets.

**When versions go**, groups go that no other one needs. One that is needed in part only can be packed once more: it keeps its place in the stream, and what nobody needs is a
hole. Far copies from there that nobody needs any more become holes as well. What lies at the end of the file then moves to where others have gone.

Encryption seals payloads as always, sheets with their number and pages with their count as authenticated context.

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

**Dictionary** (codec 3). The words of the group, packed like half an index. Restores nothing itself.

**Samples** (codec 4). The shape, length of a row (0 for sound), bytes before the first sample, then the coded samples (`codec/samples`).

- In groups of vintage 0 the shape is one byte: bytes per sample - 1 (one bit), + 2 if big endian, + 4 if signed, + 8 for every channel but the first.
- In those of vintage 1: bytes per sample - 1 (two bits), + 4 if big endian, + 8 if signed, + 16 for every channel but the first. If a sample has three or four bytes, two
  more follow. The first: 1 floats, 2 they have something behind the point even when they are doubled as often as the second byte says, 4 all of them are multiples of a number, which follows
  as an `f64`. The second, signed: how many of the lowest bits are zero, or how often floats are doubled to become whole numbers. Samples of three and four bytes have no rows.
- The coded samples begin with the bytes before the first sample and those behind the last one as they are. With three or four bytes comes a list of the samples that do not fit into all this, such as the
  head of a file: how many there are, and for each how many lie between it and the one before, and its bytes.

**Quick** (codec 5; everything at level -1, dense data at the others). Laid out like an LZ block, but it stands alone and holds at most 1 MB
(`codec/quick`). It is cut into segments of 256 KB. A segment begins with six numbers (tokens, literals, new
distances, rests of literal runs, rests of lengths, bytes of distance bits), then come five lists in the order tokens,
rests of literal runs, rests of lengths, literals, distance classes, and in the end the low bits of the distances as
they are. A token is a byte that says how many literals come, how long the copy is, and whether its distance is new or
one of the last three (1, 4 and 8 in the beginning). Lists are plain, a single repeated byte, or coded with one to eight
Huffman codes of up to 10 bits, where the byte before says which one to use; four streams are decoded side by side.

**Photos** (codec 6; version 4 only). Parts of JPEG pictures (`codec/jpeg`), each a piece, one coded after the other by models that remember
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

**Operands** (`codec/exe`). The encoder walks x86 code instruction by instruction, leaves opcodes in the main stream and
codes displacements, immediates and jump targets with models that know the instruction. The tables linkers add (exception
table, relocations, ...) get their own models.

## Streams that are made again

`archive/opened.rs`, `codec/replay`; version 3 only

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

Sound in groups of vintage 1 has another filter in front of that (`samples/learn.rs`). Its 24 inputs are the latest samples of the channel, or 16 of them and eight of the channel before, up to two places
ahead. The weights are what would have foretold the samples so far best, by least squares: after every 128 samples the equations are solved once more, and what is older counts 0.3 times as much then. The
LMS filter gets what the first one has left of the latest samples. Of samples with three and four bytes the upper 24 bits are predicted, of floats the whole number that they are made into; the bits below
go out as they are. All of this is IEEE arithmetic in a fixed order.

## Limits

| | |
|---|---|
| Size of a file or archive | 2^60 bytes |
| Group | 257 MB (a file is only cut at whole megabytes); in version 2 with far copies 512 MB, and 257 MB without them; in version 3 512 MB with contents and notes |
| Content of a stream that is made again | 16 MB, streams are cut into units |
| Piece | 16 MB |
| Sorted block | 16 MB |
| LZ block | 4 MB |
| Quick block | 1 MB |
| Block of photos | 16 MB; 2^19 blocks of 8 x 8 for a picture with several scans |
| Copy distance inside a lane | 1 GB |
| Sheets on a shelf | 24 |
| Path | 32,000 characters, no `..`, no characters Windows does not allow |

A reader must treat every number in an archive as hostile. `Index::parse` checks ranges, sums and orders before anything is
decoded, and that memory and time stay in proportion to the size of the archive. No decoder writes outside its buffers
whatever it is given. `crates/furl-tests/src/bin/fuzz` attacks all of this with archives whose checksums are right.
